use noctalia_rs::{Context, Op, Props, ui};
use serde_json::{Value, json};
use std::borrow::Cow;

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

/// The bar text and the color role it takes.
/// The bar text and the color role it takes.
pub(super) struct BarLabel<'a> {
    text: Option<String>,
    color: Cow<'a, str>,
}

impl BarLabel<'_> {
    /// No text, in the default text color.
    pub(super) const fn plain() -> Self {
        Self {
            text: None,
            color: Cow::Borrowed("on_surface"),
        }
    }
}

pub(super) fn label<'a>(
    config: &'a Config,
    nearest: Option<&Timer>,
    now: i64,
) -> BarLabel<'a> {
    let Some(timer) = nearest.filter(|_| config.show_text) else {
        return BarLabel::plain();
    };
    let text = duration::approx_detailed(timer.remaining_seconds(now));
    let color = State::of(timer, now)
        .text_role_ref(&config.colors)
        .map_or(Cow::Borrowed("on_surface"), Cow::Borrowed);
    BarLabel {
        text: Some(text),
        color,
    }
}

pub(super) fn set_label(
    widget: &mut Widget,
    label: BarLabel<'_>,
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
    if widget.color.as_deref() != Some(&*color) {
        let role = color.into_owned();
        widget.color = Some(role.clone());
        ops.push(Op::BarColor { role });
    }
}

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

pub(super) struct Tooltip<'a> {
    pub(super) timers: &'a [Timer],
    pub(super) now: i64,
}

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
        let shown = widget.empty_tooltip.as_deref();
        if widget.tooltip.as_deref().is_some()
            && widget.tooltip.as_deref() == shown
        {
            return None;
        }
        let empty = widget
            .empty_tooltip
            .get_or_insert_with(|| tr(ctx, "bar.empty", &[]))
            .clone();
        if widget.tooltip.as_deref() == Some(empty.as_str()) {
            return None;
        }
        widget.tooltip = Some(empty.clone());
        widget.tooltip_cache.clear();
        return Some(Value::String(empty));
    }

    // The token the memo pass already computed for this timer, or the same
    // token worked out here when no pass aligned one with the list.
    let token_of =
        |index: usize, timer: &Timer| match widget.memo.flips.get(index) {
            Some(flip) if widget.memo.flips.len() == timers.len() => flip.token,
            _ => duration::approx_detailed_token_ms(timer.remaining_ms(now)),
        };
    // A label or message change moves neither token nor id, so the cached
    // rows themselves have to agree before the tooltip can stay put. Each
    // entry keeps the id and token it was built from, so their agreement
    // covers both.
    let entries_unchanged = widget.tooltip_cache.len() == timers.len()
        && widget
            .tooltip_cache
            .iter()
            .zip(timers.iter())
            .enumerate()
            .all(|(index, (entry, timer))| {
                entry.matches(timer, token_of(index, timer), timer.paused)
            });
    if entries_unchanged {
        return None;
    }

    let cache = &mut widget.tooltip_cache;
    cache.resize_with(timers.len(), TooltipEntry::default);
    cache.truncate(timers.len());
    let mut rows = Vec::with_capacity(timers.len());
    for (index, (timer, entry)) in
        timers.iter().zip(cache.iter_mut()).enumerate()
    {
        let token = token_of(index, timer);
        let row = if entry.matches(timer, token, timer.paused) {
            entry.row.clone()
        } else {
            let row = tooltip_row(ctx, timer, now);
            entry.store(timer, token, timer.paused, row.clone());
            row
        };
        rows.push(row);
    }
    widget.tooltip = None;
    Some(Value::Array(rows))
}

fn tooltip_row(ctx: &Context, timer: &Timer, now: i64) -> Value {
    let value = if timer.paused {
        let left = duration::approx_detailed(timer.remaining_seconds(now));
        tr(ctx, "bar.paused", &[("time", &left)])
    } else {
        duration::approx_detailed(timer.remaining_seconds(now))
    };
    let title = timer
        .message
        .clone()
        .unwrap_or_else(|| tr(ctx, "bar.timer", &[("duration", &timer.label)]));
    json!({ "key": title, "value": value })
}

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

    #[test]
    fn count_text_stops_at_nine_plus() {
        assert_eq!(count_text(1), "1");
        assert_eq!(count_text(9), "9");
        assert_eq!(count_text(10), "9+");
    }
}
