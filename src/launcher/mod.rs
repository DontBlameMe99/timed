//! Timed launcher provider.
//!
//!   /timer 1h5      start a 1 hour 5 minute timer
//!   /timer 1s4h     units may appear in any order
//!   /timer 3h2s message   use the message in the notification
//!   /timer          show how to start a new timer
//!   /timer pause    list running timers to pause
//!   /timer resume   list paused timers to resume
//!   /timer stop     list timers to stop
//!   /timer stop all stop every timer

mod rows;

use std::sync::Mutex;

use noctalia_rs::{Context, Op, Result};
use serde_json::{Value, json};

use crate::duration;
use crate::sync::lock;
use crate::timer;

use self::rows::{RowCache, rows, start_row};

/// The `/timer` provider's own state: its suppression flag, which drops the
/// redraw a command causes, and the rows the last query listed.
struct Launcher {
    suppressed: bool,
    cache: Option<RowCache>,
}

impl Launcher {
    const fn new() -> Self {
        Self {
            suppressed: false,
            cache: None,
        }
    }
}

static LAUNCHER: Mutex<Launcher> = Mutex::new(Launcher::new());

/// The suppression flag of the other provider. The unprefixed handler answers
/// different queries, so it keeps its own copy rather than sharing
/// [`Launcher::suppressed`].
static GLOBAL_SUPPRESSED: Mutex<bool> = Mutex::new(false);

/// Echoes the query back with the rows it produced, which is the only
/// launcher op a query sends.
fn launcher_results(text: String, rows: Vec<Value>) -> Vec<Op> {
    vec![Op::LauncherResults { text, rows }]
}

/// Clears the suppression flag and reports whether this event is the redraw to
/// drop.
///
/// Only the state events follow a command; a query arrives because the user
/// typed, and always has to be answered.
fn take_suppression(source: &str, suppressed: &mut bool) -> bool {
    let skip = source == "state" && *suppressed;
    *suppressed = false;
    skip
}

/// A command changes the state, so the event that follows is the stale redraw.
const fn set_suppression(suppressed: &mut bool, ops: &[Op]) {
    *suppressed = !ops.is_empty();
}

/// Handles one launcher event.
///
/// # Errors
/// The signature matches the entry contract; this handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "query" => {
            let text = ctx.payload_str("text").unwrap_or_default();
            let source = ctx.payload_str("source").unwrap_or_default();
            let mut launcher = lock(&LAUNCHER);
            if take_suppression(&source, &mut launcher.suppressed) {
                return Ok(Vec::new());
            }
            let rows = rows(ctx, &text, &mut launcher.cache);
            Ok(launcher_results(text, rows))
        }
        "activate" => {
            let id = ctx.payload_str("id").unwrap_or_default();
            let ops = activate(ctx, &id);
            // The original clears its query after sending a command so the
            // following state change does not redraw stale rows.
            set_suppression(&mut lock(&LAUNCHER).suppressed, &ops);
            Ok(ops)
        }
        _ => Ok(Vec::new()),
    }
}
/// Handles one unprefixed launcher query when Timed is set to be always
/// available.
///
/// # Errors
/// The signature matches the entry contract; this handler does not fail.
pub fn global(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "query" => {
            let text = ctx.payload_str("text").unwrap_or_default();
            let source = ctx.payload_str("source").unwrap_or_default();
            let mut suppressed = lock(&GLOBAL_SUPPRESSED);
            let skip = take_suppression(&source, &mut suppressed);
            drop(suppressed);
            let query = text.trim_ascii();
            let available = ctx.config_bool("always_available", false)
                && duration::split(query).is_some();
            if skip || !available {
                return Ok(launcher_results(text, Vec::new()));
            }
            let row = start_row(ctx, query);
            Ok(launcher_results(text, vec![row]))
        }
        "activate" => {
            let id = ctx.payload_str("id").unwrap_or_default();
            let ops = activate(ctx, &id);
            let mut suppressed = lock(&GLOBAL_SUPPRESSED);
            set_suppression(&mut suppressed, &ops);
            Ok(ops)
        }
        _ => Ok(Vec::new()),
    }
}

/// Turns one activated row back into the command that row stands for.
///
/// A row id is the verb and the timer it applies to, or `start:seconds:message`
/// for the start row; the hint rows activate nothing.
fn activate(ctx: &Context, id: &str) -> Vec<Op> {
    if id == "new" || id == "empty" {
        return Vec::new();
    }
    if id == "stop-all" {
        return vec![timer::stop_all_command(ctx)];
    }

    let Some((action, rest)) = id.split_once(':') else {
        return Vec::new();
    };
    match action {
        "pause" | "resume" | "stop" => {
            vec![timer::send(ctx, json!({ "action": action, "id": rest }))]
        }
        "start" => {
            let Some((raw_seconds, message)) = rest.split_once(':') else {
                return Vec::new();
            };
            let Ok(seconds) = raw_seconds.parse::<i64>() else {
                return Vec::new();
            };
            let body = (!message.is_empty()).then_some(message);
            vec![timer::start_command(ctx, seconds, body)]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_context;

    fn rows_of(ops: &[Op]) -> &[Value] {
        let Op::LauncherResults { rows, .. } = &ops[0] else {
            panic!("expected launcher results");
        };
        rows
    }

    #[test]
    fn global_handler_only_answers_when_available() {
        let mut ctx = test_context::context(
            "query",
            json!({ "always_available": true }),
            json!({}),
            json!({}),
        );
        ctx.payload = json!({ "text": "2h5m test" });
        let ops = global(&ctx).expect("ops");
        assert_eq!(rows_of(&ops)[0]["id"], json!("start:7500:test"));

        ctx.config = json!({ "always_available": false });
        let ops = global(&ctx).expect("ops");
        assert_eq!(rows_of(&ops), &[] as &[Value]);

        ctx.config = json!({ "always_available": true });
        ctx.payload = json!({ "text": "test" });
        let ops = global(&ctx).expect("ops");
        assert_eq!(rows_of(&ops), &[] as &[Value]);
    }

    /// A row id carries its verb and target through any text the user typed
    /// (#17, #25): activating it rebuilds the same command, colons included.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn activate_preserves_verbs_targets_and_messages() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let text = collection::vec(any::<char>(), 0..16)
            .prop_map(|chars| chars.into_iter().collect::<String>());
        let strategy = (
            prop::sample::select(vec!["pause", "resume", "stop"]),
            text.clone(),
            any::<i64>(),
            text,
        );
        let ctx =
            test_context::context("activate", json!({}), json!({}), json!({}));
        TestRunner::default()
            .run(&strategy, |(verb, rest, seconds, message)| {
                let ops = activate(&ctx, &format!("{verb}:{rest}"));
                prop_assert_eq!(ops.len(), 1);
                let value = serde_json::to_value(&ops[0]).expect("op");
                prop_assert_eq!(&value["value"]["action"], &json!(verb));
                prop_assert_eq!(&value["value"]["id"], &json!(&rest));

                let ops = activate(&ctx, &format!("start:{seconds}:{message}"));
                prop_assert_eq!(ops.len(), 1);
                let value = serde_json::to_value(&ops[0]).expect("op");
                prop_assert_eq!(&value["value"]["action"], &json!("start"));
                prop_assert_eq!(&value["value"]["seconds"], &json!(seconds));
                if message.is_empty() {
                    prop_assert!(value["value"].get("message").is_none());
                } else {
                    prop_assert_eq!(
                        &value["value"]["message"],
                        &json!(&message)
                    );
                }
                Ok(())
            })
            .expect("activate property");
    }
}
