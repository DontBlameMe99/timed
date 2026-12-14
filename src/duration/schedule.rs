use super::format::{Coarse, Detailed};
use super::{DAY, HOUR, MINUTE};
use crate::math::quotient;

#[must_use]
pub fn next_detailed_change_ms(remaining_ms: i64) -> Option<i64> {
    let clamped_remaining_ms = remaining_ms.max(0);
    let current = Detailed::of_ms(clamped_remaining_ms);
    let token = detailed_token(current);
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

fn as_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duration::{MAX_SECONDS, MONTH, WEEK, YEAR};

    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test replays the countdown through every boundary"
    )]
    fn tokens_tell_apart_visible_changes_and_scheduling_visits_them_all() {
        let token =
            |seconds: i64| approx_token_ms(seconds.saturating_mul(1_000));
        assert_ne!(token(0), token(90));
        assert_eq!(token(90), token(120));
        assert_ne!(token(3_000), token(3_600));
        assert_eq!(token(86_399), token(86_400));
        assert_ne!(token(90_000), token(400 * DAY));
        assert_eq!(approx_token_ms(89_500), token(90));
        assert_eq!(approx_token_ms(3_599_500), token(3_600));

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
            // Whole seconds and subsecond remainders both replay: the
            // boundary math must land exactly between the last millisecond
            // of the old text and the first of the new one.
            for offset in [0_i64, 1, 999] {
                let mut remaining =
                    seconds.saturating_mul(1_000).saturating_add(offset);
                while let Some(delay) = next_detailed_change_ms(remaining) {
                    assert!(
                        delay > 0 && delay <= remaining,
                        "seconds {seconds}"
                    );
                    let boundary = remaining.saturating_sub(delay);
                    assert_ne!(
                        approx_detailed_token_ms(boundary),
                        approx_detailed_token_ms(remaining),
                        "seconds {seconds} offset {offset}"
                    );
                    assert_eq!(
                        approx_detailed_token_ms(boundary.saturating_add(1)),
                        approx_detailed_token_ms(remaining),
                        "seconds {seconds} offset {offset}"
                    );
                    remaining = boundary;
                }
                if remaining > 0 {
                    assert_eq!(
                        approx_detailed_token_ms(0),
                        approx_detailed_token_ms(remaining),
                        "missed a visible change for {seconds}s offset {offset}"
                    );
                }
            }
        }
    }
}
