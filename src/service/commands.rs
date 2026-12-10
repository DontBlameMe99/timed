//! The two ways a request reaches the timer list: a host callback carrying a
//! command snapshot, and an IPC event carrying a name and a payload. Both end
//! in the same start/stop/pause/resume actions.

use noctalia_rs::{Context, Op};
use serde_json::Value;

use crate::duration;
use crate::i18n::tr;
use crate::math::quotient;
use crate::timer::{LAST_COMMAND_KEY, MAX_TIMERS, Timer};

use super::Service;

/// What an action did: whether it changed the list, and the line the service
/// logs when it did.
///
/// An action returns its log line instead of pushing it, so the caller appends
/// the line after the ops it already queued, and one [`Change::record`] call
/// says whether the list changed. The start refused by the cap is the one
/// action that also writes to the sink, because its notification is an op.
struct Change {
    changed: bool,
    log: Option<Op>,
}

impl Change {
    /// Nothing happened, so nothing is logged.
    const NONE: Self = Self {
        changed: false,
        log: None,
    };

    /// A change that always logs its line.
    fn logged(changed: bool, message: String) -> Self {
        Self {
            changed,
            log: Some(Op::log(message)),
        }
    }
    /// Appends the log line, if the action produced one, and reports whether
    /// the list changed.
    fn record(self, ops: &mut Vec<Op>) -> bool {
        if let Some(log) = self.log {
            ops.push(log);
        }
        self.changed
    }
}

fn stop_by_id(service: &mut Service, id: &str) -> bool {
    let before = service.timers.len();
    service.timers.retain(|timer| timer.id != id);
    let changed = service.timers.len() != before;
    if changed {
        // A removal writes synchronously like a creation does: the exit
        // flush may never run before the host ends the process, and a
        // deferred removal would resurrect the timer on restart.
        service.sync_write = true;
    }
    changed
}

/// The timer with `id` in the given paused state, if it has one.
fn find_timer<'a>(
    service: &'a mut Service,
    id: &str,
    paused: bool,
) -> Option<&'a mut Timer> {
    service
        .timers
        .iter_mut()
        .find(|timer| timer.id == id && timer.paused == paused)
}

fn pause_by_id(ctx: &Context, service: &mut Service, id: &str) -> bool {
    let now = ctx.now_ms;
    let Some(timer) = find_timer(service, id, false) else {
        return false;
    };
    let remaining = timer.ends_at.map_or(0, |end| end.saturating_sub(now));
    if remaining <= 0 {
        return false;
    }
    timer.paused = true;
    timer.remaining_ms = Some(remaining);
    timer.ends_at = None;
    true
}

fn resume_by_id(ctx: &Context, service: &mut Service, id: &str) -> bool {
    let Some(timer) = find_timer(service, id, true) else {
        return false;
    };
    let remaining = timer.remaining_ms.unwrap_or(0);
    timer.paused = false;
    timer.ends_at = Some(ctx.now_ms.saturating_add(remaining));
    timer.remaining_ms = None;
    true
}

fn stop_all(service: &mut Service) -> bool {
    let had_timers = !service.timers.is_empty();
    service.timers.clear();
    if had_timers {
        service.sync_write = true;
    }
    had_timers
}

/// Runs one id-named action and logs it when it changed the list.
fn logged_action(
    id: Option<&str>,
    verb: &str,
    apply: impl FnOnce(&str) -> bool,
) -> Change {
    let Some(one) = id else {
        return Change::NONE;
    };
    let changed = apply(one);
    Change {
        changed,
        log: changed.then(|| Op::log(format!("timed: {verb} {one}"))),
    }
}

fn stop_action(service: &mut Service, id: Option<&str>) -> Change {
    logged_action(id, "stopped", |one| stop_by_id(service, one))
}

fn pause_action(
    ctx: &Context,
    service: &mut Service,
    id: Option<&str>,
) -> Change {
    logged_action(id, "paused", |one| pause_by_id(ctx, service, one))
}

fn resume_action(
    ctx: &Context,
    service: &mut Service,
    id: Option<&str>,
) -> Change {
    logged_action(id, "resumed", |one| resume_by_id(ctx, service, one))
}
fn stop_all_action(service: &mut Service) -> Change {
    let changed = stop_all(service);
    Change {
        changed,
        log: changed.then(|| Op::log("timed: stopped all")),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, the owner, the op sink, and the new timer's seconds, id and message"
)]
fn start_timer(
    ctx: &Context,
    service: &mut Service,
    ops: &mut Vec<Op>,
    seconds: i64,
    id: &str,
    message: Option<String>,
) -> Change {
    if !(1..=duration::MAX_SECONDS).contains(&seconds)
        || service.timers.iter().any(|timer| timer.id == id)
    {
        return Change::NONE;
    }
    if service.timers.len() >= MAX_TIMERS {
        let title = tr(ctx, "notify.title", &[]);
        let body = tr(ctx, "timer.full", &[]);
        ops.push(Op::notify_error(&title, &body));
        return Change::logged(false, "timed: timer limit reached".to_owned());
    }
    let label = duration::human(seconds);
    service.timers.push(Timer::new(
        id.to_owned(),
        seconds,
        label.clone(),
        message,
        Some(ctx.now_ms.saturating_add(seconds.saturating_mul(1_000))),
    ));
    service.sync_write = true;
    Change::logged(true, format!("timed: started {id} for {label}"))
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "seconds are floored and bounded well below 2^53"
)]
fn command_seconds(command: &Value) -> Option<i64> {
    let value = command.get("seconds")?;
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse().ok()?,
        Value::Bool(_) | Value::Array(_) | Value::Object(_) | Value::Null => {
            return None;
        }
    };
    if !number.is_finite() {
        return None;
    }
    Some(number.floor() as i64)
}

fn command_id(command: &Value) -> Option<String> {
    let value = command.get("id").or_else(|| command.get("n"))?;
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(_) | Value::Array(_) | Value::Object(_) | Value::Null => {
            None
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, the owner, the command, and the op sink"
)]
pub(super) fn handle_command(
    ctx: &Context,
    service: &mut Service,
    command: &Value,
    ops: &mut Vec<Op>,
) -> bool {
    let Some(sequence) = command.get("n").and_then(Value::as_i64) else {
        return false;
    };
    if sequence <= service.last_command {
        return false;
    }
    service.last_command = sequence;
    ops.push(Op::state(LAST_COMMAND_KEY, Value::from(sequence)));
    apply_command(ctx, service, command, ops)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, the owner, the command, and the op sink"
)]
fn apply_command(
    ctx: &Context,
    service: &mut Service,
    command: &Value,
    ops: &mut Vec<Op>,
) -> bool {
    let Some(action) = command.get("action").and_then(Value::as_str) else {
        return false;
    };
    let target = command_id(command);
    let id = target.as_deref();

    let change = match action {
        "start" => {
            let (Some(seconds), Some(new)) = (command_seconds(command), id)
            else {
                return false;
            };
            let message = command
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned);
            start_timer(ctx, service, ops, seconds, new, message)
        }
        "stop" => stop_action(service, id),
        "pause" => pause_action(ctx, service, id),
        "resume" => resume_action(ctx, service, id),
        "stop-all" => stop_all_action(service),
        _ => Change::NONE,
    };

    change.record(ops)
}

/// The state the `list` reply prints. A named helper rather than an `if` at the
/// use site: inside the reply's loop it would be a fourth level of nesting.
const fn state_name(timer: &Timer) -> &'static str {
    if timer.paused { "paused" } else { "running" }
}

pub(super) fn ipc(
    ctx: &Context,
    service: &mut Service,
    ops: &mut Vec<Op>,
) -> bool {
    let event = ctx.payload_str("event").unwrap_or_default();
    let payload = ctx.payload_str("payload").unwrap_or_default();

    let change = match event.as_str() {
        "start" => {
            let Some((seconds, message)) = duration::split(&payload) else {
                return false;
            };
            service.ipc_seq = service.ipc_seq.saturating_add(1);
            let id = format!("{}-{}", ctx.now_ms, service.ipc_seq);
            start_timer(ctx, service, ops, seconds, &id, message)
        }
        "stop-all" => stop_all_action(service),
        "stop" => stop_action(service, Some(&payload)),
        "pause" => pause_action(ctx, service, Some(&payload)),
        "resume" => resume_action(ctx, service, Some(&payload)),
        "list" => {
            ops.push(Op::log(format!(
                "timed: {} timer(s)",
                service.timers.len()
            )));
            let now = ctx.now_ms;
            for timer in &service.timers {
                let remaining = quotient(timer.remaining_ms(now), 1_000);
                let state = state_name(timer);
                ops.push(Op::log(format!(
                    "timed: {} {} {} left",
                    timer.id,
                    state,
                    duration::clock(remaining)
                )));
            }
            Change::NONE
        }
        _ => Change::NONE,
    };

    change.record(ops)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    #[test]
    fn command_seconds_floors_and_rejects_bad_values() {
        let seconds =
            |value: Value| command_seconds(&json!({ "seconds": value }));
        assert_eq!(seconds(json!(65.9)), Some(65));
        assert_eq!(seconds(json!("65")), Some(65));
        assert_eq!(seconds(json!("nope")), None);
        assert_eq!(seconds(json!(null)), None);
    }

    #[test]
    fn start_timer_stops_at_the_limit() {
        let ctx = test_context::empty("start");
        let mut service = Service::new();
        let mut ops = Vec::new();
        for index in 0..MAX_TIMERS {
            let change = start_timer(
                &ctx,
                &mut service,
                &mut ops,
                60,
                &index.to_string(),
                None,
            );
            assert!(change.changed, "timer {index} refused");
        }
        ops.clear();
        let refused =
            start_timer(&ctx, &mut service, &mut ops, 60, "extra", None);
        assert!(!refused.changed);
        assert!(refused.log.is_some());
        assert!(
            ops.iter()
                .any(|op| serde_json::to_value(op).expect("op")["op"]
                    == json!("notify_error"))
        );
        assert_eq!(service.timers.len(), MAX_TIMERS);
    }

    #[test]
    fn start_timer_refuses_absurd_seconds_and_duplicate_ids() {
        let ctx =
            test_context::context("start", json!({}), json!({}), json!({}));
        let mut service = Service::new();
        let mut ops = Vec::new();
        assert!(
            !start_timer(
                &ctx,
                &mut service,
                &mut ops,
                duration::MAX_SECONDS + 1,
                "x",
                None
            )
            .changed
        );
        assert!(
            start_timer(&ctx, &mut service, &mut ops, 60, "one", None).changed
        );
        assert!(
            !start_timer(&ctx, &mut service, &mut ops, 60, "one", None).changed
        );
        assert_eq!(service.timers.len(), 1);
    }
}
