//! Shared timer state, persistence shape, and command channel.

mod clock;
mod commands;

use std::cmp::Ordering;

use noctalia_rs::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::duration::DAY;
use crate::i18n::tr;
use crate::math::{quotient, remainder};

pub use self::clock::{Clock, format_time};
pub(crate) use self::commands::seed_sequence;
pub use self::commands::{send, start_command, toggle_id};

/// Key the service publishes the timer list to. This is the bridge's shared
/// plugin state key, so every entry renders when the list changes.
pub const STATE_KEY: &str = "timed.state";

// The Luau side spells these three literally in `src/emit/luau/snapshot.lua`,
// so renaming a constant here without renaming it there is silent: the entry
// keeps asking the host for the old key and never sees the value, and nothing
// in `emit` generates the names to catch it. Change both sides together.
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
    pub remaining_ms: Option<i64>,
}

impl Timer {
    #[must_use]
    pub fn remaining_ms(&self, now: i64) -> i64 {
        if self.paused {
            return self.remaining_ms.unwrap_or(0).max(0);
        }
        self.ends_at.map_or(0, |end| end.saturating_sub(now)).max(0)
    }

    #[must_use]
    pub fn remaining_seconds(&self, now: i64) -> i64 {
        let remaining = self.remaining_ms(now);
        quotient(remaining, 1_000)
            .saturating_add(i64::from(remainder(remaining, 1_000) != 0))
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

    /// Whether `fraction` of the timer is at or below `share`, in percent.
    #[must_use]
    pub fn within(&self, now: i64, share: i64) -> bool {
        self.within_ms(self.remaining_ms(now), share)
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
    slot.remaining_ms = fields.remaining_ms;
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
        remaining_ms: fields.remaining_ms,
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
    remaining_ms: Option<i64>,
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
        remaining_ms: option_int_field(object, "remainingMs").ok()?,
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
            .remaining_ms
            .unwrap_or(0)
            .cmp(&right.remaining_ms.unwrap_or(0)),
        (false, false) => {
            left.ends_at.unwrap_or(0).cmp(&right.ends_at.unwrap_or(0))
        }
    }
}
#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    fn running() -> Timer {
        Timer {
            id: "one".to_owned(),
            seconds: 600,
            label: "10m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(601_000),
            remaining_ms: None,
        }
    }

    #[test]
    fn remaining_ms_follows_end_time_or_pause() {
        assert_eq!(running().remaining_ms(1_000), 600_000);
        assert_eq!(running().remaining_ms(700_000), 0);

        let paused = Timer {
            paused: true,
            ends_at: None,
            remaining_ms: Some(12_345),
            ..running()
        };
        assert_eq!(paused.remaining_ms(0), 12_345);
    }

    #[test]
    fn remaining_seconds_rounds_up() {
        let timer = running();
        assert_eq!(timer.remaining_seconds(600_001), 1);
        assert_eq!(timer.remaining_seconds(0), 601);
    }

    #[test]
    fn message_or_label_prefers_an_explicit_message() {
        let ctx =
            test_context::context("render", json!({}), json!({}), json!({}));
        let mut timer = running();
        assert!(message_or_label(&ctx, &timer, "panel.timer").contains("10m"));

        timer.message = Some("wake up".to_owned());
        assert_eq!(message_or_label(&ctx, &timer, "panel.timer"), "wake up");
    }

    #[test]
    fn sort_puts_running_first_and_by_end_time() {
        let mut late = Timer {
            id: "late".to_owned(),
            ends_at: Some(9_000),
            ..running()
        };
        let early = Timer {
            id: "early".to_owned(),
            ends_at: Some(5_000),
            ..running()
        };
        let paused = Timer {
            id: "paused".to_owned(),
            paused: true,
            ends_at: None,
            remaining_ms: Some(1_000),
            ..running()
        };
        let mut timers = vec![late.clone(), paused, early];
        sort(&mut timers);
        assert_eq!(
            timers
                .iter()
                .map(|timer| timer.id.as_str())
                .collect::<Vec<_>>(),
            vec!["early", "late", "paused"]
        );
        late.paused = true;
    }

    #[test]
    fn fraction_step_quantizes_the_remaining_fraction() {
        let timer = running();
        assert_eq!(timer.fraction_step(1_000, 200), 200);
        assert_eq!(timer.fraction_step(301_000, 200), 100);
        assert_eq!(timer.fraction_step(599_000, 200), 1);
        assert_eq!(timer.fraction_step(600_000, 200), 0);
        assert_eq!(timer.fraction_step(700_000, 200), 0);
    }

    #[test]
    fn fraction_step_is_stable_within_a_step() {
        let timer = running();
        // 600 s over 200 steps is 3 s per step.
        assert_eq!(
            timer.fraction_step(100_000, 200),
            timer.fraction_step(100_900, 200)
        );
        assert_ne!(
            timer.fraction_step(100_000, 200),
            timer.fraction_step(103_100, 200)
        );
    }

    #[test]
    fn within_uses_remaining_percentage() {
        let timer = running();
        assert!(!timer.within(0, 20));
        assert!(timer.within(481_000, 20));
        assert!(!timer.within(480_999, 20));
        assert!(timer.within(301_000, 50));
        assert!(!timer.within(300_999, 50));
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
            let mut reused = vec![running()];
            list_into(&ctx, &mut reused);
            assert_eq!(reused, expected, "{state}");
        }
    }
}
