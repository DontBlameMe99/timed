//! The panel's own controls: the new-timer input, the error line under it, and
//! the button presses the panel tree sends.

use noctalia_rs::{Context, Op, Props, ui};
use serde_json::{Value, json};

use super::{Panel, render};
use crate::duration;
use crate::i18n::tr;
use crate::timer;

/// The input row and, under it, the message for a duration the panel could not
/// read.
pub(super) fn footer(ctx: &Context, panel: &Panel) -> ui::UiNode {
    let mut children = vec![input_row(ctx, panel)];
    if let Some(error) = &panel.error {
        children.push(ui::label(
            Props::new()
                .text("text", error.clone())
                .text("color", "error")
                .int("fontSize", 12),
        ));
    }
    ui::column(Props::new().int("gap", 6), children)
}

fn input_row(ctx: &Context, panel: &Panel) -> ui::UiNode {
    ui::row(
        Props::new().int("gap", 8).text("align", "center"),
        vec![
            ui::input(
                Props::new()
                    .text("key", format!("new-{}", panel.input_key))
                    .text("value", panel.new_text.clone())
                    .text("placeholder", tr(ctx, "panel.placeholder", &[]))
                    .int("flexGrow", 1)
                    .bool("focus", true)
                    .call("onChange", "draft")
                    .call("onSubmit", "submit"),
            ),
            ui::button(
                Props::new()
                    .text("text", tr(ctx, "panel.start", &[]))
                    .text("variant", "primary")
                    .call("onClick", "start"),
            ),
        ],
    )
}

/// Runs one button press. Row buttons become timer commands, so only the
/// input box and the start button are answered here.
pub(super) fn action(ctx: &Context, panel: &mut Panel) -> Vec<Op> {
    let name = ctx.payload_str("name").unwrap_or_default();

    if let Some(id) = name.strip_prefix("toggle:") {
        return timer::toggle_id(ctx, id).into_iter().collect();
    }
    if let Some(id) = name.strip_prefix("stop:") {
        return vec![timer::send(ctx, json!({ "action": "stop", "id": id }))];
    }

    match name.as_str() {
        "stop_all" => vec![timer::send(ctx, json!({ "action": "stop-all" }))],
        "draft" => {
            panel.new_text = argument(ctx, 0);
            if panel.error.take().is_some() {
                render(ctx, panel)
            } else {
                Vec::new()
            }
        }
        "start" => {
            let text = panel.new_text.clone();
            start(ctx, panel, &text)
        }
        "submit" => {
            let text = argument(ctx, 0);
            start(ctx, panel, &text)
        }
        _ => Vec::new(),
    }
}

/// Reads one payload argument as text. Numbers keep their own spelling and
/// every other shape counts as an empty box.
fn argument(ctx: &Context, index: usize) -> String {
    match ctx.payload_arg(index) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        Some(
            Value::Bool(_) | Value::Array(_) | Value::Object(_) | Value::Null,
        )
        | None => String::new(),
    }
}

/// Starts the timer the input box describes, or shows why the text is not a
/// duration.
fn start(ctx: &Context, panel: &mut Panel, text: &str) -> Vec<Op> {
    let Some((seconds, message)) = duration::split(text) else {
        panel.error = Some(tr(ctx, "panel.invalid", &[]));
        return render(ctx, panel);
    };
    if timer::list(ctx).len() >= timer::MAX_TIMERS {
        panel.error = Some(tr(ctx, "panel.full", &[]));
        return render(ctx, panel);
    }

    let mut ops = vec![timer::start_command(ctx, seconds, message.as_deref())];
    panel.new_text.clear();
    panel.error = None;
    panel.input_key = panel.input_key.saturating_add(1);
    ops.extend(render(ctx, panel));
    ops
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    #[test]
    fn start_refuses_past_the_timer_limit() {
        let timers: Vec<Value> = (0..timer::MAX_TIMERS)
            .map(|index| {
                json!({
                    "id": index.to_string(),
                    "seconds": 60,
                    "label": "1m",
                    "paused": false,
                    "endsAt": 60_000,
                })
            })
            .collect();
        let ctx = test_context::context(
            "action",
            json!({}),
            json!({ "timers": timers }),
            json!({}),
        );
        let mut panel = Panel::new();
        panel.open = true;
        panel.new_text = "5m".to_owned();

        let ops = start(&ctx, &mut panel, "5m");
        assert_eq!(panel.new_text, "5m");
        assert!(panel.error.is_some());
        assert!(
            ops.iter()
                .any(|op| serde_json::to_value(op).expect("op")["op"]
                    == json!("panel_render"))
        );
        assert!(!ops.iter().any(|op| {
            serde_json::to_string(op)
                .expect("op")
                .contains("timed.command")
        }));
    }
}
