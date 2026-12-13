//! Saving and reloading the timer list, so timers survive a shell restart and
//! a reboot.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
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
    let contents = match fs::read_to_string(state_path(ctx)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
        Err(_) => {
            backup_corrupt(ctx, ops);
            return;
        }
    };
    let parsed = serde_json::from_str::<Value>(&contents).ok();
    let Some(saved) = parsed
        .as_ref()
        .and_then(|value| value.get("timers"))
        .and_then(Value::as_array)
    else {
        backup_corrupt(ctx, ops);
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

/// Moves a file that failed to parse as a whole aside under a timestamped
/// name, so the next publish writes a fresh file without destroying the
/// saved timers it could not read. A file with a timers array never reaches
/// here: its bad entries are dropped and the cleaned list is rewritten
/// under the same name.
fn backup_corrupt(ctx: &Context, ops: &mut Vec<Op>) -> bool {
    let mut backup =
        ctx.data_dir.join(format!("{FILE_NAME}.bak-{}", ctx.now_ms));
    let mut suffix = 1_i64;
    while backup.exists() {
        backup = ctx
            .data_dir
            .join(format!("{FILE_NAME}.bak-{}-{suffix}", ctx.now_ms));
        suffix = suffix.saturating_add(1);
    }
    match fs::rename(state_path(ctx), &backup) {
        Ok(()) => {
            ops.push(Op::log(format!(
                "timed: backed up unreadable saved timers to {}",
                backup.display()
            )));
            true
        }
        Err(error) => {
            ops.push(Op::log(format!(
                "timed: cannot back up unreadable saved timers: {error}"
            )));
            false
        }
    }
}

/// Backs up the state file if it still holds a file that failed to parse as
/// a whole, reporting whether a write may replace it. A missing file and a
/// file with a timers array need no backup.
fn backup_if_corrupt(ctx: &Context, ops: &mut Vec<Op>) -> bool {
    let corrupt = match fs::read_to_string(state_path(ctx)) {
        Ok(contents) => !has_timers_array(&contents),
        Err(error) => error.kind() != ErrorKind::NotFound,
    };
    !corrupt || backup_corrupt(ctx, ops)
}

fn has_timers_array(contents: &str) -> bool {
    serde_json::from_str::<Value>(contents)
        .ok()
        .as_ref()
        .and_then(|value| value.get("timers"))
        .and_then(Value::as_array)
        .is_some()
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
    // Until the first successful write, the file on disk is one we never
    // confirmed. If its backup rename failed at load, retry it here and
    // hold this write while it keeps failing, so a later flush cannot
    // replace the corrupt file without a backup.
    if service.saved.is_none() && !backup_if_corrupt(ctx, ops) {
        service.pending = Some(encoded);
        return;
    }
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

    use crate::test_context;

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

        let running = Timer {
            id: "run".to_owned(),
            seconds: 60,
            label: "1m".to_owned(),
            message: Some("tea".to_owned()),
            paused: false,
            ends_at: Some(60_000),
            paused_ms: None,
        };
        assert_eq!(
            normalize(&serde_json::to_value(&running).expect("saved")),
            Some(running.clone())
        );
        let paused_timer = Timer {
            paused: true,
            ends_at: None,
            paused_ms: Some(7_000),
            ..running
        };
        assert_eq!(
            normalize(&serde_json::to_value(&paused_timer).expect("saved")),
            Some(paused_timer)
        );
    }

    fn load_from(contents: &str, now: i64) -> (Context, Service, Vec<Op>) {
        let mut ctx = test_context::empty("init");
        ctx.now_ms = now;
        fs::write(state_path(&ctx), contents).expect("seed timers file");
        let mut service = Service::new();
        let mut ops = Vec::new();
        load(&ctx, &mut service, &mut ops);
        (ctx, service, ops)
    }

    fn backup_path(ctx: &Context, now: i64) -> PathBuf {
        ctx.data_dir.join(format!("{FILE_NAME}.bak-{now}"))
    }

    #[test]
    fn truncated_file_is_backed_up_and_starts_empty() {
        let truncated = "{\"timers\":[{\"id\":\"one\"";
        let (ctx, mut service, mut ops) = load_from(truncated, 123_456);
        assert_eq!(service.timers.len(), 0);
        assert!(!state_path(&ctx).exists());
        let backup = backup_path(&ctx, 123_456);
        assert_eq!(fs::read_to_string(&backup).expect("backup"), truncated);
        publish(&ctx, &mut service, &mut ops);
        assert_eq!(
            fs::read_to_string(state_path(&ctx)).expect("fresh file"),
            "{\"timers\":[]}"
        );
        assert_eq!(fs::read_to_string(&backup).expect("backup"), truncated);
    }

    #[test]
    fn file_without_timers_array_is_backed_up_and_starts_empty() {
        let contents = "{\"other\":[]}";
        let (ctx, service, _ops) = load_from(contents, 123_456);
        assert_eq!(service.timers.len(), 0);
        assert!(!state_path(&ctx).exists());
        assert_eq!(
            fs::read_to_string(backup_path(&ctx, 123_456)).expect("backup"),
            contents
        );
    }

    #[test]
    fn duplicate_id_keeps_only_the_first_entry() {
        let contents = json!({
            "timers": [
                { "id": "one", "seconds": 60, "label": "1m",
                  "paused": false, "endsAt": 61_000 },
                { "id": "one", "seconds": 60, "label": "1m",
                  "paused": false, "endsAt": 62_000 }
            ]
        })
        .to_string();
        let (ctx, service, _ops) = load_from(&contents, 1_000);
        assert_eq!(service.timers.len(), 1);
        assert_eq!(service.timers[0].id, "one");
        assert_eq!(service.timers[0].ends_at, Some(61_000));
        assert!(state_path(&ctx).exists());
        assert!(!backup_path(&ctx, 1_000).exists());
    }

    #[test]
    fn negative_remaining_clamps_to_zero() {
        let contents = json!({
            "timers": [
                { "id": "one", "seconds": 60, "label": "1m",
                  "paused": true, "remainingMs": -5_000 }
            ]
        })
        .to_string();
        let (ctx, service, _ops) = load_from(&contents, 1_000);
        assert_eq!(service.timers.len(), 1);
        assert!(service.timers[0].paused);
        assert_eq!(service.timers[0].paused_ms, Some(0));
        assert!(!backup_path(&ctx, 1_000).exists());
    }

    #[test]
    fn overflowing_ends_at_drops_only_that_entry() {
        let contents = json!({
            "timers": [
                { "id": "bad", "seconds": 60, "label": "1m",
                  "paused": false, "endsAt": i64::MAX },
                { "id": "good", "seconds": 60, "label": "1m",
                  "paused": false, "endsAt": 1_060_000 }
            ]
        })
        .to_string();
        let (ctx, service, _ops) = load_from(&contents, 1_000_000);
        assert_eq!(service.timers.len(), 1);
        assert_eq!(service.timers[0].id, "good");
        assert!(state_path(&ctx).exists());
        assert!(!backup_path(&ctx, 1_000_000).exists());
    }

    #[cfg(unix)]
    #[test]
    fn failed_backup_is_retried_before_the_next_write() {
        use std::os::unix::fs::PermissionsExt;

        let truncated = "{\"timers\":[{\"id\":\"one\"";
        let mut ctx = test_context::empty("init");
        ctx.now_ms = 123_456;
        fs::write(state_path(&ctx), truncated).expect("seed timers file");
        fs::set_permissions(&ctx.data_dir, fs::Permissions::from_mode(0o555))
            .expect("read-only data dir");
        let mut service = Service::new();
        let mut ops = Vec::new();
        load(&ctx, &mut service, &mut ops);
        publish(&ctx, &mut service, &mut ops);
        let held = service.pending.is_some();
        fs::set_permissions(&ctx.data_dir, fs::Permissions::from_mode(0o755))
            .expect("writable data dir");
        assert_eq!(service.timers.len(), 0);
        assert!(held);
        assert_eq!(
            fs::read_to_string(state_path(&ctx)).expect("corrupt file"),
            truncated
        );
        flush(&ctx, &mut service, &mut ops);
        assert_eq!(
            fs::read_to_string(state_path(&ctx)).expect("fresh file"),
            "{\"timers\":[]}"
        );
        assert_eq!(
            fs::read_to_string(backup_path(&ctx, 123_456)).expect("backup"),
            truncated
        );
    }
}
