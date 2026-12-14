use std::mem;

use noctalia_rs::{Context, Op, Props, ui};

use super::Widget;
use super::label::{
    BarLabel, Config, Tooltip, badge_role, count_badge, label, set_label,
    tooltip,
};
use super::memo::memo_hit;
use super::ring::Ring;
use super::schedule::{
    HIDDEN_INTERVAL_MS, raw_delay_from_earliest, select_interval, set_interval,
};
use crate::duration;
use crate::timer::Timer;
use crate::urgency::State;

pub(super) fn render(ctx: &Context, widget: &mut Widget) -> Vec<Op> {
    if memo_hit(ctx, widget) {
        return Vec::new();
    }
    let config = widget.config.take().unwrap_or_else(|| Config::read(ctx));
    let timers = mem::take(&mut widget.memo.timers);
    let ops = render_timers(ctx, widget, &timers, &config);
    widget.memo.timers = timers;
    widget.config = Some(config);
    ops
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, render state, timers, and config"
)]
fn render_timers(
    ctx: &Context,
    widget: &mut Widget,
    timers: &[Timer],
    config: &Config,
) -> Vec<Op> {
    let mut ops = Vec::with_capacity(6);

    if let Some(op) = widget.published.update(&config.colors) {
        ops.push(op);
    }

    if hidden_idle(widget, timers, config, &mut ops) {
        return ops;
    }
    ops.push(Op::BarVisible { visible: true });

    let vertical = ctx.bar_vertical();
    let nearest = timers.first();
    let count = timers.len();
    let now = ctx.now_ms;
    let badge = badge_role(nearest, now, &config.colors);
    let fallback = Fallback {
        config,
        nearest,
        count,
        badge,
        vertical,
        now,
    };
    draw_face(ctx, widget, &fallback, &mut ops);

    if let Some(value) = tooltip(ctx, widget, &Tooltip { timers, now }) {
        ops.push(Op::BarTooltip { value });
    }
    let raw = raw_delay_for(widget, timers, config, now);
    widget.memo.valid_until = raw.map(|delay| now.saturating_add(delay));
    set_interval(widget, select_interval(raw), &mut ops);
    ops
}

#[expect(
    clippy::too_many_arguments,
    reason = "the widget, timer list, settings, and clock a delay reads"
)]
fn raw_delay_for(
    widget: &Widget,
    timers: &[Timer],
    config: &Config,
    now: i64,
) -> Option<i64> {
    let earliest = widget
        .memo
        .flips
        .iter()
        .map(|flip| flip.at)
        .min()
        .filter(|at| *at != i64::MAX);
    raw_delay_from_earliest(
        earliest,
        timers,
        config,
        now,
        widget.fallback && !widget.ring_failed,
    )
}
#[expect(
    clippy::too_many_arguments,
    reason = "the render state, the timer list, the settings, and the op sink"
)]
fn hidden_idle(
    widget: &mut Widget,
    timers: &[Timer],
    config: &Config,
    ops: &mut Vec<Op>,
) -> bool {
    if !config.hide_when_idle || !timers.is_empty() {
        return false;
    }
    ops.push(Op::BarVisible { visible: false });
    widget.memo.valid_until = None;
    set_interval(widget, HIDDEN_INTERVAL_MS, ops);
    true
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, render state, drawn values, and op sink"
)]
fn draw_face(
    ctx: &Context,
    widget: &mut Widget,
    fallback: &Fallback<'_>,
    ops: &mut Vec<Op>,
) {
    let drawn =
        fallback.config.show_progress && draw_ring(ctx, widget, fallback, ops);
    widget.fallback = !drawn;
    // A failed ring write keeps the ring step in the memo tokens, so the
    // next step retries the write instead of waiting for a text change.
    // Progress being off is not a failure and keeps no such token. While
    // the nearest timer is paused its step cannot move, so a failed write
    // then retries only on the next state or text change. The text tree
    // drawn meanwhile is the full widget face, so nothing shows wrong.
    widget.ring_failed = fallback.config.show_progress && !drawn;
    if !drawn {
        widget.image_set = false;
        widget.text = None;
        widget.color = None;
        ops.extend(fallback_tree(fallback));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, render state, drawn values, and op sink"
)]
fn draw_ring(
    ctx: &Context,
    widget: &mut Widget,
    fallback: &Fallback<'_>,
    ops: &mut Vec<Op>,
) -> bool {
    let config = fallback.config;
    let ring = Ring {
        timer: fallback.nearest,
        count: fallback.count,
        show_count: config.show_count,
        badge: fallback.badge,
    };
    if !widget.write_ring(ctx, &ring, ops) {
        if !widget.ring_failed {
            widget.memo.invalidate();
        }
        return false;
    }
    let bar_label = if fallback.vertical {
        BarLabel::plain()
    } else {
        label(config, fallback.nearest, fallback.now)
    };
    set_label(widget, bar_label, ops);
    true
}

struct Fallback<'a> {
    config: &'a Config,
    nearest: Option<&'a Timer>,
    count: usize,
    badge: &'a str,
    vertical: bool,
    now: i64,
}

fn fallback_tree(spec: &Fallback<'_>) -> Vec<Op> {
    let Fallback {
        config,
        nearest,
        count,
        badge,
        vertical,
        now,
    } = *spec;
    let mut children = Vec::new();

    if config.show_count {
        children.push(count_badge(count, badge));
    }
    if let Some(timer) = nearest
        && config.show_text
        && !vertical
    {
        let mut label = Props::new().text(
            "text",
            duration::approx_detailed(timer.remaining_seconds(now)),
        );
        if let Some(role) = State::of(timer, now).text_role(&config.colors) {
            label = label.text("color", role);
        }
        children.push(ui::label(label));
    }

    let props = Props::new()
        .int("gap", if vertical { 3 } else { 6 })
        .text("align", "center");
    let tree = if vertical {
        ui::column(props, children)
    } else {
        ui::row(props, children)
    };
    vec![Op::BarRender { tree }]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one render contract across the progress and text toggles"
    )]
    #[expect(
        clippy::excessive_nesting,
        reason = "the op lookup closure sits inside the three-pass scenario"
    )]
    fn ring_returns_when_progress_is_reenabled() {
        let now: i64 = 1_800_000_000_000;
        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 600,
            "label": "10m",
            "paused": false,
            "endsAt": now + 600_000
        }] });
        let host = json!({
            "now_ms": now,
            "bar": { "vertical": false, "output_name": "DP-1" },
            "colors": {},
            "setting": { "shell.font_family": "sans-serif" },
            "timed_state_version": 0,
        });
        let config = |show_progress: bool| {
            json!({
                "show_text": true,
                "show_count": true,
                "show_progress": show_progress,
                "hide_when_idle": false,
                "use_urgency_colors": true,
            })
        };
        let mut widget = Widget::default();

        let has_op = |ops: &[Op], name: &str| {
            ops.iter().any(|op| {
                serde_json::to_value(op).expect("op")["op"] == json!(name)
            })
        };

        let first = test_context::context(
            "render",
            config(true),
            state.clone(),
            host.clone(),
        );
        let first_ops = render(&first, &mut widget);
        assert!(
            has_op(&first_ops, "bar_image"),
            "progress on should draw the ring: {first_ops:?}"
        );
        assert!(
            first_ops.iter().any(|op| {
                let value = serde_json::to_value(op).expect("op");
                value["op"] == json!("bar_visible")
                    && value["visible"] == json!(true)
            }) && first_ops.iter().any(|op| {
                let value = serde_json::to_value(op).expect("op");
                value["op"] == json!("bar_text")
                    && value["text"] == json!("10m")
            }) && has_op(&first_ops, "bar_tooltip"),
            "a live timer should show the bar, its label, and its tooltip: {first_ops:?}"
        );
        assert!(
            widget.path.as_ref().is_some_and(|path| path.exists()),
            "the ring picture should be written to disk"
        );

        let paused = test_context::context(
            "render",
            config(true),
            json!({ "timers": [{
                "id": "one",
                "seconds": 600,
                "label": "10m",
                "paused": true,
                "remainingMs": 600_000,
            }] }),
            host.clone(),
        );
        let mut paused_widget = Widget::default();
        let paused_ops = render(&paused, &mut paused_widget);
        assert!(
            paused_ops.iter().any(|op| serde_json::to_value(op)
                .expect("op")
                .to_string()
                .contains("Paused - 10m")),
            "a paused timer should say so in the tooltip: {paused_ops:?}"
        );

        let off = test_context::context(
            "render",
            config(false),
            state.clone(),
            host.clone(),
        );
        let off_ops = render(&off, &mut widget);
        assert!(
            has_op(&off_ops, "bar_render"),
            "disabled progress should draw the text tree: {off_ops:?}"
        );

        let on = test_context::context(
            "render",
            config(true),
            state.clone(),
            host.clone(),
        );
        let on_ops = render(&on, &mut widget);
        assert!(
            has_op(&on_ops, "bar_image")
                && on_ops.iter().any(|op| {
                    let value = serde_json::to_value(op).expect("op");
                    value["op"] == json!("bar_text")
                        && value["text"] == json!("10m")
                }),
            "re-enabled progress should send the image and label again: {on_ops:?}"
        );

        let mut text_off = config(true);
        text_off["show_text"] = json!(false);
        let hidden = test_context::context("render", text_off, state, host);
        let hidden_ops = render(&hidden, &mut widget);
        assert!(
            hidden_ops.iter().any(|op| {
                let value = serde_json::to_value(op).expect("op");
                value["op"] == json!("bar_text") && value["text"] == json!("")
            }),
            "disabled text should send no label: {hidden_ops:?}"
        );
    }

    /// A ring file that cannot be written falls back to the text tree, and
    /// the retry is scheduled on the next ring step, not the next text
    /// change, so a healed directory recovers the ring within one step.
    #[cfg(unix)]
    #[test]
    fn ring_retries_on_the_next_step_after_a_failed_write() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let now: i64 = 1_800_000_000_000;
        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 600,
            "label": "10m",
            "paused": false,
            "endsAt": now + 600_000,
        }] });
        let host = json!({
            "now_ms": now,
            "bar": { "vertical": false, "output_name": "DP-1" },
            "colors": {},
            "setting": { "shell.font_family": "sans-serif" },
            "timed_state_version": 0,
        });
        let config = json!({
            "show_text": true,
            "show_count": true,
            "show_progress": true,
            "hide_when_idle": false,
            "use_urgency_colors": true,
        });
        let mut ctx = test_context::context("render", config, state, host);
        let mut widget = Widget::default();
        let read_only = fs::Permissions::from_mode(0o555);
        let writable = fs::Permissions::from_mode(0o755);
        fs::set_permissions(&ctx.data_dir, read_only)
            .expect("read-only data dir");

        let failed = render(&ctx, &mut widget);
        assert!(
            failed.iter().any(|op| {
                serde_json::to_value(op).expect("op")["op"]
                    == json!("bar_render")
            }),
            "a failed write should draw the text tree: {failed:?}"
        );
        // A second failing pass must not lose the ring-step cadence.
        let _ = render(&ctx, &mut widget);
        fs::set_permissions(&ctx.data_dir, writable)
            .expect("writable data dir");
        assert_eq!(widget.interval, Some(1501));

        ctx.now_ms = now + 1501;
        let recovered = render(&ctx, &mut widget);
        assert!(
            recovered.iter().any(|op| {
                serde_json::to_value(op).expect("op")["op"]
                    == json!("bar_image")
            }),
            "the ring should return on the next step: {recovered:?}"
        );
    }
}
