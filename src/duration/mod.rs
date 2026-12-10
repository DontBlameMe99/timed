//! Duration parsing and formatting.
//!
//! Units: y (365 days), d, h, m, s. Units may appear in any order and may
//! repeat. Numbers can be decimals with `.` or `,`, and the total rounds to
//! the nearest second. A bare number after a unit takes the next smaller
//! unit, so 1h5 is 1 hour 5 minutes and 1s4h is 1 second 4 hours. A lone
//! number means minutes.
//!
//! `parse` reads text, `format` turns a second count into the text the bar,
//! the launcher, the panel and IPC show, and `schedule` says when that text
//! next changes so the views can sleep instead of polling.
//!
//! Two constants leave this module because callers outside it pick a format
//! from them: `DAY`, which `timer::ends_at_text` compares a running timer
//! against to choose a clock time or a date, and `WITHIN_A_DAY_MS`, which the
//! panel and the launcher compare a remaining time against to choose a short or
//! a long form. Every other unit length stays private here, so the fixed
//! lengths have one definition, and `WITHIN_A_DAY_MS` is derived from `DAY` so
//! the two boundaries cannot drift apart.

mod format;
mod parse;
mod schedule;

use crate::math::quotient;

pub use self::format::{approx, approx_detailed, clock, human};
pub use self::parse::{parse, split};
pub(crate) use self::schedule::next_detailed_change_ms;
pub use self::schedule::{
    approx_detailed_token_ms, approx_token, approx_token_ms,
};

// The fixed unit lengths everything counts with. A month is 30 days and a year
// 365, which is why a timer can show 1y 1mo without a calendar.
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
/// One fixed day in seconds, public because `timer` compares a running timer
/// against it to draw a clock time or a date. The other unit lengths stay
/// private to this module.
pub const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
const MONTH: i64 = 30 * DAY;
const YEAR: i64 = 365 * DAY;
const DAYS_PER_YEAR: i64 = quotient(YEAR, DAY);
const DAYS_PER_MONTH: i64 = quotient(MONTH, DAY);
const DAYS_PER_WEEK: i64 = quotient(WEEK, DAY);
/// Longer than any countdown the plugin accepts, so parsed input stays clear of
/// arithmetic overflow. Every path that creates a timer enforces this bound,
/// which is what keeps the packed tokens in `schedule` injective: their
/// per-unit ranges only stay apart while the fields stay this small.
pub(crate) const MAX_SECONDS: i64 = 100 * YEAR;

/// The most remaining milliseconds that still read as less than a day.
///
/// One millisecond more draws as a day: the countdown switches from hours to
/// days, and an end time becomes a date instead of a clock time. Every view
/// that decides when it next changes compares against this, so the boundary
/// has one place to move.
pub const WITHIN_A_DAY_MS: i64 = DAY.saturating_sub(1).saturating_mul(1_000);
