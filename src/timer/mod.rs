//! Shared timer state, persistence shape, and command channel.

mod clock;
mod commands;

use noctalia_rs::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;

use crate::duration::DAY;
use crate::i18n::tr;
use crate::math::quotient;

pub use self::clock::{Clock, format_time};
pub(crate) use self::commands::{saved_last_command, seed_sequence};
pub use self::commands::{send, start_command, stop_all_command, toggle_id};

/// Key the service publishes the timer list to. This is the bridge's shared
/// plugin state key, so every entry renders when the list changes.
pub const STATE_KEY: &str = "timed.state";

// The Luau side spells these three literally in `src/emit/luau/snapshot.lua`.
// `emit` checks the literals against these constants before it writes
// anything, so a rename on one side alone fails the emit instead of silently
// stranding the entry on the old key. Change both sides together.
pub const COMMAND_KEY: &str = "timed.command";
pub const LAST_COMMAND_KEY: &str = "timed.lastCommand";
pub const COLORS_KEY: &str = "timed.colors";

/// The most timers that may run at once.
///
/// The shell drops any bridge line over 64 KiB. The panel's tree is the
/// biggest line the plugin writes, about a kilobyte per row, so fifty rows
/// with ordinary labels and messages fit. A long message can still grow a row
/// past the line, and message length is the remaining unbounded input.
pub const MAX_TIMERS: usize = 50;

pub const FILE_NAME: &str = "timers.json";

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
pub struct Timer {
    pub id: String,
    #[serde(default)]
    pub seconds: i64,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(
        rename = "endsAt",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub ends_at: Option<i64>,
    #[serde(
        rename = "remainingMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub paused_ms: Option<i64>,
}

impl Timer {
    /// A running timer ending at `ends_at`, with no paused remainder.
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per field the constructor sets"
    )]
    pub const fn new(
        id: String,
        seconds: i64,
        label: String,
        message: Option<String>,
        ends_at: Option<i64>,
    ) -> Self {
        Self {
            id,
            seconds,
            label,
            message,
            paused: false,
            ends_at,
            paused_ms: None,
        }
    }
    #[must_use]
    pub fn remaining_ms(&self, now: i64) -> i64 {
        if self.paused {
            return self.paused_ms.unwrap_or(0).max(0);
        }
        self.ends_at.map_or(0, |end| end.saturating_sub(now)).max(0)
    }

    #[must_use]
    pub fn remaining_seconds(&self, now: i64) -> i64 {
        let remaining = self.remaining_ms(now);
        quotient(remaining.saturating_add(999), 1_000)
    }

    /// The end time as the shell formats it: a clock for today, a date for a
    /// timer that runs past a day.
    #[must_use]
    pub fn ends_at_text(&self, ctx: &Context, clock: &Clock) -> String {
        let format = if self.remaining_seconds(clock.now) >= DAY {
            clock.date.as_str()
        } else {
            clock.time.as_str()
        };
        self.ends_at.map_or_else(String::new, |end| {
            format_time(ctx, format, end.div_euclid(1_000))
        })
    }

    /// Remaining fraction of the timer, quantized to `1 / steps` units and
    /// rounded to the nearest step. The ring and the progress bar are drawn
    /// from this, so a redraw happens only when the drawn value moves.
    #[must_use]
    pub fn fraction_step(&self, now: i64, steps: u16) -> u16 {
        self.fraction_step_ms(self.remaining_ms(now), steps)
    }

    #[must_use]
    pub(crate) fn fraction_step_ms(&self, remaining: i64, steps: u16) -> u16 {
        let total = self.seconds.saturating_mul(1_000);
        if total <= 0 {
            return steps;
        }
        let clamped = remaining.clamp(0, total);
        let total_steps = i64::from(steps);
        let scaled = clamped
            .saturating_mul(total_steps)
            .saturating_mul(2)
            .saturating_add(total);
        let divisor = total.saturating_mul(2);
        let step = quotient(scaled, divisor).clamp(0, total_steps);
        u16::try_from(step).unwrap_or(0)
    }

    pub(crate) fn next_fraction_step_ms(
        &self,
        remaining: i64,
        steps: u16,
    ) -> Option<i64> {
        let step = i64::from(self.fraction_step_ms(remaining, steps));
        if step == 0 {
            return None;
        }
        let total = self.seconds.saturating_mul(1_000);
        let total_steps = i64::from(steps);
        let boundary = quotient(
            total
                .saturating_mul(step.saturating_mul(2).saturating_sub(1))
                .saturating_sub(1),
            total_steps.saturating_mul(2),
        );
        (boundary < remaining).then_some(remaining.saturating_sub(boundary))
    }

    #[must_use]
    pub(crate) const fn within_ms(&self, remaining: i64, share: i64) -> bool {
        if self.seconds <= 0 {
            return true;
        }
        remaining.saturating_mul(100)
            <= self.seconds.saturating_mul(1_000).saturating_mul(share)
    }
}

/// Uses the timer's message, or the translated duration label.
#[must_use]
pub(crate) fn message_or_label(
    ctx: &Context,
    timer: &Timer,
    key: &str,
) -> String {
    timer
        .message
        .clone()
        .unwrap_or_else(|| tr(ctx, key, &[("duration", timer.label.clone())]))
}

/// Reads the published timer list.
///
/// The parse mirrors the derived `Deserialize` shape above field by field:
/// `id` is required, the other fields take their defaults when absent, and
/// any entry of the wrong shape fails the whole list back to empty. Reading
/// the host `Value` directly keeps unchanged strings from being cloned twice
/// the way a `from_value` round trip would.
#[must_use]
pub fn list(ctx: &Context) -> Vec<Timer> {
    let mut timers = Vec::new();
    list_into(ctx, &mut timers);
    timers
}

/// Replaces `existing` with the published list, reusing the allocations of
/// entries whose text did not move. A malformed list empties it, exactly as
/// [`list`] returns an empty list for one.
pub(crate) fn list_into(ctx: &Context, existing: &mut Vec<Timer>) {
    let Some(array) = ctx.state.get("timers").and_then(Value::as_array) else {
        existing.clear();
        return;
    };
    if existing.len() == array.len()
        && array
            .iter()
            .zip(existing.iter_mut())
            .all(|(value, slot)| update_one(slot, value))
    {
        return;
    }
    existing.clear();
    let Some(mut parsed) =
        array.iter().map(parse_one).collect::<Option<Vec<_>>>()
    else {
        return;
    };
    existing.append(&mut parsed);
}

/// One entry read without allocating, for a slot that already holds a timer.
fn update_one(slot: &mut Timer, value: &Value) -> bool {
    let Some(fields) = fields_of(value) else {
        return false;
    };
    assign_text(&mut slot.id, fields.id);
    slot.seconds = fields.seconds;
    assign_text(&mut slot.label, fields.label);
    assign_option(&mut slot.message, fields.message);
    slot.paused = fields.paused;
    slot.ends_at = fields.ends_at;
    slot.paused_ms = fields.paused_ms;
    true
}

/// One entry read into a fresh timer.
fn parse_one(value: &Value) -> Option<Timer> {
    let fields = fields_of(value)?;
    Some(Timer {
        id: fields.id.to_owned(),
        seconds: fields.seconds,
        label: fields.label.to_owned(),
        message: fields.message.map(ToOwned::to_owned),
        paused: fields.paused,
        ends_at: fields.ends_at,
        paused_ms: fields.paused_ms,
    })
}

/// The borrowed fields of one entry, with the same defaults and rejections
/// the derived `Deserialize` on [`Timer`] applies.
struct Fields<'a> {
    id: &'a str,
    seconds: i64,
    label: &'a str,
    message: Option<&'a str>,
    paused: bool,
    ends_at: Option<i64>,
    paused_ms: Option<i64>,
}

fn fields_of(value: &Value) -> Option<Fields<'_>> {
    let object = value.as_object()?;
    Some(Fields {
        id: object.get("id")?.as_str()?,
        seconds: int_field(object, "seconds").ok()?.unwrap_or_default(),
        label: text_field(object, "label").ok()?.unwrap_or_default(),
        message: option_text_field(object, "message").ok()?,
        paused: bool_field(object, "paused").ok()?.unwrap_or_default(),
        ends_at: option_int_field(object, "endsAt").ok()?,
        paused_ms: option_int_field(object, "remainingMs").ok()?,
    })
}

/// A required-shape integer field: absent reads as none, a present value of
/// any other type rejects the entry.
fn int_field(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<i64>, ()> {
    object
        .get(key)
        .map_or(Ok(None), |value| value.as_i64().map(Some).ok_or(()))
}

fn option_int_field(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<i64>, ()> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_i64().map(Some).ok_or(()),
    }
}

fn text_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ()> {
    object
        .get(key)
        .map_or(Ok(None), |value| value.as_str().map(Some).ok_or(()))
}

fn option_text_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, ()> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_str().map(Some).ok_or(()),
    }
}

fn bool_field(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, ()> {
    object
        .get(key)
        .map_or(Ok(None), |value| value.as_bool().map(Some).ok_or(()))
}

fn assign_text(slot: &mut String, value: &str) {
    if slot.as_str() != value {
        slot.clear();
        slot.push_str(value);
    }
}

fn assign_option(slot: &mut Option<String>, value: Option<&str>) {
    match (slot.as_mut(), value) {
        (Some(current), Some(text)) if current == text => {}
        (Some(current), Some(text)) => {
            current.clear();
            current.push_str(text);
        }
        (Some(_), None) => *slot = None,
        (None, Some(text)) => *slot = Some(text.to_owned()),
        (None, None) => {}
    }
}
#[must_use]
pub fn state_revision(ctx: &Context) -> Option<i64> {
    ctx.host.get("timed_state_version").and_then(Value::as_i64)
}

pub fn sort(timers: &mut [Timer]) {
    if timers
        .is_sorted_by(|left, right| order(left, right) != Ordering::Greater)
    {
        return;
    }
    timers.sort_by(order);
}

fn order(left: &Timer, right: &Timer) -> Ordering {
    match (left.paused, right.paused) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (true, true) => left
            .paused_ms
            .unwrap_or(0)
            .cmp(&right.paused_ms.unwrap_or(0)),
        (false, false) => {
            left.ends_at.unwrap_or(0).cmp(&right.ends_at.unwrap_or(0))
        }
    }
}
#[cfg(test)]
mod tests {

    use super::*;
    use crate::test_context;
    use serde_json::json;

    #[test]
    fn remaining_ms_follows_end_time_or_pause() {
        assert_eq!(test_context::running_timer().remaining_ms(1_000), 600_000);
        assert_eq!(test_context::running_timer().remaining_ms(700_000), 0);

        let paused = Timer {
            paused: true,
            ends_at: None,
            paused_ms: Some(12_345),
            ..test_context::running_timer()
        };
        assert_eq!(paused.remaining_ms(0), 12_345);
    }

    #[test]
    fn sort_puts_running_first_and_by_end_time() {
        let late = Timer {
            id: "late".to_owned(),
            ends_at: Some(9_000),
            ..test_context::running_timer()
        };
        let early = Timer {
            id: "early".to_owned(),
            ends_at: Some(5_000),
            ..test_context::running_timer()
        };
        let paused = Timer {
            id: "paused".to_owned(),
            paused: true,
            ends_at: None,
            paused_ms: Some(1_000),
            ..test_context::running_timer()
        };
        let mut timers = vec![late, paused, early];
        sort(&mut timers);
        assert_eq!(
            timers
                .iter()
                .map(|timer| timer.id.as_str())
                .collect::<Vec<_>>(),
            vec!["early", "late", "paused"]
        );
    }

    #[test]
    fn list_matches_the_derived_parse() {
        // The hand parser in `list` must agree with the derived
        // `Deserialize` it replaced: same defaults, same whole-list
        // rejection of a malformed entry.
        let cases = [
            json!({ "timers": [] }),
            json!({ "timers": [{ "id": "a", "seconds": 60, "label": "1m",
                "paused": false, "endsAt": 60_000, "extra": true }] }),
            json!({ "timers": [{ "id": "a" }] }),
            json!({ "timers": [{ "id": "a", "message": null,
                "remainingMs": 5 }] }),
            json!({ "timers": [{ "seconds": 60 }] }),
            json!({ "timers": [{ "id": "a", "seconds": "60" }] }),
            json!({ "timers": [{ "id": "a", "seconds": 65.9 }] }),
            json!({ "timers": [{ "id": "a", "paused": "yes" }] }),
            json!({ "timers": [{ "id": "a", "message": 3 }] }),
            json!({ "timers": [{ "id": "a", "endsAt": "soon" }] }),
            json!({ "timers": [{ "id": "a", "label": 7 }] }),
            json!({ "timers": "nope" }),
            json!({ "timers": [42] }),
            json!({}),
            json!({ "timers": null }),
        ];
        for state in cases {
            let ctx = test_context::context(
                "render",
                json!({}),
                state.clone(),
                json!({}),
            );
            let expected: Vec<Timer> =
                ctx.state_value("timers").unwrap_or_default();
            assert_eq!(list(&ctx), expected, "{state}");
            let mut reused = vec![test_context::running_timer()];
            list_into(&ctx, &mut reused);
            assert_eq!(reused, expected, "{state}");
        }
    }

    /// The ring only redraws when its step moves (#15, #26), so the next
    /// change must land exactly on the step boundary: one millisecond
    /// earlier the step is lower, one millisecond later it is this one.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn next_fraction_step_lands_on_the_boundary() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (1_i64..100_000, 0_i64..100_000_000, 1_u16..=u16::MAX);
        TestRunner::default()
            .run(&strategy, |(seconds, remaining_in, steps)| {
                let mut value = test_context::running_timer();
                value.seconds = seconds;
                let total = seconds.saturating_mul(1_000);
                let remaining = remaining_in.min(total);
                let step = value.fraction_step_ms(remaining, steps);
                prop_assert!(step <= steps);
                if let Some(delay) =
                    value.next_fraction_step_ms(remaining, steps)
                {
                    prop_assert!(delay > 0 && delay <= remaining);
                    let boundary = remaining.saturating_sub(delay);
                    prop_assert!(
                        value.fraction_step_ms(boundary, steps) < step
                    );
                    prop_assert_eq!(
                        value.fraction_step_ms(
                            boundary.saturating_add(1),
                            steps
                        ),
                        step
                    );
                } else {
                    prop_assert_eq!(step, 0);
                }
                Ok(())
            })
            .expect("next fraction step property");
    }

    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn fraction_step_stays_bounded_for_degenerate_timers() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (any::<i64>(), any::<i64>(), any::<u16>());
        TestRunner::default()
            .run(&strategy, |(seconds, remaining, steps)| {
                let mut value = test_context::running_timer();
                value.seconds = seconds;
                let step = value.fraction_step_ms(remaining, steps);
                prop_assert!(step <= steps);
                if seconds <= 0 {
                    prop_assert_eq!(step, steps);
                }
                Ok(())
            })
            .expect("fraction step bounds property");
    }

    /// The urgency bands read through `within_ms`, so its percentage
    /// comparison must match exact rational arithmetic for every timer,
    /// remaining time, and share (#14, #36).
    #[test]
    fn within_ms_matches_the_percentage_oracle() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (1_i64..100_000, 0_i64..100_000_000, 0_i64..=100);
        TestRunner::default()
            .run(&strategy, |(seconds, remaining_in, share)| {
                let mut value = test_context::running_timer();
                value.seconds = seconds;
                let total = seconds.saturating_mul(1_000);
                let remaining = remaining_in.min(total);
                let expected = i128::from(remaining).saturating_mul(100)
                    <= i128::from(total).saturating_mul(i128::from(share));
                prop_assert_eq!(value.within_ms(remaining, share), expected);
                Ok(())
            })
            .expect("within property");
    }
}
