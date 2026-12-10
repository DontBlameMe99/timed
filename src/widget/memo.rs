//! The widget's render cache.
//!
//! Every event rebuilds the bar tree, but events arrive far more often than the
//! picture changes: one per tick, one per click. The cache follows the inputs
//! the widget draws, then records the few numbers that decided the picture, so
//! a pass whose numbers match the ones behind the picture on screen can return
//! without building a tree.
//!
//! A change of the published timers, the theme, or the settings always forces a
//! pass. Otherwise only the recorded tokens decide, and they only cover what
//! the widget shows: the remaining time text, the ring step, the urgency color,
//! and whether a timer runs at all.

use noctalia_rs::Context;
use serde_json::Value;

use super::Widget;
use super::ring::RING_STEPS;
use super::schedule::next_ring_change_ms;
use crate::duration;
use crate::redraw::{PublishedCache, Redraw};
use crate::timer::Timer;
use crate::urgency::{self, State};
/// What the last picture was built from, and the tokens that describe it.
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
    /// Per-timer detailed tokens with the absolute time each one flips,
    /// aligned with `timers`. A token inside its window is reused instead
    /// of recomputed, which is most timers on most ticks.
    pub(super) flips: Vec<Flip>,
    /// Absolute time until which every drawn token is unchanged, when the
    /// last render set one. `None` means no deadline: time alone cannot
    /// move any token, so only a state or display change can.
    pub(super) valid_until: Option<i64>,
    /// The clock of the last pass, so a backward jump never takes the
    /// deadline path.
    last_now: Option<i64>,
}

/// One timer's detailed token and when it stops being the token this timer
/// draws. `at` is also no later than the timer's expiry, and `i64::MAX` for
/// a paused or already-ended timer, whose remaining time never moves.
#[derive(Clone, Copy)]
pub(super) struct Flip {
    pub(super) token: u64,
    pub(super) at: i64,
    computed_at: i64,
}

impl Memo {
    /// Forgets the picture on screen, so the next pass builds a tree instead of
    /// trusting its tokens. Used when the ring file could not be written and
    /// the bar has to show the text tree.
    pub(super) const fn invalidate(&mut self) {
        self.valid = false;
    }
}

/// The clock and the two settings that decide a pass's tokens.
#[expect(
    clippy::struct_excessive_bools,
    reason = "two independent widget settings"
)]
struct TokenPass {
    now: i64,
    show_ring: bool,
    use_urgency: bool,
}

/// Returns true when the next render would emit the same picture. The cache
/// keys on the inputs the widget draws, so a state or theme change, or a move
/// of the drawn clock or ring, forces a fresh tree.
pub(super) fn memo_hit(ctx: &Context, widget: &mut Widget) -> bool {
    let state_changed = sync_published_state(widget, ctx);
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
    // Before the deadline the last render recorded, no drawn token can have
    // moved, so the pass can skip recording and comparing tokens entirely.
    // A backward clock jump never takes this path.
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

    // Asked before the validity check, so a miss still records the tokens that
    // decide this pass's picture.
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
fn host_not_ready(ctx: &Context) -> bool {
    ctx.setting("shell.font_family").is_none()
}

/// Follows the published timer list, and says whether it changed since the last
/// render.
fn sync_published_state(widget: &mut Widget, ctx: &Context) -> bool {
    let memo = &mut widget.memo;
    PublishedCache {
        revision: &mut memo.revision,
        state: &mut memo.state,
        timers: &mut memo.timers,
    }
    .follow(ctx)
}

/// Follows the widget's own settings and the host data its picture depends on,
/// and says whether any of them changed since the last render.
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

/// Records what this pass would draw: the remaining time and the paused flag of
/// every timer, then the ring step and the urgency color of the nearest one,
/// and whether any timer runs at all.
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
/// is reused while the clock stays inside it, and recomputed once the clock
/// reaches its flip time or jumps back before it was computed.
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

/// The token one timer draws at `now`, and the absolute time it stops
/// drawing it: the next text change, and no later than the expiry itself.
fn compute_flip(timer: &Timer, now: i64) -> Flip {
    let remaining = timer.remaining_ms(now);
    let token = duration::approx_detailed_token_ms(remaining);
    let at = if timer.paused || remaining == 0 {
        // A paused or already-ended timer draws the same token until the
        // published list itself changes, so its flip never comes due.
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

/// The earliest absolute time any drawn token can move after `pass`, from
/// the flips the record pass just refreshed plus the nearest timer's ring
/// step and urgency threshold. `None` when time alone moves nothing.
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
        let mut widget = Widget::new();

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
        let mut widget = Widget::new();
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
    fn memo_hit_wakes_at_the_next_visible_change() {
        let now: i64 = 1_800_000_000_000;
        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 120,
            "label": "2m",
            "paused": false,
            "endsAt": now + 120_000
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
            json!({ "show_progress": false, "use_urgency_colors": false }),
            state,
            host,
        );
        let mut widget = Widget::new();
        let first = render(&ctx, &mut widget);
        assert!(first.iter().any(|op| {
            serde_json::to_value(op).expect("op")["ms"] == json!(31_000)
        }));

        ctx.now_ms = now.saturating_add(30_000);
        assert!(render(&ctx, &mut widget).is_empty());

        ctx.now_ms = now.saturating_add(32_000);
        let changed = render(&ctx, &mut widget);
        assert!(changed.iter().any(|op| {
            serde_json::to_value(op)
                .expect("op")
                .to_string()
                .contains("1m")
        }));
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
            remaining_ms: None,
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
