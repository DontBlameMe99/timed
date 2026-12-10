//! Turning a second count into the text the bar, the launcher, the panel and
//! IPC show.
//!
//! `clock` is the compact `h:mm:ss` form the IPC list reply prints, `human`
//! spells every unit out for a label, `approx` is the single unit the launcher
//! rows show and `approx_detailed` adds the next smaller unit for the bar
//! widget and the panel rows.

use std::fmt::Write;

use super::{DAY, HOUR, MINUTE, MONTH, WEEK, WITHIN_A_DAY_MS, YEAR};
use crate::math::{quotient, remainder};

/// Clamped total and the remainders left after each larger unit is removed.
struct Parts {
    total: i64,
    after_year: i64,
    after_day: i64,
    after_hour: i64,
    after_minute: i64,
}

fn parts(seconds: i64) -> Parts {
    let total = seconds.max(0);
    Parts {
        total,
        after_year: remainder(total, YEAR),
        after_day: remainder(total, DAY),
        after_hour: remainder(total, HOUR),
        after_minute: remainder(total, MINUTE),
    }
}

#[must_use]
pub fn clock(seconds: i64) -> String {
    let time = parts(seconds);
    let days = quotient(time.total, DAY);
    let hours = quotient(time.after_day, HOUR);
    let minutes = quotient(time.after_hour, MINUTE);
    let secs = time.after_minute;
    let mut out = String::with_capacity(16);
    if days > 0 {
        let _ = write!(out, "{days}d {hours}:{minutes:02}:{secs:02}");
    } else if hours > 0 {
        let _ = write!(out, "{hours}:{minutes:02}:{secs:02}");
    } else {
        let _ = write!(out, "{minutes}:{secs:02}");
    }
    out
}

#[must_use]
pub fn human(seconds: i64) -> String {
    let time = parts(seconds);
    let years = quotient(time.total, YEAR);
    let days = quotient(time.after_year, DAY);
    let hours = quotient(time.after_day, HOUR);
    let minutes = quotient(time.after_hour, MINUTE);
    let secs = time.after_minute;

    let mut out = String::with_capacity(24);
    for (value, unit) in [
        (years, 'y'),
        (days, 'd'),
        (hours, 'h'),
        (minutes, 'm'),
        (secs, 's'),
    ] {
        push_part(&mut out, value, unit);
    }
    if out.is_empty() { "0s".to_owned() } else { out }
}

fn push_part(out: &mut String, value: i64, unit: char) {
    if value <= 0 {
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    let _ = write!(out, "{value}{unit}");
}

/// The single unit the launcher rows show, rounded to that unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Coarse {
    Minutes(i64),
    Hours(i64),
    Days(i64),
    Years(i64),
}

impl Coarse {
    pub(super) fn of(seconds: i64) -> Self {
        let total = seconds.max(0);
        if total >= DAY {
            return Self::days(total);
        }
        if total >= HOUR {
            return Self::hours(total);
        }
        let minutes = round_seconds_to_units(total, MINUTE).max(1);
        if minutes >= 60 {
            return Self::Hours(1);
        }
        Self::Minutes(minutes)
    }

    fn days(total: i64) -> Self {
        let days = round_seconds_to_units(total, DAY);
        if days >= 365 {
            return Self::Years(round_seconds_to_units(days, 365));
        }
        Self::Days(days)
    }

    fn hours(total: i64) -> Self {
        let hours = round_seconds_to_units(total, HOUR);
        if hours >= 24 {
            return Self::Days(1);
        }
        Self::Hours(hours)
    }

    pub(super) fn of_ms(milliseconds: i64) -> Self {
        let total = milliseconds.max(0);
        if total > WITHIN_A_DAY_MS {
            return Self::days_ms(total);
        }
        if total > HOUR.saturating_sub(1).saturating_mul(1_000) {
            return Self::hours_ms(total);
        }
        let minutes = round_milliseconds_to_units(total, MINUTE).max(1);
        if minutes >= 60 {
            return Self::Hours(1);
        }
        Self::Minutes(minutes)
    }

    /// Days, or years once the rounded count reaches one.
    fn days_ms(total: i64) -> Self {
        let days = round_milliseconds_to_units(total, DAY);
        if days >= 365 {
            return Self::Years(round_seconds_to_units(days, 365));
        }
        Self::Days(days)
    }

    /// Hours, or a single day once the rounded count reaches one.
    fn hours_ms(total: i64) -> Self {
        let hours = round_milliseconds_to_units(total, HOUR);
        if hours >= 24 {
            return Self::Days(1);
        }
        Self::Hours(hours)
    }
}

/// Launcher form: the nearest whole unit, such as 4h, 30m, or 1m.
#[must_use]
pub fn approx(seconds: i64) -> String {
    match Coarse::of(seconds) {
        Coarse::Minutes(value) => format!("{value}m"),
        Coarse::Hours(value) => format!("{value}h"),
        Coarse::Days(value) => format!("{value}d"),
        Coarse::Years(value) => format!("{value}y"),
    }
}

/// Rounds a second value to the nearest whole `unit_seconds`.
fn round_seconds_to_units(value_seconds: i64, unit_seconds: i64) -> i64 {
    quotient(
        value_seconds.saturating_add(quotient(unit_seconds, 2)),
        unit_seconds,
    )
}

/// Rounds any subsecond remainder up to a whole second, then rounds to the
/// nearest whole `unit_seconds`.
fn round_milliseconds_to_units(milliseconds: i64, unit_seconds: i64) -> i64 {
    let unit = unit_seconds.saturating_mul(1_000);
    quotient(
        milliseconds
            .saturating_add(999)
            .saturating_add(quotient(unit, 2)),
        unit,
    )
}

/// The time the bar widget and the panel rows show, rounded into the two
/// largest units it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Detailed {
    Minutes(i64),
    Hours(i64, i64),
    Days(i64, i64),
    Weeks(i64, i64),
    Months(i64, i64),
    Years(i64, i64),
}

impl Detailed {
    fn of(seconds: i64) -> Self {
        let total = seconds.max(0);
        // The larger units only matter once the smaller rounded count reaches
        // them, so each rounding runs only when the branch that reads it can
        // be taken. A dummy zero below the branch it guards yields the same
        // variant the full triple would.
        let minutes = round_seconds_to_units(total, MINUTE);
        if minutes < 60 {
            return Self::from_units(minutes, 0, 0);
        }
        let hours = round_seconds_to_units(total, HOUR);
        if hours < 24 {
            return Self::from_units(minutes, hours, 0);
        }
        Self::from_units(minutes, hours, round_seconds_to_units(total, DAY))
    }

    pub(super) fn of_ms(milliseconds: i64) -> Self {
        let total = milliseconds.max(0);
        let minutes = round_milliseconds_to_units(total, MINUTE);
        if minutes < 60 {
            return Self::from_units(minutes, 0, 0);
        }
        let hours = round_milliseconds_to_units(total, HOUR);
        if hours < 24 {
            return Self::from_units(minutes, hours, 0);
        }
        Self::from_units(
            minutes,
            hours,
            round_milliseconds_to_units(total, DAY),
        )
    }
    fn from_units(minutes: i64, hours: i64, days: i64) -> Self {
        if days >= quotient(YEAR, DAY) {
            let years = quotient(days, quotient(YEAR, DAY));
            let months = quotient(
                remainder(days, quotient(YEAR, DAY)),
                quotient(MONTH, DAY),
            );
            return Self::Years(years, months);
        }
        if days >= quotient(MONTH, DAY) {
            let months = quotient(days, quotient(MONTH, DAY));
            let weeks = quotient(
                remainder(days, quotient(MONTH, DAY)),
                quotient(WEEK, DAY),
            );
            return Self::Months(months, weeks);
        }
        if days >= quotient(WEEK, DAY) {
            return Self::Weeks(
                quotient(days, quotient(WEEK, DAY)),
                remainder(days, quotient(WEEK, DAY)),
            );
        }
        if hours >= 24 {
            return Self::Days(quotient(hours, 24), remainder(hours, 24));
        }
        let visible_minutes = minutes.max(1);
        if visible_minutes >= 60 {
            return Self::Hours(
                quotient(visible_minutes, MINUTE),
                remainder(visible_minutes, MINUTE),
            );
        }
        Self::Minutes(visible_minutes)
    }
}

/// Bar and panel form with the next smaller unit, such as 1h 5m or 1d 3h.
#[must_use]
pub fn approx_detailed(seconds: i64) -> String {
    detailed_text(Detailed::of(seconds))
}

fn detailed_text(time: Detailed) -> String {
    match time {
        Detailed::Minutes(value) => format!("{value}m"),
        Detailed::Hours(hours, minutes) => {
            two_units((hours, "h"), (minutes, "m"))
        }
        Detailed::Days(days, hours) => two_units((days, "d"), (hours, "h")),
        Detailed::Weeks(weeks, days) => two_units((weeks, "w"), (days, "d")),
        Detailed::Months(months, weeks) => {
            two_units((months, "mo"), (weeks, "w"))
        }
        Detailed::Years(years, months) => {
            two_units((years, "y"), (months, "mo"))
        }
    }
}

fn two_units(first: (i64, &str), second: (i64, &str)) -> String {
    let (first_value, first_unit) = first;
    let (second_value, second_unit) = second;
    if second_value > 0 {
        format!("{first_value}{first_unit} {second_value}{second_unit}")
    } else {
        format!("{first_value}{first_unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duration::{approx_detailed_token_ms, approx_token_ms};

    #[test]
    fn clock_formats_largest_unit() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65), "1:05");
        assert_eq!(clock(3_900), "1:05:00");
        assert_eq!(clock(90_061), "1d 1:01:01");
        assert_eq!(clock(YEAR + 90_061), "366d 1:01:01");
        assert_eq!(clock(-5), "0:00");
    }

    #[test]
    fn human_lists_each_unit() {
        assert_eq!(human(0), "0s");
        assert_eq!(human(3_900), "1h 5m");
        assert_eq!(human(YEAR), "1y");
        assert_eq!(human(90_061), "1d 1h 1m 1s");
        assert_eq!(human(YEAR + 90_061), "1y 1d 1h 1m 1s");
    }

    #[test]
    fn approx_rounds_to_nearest_unit() {
        assert_eq!(approx(0), "1m");
        assert_eq!(approx(59), "1m");
        assert_eq!(approx(90), "2m");
        assert_eq!(approx(3_599), "1h");
        assert_eq!(approx(3_600), "1h");
        assert_eq!(approx(86_399), "1d");
        assert_eq!(approx(90_000), "1d");
        assert_eq!(approx(400 * DAY), "1y");
    }

    #[test]
    fn approx_detailed_shows_two_largest_units() {
        assert_eq!(approx(3_900), "1h");
        assert_eq!(approx(5_400), "2h");
        assert_eq!(approx(36 * HOUR), "2d");
        assert_eq!(approx(364 * DAY + 12 * HOUR), "1y");
        assert_eq!(approx_token_ms(5_400_000), 4_000_002);

        assert_eq!(approx_detailed(3_900), "1h 5m");
        assert_eq!(approx_detailed(84_600), "1d");
        assert_eq!(approx_detailed(DAY + 3 * HOUR + 2 * MINUTE), "1d 3h");
        assert_eq!(approx_detailed(WEEK + 3 * DAY), "1w 3d");
        assert_eq!(approx_detailed(MONTH + 2 * WEEK), "1mo 2w");
        assert_eq!(approx_detailed(YEAR + 8 * MONTH), "1y 8mo");

        assert_ne!(
            approx_detailed_token_ms(3_900_000),
            approx_detailed_token_ms(5_400_000)
        );
        assert_ne!(
            approx_detailed_token_ms((DAY + 3 * HOUR) * 1_000),
            approx_detailed_token_ms((DAY + 4 * HOUR) * 1_000)
        );
        assert_ne!(
            approx_detailed_token_ms(WEEK * 1_000),
            approx_detailed_token_ms((WEEK + DAY) * 1_000)
        );
        assert_ne!(
            approx_detailed_token_ms(MONTH * 1_000),
            approx_detailed_token_ms((MONTH + WEEK) * 1_000)
        );
        assert_ne!(
            approx_detailed_token_ms(YEAR * 1_000),
            approx_detailed_token_ms((YEAR + MONTH) * 1_000)
        );
    }
}
