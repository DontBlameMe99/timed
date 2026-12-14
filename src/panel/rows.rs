use std::sync::Arc;

use noctalia_rs::{Context, Props, ui};

use super::PANEL_STEPS;
use crate::duration;
use crate::i18n::tr;
use crate::timer::{Clock, Timer, message_or_label};
use crate::urgency::{Colors, State};

pub(super) struct View<'a> {
    pub(super) colors: &'a Arc<Colors>,
    pub(super) clock: &'a Clock<'a>,
}

pub(super) struct Row<'a> {
    timer: &'a Timer,
    state: State,
    step: u16,
    time: String,
    role: String,
    title: String,
    subtitle: String,
}

#[derive(Default)]
pub(super) struct RowTexts {
    entries: Vec<RowText>,
}

#[derive(Default)]
struct RowText {
    title_key: Option<TitleKey>,
    title: String,
    subtitle_key: Option<SubtitleKey>,
    subtitle: String,
    time_token: Option<u64>,
    time: String,
}

#[derive(PartialEq)]
struct TitleKey {
    message: Option<String>,
    label: String,
}

#[derive(PartialEq)]
struct SubtitleKey {
    paused: bool,
    ends_at: Option<i64>,
    format: String,
}

impl RowTexts {
    pub(super) const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn align(&mut self, len: usize) {
        self.entries.resize_with(len, RowText::default);
        self.entries.truncate(len);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, timers, view, and text cache a render already holds"
)]
pub(super) fn collect_rows<'a>(
    ctx: &Context,
    timers: &'a [Timer],
    view: &View<'_>,
    texts: &mut RowTexts,
) -> Vec<Row<'a>> {
    let now = view.clock.now;
    texts.align(timers.len());
    timers
        .iter()
        .zip(&mut texts.entries)
        .map(|(timer, entry)| {
            let remaining = timer.remaining_ms(now);
            let state = State::of_remaining(timer, remaining);
            let step = timer.fraction_step_ms(remaining, PANEL_STEPS);
            let time = entry.time_text(remaining, timer.remaining_seconds(now));
            let title = entry.title_text(ctx, timer);
            let subtitle = entry.subtitle_text(ctx, timer, view);
            Row {
                timer,
                state,
                step,
                time,
                role: state.role(view.colors),
                title,
                subtitle,
            }
        })
        .collect()
}

impl RowText {
    fn time_text(&mut self, remaining: i64, seconds: i64) -> String {
        let token = duration::approx_detailed_token_ms(remaining);
        if self.time_token == Some(token) {
            return self.time.clone();
        }
        let text = duration::approx_detailed(seconds);
        self.time_token = Some(token);
        self.time.clone_from(&text);
        text
    }

    fn title_text(&mut self, ctx: &Context, timer: &Timer) -> String {
        let hit = self.title_key.as_ref().is_some_and(|key| {
            key.message == timer.message && key.label == timer.label
        });
        if hit {
            return self.title.clone();
        }
        let text = message_or_label(ctx, timer, "panel.timer");
        self.title_key = Some(TitleKey {
            message: timer.message.clone(),
            label: timer.label.clone(),
        });
        self.title.clone_from(&text);
        text
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the context, timer, and view a subtitle reads"
    )]
    fn subtitle_text(
        &mut self,
        ctx: &Context,
        timer: &Timer,
        view: &View<'_>,
    ) -> String {
        let clock = view.clock;
        let hit = self
            .subtitle_key
            .as_ref()
            .is_some_and(|key| subtitle_hit(key, timer, clock));
        if hit {
            return self.subtitle.clone();
        }
        let key = subtitle_key(timer, clock);
        let text = if timer.paused {
            tr(ctx, "panel.paused_left", &[])
        } else {
            let time = timer.ends_at_text(ctx, clock);
            tr(ctx, "panel.ends_at", &[("time", &time)])
        };
        self.subtitle_key = Some(key);
        self.subtitle.clone_from(&text);
        text
    }
}

fn subtitle_hit(key: &SubtitleKey, timer: &Timer, clock: &Clock) -> bool {
    if key.paused != timer.paused {
        return false;
    }
    timer.paused
        || (key.ends_at == timer.ends_at
            && key.format == end_format(timer, clock))
}

fn subtitle_key(timer: &Timer, clock: &Clock) -> SubtitleKey {
    if timer.paused {
        SubtitleKey {
            paused: true,
            ends_at: None,
            format: String::new(),
        }
    } else {
        SubtitleKey {
            paused: false,
            ends_at: timer.ends_at,
            format: end_format(timer, clock).to_owned(),
        }
    }
}
/// The shell format an end time reads in: a date once the timer runs past
/// a day, a clock time before that.
fn end_format<'c>(timer: &Timer, clock: &'c Clock<'_>) -> &'c str {
    if timer.remaining_seconds(clock.now) >= duration::DAY {
        &clock.date
    } else {
        &clock.time
    }
}

pub(super) fn header(ctx: &Context, count: usize) -> ui::UiNode {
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
    ui::row(
        Props::new()
            .text("align", "center")
            .text("justify", "space_between")
            .int("gap", 8),
        children,
    )
}

pub(super) fn body(
    ctx: &Context,
    rows: Vec<Row<'_>>,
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

    let tips = Tips {
        pause: tr(ctx, "panel.pause", &[]),
        resume: tr(ctx, "panel.resume", &[]),
        stop: tr(ctx, "panel.stop", &[]),
    };
    let children = rows
        .into_iter()
        .map(|row| timer_row(row, view, &tips))
        .collect();
    ui::scroll(Props::new().int("flexGrow", 1).int("gap", 8), children)
}

struct Tips {
    pause: String,
    resume: String,
    stop: String,
}

fn timer_row(row: Row<'_>, view: &View<'_>, tips: &Tips) -> ui::UiNode {
    let timer = row.timer;
    let time_color = row.state.text_role(view.colors);
    let mut time = Props::new()
        .text("text", row.time)
        .int("fontSize", 18)
        .text("fontWeight", "bold");
    if let Some(color) = time_color {
        time = time.text("color", color);
    }

    let mut children =
        vec![title_column(row.title, row.subtitle), ui::label(time)];
    children.extend(timer_buttons(timer, tips));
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
                    .text("fill", row.role)
                    .text("track", "outline_variant"),
            ),
        ],
    )
}

fn title_column(title: String, subtitle: String) -> ui::UiNode {
    ui::column(
        Props::new().int("gap", 2).int("flexGrow", 1),
        vec![
            ui::label(
                Props::new()
                    .text("text", title)
                    .text("fontWeight", "semibold")
                    .int("maxLines", 1),
            ),
            ui::label(
                Props::new()
                    .text("text", subtitle)
                    .int("fontSize", 12)
                    .text("color", "on_surface_variant")
                    .int("maxLines", 1),
            ),
        ],
    )
}

fn timer_buttons(timer: &Timer, tips: &Tips) -> Vec<ui::UiNode> {
    let (glyph, tip, verb) = if timer.paused {
        ("player-play", &tips.resume, "resume")
    } else {
        ("player-pause", &tips.pause, "pause")
    };
    vec![
        action_button(glyph, tip.clone(), &format!("{verb}:{}", timer.id)),
        action_button(
            "player-stop",
            tips.stop.clone(),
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

#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::slice;
    use std::sync::Arc;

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
            paused_ms: None,
        };
        let clock = Clock {
            now: 1_699_910_000_000,
            time: "%H:%M".into(),
            date: "%Y-%m-%d".into(),
        };
        let colors = Arc::new(Colors::defaults());
        let view = View {
            colors: &colors,
            clock: &clock,
        };
        let mut texts = RowTexts::new();
        let rows =
            collect_rows(&ctx, slice::from_ref(&timer), &view, &mut texts);
        let subtitle = &rows[0].subtitle;
        assert!(subtitle.contains("Ends at"), "{subtitle}");
        assert!(subtitle.contains("2023"), "{subtitle}");
    }
}
