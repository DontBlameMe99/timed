//! When the widget's next pass is due.
//!
//! The bar repaints on the host's clock, so most passes find nothing new.
//! Rather than poll at a fixed rate, the widget asks for the delay after which
//! something it shows could move: the remaining time text, the urgency color,
//! or a step of the ring. This file picks that delay and keeps the request it
//! last sent, so the same interval is not pushed twice.

use noctalia_rs::Op;

use super::Widget;
use super::label::Config;
use super::ring::RING_STEPS;
use crate::timer::Timer;
use crate::urgency;

/// The shortest interval the host is asked for, so a fast timer cannot spin the
/// bar.
const MIN_INTERVAL_MS: i64 = 1_000;
/// How long a list without a running timer waits: a paused timer's text cannot
/// move on its own.
const IDLE_INTERVAL_MS: i64 = 60_000;
/// How long a hidden bar waits before it asks for the timer list again.
pub(super) const HIDDEN_INTERVAL_MS: i64 = 86_400_000;

/// Asks the host to wake the widget again in `ms`, once per change.
pub(super) fn set_interval(widget: &mut Widget, ms: i64, ops: &mut Vec<Op>) {
    if widget.interval == Some(ms) {
        return;
    }
    widget.interval = Some(ms);
    ops.push(Op::set_interval(ms.unsigned_abs()));
}

#[cfg(test)]
/// The unclamped delay until something drawn can move, or `None` when time
/// alone cannot move anything (no timer running). The render cache keeps
/// this as its deadline: before it passes, every drawn token is unchanged.
#[expect(
    clippy::too_many_arguments,
    reason = "the timer list, display settings, clock, and render mode"
)]
pub(super) fn raw_delay(
    timers: &[Timer],
    config: &Config,
    now: i64,
    fallback: bool,
) -> Option<i64> {
    use crate::duration;
    if !timers.iter().any(|timer| !timer.paused) {
        return None;
    }
    let mut delay = HIDDEN_INTERVAL_MS;
    let mut live = false;
    for timer in timers.iter().filter(|timer| !timer.paused) {
        let remaining = timer.remaining_ms(now);
        if remaining > 0 {
            live = true;
            delay = delay.min(remaining);
        }
        if let Some(next) = duration::next_detailed_change_ms(remaining) {
            delay = delay.min(next);
        }
    }
    if !live {
        // Every running timer already ended. Its text is stable, so report
        // no delay instead of waking every second until the service drops
        // it from the published list.
        return None;
    }
    Some(nearest_delay(delay, timers, config, now, fallback))
}

/// Whether any running timer still has time left. An already-ended timer
/// already reads its final text, so time alone cannot move it.
fn live_timers(timers: &[Timer], now: i64) -> bool {
    timers
        .iter()
        .any(|timer| !timer.paused && timer.remaining_ms(now) > 0)
}

/// The raw delay from the earliest flip instant a render cache already
/// recorded, instead of recomputing every timer's next change. The flip
/// instant is absolute, so subtracting the clock gives the same delay the
/// [`raw_delay`] loop would find for the timers it covers.
#[expect(
    clippy::too_many_arguments,
    reason = "the earliest flip, timer list, display settings, clock, and render mode"
)]
pub(super) fn raw_delay_from_earliest(
    earliest_flip: Option<i64>,
    timers: &[Timer],
    config: &Config,
    now: i64,
    fallback: bool,
) -> Option<i64> {
    if !live_timers(timers, now) {
        return None;
    }
    let delay =
        earliest_flip.map_or(HIDDEN_INTERVAL_MS, |at| at.saturating_sub(now));
    Some(nearest_delay(delay, timers, config, now, fallback))
}

/// Folds the nearest timer's ring step and urgency threshold into a delay
/// the per-timer changes already narrowed down.
#[expect(
    clippy::too_many_arguments,
    reason = "the delay so far, timer list, display settings, clock, and render mode"
)]
fn nearest_delay(
    mut delay: i64,
    timers: &[Timer],
    config: &Config,
    now: i64,
    fallback: bool,
) -> i64 {
    if let Some(nearest) = timers.first() {
        let remaining = nearest.remaining_ms(now);
        if config.colors.use_urgency
            && let Some(next) =
                urgency::next_threshold_change_ms(nearest, remaining)
        {
            delay = delay.min(next);
        }
        if config.show_progress
            && !fallback
            && let Some(next) =
                nearest.next_fraction_step_ms(remaining, RING_STEPS)
        {
            delay = delay.min(next);
        }
    }
    delay
}

/// The interval to ask the host for, from the raw delay. The hidden-idle
/// case never reaches here: its pass asks for the hidden interval directly.
pub(super) fn select_interval(raw: Option<i64>) -> i64 {
    raw.map_or(IDLE_INTERVAL_MS, |delay| {
        delay.clamp(MIN_INTERVAL_MS, HIDDEN_INTERVAL_MS)
    })
}
/// Milliseconds until the nearest timer's ring step changes.
pub(super) fn next_ring_change_ms(timer: &Timer, now: i64) -> Option<i64> {
    timer.next_fraction_step_ms(timer.remaining_ms(now), RING_STEPS)
}
#[cfg(test)]
mod tests {
    use std::slice;

    use super::*;
    use crate::urgency::Colors;
    use crate::widget::fixtures::running;

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "the fixture mirrors two independent widget settings"
    )]
    fn config(show_progress: bool, use_urgency: bool) -> Config {
        Config {
            show_text: true,
            show_count: true,
            show_progress,
            hide_when_idle: false,
            colors: Colors {
                use_urgency,
                ..Colors::defaults()
            },
        }
    }

    /// The interval a render pass asks for: the raw delay, clamped, with
    /// the hidden-idle case handled the way the old combined helper did.
    #[expect(
        clippy::too_many_arguments,
        reason = "the timer list, settings, clock, and render mode"
    )]
    fn next_interval(
        timers: &[Timer],
        config: &Config,
        now: i64,
        fallback: bool,
    ) -> i64 {
        if timers.is_empty() && config.hide_when_idle {
            return HIDDEN_INTERVAL_MS;
        }
        select_interval(raw_delay(timers, config, now, fallback))
    }

    #[test]
    fn interval_waits_for_the_next_visible_change() {
        let now: i64 = 1_800_000_000_000;
        let long = Timer {
            seconds: 86_400,
            ends_at: Some(now.saturating_add(86_400_000)),
            ..running()
        };
        assert_eq!(
            next_interval(
                slice::from_ref(&long),
                &config(true, true),
                now,
                false
            ),
            216_001
        );

        let short = Timer {
            seconds: 120,
            ends_at: Some(now.saturating_add(120_000)),
            ..running()
        };
        let timers = [long, short];
        assert_eq!(
            next_interval(&timers, &config(false, true), now, false),
            31_000
        );

        let mut paused = running();
        paused.paused = true;
        paused.ends_at = None;
        paused.paused_ms = Some(60_000);
        assert_eq!(
            next_interval(
                slice::from_ref(&paused),
                &config(true, true),
                now,
                false
            ),
            IDLE_INTERVAL_MS
        );

        let mut ended = running();
        ended.ends_at = Some(now.saturating_sub(1_000));
        assert_eq!(
            next_interval(
                slice::from_ref(&ended),
                &config(true, true),
                now,
                false
            ),
            IDLE_INTERVAL_MS,
            "an already-ended timer must not wake the widget every second"
        );

        let mut hidden = config(true, true);
        hidden.hide_when_idle = true;
        assert_eq!(next_interval(&[], &hidden, now, false), HIDDEN_INTERVAL_MS);
    }

    #[test]
    fn interval_tracks_urgency_only_when_it_changes_color() {
        let now = 1_000;
        let mut timer = running();
        timer.seconds = 300;
        timer.ends_at = Some(152_000);
        assert_eq!(
            next_interval(
                slice::from_ref(&timer),
                &config(false, true),
                now,
                false
            ),
            1_000
        );
        assert_eq!(
            next_interval(
                slice::from_ref(&timer),
                &config(false, false),
                now,
                false
            ),
            2_000
        );
    }

    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the test replays the ring through every quantized step"
    )]
    fn ring_scheduling_visits_every_quantization_step() {
        for seconds in [1_i64, 10, 59, 60, 61, 599, 600, 601, 3_600, 86_400] {
            let mut remaining = seconds.saturating_mul(1_000);
            let mut timer = Timer {
                seconds,
                ends_at: Some(remaining.saturating_add(1)),
                ..running()
            };
            while remaining > 0 {
                let step = timer.fraction_step_ms(remaining, RING_STEPS);
                let Some(delay) = timer
                    .next_fraction_step_ms(timer.remaining_ms(1), RING_STEPS)
                else {
                    break;
                };
                assert!(delay > 0 && delay <= remaining, "seconds {seconds}");
                let boundary = remaining.saturating_sub(delay);
                assert!(
                    timer.fraction_step_ms(boundary, RING_STEPS) < step,
                    "seconds {seconds}"
                );
                assert_eq!(
                    timer.fraction_step_ms(
                        boundary.saturating_add(1),
                        RING_STEPS
                    ),
                    step,
                    "seconds {seconds}"
                );
                remaining = boundary;
                timer.ends_at = Some(remaining.saturating_add(1));
            }
        }
    }

    /// The host must never be handed a zero or negative wake (#14, #36):
    /// whatever the timers and settings, the delay stays inside the clamp.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn next_interval_always_stays_inside_the_clamp() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let entry = (
            any::<i64>(),
            -100_000_i64..200_000_000,
            any::<bool>(),
            any::<i64>(),
        );
        let strategy = (
            collection::vec(entry, 0..8),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
        );
        TestRunner::default()
            .run(
                &strategy,
                |(entries, progress, urgency_on, hide, fallback)| {
                    let now: i64 = 1_800_000_000_000;
                    let timers: Vec<Timer> = entries
                        .iter()
                        .map(|(seconds, offset, paused, remaining)| {
                            let mut timer = running();
                            timer.seconds = *seconds;
                            timer.paused = *paused;
                            timer.ends_at = Some(now.saturating_add(*offset));
                            timer.paused_ms = Some(*remaining);
                            timer
                        })
                        .collect();
                    let mut settings = config(progress, urgency_on);
                    settings.hide_when_idle = hide;
                    let delay =
                        next_interval(&timers, &settings, now, fallback);
                    prop_assert!(
                        (MIN_INTERVAL_MS..=HIDDEN_INTERVAL_MS).contains(&delay),
                        "delay {delay}"
                    );
                    if timers.is_empty() && hide {
                        prop_assert_eq!(delay, HIDDEN_INTERVAL_MS);
                    } else if timers.iter().all(|timer| timer.paused) {
                        prop_assert_eq!(delay, IDLE_INTERVAL_MS);
                    }
                    Ok(())
                },
            )
            .expect("next interval property");
    }
}
