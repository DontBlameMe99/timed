//! Timed service: owns the timer list, wakes at the next expiry, and notifies
//! when a timer finishes.
//!
//! Timers can be paused. A running timer stores its end time, a paused timer
//! stores its remaining time, so a pause survives a shell restart.
//!
//! The update interval follows the soonest running timer instead of ticking
//! every second, and state is published only when the list changes. A year-long
//! timer re-checks once a day instead of every second.
//!
//! The list is also saved to the plugin data directory, so timers survive a
//! shell restart and a reboot. A timer that expired while the shell was gone
//! notifies on the next start.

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

/// Handles one service event.
///
/// # Errors
/// The signature matches the entry contract; this handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    let mut service = lock(&SERVICE);
    let mut ops = Vec::new();

    if !service.loaded {
        start(ctx, &mut service, &mut ops);
        return Ok(ops);
    }
    // A command or IPC event can arrive after an end time but before the tick.
    flush_due(ctx, &mut service, &mut ops);
    // Expire first so no branch sees a timer that is already finished.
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
        // After the commit above, so an expiry handled in this same pass
        // lands in the file before the process goes away.
        flush(ctx, &mut service, &mut ops);
    }

    Ok(ops)
}

fn start(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    service.loaded = true;
    service.last_commands = saved_last_commands(ctx);
    load(ctx, service, ops);
    ops.push(Op::state_watch(COMMAND_KEY, "command"));
    // Expire first so a finished timer cannot hold a slot against a command
    // that the shell issued while the service was down.
    expire(ctx, service, ops);

    if let Some(command) = ctx.host.get("timed_command") {
        handle_command(ctx, service, command, ops);
    }
    seed_sequence(service.last_commands.values().max().copied().unwrap_or(0));
    sort(&mut service.timers);
    trim(service, ops);
    commit(ctx, service, ops);
}

/// Notifies and drops every finished timer, reporting whether any were. The
/// list is sorted, so the finished ones are the prefix before the first live
/// timer.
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
    // A removal writes synchronously, like a stop does (see stop_by_id).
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

/// Sorts, publishes, and schedules the next expiry after a change.
fn commit(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    sort(&mut service.timers);
    publish(ctx, service, ops);
    schedule(ctx, service, ops);
}
