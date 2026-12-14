mod commands;
mod notify;
mod store;

use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Instant;

use noctalia_rs::{Context, Op, Result};

use crate::i18n::tr;
use crate::sync::lock;
use crate::timer::{
    COMMAND_KEY, Timer, message_or_label, saved_last_commands, seed_sequence,
    sort,
};

use self::commands::{handle_command, ipc};
use self::store::{WRITE_WINDOW, flush, flush_due, load, publish, trim};

const MAX_INTERVAL_MS: i64 = 86_400_000;

#[expect(
    clippy::struct_excessive_bools,
    reason = "two independent one-shot flags: loaded, and sync-on-next-write"
)]
struct Service {
    timers: Vec<Timer>,
    last_commands: BTreeMap<String, i64>,
    ipc_id_seq: i64,
    saved: Option<String>,
    pending: bool,
    sync_write: bool,
    last_write: Option<Instant>,
    interval: Option<i64>,
    loaded: bool,
}

impl Service {
    const fn new() -> Self {
        Self {
            timers: Vec::new(),
            last_commands: BTreeMap::new(),
            ipc_id_seq: 0,
            saved: None,
            pending: false,
            sync_write: false,
            last_write: None,
            interval: None,
            loaded: false,
        }
    }
}

static SERVICE: Mutex<Service> = Mutex::new(Service::new());

/// Mirrors of the service fields a tick with nothing due reads, kept beside
/// the lock so that tick can answer without taking it or asking the clock
/// whether a write is due. Every pass that ends in a commit or a flush
/// rewrites them from the service before it returns, and a tick whose
/// mirrors say anything could move takes the full pass instead.
static TICK_LOADED: AtomicBool = AtomicBool::new(false);
static TICK_PENDING: AtomicBool = AtomicBool::new(false);
static TICK_NEXT_EXPIRY: AtomicI64 = AtomicI64::new(i64::MAX);
static TICK_INTERVAL: AtomicI64 = AtomicI64::new(0);

fn sync_tick_mirror(service: &Service) {
    TICK_LOADED.store(service.loaded, Ordering::Relaxed);
    TICK_PENDING.store(service.pending, Ordering::Relaxed);
    let next_expiry = service
        .timers
        .iter()
        .find(|timer| !timer.paused)
        .map_or(i64::MAX, |timer| timer.ends_at.unwrap_or(i64::MIN));
    TICK_NEXT_EXPIRY.store(next_expiry, Ordering::Relaxed);
    TICK_INTERVAL.store(service.interval.unwrap_or(0), Ordering::Relaxed);
}

/// Whether this pass can only reschedule to the interval already set: the
/// service is loaded, no write waits out its window, no timer has finished,
/// and the delay to the next expiry still reads as the interval on record.
fn tick_idle(ctx: &Context) -> bool {
    if ctx.event != "update" && ctx.event != "resume" {
        return false;
    }
    if !TICK_LOADED.load(Ordering::Relaxed)
        || TICK_PENDING.load(Ordering::Relaxed)
    {
        return false;
    }
    let next_expiry = TICK_NEXT_EXPIRY.load(Ordering::Relaxed);
    let now = ctx.now_ms;
    if now >= next_expiry {
        return false;
    }
    let delay = if next_expiry == i64::MAX {
        MAX_INTERVAL_MS
    } else {
        next_expiry
            .saturating_sub(now)
            .saturating_add(50)
            .clamp(100, MAX_INTERVAL_MS)
    };
    TICK_INTERVAL.load(Ordering::Relaxed) == delay
}

/// Handles one service event.
///
/// # Errors
/// The signature matches the entry contract. This handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    if tick_idle(ctx) {
        return Ok(Vec::new());
    }
    let mut service = lock(&SERVICE);
    let mut ops = Vec::new();

    if !service.loaded {
        start(ctx, &mut service, &mut ops);
        sync_tick_mirror(&service);
    }
    // Fall through after the first event too: it may be IPC, a command, or
    // exit rather than load, and dropping it would lose the action.
    flush_due(ctx, &mut service, &mut ops);
    // Expire first, before any branch handles the event: a command can arrive after
    // an end time but before the tick, and must not see a finished timer.
    let expired = expire(ctx, &mut service, &mut ops);
    let mut changed = false;

    match ctx.event.as_str() {
        "update" | "resume" => {
            if !expired {
                schedule(ctx, &mut service, &mut ops);
            }
        }
        "ipc" => changed = ipc(ctx, &mut service, &mut ops),
        "host_callback" => {
            if ctx.payload.get("id").and_then(Value::as_str) == Some("command")
                && let Some(command) = ctx.payload_arg(0)
            {
                changed = handle_command(ctx, &mut service, command, &mut ops);
            }
        }
        _ => {}
    }
    if expired || changed {
        commit(ctx, &mut service, &mut ops);
    }
    if ctx.event == "exit" {
        flush(ctx, &mut service, &mut ops);
    }
    sync_tick_mirror(&service);

    Ok(ops)
}

fn start(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    service.loaded = true;
    service.last_commands = saved_last_commands(ctx);
    load(ctx, service, ops);
    ops.push(Op::state_watch(COMMAND_KEY, "command"));
    expire(ctx, service, ops);

    if let Some(command) = ctx.host.get("timed_command") {
        handle_command(ctx, service, command, ops);
    }
    seed_sequence(service.last_commands.values().max().copied().unwrap_or(0));
    sort(&mut service.timers);
    trim(service, ops);
    commit(ctx, service, ops);
}

fn expire(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) -> bool {
    let now = ctx.now_ms;
    let live = service
        .timers
        .iter()
        .position(|timer| {
            timer.paused || timer.ends_at.is_some_and(|end| end > now)
        })
        .unwrap_or(service.timers.len());
    if live == 0 {
        return false;
    }

    let finished: Vec<Timer> = service.timers.drain(..live).collect();
    service.sync_write = true;
    for timer in &finished {
        notify_finished(ctx, timer, ops);
        ops.push(Op::log(format!("timed: finished {}", timer.id)));
    }
    true
}

fn notify_finished(ctx: &Context, timer: &Timer, ops: &mut Vec<Op>) {
    let title = tr(ctx, "notify.title", &[]);
    let body = message_or_label(ctx, timer, "notify.body");
    if notify::post(&title, &body) {
        return;
    }
    ops.push(Op::Notify {
        title,
        body,
        options: None,
    });
}

fn schedule(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let mut delay = service
        .timers
        .iter()
        .find(|timer| !timer.paused)
        .and_then(|timer| timer.ends_at)
        .map_or(MAX_INTERVAL_MS, |end| {
            end.saturating_sub(ctx.now_ms)
                .saturating_add(50)
                .clamp(100, MAX_INTERVAL_MS)
        });
    if service.pending
        && let Some(last) = service.last_write
    {
        // Wake when the debounce window closes so the pending write lands
        // then, instead of waiting for an unrelated event that may be a
        // day away when no timer is running.
        // Round the remaining time up, so the wake lands at or after the
        // window close instead of just before it.
        let due_in =
            WRITE_WINDOW.checked_sub(last.elapsed()).map_or(0, |left| {
                let millis = left
                    .as_millis()
                    .saturating_add(u128::from(left.subsec_nanos() > 0));
                i64::try_from(millis).unwrap_or(i64::MAX)
            });
        delay = delay.min(due_in.max(1));
    }
    if service.interval == Some(delay) {
        return;
    }
    service.interval = Some(delay);
    ops.push(Op::set_interval(delay.unsigned_abs()));
}

fn commit(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    sort(&mut service.timers);
    publish(ctx, service, ops);
    schedule(ctx, service, ops);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_context;

    /// A pending write caps the scheduled delay at the debounce window, so
    /// the host wakes the service in time to flush it.
    #[test]
    fn pending_write_caps_the_scheduled_delay_at_the_window() {
        let ctx = test_context::empty("update");
        let mut service = Service::new();
        service.pending = true;
        service.last_write = Some(Instant::now());
        let mut ops = Vec::new();
        schedule(&ctx, &mut service, &mut ops);
        assert_eq!(ops.len(), 1);
        let value = serde_json::to_value(&ops[0]).expect("op");
        let ms = value["ms"].as_i64().expect("interval ms");
        assert!((1..=100).contains(&ms), "delay {ms}ms escapes the window");

        let mut idle = Service::new();
        idle.last_write = Some(Instant::now());
        let mut ops = Vec::new();
        schedule(&ctx, &mut idle, &mut ops);
        let value = serde_json::to_value(&ops[0]).expect("op");
        assert_eq!(value["ms"], serde_json::json!(MAX_INTERVAL_MS));
    }
}
