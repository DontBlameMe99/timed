mod rows;

use std::sync::{LazyLock, Mutex};

use noctalia_rs::{Context, Op, Result};
use serde_json::{Value, json};

use crate::duration;
use crate::sync::lock;
use crate::timer;

use self::rows::{RowCache, rows, start_row_from};

/// The `/timer` provider's own state: its suppression flag, which drops the
/// redraw a command causes, and the rows the last query listed.
#[derive(Default)]
struct Launcher {
    suppressed: bool,
    cache: Option<RowCache>,
    start_cache: Option<(String, Vec<Value>)>,
}

impl Launcher {
    fn new() -> Self {
        Self::default()
    }
}

static LAUNCHER: LazyLock<Mutex<Launcher>> =
    LazyLock::new(|| Mutex::new(Launcher::new()));

static GLOBAL_SUPPRESSED: Mutex<bool> = Mutex::new(false);

fn launcher_results(text: String, rows: Vec<Value>) -> Vec<Op> {
    vec![Op::LauncherResults { text, rows }]
}

fn take_suppression(source: &str, suppressed: &mut bool) -> bool {
    // Only a state query consumes the flag. A typed query in between must
    // not clear it, or the stale redraw it was meant to drop shows anyway.
    let skip = source == "state" && *suppressed;
    if source == "state" {
        *suppressed = false;
    }
    skip
}

const fn set_suppression(suppressed: &mut bool, ops: &[Op]) {
    *suppressed = *suppressed || !ops.is_empty();
}

/// # Errors
/// The signature matches the entry contract. This handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "query" => {
            let text = ctx.payload_str("text").unwrap_or_default();
            let source = ctx.payload_str("source").unwrap_or_default();
            let mut launcher = lock(&LAUNCHER);
            if take_suppression(&source, &mut launcher.suppressed) {
                return Ok(Vec::new());
            }
            let rows = rows(ctx, &text, &mut launcher);
            Ok(launcher_results(text, rows))
        }
        "activate" => {
            let id = ctx.payload_str("id").unwrap_or_default();
            let ops = activate(ctx, &id);
            set_suppression(&mut lock(&LAUNCHER).suppressed, &ops);
            Ok(ops)
        }
        _ => Ok(Vec::new()),
    }
}
/// # Errors
/// The signature matches the entry contract. This handler does not fail.
pub fn global(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "query" => {
            let text = ctx.payload_str("text").unwrap_or_default();
            let source = ctx.payload_str("source").unwrap_or_default();
            let mut suppressed = lock(&GLOBAL_SUPPRESSED);
            let skip = take_suppression(&source, &mut suppressed);
            drop(suppressed);
            let query = text.trim_ascii();
            let parsed = ctx
                .config_bool("always_available", false)
                .then(|| duration::split(query))
                .flatten();
            let Some((seconds, message)) = parsed.filter(|_| !skip) else {
                return Ok(launcher_results(text, Vec::new()));
            };
            let row = start_row_from(ctx, seconds, message.as_deref());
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
            if !(1..=duration::MAX_SECONDS).contains(&seconds) {
                return Vec::new();
            }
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

    #[test]
    fn suppression_survives_a_typed_query_until_the_state_redraw() {
        let mut suppressed = true;
        assert!(!take_suppression("typed", &mut suppressed));
        assert!(suppressed);
        set_suppression(&mut suppressed, &[]);
        assert!(suppressed);
        assert!(take_suppression("state", &mut suppressed));
        assert!(!suppressed);
        assert!(!take_suppression("state", &mut suppressed));
    }

    #[test]
    fn activate_refuses_out_of_range_seconds() {
        let ctx = test_context::empty("activate");
        assert_eq!(activate(&ctx, "start:0:").len(), 0);
        assert_eq!(activate(&ctx, "start:-5:").len(), 0);
        let over = format!("start:{}:", duration::MAX_SECONDS + 1);
        assert_eq!(activate(&ctx, &over).len(), 0);
        assert_eq!(activate(&ctx, "start:60:").len(), 1);
    }
}
