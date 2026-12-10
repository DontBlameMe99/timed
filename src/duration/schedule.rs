//! When the drawn countdown text changes next.
//!
//! The bar and the panel only re-render when the seconds they show move, so
//! they ask for the delay until the next visible change instead of polling.
//! The tokens are allocation-free identities of the drawn text: they answer
//! "does this still read the same?" without building three strings.

use super::format::{Coarse, Detailed};
use super::{DAY, HOUR, MINUTE};
use crate::math::quotient;

/// Milliseconds until the detailed countdown text changes, if it changes before
/// the timer expires.
#[must_use]
pub fn next_detailed_change_ms(remaining_ms: i64) -> Option<i64> {
    let clamped_remaining_ms = remaining_ms.max(0);
    let current = Detailed::of_ms(clamped_remaining_ms);
    let token = detailed_token(current);
    // Zero milliseconds reads as one minute, the smallest text there is.
    if clamped_remaining_ms == 0
        || detailed_token(Detailed::Minutes(1)) == token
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

/// Where the drawn text is expected to flip, worked out from the unit `time`
/// shows instead of by search. The caller checks it, because the guess is only
/// good while the text above and below it agree with `time`.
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

/// How long `remaining` keeps its drawn text: gallop outwards, then bisect the
/// step that straddles the change. The caller only asks when zero milliseconds
/// reads differently, so the gallop always stops within `remaining`.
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

/// Allocation-free identity of `approx_detailed` for milliseconds. Injective
/// only while the value stays within `MAX_SECONDS`, which every timer
/// creation path enforces.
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

/// Rounded unit counts are never negative, so a negative value can only mean
/// zero and must not gain a token of its own.
fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duration::{MAX_SECONDS, MONTH, WEEK, YEAR};
    use crate::math::remainder;

    #[test]
    fn approx_token_tells_apart_what_approx_shows() {
        let token = |seconds| approx_token(seconds);
        assert_ne!(token(0), token(90));
        assert_eq!(token(90), token(120));
        assert_ne!(token(3_000), token(3_600));
        assert_eq!(token(86_399), token(86_400));
        assert_ne!(token(90_000), token(400 * DAY));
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
