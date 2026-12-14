use noctalia_rs::{Context, Op, Props, ui};
use serde_json::{Value, json};

use super::{Panel, render};
use crate::duration;
use crate::i18n::tr;
use crate::timer;

/// The input row and, under it, the message for a duration the panel could not
/// read.
pub(super) fn footer(ctx: &Context, panel: &mut Panel) -> ui::UiNode {
    if let Some((input_key, text, error, node)) = &panel.footer_cache
        && *input_key == panel.input_key
        && text == &panel.new_text
        && error == &panel.error
    {
        return node.clone();
    }
    let node = footer_node(ctx, panel);
    panel.footer_cache = Some((
        panel.input_key,
        panel.new_text.clone(),
        panel.error.clone(),
        node.clone(),
    ));
    node
}

fn footer_node(ctx: &Context, panel: &Panel) -> ui::UiNode {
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

pub(super) fn action(ctx: &Context, panel: &mut Panel) -> Vec<Op> {
    let name = ctx.payload_str("name").unwrap_or_default();

    // The button encodes pause or resume, not a toggle: the glyph promised
    // that verb at render time, and the service ignores a verb whose
    // required state no longer holds. A toggle would re-read the state at
    // click time and could send the opposite verb.
    if let Some(id) = name.strip_prefix("pause:") {
        return vec![timer::send(ctx, json!({ "action": "pause", "id": id }))];
    }
    if let Some(id) = name.strip_prefix("resume:") {
        return vec![timer::send(ctx, json!({ "action": "resume", "id": id }))];
    }
    if let Some(id) = name.strip_prefix("stop:") {
        return vec![timer::send(ctx, json!({ "action": "stop", "id": id }))];
    }

    match name.as_str() {
        "stop_all" => vec![timer::stop_all_command(ctx)],
        "draft" => {
            panel.new_text = payload_text(ctx);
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
            let text = payload_text(ctx);
            start(ctx, panel, &text)
        }
        _ => Vec::new(),
    }
}

fn payload_text(ctx: &Context) -> String {
    match ctx.payload_arg(0) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    }
}

fn start(ctx: &Context, panel: &mut Panel, text: &str) -> Vec<Op> {
    let Some((seconds, message)) = duration::split(text) else {
        panel.error = Some(tr(ctx, "panel.invalid", &[]));
        return render(ctx, panel);
    };
    if timer::list(ctx).len() >= timer::MAX_TIMERS {
        panel.error = Some(tr(ctx, "timer.full", &[]));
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
        let mut panel = Panel {
            open: true,
            new_text: "5m".to_owned(),
            ..Default::default()
        };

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

    /// The row button encodes the verb its glyph promised. A timer paused
    /// by another entry after render must not turn a pause click into a
    /// resume when the click lands.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test loops over both row verbs"
    )]
    fn row_buttons_send_the_encoded_verb() {
        for (name, paused) in [("pause:one", true), ("resume:one", false)] {
            let timer = if paused {
                json!({ "id": "one", "seconds": 60, "label": "1m",
                    "paused": true, "remainingMs": 30_000 })
            } else {
                json!({ "id": "one", "seconds": 60, "label": "1m",
                    "paused": false, "endsAt": 60_000 })
            };
            let mut ctx = test_context::context(
                "action",
                json!({}),
                json!({ "timers": [timer] }),
                json!({}),
            );
            ctx.payload = json!({ "name": name });
            let mut panel = Panel {
                open: true,
                ..Default::default()
            };
            let ops = action(&ctx, &mut panel);
            assert_eq!(ops.len(), 1, "{name}");
            let value = serde_json::to_value(&ops[0]).expect("op");
            let verb = name.split(':').next().expect("verb");
            assert_eq!(value["value"]["action"], json!(verb), "{name}");
            assert_eq!(value["value"]["id"], json!("one"), "{name}");
        }
    }
}
