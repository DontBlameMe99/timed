//! Saving and reloading the timer list, so timers survive a shell restart and
//! a reboot.

use std::collections::HashSet;
use std::fs;
use std::mem;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use noctalia_rs::{Context, Op};
use serde_json::{Value, json};

use crate::duration::MAX_SECONDS;
use crate::file;
use crate::timer::{FILE_NAME, MAX_TIMERS, STATE_KEY, Timer, sort};

use super::Service;

fn state_path(ctx: &Context) -> PathBuf {
    ctx.data_dir.join(FILE_NAME)
}

pub(super) fn load(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let Ok(contents) = fs::read_to_string(state_path(ctx)) else {
        return;
    };
    let parsed = serde_json::from_str::<Value>(&contents).ok();
    let Some(saved) = parsed
        .as_ref()
        .and_then(|value| value.get("timers"))
        .and_then(Value::as_array)
    else {
        ops.push(Op::log("timed: ignoring unreadable saved timers"));
        return;
    };
    let now = ctx.now_ms;
    let max_ms = MAX_SECONDS.saturating_mul(1_000);
    let mut seen: HashSet<String> = HashSet::new();
    service.timers = saved
        .iter()
        .filter_map(normalize)
        .filter(|timer| {
            let within = if timer.paused {
                timer.paused_ms.is_some_and(|left| left <= max_ms)
            } else {
                timer
                    .ends_at
                    .is_some_and(|end| end.saturating_sub(now) <= max_ms)
            };
            within && seen.insert(timer.id.clone())
        })
        .collect();
    sort(&mut service.timers);
    service.saved = Some(contents);
}

/// Drops the timers past the cap, keeping the nearest ones because the list is
/// sorted. Runs after expiry, so a finished timer cannot hold a slot.
pub(super) fn trim(service: &mut Service, ops: &mut Vec<Op>) {
    if service.timers.len() <= MAX_TIMERS {
        return;
    }
    service.timers.truncate(MAX_TIMERS);
    ops.push(Op::log(format!(
        "timed: kept the first {MAX_TIMERS} timers"
    )));
}

/// Accepts only complete entries, so a half-written file cannot resurrect a
/// broken timer.
fn normalize(saved: &Value) -> Option<Timer> {
    let id = saved.get("id")?.as_str()?.to_owned();
    if id.is_empty() {
        return None;
    }
    let seconds = saved.get("seconds")?.as_i64()?;
    if !(1..=MAX_SECONDS).contains(&seconds) {
        return None;
    }
    let label = saved.get("label")?.as_str()?.to_owned();
    let message = match saved.get("message") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return None,
    };
    let paused = saved.get("paused").and_then(Value::as_bool) == Some(true);

    let mut timer = Timer::new(id, seconds, label, message, None);
    timer.paused = paused;
    if paused {
        let remaining = saved.get("remainingMs")?.as_i64()?;
        if remaining > MAX_SECONDS.saturating_mul(1_000) {
            return None;
        }
        timer.paused_ms = Some(remaining.max(0));
    } else {
        timer.ends_at = Some(saved.get("endsAt")?.as_i64()?);
    }
    Some(timer)
}

/// How long writes wait for a burst to settle before they land. Human-rate
/// changes are further apart than this and write at once; a burst of
/// commits inside the window lands as one write, flushed on the next event
/// after the window or on exit, whichever comes first.
const WRITE_WINDOW: Duration = Duration::from_millis(100);

/// Publishes the list and writes it to disk when it changed since the last
/// write. The state op always carries the current list; only the file write
/// waits out a burst.
pub(super) fn publish(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let list = json!({ "timers": &service.timers });
    let encoded = list.to_string();
    ops.push(Op::state(STATE_KEY, list));
    // A creation or a removal asks for a synchronous write: those are the
    // changes a crash must not lose, and the ones a burst debounce would
    // strand in memory.
    let sync = mem::take(&mut service.sync_write);
    if service.saved.as_deref() == Some(encoded.as_str()) {
        service.pending = None;
        return;
    }
    if sync || write_due(service) {
        write_now(ctx, service, ops, encoded);
    } else {
        service.pending = Some(encoded);
    }
}

/// Writes the pending list now, if the debounce window has passed.
pub(super) fn flush_due(
    ctx: &Context,
    service: &mut Service,
    ops: &mut Vec<Op>,
) {
    if write_due(service) {
        flush(ctx, service, ops);
    }
}

/// Writes the pending list now, whatever the window. Used on exit so a
/// graceful shutdown never loses the last burst.
pub(super) fn flush(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let Some(encoded) = service.pending.take() else {
        return;
    };
    write_now(ctx, service, ops, encoded);
}

fn write_due(service: &Service) -> bool {
    service
        .last_write
        .is_none_or(|last| last.elapsed() >= WRITE_WINDOW)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, service, op sink, and encoded list"
)]
fn write_now(
    ctx: &Context,
    service: &mut Service,
    ops: &mut Vec<Op>,
    encoded: String,
) {
    service.last_write = Some(Instant::now());
    match file::write_atomic(&state_path(ctx), &encoded) {
        Ok(()) => {
            service.saved = Some(encoded);
            service.pending = None;
        }
        Err(error) => {
            ops.push(Op::log(format!("timed: cannot save timers: {error}")));
            service.pending = Some(encoded);
        }
    }
}
#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn normalize_rejects_incomplete_entries() {
        let complete = json!({
            "id": "one",
            "seconds": 60,
            "label": "1m",
            "paused": false,
            "endsAt": 60_000
        });
        assert!(normalize(&complete).is_some());

        let paused = json!({
            "id": "one",
            "seconds": 60,
            "label": "1m",
            "paused": true,
            "endsAt": 60_000
        });
        assert!(normalize(&paused).is_none());

        let untyped = json!({
            "id": 1,
            "seconds": 60,
            "label": "1m",
            "paused": false,
            "endsAt": 60_000
        });
        assert!(normalize(&untyped).is_none());

        let mut absurd = complete.clone();
        absurd["seconds"] = json!(i64::MAX);
        assert!(normalize(&absurd).is_none());

        let mut zero = complete.clone();
        zero["seconds"] = json!(0);
        assert!(normalize(&zero).is_none());

        let mut blank = complete;
        blank["id"] = json!("");
        assert!(normalize(&blank).is_none());
    }

    /// A saved list must come back exactly as written (#5): timers that
    /// survive a shell restart keep their ids, end times, and places.
    #[test]
    fn normalize_round_trips_serialized_timers() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        use proptest::{collection, option};
        let text = collection::vec(any::<char>(), 0..8)
            .prop_map(|chars| chars.into_iter().collect::<String>());
        let strategy = (
            any::<bool>(),
            1..=MAX_SECONDS,
            any::<i64>(),
            any::<i64>(),
            collection::vec(any::<char>(), 1..8)
                .prop_map(|chars| chars.into_iter().collect::<String>()),
            text.clone(),
            option::of(text),
        );
        TestRunner::default()
            .run(
                &strategy,
                |(paused, seconds, ends_at, remaining, id, label, message)| {
                    let timer = Timer {
                        id,
                        seconds,
                        label,
                        message,
                        paused,
                        ends_at: (!paused).then_some(ends_at),
                        paused_ms: paused.then_some(
                            remaining
                                .clamp(0, MAX_SECONDS.saturating_mul(1_000)),
                        ),
                    };
                    let saved =
                        serde_json::to_value(&timer).expect("saved timer");
                    prop_assert_eq!(normalize(&saved), Some(timer));
                    Ok(())
                },
            )
            .expect("normalize round trip property");
    }

    /// A half-written saved file must not resurrect a broken timer (#5, #21):
    /// every field rule decides acceptance, and nothing panics on any shape.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        clippy::too_many_lines,
        reason = "the property closure branches on generated cases"
    )]
    fn normalize_follows_the_field_rules_for_arbitrary_shapes() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (
            0_u8..4,
            0_u8..4,
            0_u8..4,
            0_u8..5,
            0_u8..4,
            0_u8..4,
            0_u8..4,
        );
        TestRunner::default()
            .run(
                &strategy,
                |(id_k, sec_k, label_k, msg_k, paused_k, ends_k, rem_k)| {
                    let wrong = |kind: u8, valid: Value| match kind {
                        0 => valid,
                        1 => json!(1),
                        2 => json!(true),
                        _ => Value::Null,
                    };
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), wrong(id_k, json!("one")));
                    entry.insert(
                        "seconds".into(),
                        match sec_k {
                            0 => json!(60),
                            1 => json!("60"),
                            2 => json!(true),
                            _ => Value::Null,
                        },
                    );
                    entry.insert("label".into(), wrong(label_k, json!("1m")));
                    let message = match msg_k {
                        0 => {
                            entry.insert("message".into(), json!("tea"));
                            Some("tea".to_owned())
                        }
                        1 | 2 => {
                            if msg_k == 2 {
                                entry.insert("message".into(), Value::Null);
                            }
                            None
                        }
                        _ => {
                            entry.insert("message".into(), json!(3));
                            None
                        }
                    };
                    let rejected_message = msg_k > 2;
                    let paused = match paused_k {
                        0 => {
                            entry.insert("paused".into(), json!(true));
                            true
                        }
                        1 => {
                            entry.insert("paused".into(), json!(false));
                            false
                        }
                        2 => {
                            entry.insert("paused".into(), json!("yes"));
                            false
                        }
                        _ => {
                            entry.insert("paused".into(), Value::Null);
                            false
                        }
                    };
                    let ends_at = match ends_k {
                        0 => {
                            entry.insert("endsAt".into(), json!(60_000));
                            Some(60_000)
                        }
                        1 => {
                            entry.insert("endsAt".into(), json!(-5));
                            Some(-5)
                        }
                        _ => {
                            entry.insert("endsAt".into(), json!("soon"));
                            None
                        }
                    };
                    let remaining = match rem_k {
                        0 => {
                            entry.insert("remainingMs".into(), json!(7_000));
                            Some(7_000)
                        }
                        1 => {
                            entry.insert("remainingMs".into(), json!(-5));
                            Some(0)
                        }
                        _ => {
                            entry.insert("remainingMs".into(), json!(false));
                            None
                        }
                    };
                    let accepted = id_k == 0
                        && sec_k == 0
                        && label_k == 0
                        && !rejected_message
                        && if paused {
                            remaining.is_some()
                        } else {
                            ends_at.is_some()
                        };
                    let expected = accepted.then(|| Timer {
                        id: "one".to_owned(),
                        seconds: 60,
                        label: "1m".to_owned(),
                        message,
                        paused,
                        ends_at: (!paused).then(|| ends_at.unwrap_or(0)),
                        paused_ms: paused.then(|| remaining.unwrap_or(0)),
                    });
                    prop_assert_eq!(normalize(&Value::Object(entry)), expected);
                    Ok(())
                },
            )
            .expect("normalize field rules property");
    }
}
