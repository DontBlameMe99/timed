//! The timer command channel: entries publish a command and the service
//! applies it.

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

/// The last command sequence the host saved, or 0 when there is none.
pub fn saved_last_command(ctx: &Context) -> i64 {
    ctx.host
        .get("timed_last_command")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

fn next_sequence(ctx: &Context) -> i64 {
    let mut sequence = lock(&SEQUENCE);
    let current = sequence.unwrap_or_else(|| saved_last_command(ctx));
    let next = ctx.now_ms.max(current.saturating_add(1));
    *sequence = Some(next);
    next
}

/// Publishes a command for the service. Every command carries a sequence
/// number so a stale write is ignored.
#[must_use]
pub fn send(ctx: &Context, mut command: Value) -> Op {
    if let Some(object) = command.as_object_mut() {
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
    fn toggle_id_defaults_a_missing_paused_flag_to_running() {
        let ctx = test_context::context(
            "action",
            json!({}),
            json!({ "timers": [{
                "id": "one",
                "seconds": 60,
                "label": "1m"
            }] }),
            json!({}),
        );
        let op = toggle_id(&ctx, "one").expect("command");
        let value = serde_json::to_value(op).expect("op");
        assert_eq!(value["value"]["action"], json!("pause"));
        assert_eq!(value["value"]["id"], json!("one"));
    }
}
