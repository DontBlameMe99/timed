//! Duration parsing and formatting.
//!
//! Units: y (365 days), d, h, m, s. Units may appear in any order and may
//! repeat. Numbers can be decimals with `.` or `,`, and the total rounds to
//! the nearest second. A bare number after a unit takes the next smaller
//! unit, so 1h5 is 1 hour 5 minutes and 1s4h is 1 second 4 hours. A lone
//! number means minutes.

use std::fmt::Write;

use crate::math::{quotient, remainder};

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
const MONTH: i64 = 30 * DAY;
const YEAR: i64 = 365 * DAY;
const MAX_SECONDS: i64 = 100 * YEAR;

const FRACTION_SCALE: i128 = 1_000_000_000_000_000_000;
const HALF_SCALE: i128 = 500_000_000_000_000_000;

const fn unit_seconds(unit: char) -> Option<i64> {
    match unit {
        'y' => Some(YEAR),
        'd' => Some(DAY),
        'h' => Some(HOUR),
        'm' => Some(MINUTE),
        's' => Some(1),
        _ => None,
    }
}

const fn next_unit(unit: char) -> Option<char> {
    match unit {
        'y' => Some('d'),
        'd' => Some('h'),
        'h' => Some('m'),
        'm' => Some('s'),
        _ => None,
    }
}

/// A number scaled by `FRACTION_SCALE`, so eighteen decimals fit exactly.
struct Number {
    scaled: i128,
}

#[must_use]
pub fn parse(input: &str) -> Option<i64> {
    let bytes = input.as_bytes();
    let mut index: usize = 0;
    let mut total: i128 = 0;
    let mut last = None;
    while let Some(&byte) = bytes.get(index) {
        if byte.is_ascii_whitespace() {
            index = index.saturating_add(1);
            continue;
        }
        let value = read_number(bytes, &mut index)?;
        let (unit, next) = match unit_at(bytes, index) {
            Some(found) => found,
            None => (
                match last {
                    Some(previous) => next_unit(previous)?,
                    None => 'm',
                },
                index,
            ),
        };
        index = next;
        total = total.checked_add(
            value.scaled.checked_mul(i128::from(unit_seconds(unit)?))?,
        )?;
        last = Some(unit);
    }

    let seconds = total.checked_add(HALF_SCALE)?.checked_div(FRACTION_SCALE)?;
    if seconds <= 0 || seconds > i128::from(MAX_SECONDS) {
        return None;
    }
    i64::try_from(seconds).ok()
}

const fn is_separator(byte: u8) -> bool {
    byte == b'.' || byte == b','
}

fn read_number(bytes: &[u8], index: &mut usize) -> Option<Number> {
    let mut whole: i128 = 0;
    let mut seen = false;
    while let Some(&byte) = bytes.get(*index) {
        if byte.is_ascii_whitespace() {
            *index = index.saturating_add(1);
        } else if byte.is_ascii_digit() {
            let digit = i128::from(byte.saturating_sub(b'0'));
            whole = whole.checked_mul(10)?.checked_add(digit)?;
            seen = true;
            *index = index.saturating_add(1);
        } else {
            break;
        }
    }
    let separator = bytes.get(*index).copied().is_some_and(is_separator);
    let (fraction, factor) = if separator {
        let (fraction, factor) = read_fraction(bytes, index)?;
        if bytes.get(*index).copied().is_some_and(is_separator) {
            return None;
        }
        (fraction, factor)
    } else {
        if !seen {
            return None;
        }
        (0, FRACTION_SCALE)
    };

    Some(Number {
        scaled: whole
            .checked_mul(FRACTION_SCALE)?
            .checked_add(fraction.checked_mul(factor)?)?,
    })
}

/// Reads up to eighteen decimals as a fraction of a unit, with the factor that
/// scales it to `FRACTION_SCALE`.
fn read_fraction(bytes: &[u8], index: &mut usize) -> Option<(i128, i128)> {
    let mut at = index.saturating_add(1);
    let mut fraction: i128 = 0;
    let mut factor = FRACTION_SCALE;
    let mut seen = false;
    while let Some(&byte) = bytes.get(at) {
        let Some(digit) = byte
            .is_ascii_digit()
            .then(|| i128::from(byte.saturating_sub(b'0')))
        else {
            break;
        };
        seen = true;
        if factor > 1 {
            fraction = fraction.checked_mul(10)?.checked_add(digit)?;
            factor = factor.checked_div(10)?;
        }
        at = at.saturating_add(1);
    }
    if !seen {
        return None;
    }
    *index = at;
    Some((fraction, factor))
}

fn unit_at(bytes: &[u8], index: usize) -> Option<(char, usize)> {
    let mut at = index;
    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at = at.saturating_add(1);
    }
    let byte = *bytes.get(at)?;
    let unit = byte.to_ascii_lowercase() as char;
    unit_seconds(unit).map(|_| (unit, at.saturating_add(1)))
}

/// Splits launcher or IPC text into a duration and an optional message.
/// The whole text wins when it parses as a duration, so spaced formats still
/// work. Otherwise the first word is the duration and the rest is the message.
#[must_use]
pub fn split(text: &str) -> Option<(i64, Option<String>)> {
    let input = text.trim();
    if input.is_empty() {
        return None;
    }
    let end = input
        .bytes()
        .position(|byte: u8| byte.is_ascii_whitespace())
        .unwrap_or(input.len());
    if end == input.len() {
        return parse(input).map(|seconds| (seconds, None));
    }
    let rest = input[end..].trim();
    let continues = continues_duration(rest);
    if continues && let Some(seconds) = parse(input) {
        return Some((seconds, None));
    }
    let seconds = parse(&input[..end])?;
    let message = (!rest.is_empty()).then(|| rest.to_owned());
    Some((seconds, message))
}

fn continues_duration(text: &str) -> bool {
    text.as_bytes().first().copied().is_some_and(|byte| {
        byte.is_ascii_digit()
            || is_separator(byte)
            || matches!(
                byte.to_ascii_lowercase(),
                b'y' | b'd' | b'h' | b'm' | b's'
            )
    })
}

/// Clamped total and the remainders left after each larger unit is removed.
fn parts(seconds: i64) -> [i64; 5] {
    let total = seconds.max(0);
    [
        total,
        remainder(total, YEAR),
        remainder(total, DAY),
        remainder(total, HOUR),
        remainder(total, MINUTE),
    ]
}

#[must_use]
pub fn clock(seconds: i64) -> String {
    let [total, _, after_day, after_hour, after_minute] = parts(seconds);
    let days = quotient(total, DAY);
    let hours = quotient(after_day, HOUR);
    let minutes = quotient(after_hour, MINUTE);
    let secs = after_minute;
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
    let [total, after_year, after_day, after_hour, after_minute] =
        parts(seconds);
    let years = quotient(total, YEAR);
    let days = quotient(after_year, DAY);
    let hours = quotient(after_day, HOUR);
    let minutes = quotient(after_hour, MINUTE);
    let secs = after_minute;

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

/// The single unit the bar shows, rounded to that unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coarse {
    Minutes(i64),
    Hours(i64),
    Days(i64),
    Years(i64),
}

impl Coarse {
    fn of(seconds: i64) -> Self {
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

    fn of_ms(milliseconds: i64) -> Self {
        let total = milliseconds.max(0);
        if total > DAY.saturating_sub(1).saturating_mul(1_000) {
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

/// Coarse form for the bar: the nearest whole unit, such as 4h, 30m, or 1m.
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

/// Allocation-free identity of the string `approx` would return. Render
/// caches use it to tell when the coarse countdown actually moves.
#[must_use]
pub fn approx_token(seconds: i64) -> u64 {
    coarse_token(Coarse::of(seconds))
}

/// Allocation-free identity of `approx` for a remaining millisecond value.
#[must_use]
pub fn approx_token_ms(milliseconds: i64) -> u64 {
    coarse_token(Coarse::of_ms(milliseconds))
}

fn coarse_token(coarse: Coarse) -> u64 {
    match coarse {
        Coarse::Years(value) => 1_000_000_u64.saturating_add(as_u64(value)),
        Coarse::Days(value) => 2_000_000_u64.saturating_add(as_u64(value)),
        Coarse::Hours(value) => 4_000_000_u64.saturating_add(as_u64(value)),
        Coarse::Minutes(value) => 6_000_000_u64.saturating_add(as_u64(value)),
    }
}

/// The bar time rounded into the two largest units it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detailed {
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
        Self::from_units(
            round_seconds_to_units(total, MINUTE),
            round_seconds_to_units(total, HOUR),
            round_seconds_to_units(total, DAY),
        )
    }

    fn of_ms(milliseconds: i64) -> Self {
        let total = milliseconds.max(0);
        Self::from_units(
            round_milliseconds_to_units(total, MINUTE),
            round_milliseconds_to_units(total, HOUR),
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

/// Bar form with the next smaller unit, such as 1h 5m or 1d 3h.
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

/// Milliseconds until the detailed countdown text changes, if it changes before
/// the timer expires.
#[must_use]
pub(crate) fn next_detailed_change_ms(remaining_ms: i64) -> Option<i64> {
    let clamped_remaining_ms = remaining_ms.max(0);
    let current = Detailed::of_ms(clamped_remaining_ms);
    let token = detailed_token(current);
    if clamped_remaining_ms == 0 || detailed_token(Detailed::of_ms(0)) == token
    {
        return None;
    }

    if let Some(boundary) = detailed_change_boundary(current)
        && boundary < clamped_remaining_ms
        && detailed_token(Detailed::of_ms(boundary)) != token
        && detailed_token(Detailed::of_ms(boundary.saturating_add(1))) == token
    {
        return Some(clamped_remaining_ms.saturating_sub(boundary));
    }

    Some(search_detailed_change_ms(clamped_remaining_ms, token))
}

fn detailed_change_boundary(time: Detailed) -> Option<i64> {
    let (units, unit_ms) = match time {
        Detailed::Minutes(value) if value > 1 => (value, MINUTE * 1_000),
        Detailed::Minutes(_) => return None,
        Detailed::Hours(hours, minutes) => {
            (hours.checked_mul(60)?.checked_add(minutes)?, MINUTE * 1_000)
        }
        Detailed::Days(days, hours) => {
            (days.checked_mul(24)?.checked_add(hours)?, HOUR * 1_000)
        }
        Detailed::Weeks(weeks, days) => {
            (weeks.checked_mul(7)?.checked_add(days)?, DAY * 1_000)
        }
        Detailed::Months(months, weeks) => (
            months.checked_mul(30)?.checked_add(weeks.checked_mul(7)?)?,
            DAY * 1_000,
        ),
        Detailed::Years(years, months) => (
            years
                .checked_mul(365)?
                .checked_add(months.checked_mul(30)?)?,
            DAY * 1_000,
        ),
    };
    units
        .checked_mul(unit_ms)?
        .checked_sub(unit_ms.checked_div(2)?.checked_add(1_000)?)
}

fn search_detailed_change_ms(remaining: i64, token: u64) -> i64 {
    let mut step = 1;
    while step < remaining
        && detailed_token(Detailed::of_ms(remaining.saturating_sub(step)))
            == token
    {
        step = step.saturating_mul(2);
    }
    let mut high = step.min(remaining);
    let mut low = quotient(step, 2);
    while low.saturating_add(1) < high {
        let middle = low.saturating_add(quotient(high.saturating_sub(low), 2));
        if detailed_token(Detailed::of_ms(remaining.saturating_sub(middle)))
            == token
        {
            low = middle;
        } else {
            high = middle;
        }
    }
    high
}

/// Allocation-free identity of `approx_detailed` for milliseconds.
#[must_use]
pub fn approx_detailed_token_ms(milliseconds: i64) -> u64 {
    detailed_token(Detailed::of_ms(milliseconds))
}

fn detailed_token(time: Detailed) -> u64 {
    match time {
        Detailed::Minutes(value) => 6_000_000_u64.saturating_add(as_u64(value)),
        Detailed::Hours(hours, minutes) => 4_000_000_u64
            .saturating_add(as_u64(hours).saturating_mul(60))
            .saturating_add(as_u64(minutes)),
        Detailed::Days(days, hours) => 3_000_000_u64
            .saturating_add(as_u64(days).saturating_mul(24))
            .saturating_add(as_u64(hours)),
        Detailed::Weeks(weeks, days) => 2_400_000_u64
            .saturating_add(as_u64(weeks).saturating_mul(7))
            .saturating_add(as_u64(days)),
        Detailed::Months(months, weeks) => 2_200_000_u64
            .saturating_add(as_u64(months).saturating_mul(100))
            .saturating_add(as_u64(weeks)),
        Detailed::Years(years, months) => 1_000_000_u64
            .saturating_add(as_u64(years).saturating_mul(100))
            .saturating_add(as_u64(months)),
    }
}

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_documented_forms() {
        assert_eq!(parse("5"), Some(300));
        assert_eq!(parse("1h5"), Some(3_900));
        assert_eq!(parse("1m5"), Some(65));
        assert_eq!(parse("3h20m10s"), Some(12_010));
        assert_eq!(parse("1s4h"), Some(14_401));
        assert_eq!(parse("4s10h3m"), Some(36_184));
        assert_eq!(parse("1h 5m"), Some(3_900));
        assert_eq!(parse("1y"), Some(YEAR));
        assert_eq!(parse("1y2y"), Some(94_608_000));
        assert_eq!(parse("100y"), Some(3_153_600_000));
    }

    #[test]
    fn parse_accepts_decimal_units() {
        assert_eq!(parse("2.193h"), Some(7_895));
        assert_eq!(parse("2,193h"), Some(7_895));
        assert_eq!(parse("2,19h"), Some(7_884));
        assert_eq!(parse("2h2.5m"), Some(7_350));
        assert_eq!(parse("1h2,5m"), Some(3_750));
        assert_eq!(parse("1.5h"), Some(5_400));
        assert_eq!(parse("0.5m"), Some(30));
        assert_eq!(parse(".5h"), Some(1_800));
        assert_eq!(parse(",5h"), Some(1_800));
        assert_eq!(parse("1.5"), Some(90));
        assert_eq!(parse("1.5s"), Some(2));
        assert_eq!(parse("1.4s"), Some(1));
        assert_eq!(parse("2.5 m"), Some(150));
        assert_eq!(parse("1.5h2,5m"), Some(5_550));
        assert_eq!(parse("1.5 2"), Some(92));
        assert_eq!(parse("1h.5m"), Some(3_630));
        assert_eq!(parse("0.0000000159y"), Some(1));
        assert_eq!(parse("0.0000000158y"), None);
    }

    #[test]
    fn parse_rejects_broken_decimals() {
        for input in
            ["1.h", "1,h", ".", ",", "1..5h", "1,,5h", "1.5.5h", "1,5,5h"]
        {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn parse_rejects_bad_input() {
        for input in ["", "abc", "0", "1x", "1s5", "101y"] {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn split_separates_duration_from_message() {
        assert_eq!(split("1h 5m"), Some((3_900, None)));
        assert_eq!(
            split("3h2s something I want"),
            Some((10_802, Some("something I want".to_owned())))
        );
        assert_eq!(
            split("30 walk the dog"),
            Some((1_800, Some("walk the dog".to_owned())))
        );
        assert_eq!(split("1h5 30"), Some((35_400, None)));
        assert_eq!(split(""), None);
        assert_eq!(split("nope"), None);
    }

    #[test]
    fn split_accepts_decimal_durations_and_messages() {
        assert_eq!(split("2.193h"), Some((7_895, None)));
        assert_eq!(split("2,19h"), Some((7_884, None)));
        assert_eq!(split("2h2.5m"), Some((7_350, None)));
        assert_eq!(
            split("2.193h wake up"),
            Some((7_895, Some("wake up".to_owned())))
        );
        assert_eq!(
            split("2,19h wake up"),
            Some((7_884, Some("wake up".to_owned())))
        );
        assert_eq!(
            split("1.5 walk the dog"),
            Some((90, Some("walk the dog".to_owned())))
        );
        assert_eq!(split("1h .5m"), Some((3_630, None)));
        assert_eq!(split("1h ,5m"), Some((3_630, None)));
    }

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

    #[test]
    fn approx_token_tells_apart_what_approx_shows() {
        let token = |seconds| approx_token(seconds);
        assert_ne!(token(0), token(90));
        assert_eq!(token(90), token(120));
        assert_ne!(token(3_000), token(3_600));
        assert_eq!(token(86_399), token(86_400));
        assert_ne!(token(90_000), token(400 * DAY));
    }
    fn reference_split(text: &str) -> Option<(i64, Option<String>)> {
        let input = text.trim();
        if input.is_empty() {
            return None;
        }
        if let Some(seconds) = parse(input) {
            return Some((seconds, None));
        }
        let end = input
            .find(|character: char| character.is_ascii_whitespace())
            .unwrap_or(input.len());
        let seconds = parse(&input[..end])?;
        let rest = input[end..].trim();
        let message = (!rest.is_empty()).then(|| rest.to_owned());
        Some((seconds, message))
    }

    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test enumerates short combinations of duration tokens"
    )]
    fn split_matches_the_whole_text_first_rule() {
        let pieces = ["1", "5", "h", "m", "s", "x", " ", "  "];
        let mut cases = Vec::new();
        for first in pieces {
            for second in pieces {
                for third in pieces {
                    for fourth in pieces {
                        cases.push(format!("{first}{second}{third}{fourth}"));
                    }
                }
            }
        }
        for text in cases {
            assert_eq!(split(&text), reference_split(&text), "{text}");
        }
    }

    #[expect(
        clippy::excessive_nesting,
        reason = "the test checks every millisecond around each unit boundary"
    )]
    #[test]
    fn millisecond_tokens_match_rounded_seconds() {
        for seconds in [
            0,
            1,
            29,
            30,
            59,
            60,
            3_569,
            3_570,
            3_599,
            3_600,
            HOUR.saturating_mul(24).saturating_sub(1),
            HOUR.saturating_mul(24),
            DAY.saturating_mul(365).saturating_sub(1),
            DAY.saturating_mul(365),
            MAX_SECONDS,
        ] {
            for offset in 0..1_000 {
                let milliseconds =
                    seconds.saturating_mul(1_000).saturating_add(offset);
                let rounded_seconds =
                    seconds.saturating_add(i64::from(offset != 0));
                assert_eq!(
                    approx_token_ms(milliseconds),
                    approx_token(rounded_seconds)
                );
            }
        }
        for milliseconds in [
            0,
            1,
            29_999,
            30_000,
            30_001,
            3_569_999,
            3_570_000,
            HOUR.saturating_mul(1_000).saturating_sub(1),
            HOUR.saturating_mul(1_000),
            DAY.saturating_mul(1_000).saturating_sub(1),
            DAY.saturating_mul(1_000),
        ] {
            let seconds = quotient(milliseconds, 1_000)
                .saturating_add(i64::from(remainder(milliseconds, 1_000) != 0));
            assert_eq!(approx_token_ms(milliseconds), approx_token(seconds));
        }
    }
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test checks every candidate boundary"
    )]
    fn next_detailed_change_lands_on_the_visible_boundary() {
        for remaining in [
            0,
            1,
            29_999,
            30_000,
            30_001,
            89_999,
            90_000,
            90_001,
            1_799_001,
            3_599_999,
            3_600_000,
            86_399_000,
            86_399_001,
            DAY.saturating_mul(1_000),
            42 * DAY * 1_000,
            43 * DAY * 1_000,
            44 * DAY * 1_000,
            45 * DAY * 1_000,
            MAX_SECONDS.saturating_mul(1_000),
        ] {
            if let Some(delay) = next_detailed_change_ms(remaining) {
                assert!(delay > 0, "remaining {remaining}");
                let boundary = remaining.saturating_sub(delay);
                assert_ne!(
                    approx_detailed_token_ms(boundary),
                    approx_detailed_token_ms(remaining),
                    "remaining {remaining}"
                );
                assert_eq!(
                    approx_detailed_token_ms(boundary.saturating_add(1)),
                    approx_detailed_token_ms(remaining),
                    "remaining {remaining}"
                );
            }
        }
        for remaining in (0..=600_000).step_by(1_000) {
            if let Some(delay) = next_detailed_change_ms(remaining) {
                let boundary = remaining.saturating_sub(delay);
                assert_ne!(
                    approx_detailed_token_ms(boundary),
                    approx_detailed_token_ms(remaining),
                    "remaining {remaining}"
                );
            }
        }
    }
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test replays the countdown through every boundary"
    )]
    fn detailed_scheduling_visits_every_visible_change() {
        for seconds in [
            1,
            10,
            59,
            60,
            61,
            599,
            600,
            601,
            3_599,
            3_600,
            3_601,
            86_399,
            86_400,
            86_401,
            WEEK,
            42 * DAY,
            43 * DAY,
            44 * DAY,
            45 * DAY,
            MONTH,
            YEAR,
            MAX_SECONDS,
        ] {
            let mut remaining = seconds.saturating_mul(1_000);
            while let Some(delay) = next_detailed_change_ms(remaining) {
                assert!(delay > 0 && delay <= remaining, "seconds {seconds}");
                let boundary = remaining.saturating_sub(delay);
                assert_ne!(
                    approx_detailed_token_ms(boundary),
                    approx_detailed_token_ms(remaining),
                    "seconds {seconds}"
                );
                assert_eq!(
                    approx_detailed_token_ms(boundary.saturating_add(1)),
                    approx_detailed_token_ms(remaining),
                    "seconds {seconds}"
                );
                remaining = boundary;
            }
            if remaining > 0 {
                assert_eq!(
                    approx_detailed_token_ms(0),
                    approx_detailed_token_ms(remaining),
                    "missed a visible change for {seconds}s"
                );
            }
        }
    }
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test compares every boundary with the reference search"
    )]
    fn direct_detailed_boundary_matches_the_search() {
        let reference = |raw: i64| {
            let remaining = raw.max(0);
            let token = detailed_token(Detailed::of_ms(remaining));
            if remaining == 0 || detailed_token(Detailed::of_ms(0)) == token {
                None
            } else {
                Some(search_detailed_change_ms(remaining, token))
            }
        };
        for seconds in [
            1,
            59,
            60,
            61,
            299,
            300,
            3_599,
            3_600,
            3_601,
            82_799,
            82_800,
            86_399,
            86_400,
            86_401,
            7 * DAY,
            30 * DAY,
            365 * DAY,
            100 * YEAR,
            365 * YEAR + 30 * MONTH,
            i64::MAX - 1,
            i64::MAX,
        ] {
            for offset in -2_000..=2_000 {
                let remaining =
                    seconds.saturating_mul(1_000).saturating_add(offset);
                assert_eq!(
                    next_detailed_change_ms(remaining),
                    reference(remaining),
                    "remaining {remaining}"
                );
            }
        }
        let mut random = 0x4d59_5df4_d0f3_3173_u64;
        for _ in 0..20_000 {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let remaining =
                i64::try_from(random & u64::try_from(i64::MAX).unwrap_or(0))
                    .unwrap_or(0);
            assert_eq!(
                next_detailed_change_ms(remaining),
                reference(remaining),
                "remaining {remaining}"
            );
        }
    }
}
