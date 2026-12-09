//! What the widget says: the configuration it reads, the bar label, the count
//! badge, and the tooltip, plus the theme color helper they share.

use std::fmt::Write;

use noctalia_rs::{Context, Op, Props, ui};
use serde_json::{Value, json};

use super::Widget;
use crate::duration;
use crate::i18n::tr;
use crate::timer::Timer;
use crate::urgency::{Colors, State};

#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per widget setting, mirroring the manifest"
)]
pub(super) struct Config {
    pub(super) show_text: bool,
    pub(super) show_count: bool,
    pub(super) show_progress: bool,
    pub(super) hide_when_idle: bool,
    pub(super) colors: Colors,
}

impl Config {
    pub(super) fn read(ctx: &Context) -> Self {
        Self {
            show_text: ctx.config_bool("show_text", true),
            show_count: ctx.config_bool("show_count", true),
            show_progress: ctx.config_bool("show_progress", true),
            hide_when_idle: ctx.config_bool("hide_when_idle", false),
            colors: Colors::widget(ctx),
        }
    }
}

/// The badge and the ring share the timer's color, with one of its own while
/// no timer is running.
pub(super) fn badge_role<'a>(
    nearest: Option<&Timer>,
    now: i64,
    colors: &'a Colors,
) -> &'a str {
    nearest.map_or_else(
        || colors.idle.as_str(),
        |timer| State::of(timer, now).role_ref(colors),
    )
}

/// What the bar label needs: the nearest timer, whether the bar is vertical,
/// and the clock it counts down from.
pub(super) struct LabelSpec<'a> {
    pub(super) nearest: Option<&'a Timer>,
    pub(super) vertical: bool,
    pub(super) now: i64,
}

/// The bar text and the color role it takes.
pub(super) struct BarLabel {
    text: Option<String>,
    color: String,
}

impl BarLabel {
    /// No text, in the default text color.
    fn plain() -> Self {
        Self {
            text: None,
            color: "on_surface".to_owned(),
        }
    }
}

pub(super) fn label(config: &Config, spec: &LabelSpec<'_>) -> BarLabel {
    let Some(timer) =
        spec.nearest.filter(|_| config.show_text && !spec.vertical)
    else {
        return BarLabel::plain();
    };
    let text = duration::approx_detailed(timer.remaining_seconds(spec.now));
    let color = State::of(timer, spec.now)
        .text_role(&config.colors)
        .unwrap_or_else(|| "on_surface".to_owned());
    BarLabel {
        text: Some(text),
        color,
    }
}

pub(super) fn set_label(
    widget: &mut Widget,
    label: BarLabel,
    ops: &mut Vec<Op>,
) {
    let BarLabel { text, color } = label;
    let label = text.unwrap_or_default();
    if widget.text.as_deref() != Some(label.as_str()) {
        ops.push(Op::BarText {
            text: label.clone(),
        });
        widget.text = Some(label);
    }
    if widget.color.as_deref() != Some(color.as_str()) {
        widget.color = Some(color.clone());
        ops.push(Op::BarColor { role: color });
    }
}

/// The count the badge and the ring show. The ring has room for one digit, so
/// anything past nine reads as "9+" in both.
pub(super) fn count_text(count: usize) -> String {
    if count > 9 {
        "9+".to_owned()
    } else {
        count.to_string()
    }
}

pub(super) fn count_badge(count: usize, role: &str) -> ui::UiNode {
    ui::row(
        Props::new()
            .text("fill", format!("{role}/0.18"))
            .int("radius", 6)
            .int("paddingH", 5)
            .text("align", "center"),
        vec![ui::label(
            Props::new()
                .text("text", count_text(count))
                .text("color", role.to_owned())
                .text("fontWeight", "bold")
                .int("fontSize", 12),
        )],
    )
}

/// What the tooltip lists: the timers and the clock they count down from.
pub(super) struct Tooltip<'a> {
    pub(super) timers: &'a [Timer],
    pub(super) now: i64,
}

pub(super) fn tooltip(
    ctx: &Context,
    widget: &mut Widget,
    source: &Tooltip<'_>,
) -> Option<Value> {
    let Tooltip { timers, now } = *source;
    if timers.is_empty() {
        let empty = tr(ctx, "bar.empty", &[]);
        if widget.tooltip.as_deref() == Some(empty.as_str()) {
            return None;
        }
        widget.tooltip = Some(empty.clone());
        return Some(Value::String(empty));
    }

    let mut keys = String::new();
    let mut values = Vec::with_capacity(timers.len());
    for timer in timers {
        if !keys.is_empty() {
            keys.push('|');
        }
        let value = if timer.paused {
            let left = duration::approx_detailed(timer.remaining_seconds(now));
            tr(ctx, "bar.paused", &[("time", left)])
        } else {
            duration::approx_detailed(timer.remaining_seconds(now))
        };
        let _ = write!(keys, "{}={value}", timer.id);
        values.push(value);
    }
    if widget.tooltip.as_deref() == Some(keys.as_str()) {
        return None;
    }
    widget.tooltip = Some(keys);

    let rows = timers
        .iter()
        .zip(values)
        .map(|(timer, value)| {
            let title = timer.message.clone().unwrap_or_else(|| {
                tr(ctx, "bar.timer", &[("duration", timer.label.clone())])
            });
            json!({ "key": title, "value": value })
        })
        .collect();
    Some(Value::Array(rows))
}

/// The theme color behind `role`, or the hard-coded color when the shell does
/// not theme it.
pub(super) fn color<'a>(
    ctx: &'a Context,
    role: &str,
    fallback: &'a str,
) -> &'a str {
    ctx.color(role).and_then(Value::as_str).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_context;
    use crate::widget::fixtures::running;

    #[test]
    fn badge_role_prefers_idle_then_paused() {
        let colors = Colors::defaults();
        assert_eq!(badge_role(None, 1_090_000, &colors), "primary");

        let mut paused = running();
        paused.paused = true;
        assert_eq!(
            badge_role(Some(&paused), 1_090_000, &colors),
            "on_surface_variant"
        );
        assert_eq!(badge_role(Some(&running()), 1_090_000, &colors), "error");
    }

    #[test]
    fn label_hides_when_vertical_or_disabled() {
        let timer = running();
        let ctx = test_context::context(
            "render",
            json!({ "show_text": false }),
            json!({}),
            json!({ "now_ms": 1_000 }),
        );
        let config = Config::read(&ctx);
        let spec = LabelSpec {
            nearest: Some(&timer),
            vertical: false,
            now: 1_000,
        };
        let hidden = label(&config, &spec);
        assert_eq!(hidden.text, None);
        assert_eq!(hidden.color, "on_surface");

        let vertical = LabelSpec {
            vertical: true,
            ..spec
        };
        assert_eq!(label(&config, &vertical).text, None);
    }

    #[test]
    fn count_text_stops_at_nine_plus() {
        assert_eq!(count_text(1), "1");
        assert_eq!(count_text(9), "9");
        assert_eq!(count_text(10), "9+");
    }
}
