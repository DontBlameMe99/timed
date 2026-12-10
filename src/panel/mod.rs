//! Timed panel: list timers, pause or resume them, stop them, and start new
//! ones.

mod controls;
mod rows;

use std::mem;
use std::sync::Arc;
use std::sync::Mutex;

use noctalia_rs::{Context, Op, Props, Result, ui};
use serde_json::Value;

use self::controls::{action, footer};
use self::rows::{RowTexts, View, body, collect_rows, header};
use crate::duration;
use crate::redraw::PublishedCache;
use crate::sync::lock;
use crate::timer::{Clock, Timer};
use crate::urgency::{self, Colors, State};

/// The progress bar is drawn in `1 / PANEL_STEPS` of the timer. At the panel
/// width that is under a pixel per step, so most ticks draw the same picture.
const PANEL_STEPS: u16 = 400;

struct Panel {
    open: bool,
    new_text: String,
    input_key: i64,
    error: Option<String>,
    memo: PanelMemo,
}

struct PanelMemo {
    valid: bool,
    state: Option<Value>,
    revision: Option<i64>,
    colors: Option<Arc<Colors>>,
    time_format: Option<String>,
    date_format: Option<String>,
    input_key: i64,
    error: Option<String>,
    timers: Vec<Timer>,
    /// The two tokens per row behind the tree on screen, aligned with
    /// `timers`, and the absolute time each row next changes. A tick only
    /// recomputes rows whose deadline has arrived.
    row_tokens: Vec<(u64, u64)>,
    deadlines: Vec<i64>,
    scratch_tokens: Vec<(u64, u64)>,
    scratch_deadlines: Vec<i64>,
    texts: RowTexts,
    valid_until: Option<i64>,
    last_now: Option<i64>,
}

impl Panel {
    const fn new() -> Self {
        Self {
            open: false,
            new_text: String::new(),
            input_key: 0,
            error: None,
            memo: PanelMemo {
                valid: false,
                state: None,
                revision: None,
                colors: None,
                time_format: None,
                date_format: None,
                input_key: 0,
                error: None,
                timers: Vec::new(),
                row_tokens: Vec::new(),
                deadlines: Vec::new(),
                scratch_tokens: Vec::new(),
                scratch_deadlines: Vec::new(),
                texts: RowTexts::new(),
                valid_until: None,
                last_now: None,
            },
        }
    }
}

static PANEL: Mutex<Panel> = Mutex::new(Panel::new());

/// Skips a render whose rows would draw exactly the same tree. The state,
/// theme, input box, and the time each row displays are the only inputs the
/// panel uses, so a cheap token list can decide before the tree is built.
fn memo_hit(ctx: &Context, panel: &mut Panel, view: &View<'_>) -> bool {
    let state_changed = {
        let memo = &mut panel.memo;
        PublishedCache {
            revision: &mut memo.revision,
            state: &mut memo.state,
            timers: &mut memo.timers,
        }
        .follow(ctx)
    };
    if !panel.open {
        panel.memo.valid = false;
        return false;
    }
    let forced = ctx.event != "render";
    let display_changed = sync_display_inputs(panel, view);
    if forced || state_changed || display_changed {
        panel.memo.valid = false;
    }
    let window_open = panel
        .memo
        .last_now
        .is_none_or(|last| view.clock.now >= last)
        && panel
            .memo
            .valid_until
            .is_some_and(|until| view.clock.now < until);
    if panel.memo.valid && window_open {
        return true;
    }

    let now = view.clock.now;
    let monotonic = panel.memo.last_now.is_none_or(|last| now >= last);
    if panel.memo.valid && monotonic && rows_aligned(panel) {
        // The nearest recorded change has arrived. Only the rows that were
        // due can draw differently, so only they are recomputed; the rest
        // still draw what the tokens on record say.
        let unchanged = due_rows_unchanged(panel, view);
        panel.memo.valid = true;
        return unchanged;
    }

    // A forced pass, a backward clock, or unaligned caches record every row
    // and compare against the tokens on record, then keep the new ones so
    // the next pass compares against what this one drew.
    let was_valid = panel.memo.valid;
    let changed = record_all(panel, view);
    if was_valid && !changed {
        return true;
    }
    panel.memo.valid = true;
    false
}

/// Whether the token and deadline caches line up with the timer list.
const fn rows_aligned(panel: &Panel) -> bool {
    panel.memo.deadlines.len() == panel.memo.timers.len()
        && panel.memo.row_tokens.len() == panel.memo.timers.len()
}
/// Follows the theme, the shell's formats, and the input box, and says whether
/// any of them changed since the last render.
fn sync_display_inputs(panel: &mut Panel, view: &View<'_>) -> bool {
    let clock = view.clock;
    let memo = &mut panel.memo;

    let colors_changed = memo.colors.as_ref() != Some(view.colors);
    if colors_changed {
        memo.colors = Some(Arc::clone(view.colors));
    }
    let formats_changed = memo.time_format.as_deref()
        != Some(clock.time.as_str())
        || memo.date_format.as_deref() != Some(clock.date.as_str());
    if formats_changed {
        memo.time_format = Some(clock.time.clone());
        memo.date_format = Some(clock.date.clone());
    }
    let controls_changed =
        memo.input_key != panel.input_key || memo.error != panel.error;
    if controls_changed {
        memo.input_key = panel.input_key;
        memo.error.clone_from(&panel.error);
    }

    colors_changed || formats_changed || controls_changed
}

/// Records what every row would draw now against the tokens on record,
/// keeps the new tokens and deadlines either way, and says whether any row
/// draws differently.
fn record_all(panel: &mut Panel, view: &View<'_>) -> bool {
    let now = view.clock.now;
    let use_urgency = view.colors.use_urgency;
    let memo = &mut panel.memo;
    memo.scratch_tokens.clear();
    memo.scratch_deadlines.clear();
    for timer in &memo.timers {
        let (step_token, detailed, delay) = row_values(timer, now, use_urgency);
        memo.scratch_tokens.push((step_token, detailed));
        memo.scratch_deadlines
            .push(delay.map_or(i64::MAX, |next| now.saturating_add(next)));
    }
    let changed = memo.scratch_tokens != memo.row_tokens;
    mem::swap(&mut memo.scratch_tokens, &mut memo.row_tokens);
    mem::swap(&mut memo.scratch_deadlines, &mut memo.deadlines);
    memo.valid_until = Some(memo.deadline_min());
    memo.last_now = Some(now);
    changed
}

impl PanelMemo {
    fn deadline_min(&self) -> i64 {
        self.deadlines.iter().min().copied().unwrap_or(i64::MAX)
    }
}

/// Recomputes only the rows whose deadline has arrived, refreshing their
/// tokens and deadlines either way, and says whether every row still draws
/// what the tokens on record say.
fn due_rows_unchanged(panel: &mut Panel, view: &View<'_>) -> bool {
    let now = view.clock.now;
    let use_urgency = view.colors.use_urgency;
    let mut unchanged = true;
    for ((timer, tokens), deadline) in panel
        .memo
        .timers
        .iter()
        .zip(panel.memo.row_tokens.iter_mut())
        .zip(panel.memo.deadlines.iter_mut())
    {
        if *deadline > now {
            continue;
        }
        let (step_token, detailed, delay) = row_values(timer, now, use_urgency);
        if *tokens != (step_token, detailed) {
            unchanged = false;
        }
        *tokens = (step_token, detailed);
        *deadline = delay.map_or(i64::MAX, |next| now.saturating_add(next));
    }
    panel.memo.valid_until = Some(panel.memo.deadline_min());
    panel.memo.last_now = Some(now);
    unchanged
}

/// The two numbers that decide whether this row draws differently, and the
/// milliseconds until it next does: the progress step with the urgency
/// state above it, and the remaining time text.
fn row_values(
    timer: &Timer,
    now: i64,
    use_urgency: bool,
) -> (u64, u64, Option<i64>) {
    let remaining = timer.remaining_ms(now);
    let step = timer.fraction_step_ms(remaining, PANEL_STEPS);
    let state = State::of_remaining(timer, remaining).token();
    let long = remaining > duration::WITHIN_A_DAY_MS;
    let detailed = duration::approx_detailed_token_ms(remaining);
    let delay = next_row_change_ms(timer, remaining, use_urgency);
    (row_token(step, state, long), detailed, delay)
}
/// The bits a row token keeps for the progress step.
const STEP_BITS: u32 = 16;

/// The bits a row token keeps for the urgency state, right above the step.
const STATE_BITS: u32 = 2;

/// One row's progress bar as a single number: the step, the urgency state above
/// it, and the "longer than a day" flag above that.
///
/// Nothing decodes a token, they are only compared, so the fields only have to
/// stay apart: [`PANEL_STEPS`] must stay below `1 << STEP_BITS`, and a new
/// [`State`] must keep [`State::token`] within `1 << STATE_BITS`. Widen either
/// one past its bits and a number from one field lands in another's, which the
/// comparison then reads as that other field moving.
fn row_token(step: u16, state: u64, long: bool) -> u64 {
    u64::from(step) | ((state | (u64::from(long) << STATE_BITS)) << STEP_BITS)
}

/// Milliseconds until this row would draw differently: the remaining time
/// text, the progress step, the switch from a clock to a date, and, when
/// urgency colors are on, the warning and urgent thresholds.
fn next_row_change_ms(
    timer: &Timer,
    remaining: i64,
    use_urgency: bool,
) -> Option<i64> {
    if timer.paused {
        return None;
    }
    let mut next = duration::next_detailed_change_ms(remaining);
    next = next.min(timer.next_fraction_step_ms(remaining, PANEL_STEPS));
    if remaining > duration::WITHIN_A_DAY_MS {
        next =
            next.min(Some(remaining.saturating_sub(duration::WITHIN_A_DAY_MS)));
    }
    if use_urgency {
        next = next.min(urgency::next_threshold_change_ms(timer, remaining));
    }
    next
}
/// Handles one panel event.
///
/// # Errors
/// The signature matches the entry contract; this handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    let mut panel = lock(&PANEL);

    match ctx.event.as_str() {
        "open" => {
            panel.open = true;
            panel.new_text.clear();
            panel.error = None;
            panel.input_key = panel.input_key.saturating_add(1);
            Ok(render(ctx, &mut panel))
        }
        "close" => {
            panel.open = false;
            Ok(Vec::new())
        }
        "action" => Ok(action(ctx, &mut panel)),
        "host_callback" => {
            if ctx.payload_str("id").as_deref() == Some("colors") {
                urgency::store_colors(ctx.payload_arg(0));
            }
            Ok(Vec::new())
        }
        "render" | "config_changed" | "refresh" | "outputs_changed" => {
            if panel.open {
                Ok(render(ctx, &mut panel))
            } else {
                Ok(Vec::new())
            }
        }
        _ => Ok(Vec::new()),
    }
}

fn render(ctx: &Context, panel: &mut Panel) -> Vec<Op> {
    let (colors, mut ops) = urgency::panel_colors(ctx);
    let clock = Clock::read(ctx);
    let view = View {
        colors: &colors,
        clock: &clock,
    };
    if memo_hit(ctx, panel, &view) {
        return ops;
    }

    let timers = mem::take(&mut panel.memo.timers);
    let rows = collect_rows(ctx, &timers, &view, &mut panel.memo.texts);
    let header = header(ctx, timers.len());
    let controls = footer(ctx, panel);
    let body = body(ctx, rows, &view);

    ops.push(Op::PanelRender {
        tree: ui::column(
            Props::new().int("gap", 12).int("flexGrow", 1),
            vec![header, body, controls],
        ),
    });
    panel.memo.timers = timers;
    ops
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    fn host(now: i64) -> Value {
        json!({
            "now_ms": now,
            "timed_state_version": 0,
            "setting": {
                "shell.time_format": "%H:%M",
                "shell.date_format": "%Y-%m-%d",
            },
        })
    }

    fn drew_panel(ops: &[Op]) -> bool {
        ops.iter().any(|op| {
            serde_json::to_value(op).expect("op")["op"] == json!("panel_render")
        })
    }

    fn shows(ops: &[Op], text: &str) -> bool {
        ops.iter().any(|op| {
            serde_json::to_value(op)
                .expect("op")
                .to_string()
                .contains(text)
        })
    }

    #[test]
    fn memo_skips_an_identical_render_and_wakes_on_state_change() {
        let now: i64 = 1_800_000_000_000;
        urgency::store_colors(Some(&json!({ "useUrgency": true })));
        let timers = |label: &str| {
            json!({ "timers": [{
                "id": "one",
                "seconds": 600,
                "label": label,
                "paused": false,
                "endsAt": now + 600_000,
            }] })
        };
        let host = host(now);
        let mut panel = Panel::new();
        panel.open = true;
        panel.input_key = 1;

        let context = test_context::context(
            "render",
            json!({}),
            timers("10m"),
            host.clone(),
        );
        assert!(drew_panel(&render(&context, &mut panel)));
        assert!(render(&context, &mut panel).is_empty());

        let mut changed_host = host;
        changed_host["timed_state_version"] = json!(1);
        let changed = test_context::context(
            "render",
            json!({}),
            timers("changed"),
            changed_host,
        );
        assert!(drew_panel(&render(&changed, &mut panel)));
    }
    #[test]
    fn memo_wakes_when_the_end_time_switches_to_a_date() {
        let now: i64 = 1_800_000_000_000;
        let end = now
            .saturating_add(duration::WITHIN_A_DAY_MS)
            .saturating_add(500);
        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 90_000,
            "label": "long",
            "paused": false,
            "endsAt": end,
        }] });
        let host = host(now);
        let ctx = test_context::context("render", json!({}), state, host);
        let clock = Clock {
            now,
            time: "%H:%M".to_owned(),
            date: "%Y-%m-%d".to_owned(),
        };
        let colors = Arc::new(Colors::defaults());
        let view = View {
            colors: &colors,
            clock: &clock,
        };
        let mut panel = Panel::new();
        panel.open = true;
        assert!(!memo_hit(&ctx, &mut panel, &view));
        assert!(memo_hit(&ctx, &mut panel, &view));

        let mut later = ctx;
        later.now_ms = now.saturating_add(1_000);
        let later_clock = Clock {
            now: later.now_ms,
            ..clock
        };
        let view = View {
            colors: &colors,
            clock: &later_clock,
        };
        assert!(!memo_hit(&later, &mut panel, &view));
    }

    #[test]
    fn memo_repaints_when_the_clock_moves_backward() {
        let now: i64 = 1_800_000_000_000;
        urgency::store_colors(Some(&json!({ "useUrgency": true })));
        let state = json!({ "timers": [{
            "id": "one",
            "seconds": 120,
            "label": "2m",
            "paused": false,
            "endsAt": now + 120_000
        }] });
        let host = host(now);
        let mut panel = Panel::new();
        panel.open = true;
        panel.input_key = 1;

        let first = test_context::context(
            "render",
            json!({}),
            state.clone(),
            host.clone(),
        );
        let ops = render(&first, &mut panel);
        assert!(shows(&ops, "2m"));

        let mut later = test_context::context("render", json!({}), state, host);
        later.now_ms = now.saturating_add(61_000);
        let ops = render(&later, &mut panel);
        assert!(shows(&ops, "1m"));

        let ops = render(&first, &mut panel);
        assert!(shows(&ops, "2m"));
    }

    /// Row tokens are only compared, so their fields must never land in
    /// each other (#39): step, urgency state, and the day flag decode back
    /// apart, and different rows never share a token.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn row_token_keeps_its_fields_apart() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let row = (any::<u16>(), 0_u64..4, any::<bool>());
        let strategy = (row.clone(), row);
        TestRunner::default()
            .run(&strategy, |((step, state, long), other)| {
                let token = row_token(step, state, long);

                if (step, state, long) != other {
                    prop_assert_ne!(
                        token,
                        row_token(other.0, other.1, other.2)
                    );
                }
                Ok(())
            })
            .expect("row token property");
    }
}
