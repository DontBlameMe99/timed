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
pub(crate) use self::commands::{
    MAX_FUTURE_MS, saved_last_commands, seed_sequence,
};
pub use self::commands::{send, start_command, stop_all_command, toggle_id};

// `emit` checks COMMAND_KEY, LAST_COMMAND_KEY, and COLORS_KEY against their literals in
// `src/emit/luau/snapshot.lua`, and STATE_KEY against the generated bridge.
// Change both sides together.
pub const STATE_KEY: &str = "timed.state";

pub const COMMAND_KEY: &str = "timed.command";
pub const LAST_COMMAND_KEY: &str = "timed.lastCommand";
pub const COLORS_KEY: &str = "timed.colors";

/// The shell drops any bridge line over 64 KiB, and the panel tree is the biggest line
/// written, at about a kilobyte per row, so 50 rows with ordinary text fit.
/// Messages are capped at [`MAX_MESSAGE_BYTES`] so maximal rows fit too.
pub const MAX_TIMERS: usize = 50;

/// The longest timer message kept, in bytes, cut at a character boundary.
/// Sized so fifty maximally escaped messages plus row overhead stay under
/// the 64 KiB bridge line. Control characters are stripped before the cap,
/// since they escape to six JSON bytes each and would break that budget.
pub(crate) const MAX_MESSAGE_BYTES: usize = 100;

/// A message with control characters stripped, cut to [`MAX_MESSAGE_BYTES`]
/// at a character boundary. Empty after stripping means no message at all,
/// so titles fall back to the duration label instead of showing blank.
pub(crate) fn bounded_message(mut text: String) -> Option<String> {
    text.retain(|character| !character.is_control());
    if text.len() > MAX_MESSAGE_BYTES {
        let mut end = MAX_MESSAGE_BYTES;
        while !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        text.truncate(end);
    }
    (!text.is_empty()).then_some(text)
}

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

    #[must_use]
    pub fn ends_at_text(&self, ctx: &Context, clock: &Clock<'_>) -> String {
        let format = if self.remaining_seconds(clock.now) >= DAY {
            &*clock.date
        } else {
            &*clock.time
        };
        self.ends_at.map_or_else(String::new, |end| {
            format_time(ctx, format, end.div_euclid(1_000))
        })
    }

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
        let step = self.fraction_step_ms(remaining, steps);
        self.next_fraction_step_from(step, remaining, steps)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the step already rounded, the remaining time, and the step count"
    )]
    pub(crate) fn next_fraction_step_from(
        &self,
        step: u16,
        remaining: i64,
        steps: u16,
    ) -> Option<i64> {
        let total = self.seconds.saturating_mul(1_000);
        if total <= 0 {
            return None;
        }
        let step_value = i64::from(step);
        if step_value == 0 {
            return None;
        }
        let total_steps = i64::from(steps);
        let boundary = quotient(
            total
                .saturating_mul(step_value.saturating_mul(2).saturating_sub(1))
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

#[must_use]
pub(crate) fn message_or_label(
    ctx: &Context,
    timer: &Timer,
    key: &str,
) -> String {
    timer
        .message
        .clone()
        .unwrap_or_else(|| tr(ctx, key, &[("duration", &timer.label)]))
}

#[must_use]
/// Mirrors the derived `Deserialize` defaults and whole-list rejection by hand, so
/// unchanged strings are not cloned through a `from_value` round trip.
pub fn list(ctx: &Context) -> Vec<Timer> {
    let mut timers = Vec::new();
    list_into(ctx, &mut timers);
    timers
}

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
    let mut id: Option<&str> = None;
    let mut fields = Fields {
        id: "",
        seconds: 0,
        label: "",
        message: None,
        paused: false,
        ends_at: None,
        paused_ms: None,
    };
    for (key, entry) in object {
        match key.as_str() {
            "id" => id = entry.as_str(),
            "seconds" => fields.seconds = entry.as_i64()?,
            "label" => fields.label = entry.as_str()?,
            "message" => {
                fields.message = match entry.as_str() {
                    Some(text) => Some(text),
                    None if entry.is_null() => None,
                    None => return None,
                };
            }
            "paused" => fields.paused = entry.as_bool()?,
            "endsAt" => {
                fields.ends_at = match entry.as_i64() {
                    Some(value) => Some(value),
                    None if entry.is_null() => None,
                    None => return None,
                };
            }
            "remainingMs" => {
                fields.paused_ms = match entry.as_i64() {
                    Some(value) => Some(value),
                    None if entry.is_null() => None,
                    None => return None,
                };
            }
            _ => {}
        }
    }
    Some(Fields { id: id?, ..fields })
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
    fn list_matches_the_derived_parse() {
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

    #[test]
    fn nonpositive_total_has_no_next_fraction_step() {
        for seconds in [0, -100] {
            let timer = Timer {
                seconds,
                ..test_context::running_timer()
            };
            assert_eq!(timer.next_fraction_step_ms(5_000, 200), None);
            assert_eq!(timer.fraction_step_ms(5_000, 200), 200);
        }
    }
}
