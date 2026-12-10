//! What the widget says: the configuration it reads, the bar label, the count
//! badge, and the tooltip, plus the theme color helper they share.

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

/// One cached tooltip row and everything it was built from. A row is reused
/// only when every input matches, so a changed label or message rebuilds
/// exactly the rows it touches instead of all of them. Translations are
/// compiled into the plugin manifest, so they cannot change within a
/// process and are not part of this key either.
#[derive(Default)]
pub(super) struct TooltipEntry {
    id: String,
    token: u64,
    paused: bool,
    message: Option<String>,
    label: String,
    row: Value,
}

impl TooltipEntry {
    #[expect(
        clippy::too_many_arguments,
        reason = "the timer and the token pair a row is compared by"
    )]
    fn matches(&self, timer: &Timer, token: u64, paused: bool) -> bool {
        self.id == timer.id
            && self.token == token
            && self.paused == paused
            && self.message == timer.message
            && self.label == timer.label
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the timer, token pair, and row being stored"
    )]
    fn store(&mut self, timer: &Timer, token: u64, paused: bool, row: Value) {
        self.id.clone_from(&timer.id);
        self.token = token;
        self.paused = paused;
        self.message.clone_from(&timer.message);
        self.label.clone_from(&timer.label);
        self.row = row;
    }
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
        widget.tooltip_tokens.clear();
        widget.tooltip_ids.clear();
        widget.tooltip_cache.clear();
        return Some(Value::String(empty));
    }

    // The drawn values decide the tooltip, so their tokens decide whether
    // it moved. Formatting every value just to compare them against the
    // last tooltip cost more than the comparison is worth.
    let mut tokens = Vec::with_capacity(timers.len().saturating_mul(2));
    for timer in timers {
        tokens
            .push(duration::approx_detailed_token_ms(timer.remaining_ms(now)));
        tokens.push(u64::from(timer.paused));
    }
    let ids_changed = widget.tooltip_ids.len() != timers.len()
        || widget
            .tooltip_ids
            .iter()
            .zip(timers)
            .any(|(id, timer)| id != &timer.id);
    // A label or message change moves neither token nor id, so the cached
    // rows themselves have to agree before the tooltip can stay put.
    let entries_unchanged = widget.tooltip_cache.len() == timers.len()
        && widget
            .tooltip_cache
            .iter()
            .zip(timers)
            .zip(tokens.chunks(2))
            .all(|((entry, timer), pair)| match pair {
                [token, paused] => entry.matches(timer, *token, *paused != 0),
                _ => false,
            });
    if widget.tooltip_tokens == tokens && !ids_changed && entries_unchanged {
        return None;
    }

    let cache = &mut widget.tooltip_cache;
    cache.resize_with(timers.len(), TooltipEntry::default);
    cache.truncate(timers.len());
    let mut rows = Vec::with_capacity(timers.len());
    let mut token_iter = tokens.iter();
    for (timer, entry) in timers.iter().zip(cache.iter_mut()) {
        let token = token_iter.next().copied().unwrap_or_default();
        let paused = token_iter.next().copied().unwrap_or_default() != 0;
        let row = if entry.matches(timer, token, paused) {
            entry.row.clone()
        } else {
            let row = tooltip_row(ctx, timer, now);
            entry.store(timer, token, paused, row.clone());
            row
        };
        rows.push(row);
    }
    widget.tooltip_tokens = tokens;
    widget.tooltip_ids = timers.iter().map(|timer| timer.id.clone()).collect();
    widget.tooltip = None;
    Some(Value::Array(rows))
}

/// One tooltip row for a timer at `now`: its title and drawn remaining
/// time, in the shape the bar tooltip reads.
fn tooltip_row(ctx: &Context, timer: &Timer, now: i64) -> Value {
    let value = if timer.paused {
        let left = duration::approx_detailed(timer.remaining_seconds(now));
        tr(ctx, "bar.paused", &[("time", left)])
    } else {
        duration::approx_detailed(timer.remaining_seconds(now))
    };
    let title = timer.message.clone().unwrap_or_else(|| {
        tr(ctx, "bar.timer", &[("duration", timer.label.clone())])
    });
    json!({ "key": title, "value": value })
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
