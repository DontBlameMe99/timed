//! Saving and reloading the timer list, so timers survive a shell restart and
//! a reboot.

use std::collections::HashSet;
use std::fs;
use std::mem;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use noctalia_rs::{Context, Op};
use serde_json::Value;

use crate::duration::MAX_SECONDS;
use crate::file;
use crate::timer::{FILE_NAME, MAX_TIMERS, STATE_KEY, Timer};

use super::Service;

fn state_path(ctx: &Context) -> PathBuf {
    ctx.data_dir.join(FILE_NAME)
}

pub(super) fn load(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let Ok(contents) = fs::read_to_string(state_path(ctx)) else {
        return;
    };
    let Some(saved) = serde_json::from_str::<Value>(&contents)
        .ok()
        .and_then(|value| value.get("timers").cloned())
        .and_then(|value| value.as_array().cloned())
    else {
        ops.push(Op::log("timed: ignoring unreadable saved timers"));
        return;
    };

    service.saved = Some(contents);
    let now = ctx.now_ms;
    let max_ms = MAX_SECONDS.saturating_mul(1_000);
    let mut seen: HashSet<String> = HashSet::new();
    service.timers = saved
        .iter()
        .filter_map(normalize)
        .filter(|timer| {
            let within = if timer.paused {
                timer.remaining_ms.is_some_and(|left| left <= max_ms)
            } else {
                timer
                    .ends_at
                    .is_some_and(|end| end.saturating_sub(now) <= max_ms)
            };
            within && seen.insert(timer.id.clone())
        })
        .collect();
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

    let mut timer = Timer {
        id,
        seconds,
        label,
        message,
        paused,
        ends_at: None,
        remaining_ms: None,
    };
    if paused {
        let remaining = saved.get("remainingMs")?.as_i64()?;
        if remaining > MAX_SECONDS.saturating_mul(1_000) {
            return None;
        }
        timer.remaining_ms = Some(remaining.max(0));
    } else {
        timer.ends_at = Some(saved.get("endsAt")?.as_i64()?);
    }
    Some(timer)
}

/// The shape written to disk and published to the state channel: one `timers`
/// key, so the saved file and the state op cannot drift apart.
#[derive(serde::Serialize)]
struct Saved<'a> {
    timers: &'a [Timer],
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
    let list = Saved {
        timers: &service.timers,
    };
    ops.push(Op::state(
        STATE_KEY,
        serde_json::to_value(&list).unwrap_or(Value::Null),
    ));
    // A creation or a removal asks for a synchronous write: those are the
    // changes a crash must not lose, and the ones a burst debounce would
    // strand in memory.
    let sync = mem::take(&mut service.sync_write);
    let Ok(encoded) = serde_json::to_string(&list) else {
        return;
    };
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

    fn running() -> Timer {
        Timer {
            id: "one".to_owned(),
            seconds: 600,
            label: "10m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(601_000),
            remaining_ms: None,
        }
    }

    #[test]
    fn serialized_shape_matches_saved_file() {
        let timers = [running()];
        let list = Saved { timers: &timers };
        let value = serde_json::to_value(&list).expect("value");
        assert_eq!(
            value,
            json!({ "timers": [{
                "id": "one",
                "seconds": 600,
                "label": "10m",
                "paused": false,
                "endsAt": 601_000
            }]})
        );
    }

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
}
