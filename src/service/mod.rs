mod commands;
mod notify;
mod store;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

use noctalia_rs::{Context, Op, Result};

use crate::i18n::tr;
use crate::sync::lock;
use crate::timer::{
    COMMAND_KEY, Timer, message_or_label, saved_last_commands, seed_sequence,
    sort,
};

use self::commands::{handle_command, ipc};
use self::store::{flush, flush_due, load, publish, trim};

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
    pending: Option<String>,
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
            pending: None,
            sync_write: false,
            last_write: None,
            interval: None,
            loaded: false,
        }
    }
}

static SERVICE: Mutex<Service> = Mutex::new(Service::new());

/// # Errors
/// The signature matches the entry contract. This handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    let mut service = lock(&SERVICE);
    let mut ops = Vec::new();

    if !service.loaded {
        start(ctx, &mut service, &mut ops);
        return Ok(ops);
    }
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
            if ctx.payload_str("id").as_deref() == Some("command")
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
    let delay = service
        .timers
        .iter()
        .find(|timer| !timer.paused)
        .and_then(|timer| timer.ends_at)
        .map_or(MAX_INTERVAL_MS, |end| {
            end.saturating_sub(ctx.now_ms)
                .saturating_add(50)
                .clamp(100, MAX_INTERVAL_MS)
        });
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
