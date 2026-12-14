use noctalia_rs::Context;
use serde_json::Value;

use super::Widget;
use super::label::Config;
use super::ring::RING_STEPS;
use crate::duration;
use crate::redraw::{PublishedCache, Redraw};
use crate::timer::Timer;
use crate::urgency::{self, State};
#[derive(Default)]
pub(super) struct Memo {
    valid: bool,
    state: Option<Value>,
    config: Option<Value>,
    colors: Option<Value>,
    bar: Option<Value>,
    revision: Option<i64>,
    setting: Option<Value>,
    pub(super) timers: Vec<Timer>,
    redraw: Redraw<u64>,
    pub(super) flips: Vec<Flip>,
    pub(super) valid_until: Option<i64>,
    last_now: Option<i64>,
}

#[derive(Clone, Copy)]
pub(super) struct Flip {
    pub(super) token: u64,
    pub(super) at: i64,
    computed_at: i64,
    seconds: i64,
    ends_at: Option<i64>,
    paused_ms: Option<i64>,
    paused: bool,
}

impl Flip {
    /// Whether this flip was computed from the timer's own numbers, so a
    /// label or message change alone leaves it reusable.
    fn matches(self, timer: &Timer) -> bool {
        self.seconds == timer.seconds
            && self.ends_at == timer.ends_at
            && self.paused_ms == timer.paused_ms
            && self.paused == timer.paused
    }
}

impl Memo {
    pub(super) const fn invalidate(&mut self) {
        self.valid = false;
    }

    /// The earliest time any recorded flip comes due, or `None` when every
    /// flip is a paused or ended timer, whose text cannot move on its own.
    pub(super) fn earliest_flip(&self) -> Option<i64> {
        self.flips
            .iter()
            .map(|flip| flip.at)
            .min()
            .filter(|at| *at != i64::MAX)
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "two independent widget settings"
)]
struct TokenPass {
    now: i64,
    show_ring: bool,
    use_urgency: bool,
}
pub(super) fn memo_hit(ctx: &Context, widget: &mut Widget) -> bool {
    let state_changed = {
        let memo = &mut widget.memo;
        PublishedCache {
            revision: &mut memo.revision,
            state: &mut memo.state,
            timers: &mut memo.timers,
        }
        .follow(ctx)
    };
    if state_changed {
        widget.memo.valid_until = None;
    }
    let setting = ctx.host.get("setting");
    let forced = ctx.event != "render"
        || ctx.render_source() == "load"
        || host_not_ready(setting);
    let display_changed = sync_display_inputs(widget, ctx, setting);
    if forced || state_changed || display_changed {
        widget.memo.valid = false;
    }
    let now = ctx.now_ms;
    if widget.memo.valid
        && widget.memo.last_now.is_some_and(|last| now >= last)
        && widget.memo.valid_until.is_none_or(|until| now < until)
    {
        widget.memo.last_now = Some(now);
        return true;
    }

    let config = widget.config.take().unwrap_or_else(|| Config::read(ctx));
    let pass = TokenPass {
        now,
        show_ring: config.show_progress
            && (!widget.fallback || widget.ring_failed),
        use_urgency: config.colors.use_urgency,
    };
    widget.config = Some(config);
    record_tokens(&mut widget.memo, &pass);
    widget.memo.last_now = Some(now);

    // Keep unconditional: a miss swaps this pass's tokens in as the shown ones.
    let unchanged = widget.memo.redraw.unchanged();
    if widget.memo.valid && unchanged {
        widget.memo.valid_until = deadline_from(&widget.memo, &pass);
        return true;
    }
    widget.memo.valid = true;
    false
}

/// A host that has not loaded its settings yet answers every setting with
/// nothing, and the widget would take the default colors and font from that
/// half-built shell. A missing shell font family is the cheapest sign of it, so
/// a pass that sees one is a forced redraw, and the first pass with real
/// settings still lands.
fn host_not_ready(setting: Option<&Value>) -> bool {
    setting
        .and_then(|host| host.get("shell.font_family"))
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
}

/// Follows the widget's own settings and the host data its picture depends on,
/// and says whether any of them changed since the last render.
fn sync_display_inputs(
    widget: &mut Widget,
    ctx: &Context,
    setting: Option<&Value>,
) -> bool {
    let config_changed = widget.memo.config.as_ref() != Some(&ctx.config);
    if config_changed {
        widget.memo.config = Some(ctx.config.clone());
        widget.config = Some(Config::read(ctx));
    }
    let memo = &mut widget.memo;
    let colors = ctx.host.get("colors");
    let bar = ctx.host.get("bar");
    let host_changed = memo.colors.as_ref() != colors
        || memo.bar.as_ref() != bar
        || memo.setting.as_ref() != setting;
    if host_changed {
        memo.colors = colors.cloned();
        memo.bar = bar.cloned();
        memo.setting = setting.cloned();
    }

    config_changed || host_changed
}

fn record_tokens(memo: &mut Memo, pass: &TokenPass) {
    let now = pass.now;
    refresh_flips(memo, now);
    let tokens = memo.redraw.begin();
    for (timer, flip) in memo.timers.iter().zip(&memo.flips) {
        tokens.push(flip.token);
        tokens.push(u64::from(timer.paused));
    }
    if let Some(nearest) = memo.timers.first() {
        let remaining = nearest.remaining_ms(now);
        if pass.show_ring {
            tokens.push(u64::from(
                nearest.fraction_step_ms(remaining, RING_STEPS),
            ));
        }
        if pass.use_urgency {
            tokens.push(State::of_remaining(nearest, remaining).token());
        }
    }
    tokens.push(u64::from(memo.timers.iter().any(|timer| !timer.paused)));
}

/// Brings every flip inside its window: a flip computed for an earlier clock
/// is reused while the clock stays inside it and the timer's own numbers did
/// not move, and recomputed once the clock reaches its flip time, jumps back
/// before it was computed, or a number it was computed from changed.
fn refresh_flips(memo: &mut Memo, now: i64) {
    if memo.flips.len() != memo.timers.len() {
        memo.flips.clear();
        memo.flips
            .extend(memo.timers.iter().map(|timer| compute_flip(timer, now)));
        return;
    }
    for (timer, flip) in memo.timers.iter().zip(memo.flips.iter_mut()) {
        if !flip.matches(timer) || now < flip.computed_at || now >= flip.at {
            *flip = compute_flip(timer, now);
        }
    }
}

fn compute_flip(timer: &Timer, now: i64) -> Flip {
    let remaining = timer.remaining_ms(now);
    let token = duration::approx_detailed_token_ms(remaining);
    let at = if timer.paused || remaining == 0 {
        i64::MAX
    } else {
        let mut delay = remaining;
        if let Some(next) = duration::next_detailed_change_ms(remaining) {
            delay = delay.min(next);
        }
        now.saturating_add(delay)
    };
    Flip {
        token,
        at,
        computed_at: now,
        seconds: timer.seconds,
        ends_at: timer.ends_at,
        paused_ms: timer.paused_ms,
        paused: timer.paused,
    }
}

fn deadline_from(memo: &Memo, pass: &TokenPass) -> Option<i64> {
    let mut deadline = memo.earliest_flip();
    if let Some(nearest) = memo.timers.first() {
        let now = pass.now;
        let remaining = nearest.remaining_ms(now);
        let ring = if pass.show_ring && !nearest.paused {
            nearest
                .next_fraction_step_ms(remaining, RING_STEPS)
                .map(|delay| now.saturating_add(delay))
        } else {
            None
        };
        let threshold = if pass.use_urgency {
            urgency::next_threshold_change_ms(nearest, remaining)
                .map(|delay| now.saturating_add(delay))
        } else {
            None
        };
        deadline = [deadline, ring, threshold].into_iter().flatten().min();
    }
    deadline
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;
    use crate::timer::COLORS_KEY;
    use crate::widget::render::render;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one memo contract: skip, wake on change, keep the interval"
    )]
    fn memo_skips_repaints_and_keeps_its_interval_on_hits() {
        let now: i64 = 1_800_000_000_000;
        let config = json!({
            "show_text": true,
            "show_count": true,
            "show_progress": true,
            "hide_when_idle": false,
            "use_urgency_colors": true,
        });
        let timers = |label: &str| {
            json!({ "timers": [{
                "id": "one",
                "seconds": 10,
                "label": label,
                "paused": false,
                "endsAt": now + 10_000,
            }] })
        };
        let host = |color: &str| {
            json!({
                "now_ms": now,
                "bar": { "vertical": false, "output_name": "DP-1" },
                "colors": { "tertiary": color },
                "setting": { "shell.font_family": "sans-serif" },
                "timed_state_version": 0,
            })
        };
        let mut widget = Widget::default();

        let context = test_context::context(
            "render",
            config.clone(),
            timers("10s"),
            host("#111111"),
        );
        assert!(!render(&context, &mut widget).is_empty());
        assert!(render(&context, &mut widget).is_empty());

        let mut changed_host = host("#111111");
        changed_host["timed_state_version"] = json!(1);
        let changed = test_context::context(
            "render",
            config.clone(),
            timers("changed"),
            changed_host,
        );
        assert!(!render(&changed, &mut widget).is_empty());

        let mut later = test_context::context(
            "render",
            config.clone(),
            timers("changed"),
            host("#111111"),
        );
        later.now_ms = now.saturating_add(200);
        assert!(!render(&later, &mut widget).is_empty());

        let mut themed_config = config;
        themed_config["safe_color"] = json!("primary");
        let themed = test_context::context(
            "render",
            themed_config,
            timers("changed"),
            host("#222222"),
        );
        assert!(render(&themed, &mut widget).iter().any(|op| {
            serde_json::to_value(op).expect("op")
                == json!({
                    "op": "state_set",
                    "key": COLORS_KEY,
                    "value": {
                        "safe": "primary",
                        "warning": "secondary",
                        "urgent": "error",
                        "idle": "primary",
                        "useUrgency": true,
                    },
                })
        }));

        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 600,
            "label": "10m",
            "paused": false,
            "endsAt": now + 600_000
        }] });
        let mut ctx = test_context::context(
            "render",
            json!({ "show_progress": true, "use_urgency_colors": true }),
            state,
            json!({
                "now_ms": now,
                "bar": { "vertical": false, "output_name": "DP-1" },
                "colors": {},
                "setting": { "shell.font_family": "sans-serif" },
                "timed_state_version": 0,
            }),
        );
        let mut widget = Widget::default();
        let first = render(&ctx, &mut widget);
        assert!(first.iter().any(|op| {
            serde_json::to_value(op).expect("op")["ms"] == json!(1_501)
        }));
        ctx.now_ms = now.saturating_add(10);
        let earlier = render(&ctx, &mut widget);
        assert!(earlier.is_empty());
        assert_eq!(widget.interval, Some(1_501));

        ctx.event = "load".to_owned();
        assert!(!render(&ctx, &mut widget).is_empty());
        ctx.event = "render".to_owned();
        assert!(render(&ctx, &mut widget).is_empty());
    }

    #[test]
    fn ended_timer_flip_never_comes_due() {
        let now: i64 = 1_800_000_000_000;
        let ended = Timer {
            id: "ended".to_owned(),
            seconds: 60,
            label: "1m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(now.saturating_sub(1_000)),
            paused_ms: None,
        };
        let live = Timer {
            ends_at: Some(now.saturating_add(120_000)),
            ..ended.clone()
        };
        assert_eq!(compute_flip(&ended, now).at, i64::MAX);

        let mut memo = Memo {
            timers: vec![ended, live],
            ..Memo::default()
        };
        refresh_flips(&mut memo, now);
        let pass = TokenPass {
            now,
            show_ring: false,
            use_urgency: false,
        };
        let deadline = deadline_from(&memo, &pass).expect("live timer flip");
        assert!(
            deadline > now,
            "deadline {deadline} must stay ahead of now {now}"
        );
    }
}
