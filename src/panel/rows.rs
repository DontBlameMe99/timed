//! The panel's drawn rows: the header, the empty state, and one row per
//! timer.

use std::sync::Arc;

use noctalia_rs::{Context, Props, ui};

use super::PANEL_STEPS;
use crate::duration;
use crate::i18n::tr;
use crate::timer::{Clock, Timer, message_or_label};
use crate::urgency::{Colors, State};

/// The parts of the render that come from the clock and the theme rather than
/// from the timer list.
pub(super) struct View<'a> {
    pub(super) colors: &'a Arc<Colors>,
    pub(super) clock: &'a Clock,
}

/// One row's drawn values, built only by a pass that is already drawing.
///
/// The change check in `mod.rs` runs first and compares the same state, step,
/// and remaining time as bare numbers, because a skipped pass must not format
/// text. The row only turns those numbers into the strings the tree needs, so
/// it is built after the check, never for it.
pub(super) struct Row<'a> {
    timer: &'a Timer,
    state: State,
    step: u16,
    time: String,
    role: String,
}

pub(super) fn collect_rows<'a>(
    timers: &'a [Timer],
    view: &View<'_>,
) -> Vec<Row<'a>> {
    let now = view.clock.now;
    timers
        .iter()
        .map(|timer| {
            let remaining = timer.remaining_ms(now);
            let state = State::of_remaining(timer, remaining);
            Row {
                timer,
                state,
                step: timer.fraction_step_ms(remaining, PANEL_STEPS),
                time: duration::approx_detailed(timer.remaining_seconds(now)),
                role: state.role(view.colors),
            }
        })
        .collect()
}

/// The header row: the title, and the button that stops every timer.
///
/// The stop-all button is the only control up here and it appears only when
/// there is more than one timer to stop, because stopping a single timer is the
/// row's own stop button. This is the only place that rule lives.
pub(super) fn header_children(ctx: &Context, count: usize) -> Vec<ui::UiNode> {
    let mut children = vec![ui::row(
        Props::new().int("gap", 8).text("align", "center"),
        vec![ui::label(
            Props::new()
                .text("text", tr(ctx, "panel.title", &[]))
                .int("fontSize", 18)
                .text("fontWeight", "bold"),
        )],
    )];
    if count > 1 {
        children.push(ui::button(
            Props::new()
                .text("text", tr(ctx, "panel.stop_all", &[]))
                .text("variant", "ghost")
                .text("controlSize", "sm")
                .call("onClick", "stop_all"),
        ));
    }
    children
}

pub(super) fn body(
    ctx: &Context,
    rows: &[Row<'_>],
    view: &View<'_>,
) -> ui::UiNode {
    if rows.is_empty() {
        return ui::column(
            Props::new()
                .int("flexGrow", 1)
                .text("justify", "center")
                .text("align", "center")
                .int("gap", 6),
            vec![ui::label(
                Props::new()
                    .text("text", tr(ctx, "panel.empty", &[]))
                    .text("color", "on_surface_variant"),
            )],
        );
    }

    let children = rows.iter().map(|row| timer_row(ctx, row, view)).collect();
    ui::scroll(Props::new().int("flexGrow", 1).int("gap", 8), children)
}

fn timer_row(ctx: &Context, row: &Row<'_>, view: &View<'_>) -> ui::UiNode {
    let timer = row.timer;
    let time_color = row.state.text_role(view.colors);
    let mut time = Props::new()
        .text("text", row.time.clone())
        .int("fontSize", 18)
        .text("fontWeight", "bold");
    if let Some(color) = time_color {
        time = time.text("color", color);
    }

    let mut children =
        vec![title_column(ctx, timer, view.clock), ui::label(time)];
    children.extend(timer_buttons(ctx, timer));
    ui::column(
        Props::new()
            .text("key", timer.id.clone())
            .int("gap", 8)
            .int("padding", 10)
            .text("fill", "surface_container/0.35")
            .int("radius", 10),
        vec![
            ui::row(
                Props::new().int("gap", 10).text("align", "center"),
                children,
            ),
            ui::progress(
                Props::new()
                    .int("height", 3)
                    .int("radius", 2)
                    .num(
                        "progress",
                        f64::from(row.step) / f64::from(PANEL_STEPS),
                    )
                    .text("fill", row.role.clone())
                    .text("track", "outline_variant"),
            ),
        ],
    )
}

fn title_column(ctx: &Context, timer: &Timer, clock: &Clock) -> ui::UiNode {
    ui::column(
        Props::new().int("gap", 2).int("flexGrow", 1),
        vec![
            ui::label(
                Props::new()
                    .text("text", title(ctx, timer))
                    .text("fontWeight", "semibold")
                    .int("maxLines", 1),
            ),
            ui::label(
                Props::new()
                    .text("text", subtitle(ctx, timer, clock))
                    .int("fontSize", 12)
                    .text("color", "on_surface_variant")
                    .int("maxLines", 1),
            ),
        ],
    )
}

fn timer_buttons(ctx: &Context, timer: &Timer) -> Vec<ui::UiNode> {
    let (glyph, tip) = if timer.paused {
        ("player-play", tr(ctx, "panel.resume", &[]))
    } else {
        ("player-pause", tr(ctx, "panel.pause", &[]))
    };
    vec![
        action_button(glyph, tip, &format!("toggle:{}", timer.id)),
        action_button(
            "player-stop",
            tr(ctx, "panel.stop", &[]),
            &format!("stop:{}", timer.id),
        ),
    ]
}

fn action_button(
    glyph: &'static str,
    tooltip: String,
    action: &str,
) -> ui::UiNode {
    ui::button(
        Props::new()
            .text("glyph", glyph)
            .text("variant", "ghost")
            .text("controlSize", "sm")
            .text("tooltip", tooltip)
            .json("onClick", ui::call(action)),
    )
}

fn title(ctx: &Context, timer: &Timer) -> String {
    message_or_label(ctx, timer, "panel.timer")
}

fn subtitle(ctx: &Context, timer: &Timer, clock: &Clock) -> String {
    if timer.paused {
        return tr(ctx, "panel.paused_left", &[]);
    }
    tr(
        ctx,
        "panel.ends_at",
        &[("time", timer.ends_at_text(ctx, clock))],
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    #[test]
    fn subtitle_uses_date_format_for_long_timers() {
        let ctx = test_context::context(
            "render",
            json!({}),
            json!({ "timers": [] }),
            json!({}),
        );
        let timer = Timer {
            id: "one".to_owned(),
            seconds: 90_000,
            label: "1d 1h".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(1_700_000_000_000),
            remaining_ms: None,
        };
        let clock = Clock {
            now: 1_699_910_000_000,
            time: "%H:%M".to_owned(),
            date: "%Y-%m-%d".to_owned(),
        };
        let subtitle = subtitle(&ctx, &timer, &clock);
        assert!(subtitle.contains("Ends at"));
        assert!(subtitle.contains("2023"), "{subtitle}");
    }
}
