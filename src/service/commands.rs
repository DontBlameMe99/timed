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

/// Runs one verb against the timer list, logs it when it changed anything, and
/// says whether it did.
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
                // A removal writes synchronously like a creation does: the
                // exit flush may never run before the host ends the process,
                // and a deferred removal would resurrect the timer.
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
    if !(1..=duration::MAX_SECONDS).contains(&seconds)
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
        message,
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

/// The state the `list` reply prints for one timer.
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
    }

    #[test]
    fn start_timer_refuses_absurd_seconds_and_duplicate_ids() {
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
        assert!(start_timer(&ctx, &mut service, &mut ops, 60, "one", None));
        assert!(!start_timer(&ctx, &mut service, &mut ops, 60, "one", None));
        assert_eq!(service.timers.len(), 1);
    }

    #[test]
    fn act_reports_no_change_when_the_timer_is_already_paused() {
        let ctx = test_context::context(
            "start",
            json!({}),
            json!({}),
            json!({ "now_ms": 1_000 }),
        );
        let mut service = Service::new();
        service.timers.push(test_context::running_timer());
        let mut ops = Vec::new();
        assert!(act(&ctx, &mut service, &mut ops, "pause", Some("one")));
        let count = ops.len();
        assert!(!act(&ctx, &mut service, &mut ops, "pause", Some("one")));
        assert_eq!(ops.len(), count);
    }
    /// Command seconds arrive as numbers and as strings (#37 in decimal
    /// form, through the CLI): finite values floor, everything else refuses.
    #[test]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "generated values stay far inside the i64 range"
    )]
    fn command_seconds_follows_the_value_rules() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (0_u8..6, -1.0e15_f64..1.0e15, "[0-9.\\-]|[a-z]*");
        TestRunner::default()
            .run(&strategy, |(kind, number, junk)| {
                let expected = match kind {
                    0 => Some(number.floor() as i64),
                    1 => format!("  {number}  ")
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite())
                        .map(|value| value.floor() as i64),
                    2 => junk
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite())
                        .map(|value| value.floor() as i64),
                    _ => None,
                };
                let value = match kind {
                    0 => json!({ "seconds": number }),
                    1 => json!({ "seconds": format!("  {number}  ") }),
                    2 => json!({ "seconds": junk }),
                    3 => json!({ "seconds": true }),
                    4 => json!({ "seconds": [number] }),
                    _ => json!({}),
                };
                prop_assert_eq!(command_seconds(&value), expected);
                Ok(())
            })
            .expect("command seconds property");
    }

    /// A present but untyped `id` must not fall back to `n` (#39): the
    /// command then names nobody, instead of toggling a stranger.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn command_id_follows_the_presence_rules() {
        use proptest::option;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (
            option::of(prop::sample::select(vec![
                json!("idea"),
                json!(42),
                json!(true),
                Value::Null,
                json!([1]),
                json!({ "a": 1 }),
            ])),
            option::of(prop::sample::select(vec![
                json!("en"),
                json!(7),
                json!(false),
            ])),
        );
        TestRunner::default()
            .run(&strategy, |(id, fallback)| {
                let mut command = serde_json::Map::new();
                if let Some(value) = &id {
                    command.insert("id".into(), value.clone());
                }
                if let Some(value) = &fallback {
                    command.insert("n".into(), value.clone());
                }
                let chosen = id.as_ref().or(fallback.as_ref());
                let expected = match chosen {
                    Some(Value::String(text)) => Some(text.clone()),
                    Some(Value::Number(number)) => Some(number.to_string()),
                    _ => None,
                };
                prop_assert_eq!(command_id(&Value::Object(command)), expected);
                Ok(())
            })
            .expect("command id property");
    }

    /// Past fifty timers the shell drops the line and the plugin goes
    /// silent (#50), so a start at the cap refuses, says why, and adds
    /// nothing, from any prefill and for any duration. Absurd durations
    /// and duplicate ids refuse quietly (#55).
    #[test]
    #[expect(
        clippy::excessive_nesting,
        clippy::too_many_lines,
        reason = "the property closure branches on generated cases"
    )]
    fn start_timer_never_passes_the_cap() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (0_usize..70, -5_i64..200, any::<bool>(), 0_u8..3);
        TestRunner::default()
            .run(&strategy, |(prefill, raw_seconds, dup, mode)| {
                let seconds = match mode {
                    1 => duration::MAX_SECONDS
                        .saturating_add(1)
                        .saturating_add(raw_seconds.abs()),
                    2 => duration::MAX_SECONDS,
                    _ => raw_seconds,
                };
                let duplicate = dup && prefill > 0;
                let ctx = test_context::context(
                    "start",
                    json!({}),
                    json!({}),
                    json!({}),
                );
                let mut service = Service::new();
                service.timers = (0..prefill)
                    .map(|index| Timer {
                        id: if index == 0 && dup {
                            "extra".to_owned()
                        } else {
                            index.to_string()
                        },
                        seconds: 60,
                        label: "1m".to_owned(),
                        message: None,
                        paused: false,
                        ends_at: Some(60_000),
                        paused_ms: None,
                    })
                    .collect();
                let mut ops = Vec::new();
                let started = start_timer(
                    &ctx,
                    &mut service,
                    &mut ops,
                    seconds,
                    "extra",
                    None,
                );
                let refused_quietly = !(1..=duration::MAX_SECONDS)
                    .contains(&seconds)
                    || duplicate;
                if refused_quietly {
                    prop_assert!(!started);
                    prop_assert!(ops.is_empty());
                    prop_assert_eq!(service.timers.len(), prefill);
                } else if prefill >= MAX_TIMERS {
                    prop_assert!(!started);
                    prop_assert_eq!(service.timers.len(), prefill);
                    let refused_with_toast = ops.iter().any(|op| {
                        serde_json::to_value(op).expect("op")["op"]
                            == json!("notify_error")
                    });
                    prop_assert!(refused_with_toast);
                    let logged_limit = ops.iter().any(|op| {
                        serde_json::to_value(op).expect("op")["message"]
                            == json!("timed: timer limit reached")
                    });
                    prop_assert!(logged_limit);
                } else {
                    prop_assert!(started);
                    prop_assert_eq!(service.timers.len(), prefill + 1);
                    let added = &service.timers[prefill];
                    prop_assert_eq!(&added.id, &"extra".to_owned());
                    prop_assert_eq!(added.seconds, seconds);
                    prop_assert_eq!(
                        added.ends_at,
                        Some(
                            ctx.now_ms
                                .saturating_add(seconds.saturating_mul(1_000))
                        )
                    );
                }
                Ok(())
            })
            .expect("timer cap property");
    }
}
