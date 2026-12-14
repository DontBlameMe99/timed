use super::{DAY, HOUR, MAX_SECONDS, MINUTE, YEAR};
use crate::timer::bounded_message;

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

#[must_use]
pub fn split(text: &str) -> Option<(i64, Option<String>)> {
    let input = text.trim();
    if input.is_empty() {
        return None;
    }
    if let Some(seconds) = parse(input) {
        return Some((seconds, None));
    }
    let end = input
        .bytes()
        .position(|byte: u8| byte.is_ascii_whitespace())
        .unwrap_or(input.len());
    let seconds = parse(&input[..end])?;
    let rest = input[end..].trim();
    let message = (!rest.is_empty())
        .then(|| bounded_message(rest.to_owned()))
        .flatten();
    Some((seconds, message))
}

const fn is_separator(byte: u8) -> bool {
    byte == b'.' || byte == b','
}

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
        // Past eighteen decimals the exact tail no longer fits the
        // scale, and dropping a nonzero tail can round the total the
        // wrong way. Zero digits keep the value exact, so they pass.
        if factor == 1 && digit != 0 {
            return None;
        }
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
    fn parse_edges_split_and_rejects() {
        // The oracle property generates dot and comma decimals and rounding
        // cases in distribution. Leading-dot and ten-digit year fractions
        // sit outside its generator.
        assert_eq!(parse(".5h"), Some(1_800));
        assert_eq!(parse("0.0000000159y"), Some(1));
        assert_eq!(parse("0.0000000158y"), None);
        // A nonzero digit past the eighteenth decimal cannot round
        // exactly at this scale, so the input refuses instead of
        // rounding the wrong way. Trailing zeros stay exact.
        assert_eq!(parse("0.0000001109842719432y"), None);
        assert_eq!(parse(&format!("1.5{}s", "0".repeat(18))), Some(2));

        for input in [
            "1.h", "1,h", ".", ",", "1..5h", "1,,5h", "1.5.5h", "1,5,5h", "",
            "abc", "0", "1x", "1s5", "101y",
        ] {
            assert_eq!(parse(input), None, "{input}");
        }

        assert_eq!(split("1h 5m"), Some((3_900, None)));
        assert_eq!(split("1h .5m"), Some((3_630, None)));
        assert_eq!(
            split("3h2s something I want"),
            Some((10_802, Some("something I want".to_owned())))
        );
        assert_eq!(
            split("30 walk the dog"),
            Some((1_800, Some("walk the dog".to_owned())))
        );
        assert_eq!(
            split("1.5 walk the dog"),
            Some((90, Some("walk the dog".to_owned())))
        );
        // A message past the cap is cut at a character boundary, so the
        // timer still starts and no bridge line can outgrow the limit.
        let (_, message) =
            split(&format!("5m {}", "x".repeat(600))).expect("split");
        assert_eq!(message.expect("message").len(), 100);
        // Control characters never survive: each escaped to six JSON
        // bytes on the bridge line, past the cap's budget.
        let (_, message) = split("5m a\u{1}b\tc").expect("split");
        assert_eq!(message.expect("message"), "abc");
        let (_, message) = split("5m \u{1}\u{2}").expect("split");
        assert_eq!(message, None);
    }
}
