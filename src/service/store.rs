//! Saving and reloading the timer list, so timers survive a shell restart and
//! a reboot.

use std::fs;
use std::path::PathBuf;

use noctalia_rs::{Context, Op};
use serde_json::Value;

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
    service.timers = saved.iter().filter_map(normalize).collect();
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
    let seconds = saved.get("seconds")?.as_i64()?;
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
        timer.remaining_ms = Some(saved.get("remainingMs")?.as_i64()?.max(0));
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

/// Publishes the list and writes it to disk only when it changed since the last
/// write.
pub(super) fn publish(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let list = Saved {
        timers: &service.timers,
    };
    ops.push(Op::state(
        STATE_KEY,
        serde_json::to_value(&list).unwrap_or(Value::Null),
    ));

    let Ok(encoded) = serde_json::to_string(&list) else {
        return;
    };
    if service.saved.as_deref() == Some(encoded.as_str()) {
        return;
    }

    match file::write_atomic(&state_path(ctx), &encoded) {
        Ok(()) => service.saved = Some(encoded),
        Err(error) => {
            ops.push(Op::log(format!("timed: cannot save timers: {error}")));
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
    }
}
