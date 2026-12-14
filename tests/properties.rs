use std::process::Command;

use proptest::prelude::*;
use proptest::{collection, option};
use timed::duration::{self, DAY};
use timed::timer::{self, Timer};
use timed::urgency::State;

const MAX_SECONDS: i64 = 100 * 365 * DAY;
const NOW: i64 = 1_800_000_000_000;

fn unit_seconds(unit: char) -> i64 {
    match unit.to_ascii_lowercase() {
        'y' => 365 * DAY,
        'd' => DAY,
        'h' => 3_600,
        'm' => 60,
        _ => 1,
    }
}

type Segment = (i64, Option<Vec<u32>>, bool, char, bool, bool);

fn segment() -> impl Strategy<Value = Segment> {
    (
        0_i64..300,
        option::of(collection::vec(0_u32..10, 1..=6)),
        any::<bool>(),
        prop::sample::select(vec![
            'y', 'd', 'h', 'm', 's', 'Y', 'D', 'H', 'M', 'S',
        ]),
        any::<bool>(),
        any::<bool>(),
    )
}

fn segment_text(segment: &Segment) -> (String, i128) {
    let (whole, fraction, comma, unit, upper, spaced) = segment;
    let mut text = whole.to_string();
    let mut scaled = i128::from(*whole).saturating_mul(1_000_000);
    if let Some(digits) = fraction {
        text.push(if *comma { ',' } else { '.' });
        let mut value: i128 = 0;
        for digit in digits {
            text.push_str(&digit.to_string());
            value = value.saturating_mul(10).saturating_add(i128::from(*digit));
        }
        let mut factor: i128 = 1;
        for _ in digits.len()..6 {
            factor = factor.saturating_mul(10);
        }
        scaled = scaled.saturating_add(value.saturating_mul(factor));
    }
    let cased = if *upper {
        unit.to_ascii_uppercase()
    } else {
        *unit
    };
    if *spaced {
        text.push(' ');
    }
    text.push(cased);
    let seconds = scaled.saturating_mul(i128::from(unit_seconds(cased)));
    (text, seconds)
}

fn oracle(segments: &[Segment]) -> Option<i64> {
    let total = segments
        .iter()
        .map(|segment| segment_text(segment).1)
        .fold(0_i128, i128::saturating_add);
    let rounded = total.saturating_add(500_000).checked_div(1_000_000)?;
    i64::try_from(rounded)
        .ok()
        .filter(|seconds| *seconds >= 1 && *seconds <= MAX_SECONDS)
}

fn timer(seconds: i64, ends_at: Option<i64>, paused: bool) -> Timer {
    Timer {
        id: "one".to_owned(),
        seconds,
        label: String::new(),
        message: None,
        paused,
        ends_at,
        paused_ms: None,
    }
}

fn ceil_seconds(milliseconds: i64) -> i64 {
    let value = i128::from(milliseconds.max(0));
    let seconds = value.saturating_add(999).checked_div(1_000).unwrap_or(0);
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

proptest! {
    #[test]
    fn parse_matches_the_exact_oracle(
        segments in collection::vec(segment(), 1..6),
    ) {
        let text: String = segments
            .iter()
            .map(|segment| segment_text(segment).0)
            .collect::<Vec<_>>()
            .join(" ");
        prop_assert_eq!(duration::parse(&format!("  {text}  ")), oracle(&segments));
    }

    #[test]
    fn parse_never_panics_and_stays_in_range(
        chars in collection::vec(
            "[0-9ydhmsYDHS.,xX \\t\\u{0}\\u{e9}]", 0..48,
        ),
    ) {
        let text: String = chars.into_iter().collect();
        if let Some(seconds) = duration::parse(&text) {
            prop_assert!((1..=MAX_SECONDS).contains(&seconds));
        }
    }

    #[test]
    fn detailed_tokens_match_their_strings(
        first in 0..=MAX_SECONDS.saturating_mul(1_000),
        second in 0..=MAX_SECONDS.saturating_mul(1_000),
    ) {
        prop_assert_eq!(
            duration::approx_detailed_token_ms(first)
                == duration::approx_detailed_token_ms(second),
            duration::approx_detailed(ceil_seconds(first))
                == duration::approx_detailed(ceil_seconds(second))
        );
    }

    /// The coarse token is the launcher rows' identity for `approx`, the way
    /// the detailed token is the bar and panel identity for
    /// `approx_detailed`. Both packed forms stay injective only inside
    /// `MAX_SECONDS`, which every creation path enforces.
    #[test]
    fn approx_tokens_match_their_strings(
        first in 0..=MAX_SECONDS.saturating_mul(1_000),
        second in 0..=MAX_SECONDS.saturating_mul(1_000),
    ) {
        prop_assert_eq!(
            duration::approx_token_ms(first) == duration::approx_token_ms(second),
            duration::approx(ceil_seconds(first))
                == duration::approx(ceil_seconds(second))
        );
    }

    /// `human` is the exact decomposition `parse` reads back: every
    /// accepted duration survives the round trip the launcher and panel
    /// labels rely on. Zero is excluded because `parse` refuses it.
    #[test]
    fn human_round_trips_through_parse(seconds in 1..=MAX_SECONDS) {
        prop_assert_eq!(
            duration::parse(&duration::human(seconds)),
            Some(seconds)
        );
    }

    #[test]
    fn remaining_is_never_negative(
        seconds in any::<i64>(),
        ends_at in option::of(any::<i64>()),
        remaining in option::of(any::<i64>()),
        paused in any::<bool>(),
        now in any::<i64>(),
    ) {
        let mut value = timer(seconds, ends_at, paused);
        value.paused_ms = remaining;
        let left = value.remaining_ms(now);
        prop_assert!(left >= 0);
        if paused {
            prop_assert_eq!(left, remaining.unwrap_or(0).max(0));
        }
        let seconds_left = value.remaining_seconds(now);
        if left <= i64::MAX.saturating_sub(999) {
            let expected = i128::from(left)
                .saturating_add(999)
                .checked_div(1_000)
                .unwrap_or(0);
            prop_assert_eq!(i128::from(seconds_left), expected);
        }
    }

    #[test]
    fn sort_orders_running_then_paused_by_what_is_left(
        entries in collection::vec(
            (any::<bool>(), 0_i64..10_000, 0_i64..10_000),
            0..24,
        ),
    ) {
        let mut timers: Vec<Timer> = entries
            .iter()
            .enumerate()
            .map(|(index, (paused, key, other))| {
                let mut value = timer(*other, Some(*key), *paused);
                value.id = index.to_string();
                value.paused_ms = Some(*other);
                value
            })
            .collect();
        let before: Vec<i64> = timers
            .iter()
            .map(|value| value.id.parse().unwrap_or(0))
            .collect();
        timer::sort(&mut timers);
        let mut after: Vec<i64> = timers
            .iter()
            .map(|value| value.id.parse().unwrap_or(0))
            .collect();
        let mut sorted_before = before;
        sorted_before.sort_unstable();
        after.sort_unstable();
        prop_assert_eq!(after, sorted_before);
        let keys: Vec<(bool, i64)> = timers
            .iter()
            .map(|value| {
                (
                    value.paused,
                    if value.paused {
                        value.paused_ms.unwrap_or(0)
                    } else {
                        value.ends_at.unwrap_or(0)
                    },
                )
            })
            .collect();
        let groups_sorted = keys.windows(2).all(|pair| {
            !pair[0].0 && pair[1].0 || pair[0].0 == pair[1].0 && pair[0].1 <= pair[1].1
        });
        prop_assert!(groups_sorted);
        let once = timers.clone();
        timer::sort(&mut timers);
        prop_assert_eq!(timers, once);
    }

    #[test]
    fn urgency_follows_the_twenty_and_fifty_percent_bands(
        seconds in 1..=100_000_i64,
        remaining_in in 0_i64..=100_000_000,
        paused in any::<bool>(),
    ) {
        let total = seconds.saturating_mul(1_000);
        let remaining = remaining_in.min(total);
        let mut value =
            timer(seconds, Some(NOW.saturating_add(total)), paused);
        value.paused_ms = Some(remaining);
        let expected = if paused {
            State::Paused
        } else if i128::from(remaining).saturating_mul(100)
            <= i128::from(total).saturating_mul(20)
        {
            State::Urgent
        } else if i128::from(remaining).saturating_mul(100)
            <= i128::from(total).saturating_mul(50)
        {
            State::Warning
        } else {
            State::Safe
        };
        let now = NOW.saturating_add(total).saturating_sub(remaining);
        prop_assert_eq!(State::of(&value, now), expected);
    }

}

#[test]
fn emit_without_its_arguments_fails_as_a_usage_error() {
    for args in [vec!["emit"], vec!["emit", "some-dir"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_timed"))
            .args(&args)
            .output()
            .expect("emit invocation");
        assert!(!output.status.success(), "{args:?} succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("emit needs"), "{args:?}: {stderr}");
    }
}
