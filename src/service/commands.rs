use noctalia_rs::{Context, Op};
use serde_json::Value;
use std::borrow::Cow;

use crate::duration;
use crate::i18n::tr;
use crate::math::quotient;
use crate::timer::{
    LAST_COMMAND_KEY, MAX_FUTURE_MS, MAX_TIMERS, Timer, bounded_message,
};

use super::Service;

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
    timer.paused_ms = Some(remaining);
    timer.ends_at = None;
    true
}

fn resume_by_id(ctx: &Context, service: &mut Service, id: &str) -> bool {
    let Some(timer) = find_timer(service, id, true) else {
        return false;
    };
    let remaining = timer.paused_ms.unwrap_or(0);
    timer.paused = false;
    timer.ends_at = Some(ctx.now_ms.saturating_add(remaining));
    timer.paused_ms = None;
    true
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, the owner, the op sink, the verb, and its target"
)]
fn act(
    ctx: &Context,
    service: &mut Service,
    ops: &mut Vec<Op>,
    action: &str,
    id: Option<&str>,
) -> bool {
    let changed = match action {
        "stop" => {
            let Some(one) = id else {
                return false;
            };
            let before = service.timers.len();
            service.timers.retain(|timer| timer.id != one);
            let changed = service.timers.len() != before;
            if changed {
                service.sync_write = true;
            }
            changed
        }
        "pause" => {
            let Some(one) = id else {
                return false;
            };
            pause_by_id(ctx, service, one)
        }
        "resume" => {
            let Some(one) = id else {
                return false;
            };
            resume_by_id(ctx, service, one)
        }
        "stop-all" => {
            let had = !service.timers.is_empty();
            service.timers.clear();
            if had {
                service.sync_write = true;
            }
            had
        }
        _ => return false,
    };
    if changed {
        let line = match action {
            "stop" => format!("timed: stopped {}", id.unwrap_or_default()),
            "pause" => format!("timed: paused {}", id.unwrap_or_default()),
            "resume" => format!("timed: resumed {}", id.unwrap_or_default()),
            _ => "timed: stopped all".to_owned(),
        };
        ops.push(Op::log(line));
    }
    changed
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
) -> bool {
    if id.is_empty()
        || !(1..=duration::MAX_SECONDS).contains(&seconds)
        || service.timers.iter().any(|timer| timer.id == id)
    {
        return false;
    }
    if service.timers.len() >= MAX_TIMERS {
        let title = tr(ctx, "notify.title", &[]);
        let body = tr(ctx, "timer.full", &[]);
        ops.push(Op::notify_error(&title, &body));
        ops.push(Op::log("timed: timer limit reached"));
        return false;
    }
    let label = duration::human(seconds);
    service.timers.push(Timer::new(
        id.to_owned(),
        seconds,
        label.clone(),
        message.and_then(bounded_message),
        Some(ctx.now_ms.saturating_add(seconds.saturating_mul(1_000))),
    ));
    service.sync_write = true;
    ops.push(Op::log(format!("timed: started {id} for {label}")));
    true
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "seconds are floored and bounded well below 2^53"
)]
fn command_seconds(command: &Value) -> Option<i64> {
    let value = command.get("seconds")?;
    let number = value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))?;
    if !number.is_finite() {
        return None;
    }
    Some(number.floor() as i64)
}

fn command_id(command: &Value) -> Option<Cow<'_, str>> {
    // A present `id` never falls back, whatever its type.
    if let Some(value) = command.get("id") {
        return match value {
            Value::String(text) => Some(Cow::Borrowed(text.as_str())),
            Value::Number(number) => Some(Cow::Owned(number.to_string())),
            Value::Bool(_)
            | Value::Array(_)
            | Value::Object(_)
            | Value::Null => None,
        };
    }
    let sequence = match command.get("n")? {
        Value::String(text) => Cow::Borrowed(text.as_str()),
        Value::Number(number) => Cow::Owned(number.to_string()),
        Value::Bool(_) | Value::Array(_) | Value::Object(_) | Value::Null => {
            return None;
        }
    };
    match command.get("entry").and_then(Value::as_str) {
        Some(entry) if !entry.is_empty() => {
            Some(Cow::Owned(format!("{entry}-{sequence}")))
        }
        _ => Some(sequence),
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
    // A sequence far ahead of the clock is corrupt state. Refuse it
    // unrecorded, or it wedges the entry forever.
    if sequence > ctx.now_ms.saturating_add(MAX_FUTURE_MS) {
        return false;
    }
    let entry = command.get("entry").and_then(Value::as_str).unwrap_or("");
    if let Some(current) = service.last_commands.get_mut(entry) {
        if sequence <= *current {
            return false;
        }
        *current = sequence;
    } else if sequence > 0 {
        service.last_commands.insert(entry.to_owned(), sequence);
    } else {
        return false;
    }
    let mut saved = serde_json::Map::new();
    for (name, seen) in &service.last_commands {
        saved.insert(name.clone(), Value::Number((*seen).into()));
    }
    ops.push(Op::state(LAST_COMMAND_KEY, Value::Object(saved)));
    let Some(action) = command.get("action").and_then(Value::as_str) else {
        return false;
    };
    let target = command_id(command);
    let id = target.as_deref();
    match action {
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
        "stop" | "pause" | "resume" | "stop-all" => {
            act(ctx, service, ops, action, id)
        }
        _ => false,
    }
}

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

    match event.as_str() {
        "start" => {
            let Some((seconds, message)) = duration::split(&payload) else {
                return false;
            };
            service.ipc_id_seq = service.ipc_id_seq.saturating_add(1);
            let id = format!("{}-{}", ctx.now_ms, service.ipc_id_seq);
            start_timer(ctx, service, ops, seconds, &id, message)
        }
        "stop-all" => act(ctx, service, ops, "stop-all", None),
        "stop" => act(ctx, service, ops, "stop", Some(&payload)),
        "pause" => act(ctx, service, ops, "pause", Some(&payload)),
        "resume" => act(ctx, service, ops, "resume", Some(&payload)),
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
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::timer::{
        MAX_MESSAGE_BYTES, saved_last_commands, seed_sequence, start_command,
    };

    use super::*;
    use crate::test_context;

    #[test]
    fn command_fields_parse_loosely() {
        let seconds =
            |value: Value| command_seconds(&json!({ "seconds": value }));
        assert_eq!(seconds(json!(65.9)), Some(65));
        assert_eq!(seconds(json!("65")), Some(65));
        assert_eq!(seconds(json!("65.9")), Some(65));
        assert_eq!(seconds(json!("nope")), None);
        assert_eq!(seconds(json!(null)), None);

        let id_of =
            |command: &Value| command_id(command).as_deref().map(str::to_owned);
        assert_eq!(id_of(&json!({ "id": true, "n": "one" })), None);
        assert_eq!(id_of(&json!({ "id": 42 })), Some("42".to_owned()));
        assert_eq!(id_of(&json!({ "n": "one" })), Some("one".to_owned()));
        assert_eq!(
            id_of(&json!({ "n": 7, "entry": "panel" })),
            Some("panel-7".to_owned())
        );
        assert_eq!(
            id_of(&json!({ "n": 7, "entry": "" })),
            Some("7".to_owned())
        );
        assert_eq!(id_of(&json!({ "n": 7, "entry": 3 })), Some("7".to_owned()));
    }

    #[test]
    fn start_timer_refuses_at_the_limit_absurd_seconds_and_duplicate_ids() {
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
            assert!(change, "timer {index} refused");
        }
        ops.clear();
        let refused =
            start_timer(&ctx, &mut service, &mut ops, 60, "extra", None);
        assert!(!refused);
        assert!(
            ops.iter()
                .any(|op| serde_json::to_value(op).expect("op")["op"]
                    == json!("notify_error"))
        );
        assert_eq!(service.timers.len(), MAX_TIMERS);

        let ctx =
            test_context::context("start", json!({}), json!({}), json!({}));
        let mut service = Service::new();
        let mut ops = Vec::new();
        assert!(!start_timer(
            &ctx,
            &mut service,
            &mut ops,
            duration::MAX_SECONDS + 1,
            "x",
            None
        ));
        assert!(ops.is_empty());
        assert!(start_timer(&ctx, &mut service, &mut ops, 60, "one", None));
        let count = ops.len();
        assert!(!start_timer(&ctx, &mut service, &mut ops, 60, "one", None));
        assert_eq!(ops.len(), count);
        assert_eq!(service.timers.len(), 1);
    }

    #[test]
    fn start_timer_refuses_an_empty_id() {
        let ctx =
            test_context::context("start", json!({}), json!({}), json!({}));
        let mut service = Service::new();
        let mut ops = Vec::new();
        assert!(!start_timer(&ctx, &mut service, &mut ops, 60, "", None));
        assert_eq!(service.timers.len(), 0);
    }

    #[test]
    fn maximal_messages_are_capped_at_the_limit() {
        let ctx = test_context::empty("start");
        let mut service = Service::new();
        let mut ops = Vec::new();
        let long = "x".repeat(600);
        for index in 0..MAX_TIMERS {
            assert!(start_timer(
                &ctx,
                &mut service,
                &mut ops,
                60,
                &index.to_string(),
                Some(long.clone()),
            ));
        }
        for timer in &service.timers {
            assert_eq!(
                timer.message.as_ref().expect("message").len(),
                MAX_MESSAGE_BYTES
            );
        }
    }

    #[test]
    fn two_entries_in_one_millisecond_both_apply() {
        const NOW: i64 = 1_800_000_000_000;
        const SAVED: i64 = NOW - 1_000;
        let send_from = |entry: &str, seconds: i64| {
            let mut ctx = test_context::context(
                "action",
                json!({}),
                json!({}),
                json!({ "timed_last_command": SAVED }),
            );
            ctx.entry = entry.to_owned();
            ctx.now_ms = NOW;
            seed_sequence(SAVED);
            let op = start_command(&ctx, seconds, None);
            serde_json::to_value(op).expect("op")["value"].clone()
        };
        let panel = send_from("panel", 60);
        let launcher = send_from("launcher", 120);
        assert_eq!(panel["n"], launcher["n"]);
        let mut host_ctx = test_context::empty("host_callback");
        host_ctx.now_ms = NOW;
        let apply =
            |service: &mut Service, command: &Value, ops: &mut Vec<Op>| {
                handle_command(&host_ctx, service, command, ops)
            };
        let mut service = Service::new();
        let mut ops = Vec::new();
        assert!(apply(&mut service, &panel, &mut ops));
        assert!(apply(&mut service, &launcher, &mut ops));
        assert_eq!(service.timers.len(), 2);
        let mut ids: Vec<&str> = service
            .timers
            .iter()
            .map(|timer| timer.id.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, ["launcher-1800000000000", "panel-1800000000000"]);
        assert!(!apply(&mut service, &panel, &mut ops));
        assert!(!apply(&mut service, &launcher, &mut ops));
        assert_eq!(service.timers.len(), 2);
        let saved = ops
            .iter()
            .rev()
            .find_map(|op| {
                let value = serde_json::to_value(op).expect("op");
                (value["key"] == json!(LAST_COMMAND_KEY))
                    .then_some(value["value"].clone())
            })
            .expect("saved last command");
        assert_eq!(saved, json!({ "launcher": NOW, "panel": NOW }));
        let mut restarted = Service::new();
        let mut seed_ctx = test_context::context(
            "load",
            json!({}),
            json!({}),
            json!({ "timed_last_command": saved }),
        );
        seed_ctx.now_ms = NOW;
        restarted.last_commands = saved_last_commands(&seed_ctx);
        assert!(!apply(&mut restarted, &panel, &mut Vec::new()));
        assert!(!apply(&mut restarted, &launcher, &mut Vec::new()));
    }

    /// A sequence implausibly far in the future must not be recorded, or
    /// every later command from that entry dedupes as stale forever.
    #[test]
    fn future_sequence_is_refused_unrecorded() {
        const NOW: i64 = 1_800_000_000_000;
        let mut ctx = test_context::empty("host_callback");
        ctx.now_ms = NOW;
        let mut service = Service::new();
        let mut ops = Vec::new();
        let future = json!({
            "action": "start", "seconds": 60,
            "n": i64::MAX, "entry": "panel",
        });
        assert!(!handle_command(&ctx, &mut service, &future, &mut ops));
        assert_eq!(service.timers.len(), 0);
        assert_eq!(service.last_commands.len(), 0);
        let normal = json!({
            "action": "start", "seconds": 60,
            "n": NOW, "entry": "panel",
        });
        assert!(handle_command(&ctx, &mut service, &normal, &mut ops));
        assert_eq!(service.timers.len(), 1);
    }
}
