//! Reading a duration out of text.
//!
//! The launcher query, the IPC payload and the panel's new-timer field all
//! accept the documented unit shorthand plus an optional message.

use super::{DAY, HOUR, MAX_SECONDS, MINUTE, YEAR};

/// The units, largest first. A number without a unit takes the next smaller
/// one, and a lone number means minutes. Values are scaled by
/// `FRACTION_SCALE`, so eighteen decimals fit exactly.
const UNITS: [(char, i64); 5] = [
    ('y', YEAR),
    ('d', DAY),
    ('h', HOUR),
    ('m', MINUTE),
    ('s', 1),
];

const FRACTION_SCALE: i128 = 1_000_000_000_000_000_000;
const HALF_SCALE: i128 = 500_000_000_000_000_000;

fn unit_seconds(unit: char) -> Option<i64> {
    UNITS
        .iter()
        .find(|(name, _)| *name == unit)
        .map(|(_, seconds)| *seconds)
}

/// The unit a bare number takes after `unit`: the next smaller one.
fn next_unit(unit: char) -> Option<char> {
    let index = UNITS.iter().position(|(name, _)| *name == unit)?;
    UNITS.get(index.saturating_add(1)).map(|(name, _)| *name)
}

fn skip_whitespace(bytes: &[u8], mut index: usize) -> usize {
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index = index.saturating_add(1);
    }
    index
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
        let (unit, next) = unit_after_number(bytes, index, last)?;
        index = next;
        total = total
            .checked_add(value.checked_mul(i128::from(unit_seconds(unit)?))?)?;
        last = Some(unit);
    }

    let seconds = total.checked_add(HALF_SCALE)?.checked_div(FRACTION_SCALE)?;
    if seconds <= 0 || seconds > i128::from(MAX_SECONDS) {
        return None;
    }
    i64::try_from(seconds).ok()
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

/// Whether the rest of the text still looks like part of the same duration, so
/// `1h 5m` stays one duration while `30 walk the dog` splits after the first
/// word.
fn continues_duration(text: &str) -> bool {
    text.as_bytes().first().copied().is_some_and(|byte| {
        byte.is_ascii_digit()
            || is_separator(byte)
            || unit_seconds(byte.to_ascii_lowercase() as char).is_some()
    })
}

const fn is_separator(byte: u8) -> bool {
    byte == b'.' || byte == b','
}

/// The unit written after the number that ends at `index`, and the index just
/// past it. A bare number falls back to the next smaller unit, and a lone
/// number means minutes.
fn unit_after_number(
    bytes: &[u8],
    index: usize,
    last: Option<char>,
) -> Option<(char, usize)> {
    if let Some(found) = unit_at(bytes, index) {
        return Some(found);
    }
    let implicit = match last {
        Some(previous) => next_unit(previous)?,
        None => 'm',
    };
    Some((implicit, index))
}

fn read_number(bytes: &[u8], index: &mut usize) -> Option<i128> {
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

    whole
        .checked_mul(FRACTION_SCALE)?
        .checked_add(fraction.checked_mul(factor)?)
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
    let at = skip_whitespace(bytes, index);
    let byte = *bytes.get(at)?;
    let unit = byte.to_ascii_lowercase() as char;
    unit_seconds(unit).map(|_| (unit, at.saturating_add(1)))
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
    fn parse_rejects_bad_input() {
        for input in [
            "1.h", "1,h", ".", ",", "1..5h", "1,,5h", "1.5.5h", "1,5,5h", "",
            "abc", "0", "1x", "1s5", "101y",
        ] {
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
        assert_eq!(
            split("2.193h wake up"),
            Some((7_895, Some("wake up".to_owned())))
        );
        assert_eq!(
            split("1.5 walk the dog"),
            Some((90, Some("walk the dog".to_owned())))
        );
        assert_eq!(split("1h .5m"), Some((3_630, None)));
    }
}
