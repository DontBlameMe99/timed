use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::mem;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use noctalia_rs::{Context, Op};
use serde_json::Value;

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

pub(super) fn trim(service: &mut Service, ops: &mut Vec<Op>) {
    if service.timers.len() <= MAX_TIMERS {
        return;
    }
    service.timers.truncate(MAX_TIMERS);
    ops.push(Op::log(format!(
        "timed: kept the first {MAX_TIMERS} timers"
    )));
}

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

const WRITE_WINDOW: Duration = Duration::from_millis(100);

pub(super) fn publish(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    ops.push(Op::state(STATE_KEY, timers_value(&service.timers)));
    // A creation or a removal asks for a synchronous write: those are the
    // changes a crash must not lose, and the ones a burst debounce would
    // strand in memory. A debounced publish writes nothing yet: the list is
    // encoded only when the write lands, so a burst encodes once, not per
    // commit it overwrites.
    let sync = mem::take(&mut service.sync_write);
    if sync || write_due(service) {
        write_now(ctx, service, ops);
    } else {
        service.pending = true;
    }
}

/// The published list as the state op carries it: one entry per timer, with
/// the same fields its serialized form keeps.
fn timers_value(timers: &[Timer]) -> Value {
    let mut list = serde_json::Map::new();
    list.insert(
        "timers".to_owned(),
        Value::Array(timers.iter().map(timer_value).collect()),
    );
    Value::Object(list)
}

fn timer_value(timer: &Timer) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("id".to_owned(), Value::String(timer.id.clone()));
    object.insert("seconds".to_owned(), Value::Number(timer.seconds.into()));
    object.insert("label".to_owned(), Value::String(timer.label.clone()));
    if let Some(message) = &timer.message {
        object.insert("message".to_owned(), Value::String(message.clone()));
    }
    object.insert("paused".to_owned(), Value::Bool(timer.paused));
    if let Some(ends_at) = timer.ends_at {
        object.insert("endsAt".to_owned(), Value::Number(ends_at.into()));
    }
    if let Some(paused_ms) = timer.paused_ms {
        object
            .insert("remainingMs".to_owned(), Value::Number(paused_ms.into()));
    }
    Value::Object(object)
}

/// The list in the file's own spelling, written straight into one string.
///
/// The keys run in the order the old value round trip sorted them, so a file
/// this writes reads byte for byte like one that round trip wrote, and the
/// saved copy compares equal against either.
fn encode_timers(timers: &[Timer]) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(
        timers.len().saturating_mul(96).saturating_add(16),
    );
    out.push_str("{\"timers\":[");
    for (index, timer) in timers.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('{');
        let mut first = true;
        if let Some(ends_at) = timer.ends_at {
            field(&mut out, &mut first, "\"endsAt\":");
            let _ = write!(out, "{ends_at}");
        }
        field(&mut out, &mut first, "\"id\":");
        push_json_string(&mut out, &timer.id);
        field(&mut out, &mut first, "\"label\":");
        push_json_string(&mut out, &timer.label);
        if let Some(message) = &timer.message {
            field(&mut out, &mut first, "\"message\":");
            push_json_string(&mut out, message);
        }
        field(&mut out, &mut first, "\"paused\":");
        out.push_str(if timer.paused { "true" } else { "false" });
        if let Some(paused_ms) = timer.paused_ms {
            field(&mut out, &mut first, "\"remainingMs\":");
            let _ = write!(out, "{paused_ms}");
        }
        field(&mut out, &mut first, "\"seconds\":");
        let _ = write!(out, "{}", timer.seconds);
        out.push('}');
    }
    out.push_str("]}");
    out
}

fn field(out: &mut String, first: &mut bool, key: &str) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str(key);
}

/// One string with the escapes a JSON writer owes it. Clean runs between
/// escapes copy across in one push.
fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    let mut chunk = 0_usize;
    for (index, byte) in text.bytes().enumerate() {
        let escaped = match byte {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x08 => "\\b",
            0x0c => "\\f",
            0x00..=0x1f => {
                push_chunk(out, text, chunk, index);
                out.push_str("\\u00");
                out.push(hex_digit(byte >> 4));
                out.push(hex_digit(byte & 0x0f));
                chunk = index.saturating_add(1);
                continue;
            }
            _ => continue,
        };
        push_chunk(out, text, chunk, index);
        out.push_str(escaped);
        chunk = index.saturating_add(1);
    }
    push_chunk(out, text, chunk, text.len());
    out.push('"');
}

#[expect(
    clippy::too_many_arguments,
    reason = "the output, the text, and the clean run's bounds"
)]
fn push_chunk(out: &mut String, text: &str, from: usize, to: usize) {
    if let Some(part) = text.get(from..to) {
        out.push_str(part);
    }
}

const fn hex_digit(nibble: u8) -> char {
    match nibble {
        0 => '0',
        1 => '1',
        2 => '2',
        3 => '3',
        4 => '4',
        5 => '5',
        6 => '6',
        7 => '7',
        8 => '8',
        9 => '9',
        10 => 'a',
        11 => 'b',
        12 => 'c',
        13 => 'd',
        14 => 'e',
        _ => 'f',
    }
}

pub(super) fn flush_due(
    ctx: &Context,
    service: &mut Service,
    ops: &mut Vec<Op>,
) {
    if service.pending && write_due(service) {
        flush(ctx, service, ops);
    }
}

pub(super) fn flush(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    if !service.pending {
        return;
    }
    write_now(ctx, service, ops);
}
fn write_due(service: &Service) -> bool {
    service
        .last_write
        .is_none_or(|last| last.elapsed() >= WRITE_WINDOW)
}

fn write_now(ctx: &Context, service: &mut Service, ops: &mut Vec<Op>) {
    let encoded = encode_timers(&service.timers);
    if service.saved.as_deref() == Some(encoded.as_str()) {
        service.pending = false;
        return;
    }
    service.last_write = Some(Instant::now());
    // Until the first successful write the on-disk file is unconfirmed. Hold the write while
    // its backup rename keeps failing, so the corrupt file is not replaced without a backup.
    if service.saved.is_none() && !backup_if_corrupt(ctx, ops) {
        service.pending = true;
        return;
    }
    match file::write_atomic(&state_path(ctx), &encoded) {
        Ok(()) => {
            service.saved = Some(encoded);
            service.pending = false;
        }
        Err(error) => {
            ops.push(Op::log(format!("timed: cannot save timers: {error}")));
            service.pending = true;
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

    #[test]
    fn encoded_timers_match_the_value_spelling() {
        let tricky = Timer {
            id: "a\"b\\c".to_owned(),
            seconds: -5,
            label: "line\nbreak\ttab\u{8}\u{c}\u{1} café \u{7f}".to_owned(),
            message: Some("bell\u{7}".to_owned()),
            paused: true,
            ends_at: None,
            paused_ms: Some(7_000),
        };
        let plain = Timer {
            id: "one".to_owned(),
            seconds: 60,
            label: "1m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(60_000),
            paused_ms: None,
        };
        for timers in [Vec::new(), vec![plain.clone()], vec![tricky, plain]] {
            let spelled = json!({ "timers": &timers }).to_string();
            assert_eq!(encode_timers(&timers), spelled);
            assert_eq!(timers_value(&timers), json!({ "timers": &timers }));
        }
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
        let held = service.pending;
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

    #[cfg(unix)]
    #[test]
    fn faithful_saved_list_is_not_rewritten() {
        use std::os::unix::fs::PermissionsExt;
        use std::slice;

        let saved = Timer {
            id: "one".to_owned(),
            seconds: 60,
            label: "1m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(61_000),
            paused_ms: None,
        };
        let contents = encode_timers(slice::from_ref(&saved));
        let (ctx, mut service, mut ops) = load_from(&contents, 1_000);
        fs::set_permissions(&ctx.data_dir, fs::Permissions::from_mode(0o555))
            .expect("read-only data dir");
        publish(&ctx, &mut service, &mut ops);
        fs::set_permissions(&ctx.data_dir, fs::Permissions::from_mode(0o755))
            .expect("writable data dir");
        assert!(!service.pending);
        assert_eq!(ops.len(), 1, "only the state op, no save error log");
        assert_eq!(
            fs::read_to_string(state_path(&ctx)).expect("saved file"),
            contents
        );
    }
}
