//! One widget pass as the ops the host applies: the color subscription, the bar
//! visibility, the ring or its text fallback, the tooltip, and the interval.
//!
//! The order of these pushes is the order the bar repaints in, so a pass writes
//! them the way it always has: publish the colors, decide whether the bar is
//! there at all, draw the face, then say what the tooltip and the next wake-up
//! are.

use std::mem;

use noctalia_rs::{Context, Op, Props, ui};

use super::Widget;
use super::label::{
    Config, LabelSpec, Tooltip, badge_role, count_badge, label, set_label,
    tooltip,
};
use super::memo::memo_hit;
use super::ring::Ring;
use super::schedule::{
    HIDDEN_INTERVAL_MS, raw_delay_from_earliest, select_interval, set_interval,
};
use crate::duration;
use crate::timer::Timer;
use crate::urgency::{Colors, State};

/// Draws one pass, unless the cache says the bar already shows it.
pub(super) fn render(ctx: &Context, widget: &mut Widget) -> Vec<Op> {
    if memo_hit(ctx, widget) {
        return Vec::new();
    }
    let config = Config::read(ctx);
    let timers = mem::take(&mut widget.memo.timers);
    let ops = render_timers(ctx, widget, &timers, &config);
    widget.memo.timers = timers;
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
    let mut ops = Vec::new();

    push_subscription(widget, &config.colors, &mut ops);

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

    if let Some(op) = tooltip_op(ctx, widget, &Tooltip { timers, now }) {
        ops.push(op);
    }
    let raw = raw_delay_for(widget, timers, config, now);
    widget.memo.valid_until = raw.map(|delay| now.saturating_add(delay));
    set_interval(widget, select_interval(raw), &mut ops);
    ops
}

/// The raw delay until anything drawn can move, reusing the earliest flip
/// the memo pass recorded when the flips still line up with the timers.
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
    // The memo pass always aligns the flips with the timers before a miss
    // reaches this render, so the earliest flip is the loop result.
    let earliest = widget
        .memo
        .flips
        .iter()
        .map(|flip| flip.at)
        .min()
        .filter(|at| *at != i64::MAX);
    raw_delay_from_earliest(earliest, timers, config, now, widget.fallback)
}

/// Publishes the widget colors for the panel, once per change.
fn push_subscription(widget: &mut Widget, colors: &Colors, ops: &mut Vec<Op>) {
    if let Some(op) = widget.published.update(colors) {
        ops.push(op);
    }
}

/// Hides the bar when nothing runs and the settings ask for it, and parks the
/// widget until the timer list has had time to change. Says whether it took the
/// pass, which then has no face to draw.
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

/// Draws the ring, or the text tree that stands in for it.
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
    if widget.fallback {
        ops.extend(fallback_tree(fallback));
        return;
    }
    if !draw_ring(ctx, widget, fallback, ops) {
        ops.extend(fallback_tree(fallback));
    }
}

/// Writes the ring file and shows the image, or sets the fallback flag and says
/// so, which leaves this pass to the text tree.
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
        colors: &config.colors,
    };
    let ring_failed =
        config.show_progress && !widget.write_ring(ctx, &ring, ops);
    widget.fallback = ring_failed || !config.show_progress;
    if ring_failed {
        widget.memo.invalidate();
    }
    if widget.fallback {
        return false;
    }
    let spec = LabelSpec {
        nearest: fallback.nearest,
        vertical: fallback.vertical,
        now: fallback.now,
    };
    set_label(widget, label(config, &spec), ops);
    true
}

/// The tooltip op for this pass, when the tooltip text moved.
fn tooltip_op(
    ctx: &Context,
    widget: &mut Widget,
    source: &Tooltip<'_>,
) -> Option<Op> {
    tooltip(ctx, widget, source).map(|value| Op::BarTooltip { value })
}

/// The values the text tree draws, which the ring shares where it can.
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
