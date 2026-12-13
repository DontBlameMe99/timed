//! The timer command channel: entries publish a command and the service
//! applies it.

use std::collections::BTreeMap;
use std::sync::Mutex;

use noctalia_rs::{Context, Op};
use serde_json::{Value, json};

use crate::sync::lock;

use super::COMMAND_KEY;

/// The service seeds this from its saved command. Entries only issue new
/// commands through `send`.
static SEQUENCE: Mutex<Option<i64>> = Mutex::new(None);

pub fn seed_sequence(value: i64) {
    *lock(&SEQUENCE) = Some(value);
}

/// The last sequence this entry saved, or 0 when there is none. The saved
/// value is a per entry map. A plain number is the old global sequence, and
/// it seeds every entry.
pub fn saved_last_command(ctx: &Context) -> i64 {
    match ctx.host.get("timed_last_command") {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
        Some(Value::Object(map)) => {
            map.get(&ctx.entry).and_then(Value::as_i64).unwrap_or(0)
        }
        _ => 0,
    }
}

/// Every entry's last saved sequence. The old plain number form counts as
/// the entry-less key, which is where commands without an entry dedupe.
pub fn saved_last_commands(ctx: &Context) -> BTreeMap<String, i64> {
    match ctx.host.get("timed_last_command") {
        Some(Value::Number(number)) => {
            number.as_i64().map_or_else(BTreeMap::new, |value| {
                BTreeMap::from([(String::new(), value)])
            })
        }
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(entry, value)| {
                value.as_i64().map(|sequence| (entry.clone(), sequence))
            })
            .collect(),
        _ => BTreeMap::new(),
    }
}

fn next_sequence(ctx: &Context) -> i64 {
    let mut sequence = lock(&SEQUENCE);
    let current = sequence.unwrap_or_else(|| saved_last_command(ctx));
    let next = ctx.now_ms.max(current.saturating_add(1));
    *sequence = Some(next);
    next
}

/// Publishes a command for the service. Every command carries this entry's
/// id and a sequence number, so two entries sending in the same millisecond
/// stay distinct and a stale write is ignored.
#[must_use]
pub fn send(ctx: &Context, mut command: Value) -> Op {
    if let Some(object) = command.as_object_mut() {
        object.insert("entry".to_owned(), json!(ctx.entry));
        object.insert("n".to_owned(), json!(next_sequence(ctx)));
    }
    Op::state(COMMAND_KEY, command)
}

/// Starts a timer, carrying the message into its notification.
#[must_use]
pub fn start_command(ctx: &Context, seconds: i64, message: Option<&str>) -> Op {
    let mut command = json!({ "action": "start", "seconds": seconds });
    if let (Some(body), Some(object)) = (message, command.as_object_mut()) {
        object.insert("message".to_owned(), json!(body));
    }
    send(ctx, command)
}

/// Stops every timer.
#[must_use]
pub fn stop_all_command(ctx: &Context) -> Op {
    send(ctx, json!({ "action": "stop-all" }))
}

#[must_use]
pub fn toggle_id(ctx: &Context, id: &str) -> Option<Op> {
    let paused = ctx
        .state
        .get("timers")?
        .as_array()?
        .iter()
        .find(|timer| timer.get("id").and_then(Value::as_str) == Some(id))?
        .get("paused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let action = if paused { "resume" } else { "pause" };
    Some(send(ctx, json!({ "action": action, "id": id })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_context;

    #[test]
    fn saved_sequences_read_the_map_and_the_old_number() {
        let ctx = |entry: &str, saved: Value| {
            let mut ctx = test_context::context(
                "action",
                json!({}),
                json!({}),
                json!({ "timed_last_command": saved }),
            );
            ctx.entry = entry.to_owned();
            ctx
        };
        let map = json!({ "panel": 10, "launcher": 20, "timed": "soon" });
        assert_eq!(saved_last_command(&ctx("panel", map.clone())), 10);
        assert_eq!(saved_last_command(&ctx("launcher", map.clone())), 20);
        assert_eq!(saved_last_command(&ctx("timed", map.clone())), 0);
        assert_eq!(saved_last_command(&ctx("panel", json!(7))), 7);
        assert_eq!(saved_last_command(&ctx("panel", json!(null))), 0);
        assert_eq!(
            saved_last_commands(&ctx("panel", map)),
            BTreeMap::from([
                ("panel".to_owned(), 10),
                ("launcher".to_owned(), 20),
            ])
        );
        assert_eq!(
            saved_last_commands(&ctx("panel", json!(7))),
            BTreeMap::from([(String::new(), 7)])
        );
        assert!(saved_last_commands(&ctx("panel", json!("soon"))).is_empty());
    }

    /// Toggling a timer must not need a complete entry (#39): a missing or
    /// untyped `paused` reads as running, and any id in the list toggles.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn toggle_id_reads_paused_loosely_for_any_list() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let entry = (prop::sample::select(vec!["one", "two", ""]), 0_u8..4);
        let strategy = (
            collection::vec(entry, 0..5),
            prop::sample::select(vec!["one", "two", "", "three"]),
        );
        TestRunner::default()
            .run(&strategy, |(entries, target)| {
                let timers: Vec<Value> = entries
                    .iter()
                    .map(|(id, kind)| match kind {
                        0 => json!({ "id": id, "paused": true }),
                        1 => json!({ "id": id, "paused": false }),
                        2 => json!({ "id": id }),
                        _ => json!({ "id": id, "paused": "yes" }),
                    })
                    .collect();
                let ctx = test_context::context(
                    "action",
                    json!({}),
                    json!({ "timers": timers }),
                    json!({}),
                );
                let found = entries
                    .iter()
                    .find(|(id, _)| id == &target)
                    .map(|(_, kind)| *kind == 0);
                match (toggle_id(&ctx, target), found) {
                    (None, None) => {}
                    (Some(op), Some(paused)) => {
                        let value = serde_json::to_value(op).expect("op");
                        let action = if paused { "resume" } else { "pause" };
                        prop_assert_eq!(
                            &value["value"]["action"],
                            &json!(action)
                        );
                        prop_assert_eq!(&value["value"]["id"], &json!(&target));
                    }
                    (got, want) => prop_assert!(
                        false,
                        "toggle presence mismatch: got {} want {}",
                        got.is_some(),
                        want.is_some()
                    ),
                }
                Ok(())
            })
            .expect("toggle property");
    }
}
