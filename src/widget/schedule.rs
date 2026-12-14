use noctalia_rs::Op;

use super::Widget;
use super::label::Config;
use super::ring::RING_STEPS;
use crate::timer::Timer;
use crate::urgency;

const MIN_INTERVAL_MS: i64 = 1_000;
const IDLE_INTERVAL_MS: i64 = 60_000;
pub(super) const HIDDEN_INTERVAL_MS: i64 = 86_400_000;

pub(super) fn set_interval(widget: &mut Widget, ms: i64, ops: &mut Vec<Op>) {
    if widget.interval == Some(ms) {
        return;
    }
    widget.interval = Some(ms);
    ops.push(Op::set_interval(ms.unsigned_abs()));
}

fn live_timers(timers: &[Timer], now: i64) -> bool {
    timers
        .iter()
        .any(|timer| !timer.paused && timer.remaining_ms(now) > 0)
}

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
            && !nearest.paused
            && let Some(next) =
                nearest.next_fraction_step_ms(remaining, RING_STEPS)
        {
            delay = delay.min(next);
        }
    }
    delay
}

pub(super) fn select_interval(raw: Option<i64>) -> i64 {
    raw.map_or(IDLE_INTERVAL_MS, |delay| {
        delay.clamp(MIN_INTERVAL_MS, HIDDEN_INTERVAL_MS)
    })
}
pub(super) fn next_ring_change_ms(timer: &Timer, now: i64) -> Option<i64> {
    timer.next_fraction_step_ms(timer.remaining_ms(now), RING_STEPS)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::fixtures::running;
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
}
