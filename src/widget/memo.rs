use noctalia_rs::Context;
use serde_json::Value;

use super::Widget;
use super::ring::RING_STEPS;
use super::schedule::next_ring_change_ms;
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
}

impl Memo {
    pub(super) const fn invalidate(&mut self) {
        self.valid = false;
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
        widget.memo.flips.clear();
        widget.memo.valid_until = None;
    }
    let forced = ctx.event != "render"
        || ctx.render_source() == "load"
        || host_not_ready(ctx);
    let display_changed = sync_display_inputs(widget, ctx);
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

    let pass = TokenPass {
        now,
        show_ring: ctx.config_bool("show_progress", true) && !widget.fallback,
        use_urgency: ctx.config_bool("use_urgency_colors", true),
    };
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

/// A host that has not loaded its settings yet answers every setting with nothing.
/// A missing shell font family marks that half-built shell, so force a redraw.
fn host_not_ready(ctx: &Context) -> bool {
    ctx.setting("shell.font_family").is_none()
}

fn sync_display_inputs(widget: &mut Widget, ctx: &Context) -> bool {
    let memo = &mut widget.memo;

    let config_changed = memo.config.as_ref() != Some(&ctx.config);
    if config_changed {
        memo.config = Some(ctx.config.clone());
    }
    let colors = ctx.host.get("colors");
    let bar = ctx.host.get("bar");
    let setting = ctx.host.get("setting");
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

fn refresh_flips(memo: &mut Memo, now: i64) {
    if memo.flips.len() != memo.timers.len() {
        memo.flips = memo
            .timers
            .iter()
            .map(|timer| compute_flip(timer, now))
            .collect();
        return;
    }
    for (timer, flip) in memo.timers.iter().zip(memo.flips.iter_mut()) {
        if now < flip.computed_at || now >= flip.at {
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
    }
}

fn deadline_from(memo: &Memo, pass: &TokenPass) -> Option<i64> {
    let mut deadline = memo
        .flips
        .iter()
        .map(|flip| flip.at)
        .min()
        .filter(|at| *at != i64::MAX);
    if let Some(nearest) = memo.timers.first() {
        let now = pass.now;
        let ring = if pass.show_ring {
            next_ring_change_ms(nearest, now)
                .map(|delay| now.saturating_add(delay))
        } else {
            None
        };
        let threshold = if pass.use_urgency {
            urgency::next_threshold_change_ms(
                nearest,
                nearest.remaining_ms(now),
            )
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
    fn memo_skips_unchanged_renders_and_wakes_on_updates() {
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
    }

    #[test]
    fn memo_hit_keeps_the_scheduled_interval() {
        let now: i64 = 1_800_000_000_000;
        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 600,
            "label": "10m",
            "paused": false,
            "endsAt": now + 600_000
        }] });
        let host = json!({
            "now_ms": now,
            "bar": { "vertical": false, "output_name": "DP-1" },
            "colors": {},
            "setting": { "shell.font_family": "sans-serif" },
            "timed_state_version": 0,
        });
        let mut ctx = test_context::context(
            "render",
            json!({ "show_progress": true, "use_urgency_colors": true }),
            state,
            host,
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
