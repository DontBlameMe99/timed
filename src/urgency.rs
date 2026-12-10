//! Progress-based timer colors shared by the bar widget and the panel.

use noctalia_rs::{Context, Op};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

use crate::math::quotient;
use crate::sync::lock;
use crate::timer::{COLORS_KEY, Timer};

/// How much of a timer is left, from safe to urgent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Safe,
    Warning,
    Urgent,
    Paused,
}

impl State {
    /// Remaining percentage at or below which the warning color starts.
    pub const WARNING_PERCENT: i64 = 50;
    /// Remaining percentage at or below which the urgent color starts.
    pub const URGENT_PERCENT: i64 = 20;
    #[must_use]
    pub fn of(timer: &Timer, now: i64) -> Self {
        Self::of_remaining(timer, timer.remaining_ms(now))
    }

    #[must_use]
    pub(crate) const fn of_remaining(timer: &Timer, remaining: i64) -> Self {
        if timer.paused {
            return Self::Paused;
        }
        if timer.within_ms(remaining, Self::URGENT_PERCENT) {
            return Self::Urgent;
        }
        if timer.within_ms(remaining, Self::WARNING_PERCENT) {
            return Self::Warning;
        }
        Self::Safe
    }

    /// Distinct number for the render caches that compare states by value.
    #[must_use]
    pub const fn token(self) -> u64 {
        match self {
            Self::Paused => 0,
            Self::Urgent => 1,
            Self::Warning => 2,
            Self::Safe => 3,
        }
    }

    /// Color role for the ring, the progress bar, and the count badge.
    #[must_use]
    pub fn role_ref(self, colors: &Colors) -> &str {
        match self {
            Self::Paused => "on_surface_variant",
            Self::Warning if colors.use_urgency => &colors.warning,
            Self::Urgent if colors.use_urgency => &colors.urgent,
            Self::Safe | Self::Warning | Self::Urgent => &colors.safe,
        }
    }

    #[must_use]
    pub fn role(self, colors: &Colors) -> String {
        self.role_ref(colors).to_owned()
    }

    /// Color role for the remaining time, or `None` for the default text color.
    #[must_use]
    pub fn text_role(self, colors: &Colors) -> Option<String> {
        match self {
            Self::Paused => Some("on_surface_variant".to_owned()),
            Self::Warning | Self::Urgent if colors.use_urgency => {
                Some(self.role(colors))
            }
            Self::Safe | Self::Warning | Self::Urgent => None,
        }
    }
}

/// Milliseconds until `remaining` reaches the warning or the urgent threshold,
/// whichever the timer reaches first.
///
/// [`State::of_remaining`] reads the same two percentages to pick the color, so
/// this says when that choice can change and the views can sleep until then
/// instead of polling. `None` once the timer is at or below both thresholds,
/// because the color cannot change again.
#[must_use]
pub(crate) fn next_threshold_change_ms(
    timer: &Timer,
    remaining: i64,
) -> Option<i64> {
    let total = timer.seconds.saturating_mul(1_000);
    [State::WARNING_PERCENT, State::URGENT_PERCENT]
        .into_iter()
        .map(|share| threshold_ms(total, share))
        .filter(|&threshold| remaining > threshold)
        .map(|threshold| remaining.saturating_sub(threshold))
        .min()
}

/// The remaining time at which `share` percent of the timer is left, rounded up
/// so a threshold is only reached once that share has really dropped.
const fn threshold_ms(total: i64, share: i64) -> i64 {
    quotient(total.saturating_mul(share).saturating_add(99), 100)
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Colors {
    pub safe: String,
    pub warning: String,
    pub urgent: String,
    pub idle: String,
    pub use_urgency: bool,
}

/// The four configured color roles, before the fallbacks are applied.
///
/// Named fields rather than four `Option<&str>` arguments: the roles have the
/// same type, so positionally a call could pass `warning` as `urgent` and paint
/// the wrong color without the compiler noticing.
#[derive(Clone, Copy, Debug, Default)]
struct Roles<'a> {
    safe: Option<&'a str>,
    warning: Option<&'a str>,
    urgent: Option<&'a str>,
    idle: Option<&'a str>,
}

impl Colors {
    fn from_roles(roles: Roles<'_>, use_urgency: bool) -> Self {
        Self {
            safe: pick_role(roles.safe, "tertiary"),
            warning: pick_role(roles.warning, "secondary"),
            urgent: pick_role(roles.urgent, "error"),
            idle: pick_role(roles.idle, "primary"),
            use_urgency,
        }
    }

    #[must_use]
    pub fn widget(ctx: &Context) -> Self {
        Self::from_roles(
            Roles {
                safe: ctx.config_str("safe_color").as_deref(),
                warning: ctx.config_str("warning_color").as_deref(),
                urgent: ctx.config_str("urgent_color").as_deref(),
                idle: ctx.config_str("idle_color").as_deref(),
            },
            ctx.config_bool("use_urgency_colors", true),
        )
    }

    #[must_use]
    pub fn from_value(value: Option<&Value>) -> Self {
        let Some(saved) = value else {
            return Self::defaults();
        };
        Self::from_roles(
            Roles {
                safe: saved.get("safe").and_then(Value::as_str),
                warning: saved.get("warning").and_then(Value::as_str),
                urgent: saved.get("urgent").and_then(Value::as_str),
                idle: saved.get("idle").and_then(Value::as_str),
            },
            saved.get("useUrgency").and_then(Value::as_bool) != Some(false),
        )
    }

    #[must_use]
    pub fn defaults() -> Self {
        Self::from_roles(Roles::default(), true)
    }

    #[must_use]
    pub fn value(&self) -> Value {
        json!({
            "safe": self.safe,
            "warning": self.warning,
            "urgent": self.urgent,
            "idle": self.idle,
            "useUrgency": self.use_urgency,
        })
    }
}

fn pick_role(value: Option<&str>, fallback: &str) -> String {
    match value {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => fallback.to_owned(),
    }
}

/// Widget-side cache of the colors last published for the panel.
#[derive(Clone, Debug, Default)]
pub(crate) struct Published {
    colors: Option<Colors>,
}

impl Published {
    /// Publishes the widget colors for the panel, once per change.
    pub fn update(&mut self, colors: &Colors) -> Option<Op> {
        if self.colors.as_ref() == Some(colors) {
            return None;
        }
        self.colors = Some(colors.clone());
        Some(Op::state(COLORS_KEY, colors.value()))
    }
}

/// Panel-side copy of the colors published by the widget.
static MIRROR: Mutex<Option<Arc<Colors>>> = Mutex::new(None);

/// Panel-side cache: the widget publishes its colors, so read them once and
/// follow changes instead of querying on every render.
#[must_use]
pub(crate) fn panel_colors(ctx: &Context) -> (Arc<Colors>, Vec<Op>) {
    let mut mirror = lock(&MIRROR);
    let mut ops = Vec::new();
    if mirror.is_none() {
        let value = ctx.host.get("timed_colors");
        *mirror = Some(Arc::new(Colors::from_value(value)));
        ops.push(Op::state_watch(COLORS_KEY, "colors"));
    }
    let colors = mirror
        .clone()
        .unwrap_or_else(|| Arc::new(Colors::defaults()));
    (colors, ops)
}

pub(crate) fn store_colors(value: Option<&Value>) {
    *lock(&MIRROR) = Some(Arc::new(Colors::from_value(value)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timer(seconds: i64, ends_at: i64) -> Timer {
        Timer {
            id: "one".to_owned(),
            seconds,
            label: "1m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(ends_at),
            paused_ms: None,
        }
    }

    #[test]
    fn state_uses_remaining_percentage() {
        let timer = timer(100, 100_000);
        assert_eq!(State::of(&timer, 0), State::Safe);
        assert_eq!(State::of(&timer, 50_000), State::Warning);
        assert_eq!(State::of(&timer, 80_000), State::Urgent);
        assert_eq!(State::of(&timer, 90_001), State::Urgent);
        let colors = Colors::defaults();
        assert_eq!(
            State::Warning.text_role(&colors),
            Some("secondary".to_owned())
        );
        assert_eq!(State::Urgent.text_role(&colors), Some("error".to_owned()));
    }

    #[test]
    fn paused_outranks_progress() {
        let mut timer = timer(100, 100_000);
        timer.paused = true;
        assert_eq!(State::of(&timer, 100_000), State::Paused);
        assert_eq!(
            State::Paused.role(&Colors::defaults()),
            "on_surface_variant"
        );
        assert_eq!(
            State::Paused.text_role(&Colors::defaults()),
            Some("on_surface_variant".to_owned())
        );
    }

    #[test]
    fn urgency_can_be_disabled() {
        let colors = Colors {
            use_urgency: false,
            ..Colors::defaults()
        };
        assert_eq!(State::Urgent.role(&colors), "tertiary");
        assert_eq!(State::Urgent.text_role(&colors), None);
    }

    #[test]
    fn colors_fall_back_to_defaults() {
        let colors = Colors::from_value(Some(
            &json!({ "safe": "", "useUrgency": false }),
        ));
        assert_eq!(colors.safe, "tertiary");
        assert_eq!(colors.warning, "secondary");
        assert!(!colors.use_urgency);
    }

    /// The widget sleeps until the next threshold crossing (#36), so the
    /// delay must name the nearer of the warning and urgent boundaries
    /// still ahead, and nothing once both are passed.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn next_threshold_change_names_the_nearest_boundary_ahead() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (1_i64..100_000, 0_i64..100_000_000);
        TestRunner::default()
            .run(&strategy, |(seconds, remaining_in)| {
                let mut value = timer(seconds, 0);
                value.paused = false;
                let total = seconds.saturating_mul(1_000);
                let remaining = remaining_in.min(total);
                let threshold = |share: i128| {
                    (i128::from(total).saturating_mul(share).saturating_add(99))
                        .checked_div(100)
                        .unwrap_or(0)
                };
                let expected = [50_i128, 20]
                    .into_iter()
                    .map(threshold)
                    .filter(|candidate| i128::from(remaining) > *candidate)
                    .map(|candidate| {
                        remaining.saturating_sub(
                            i64::try_from(candidate).unwrap_or(0),
                        )
                    })
                    .min();
                prop_assert_eq!(
                    next_threshold_change_ms(&value, remaining),
                    expected
                );
                Ok(())
            })
            .expect("next threshold property");
    }
}
