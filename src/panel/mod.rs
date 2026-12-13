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
use crate::timer::{COLORS_KEY, Clock, Timer};
use crate::urgency::{self, Colors, State};

const PANEL_STEPS: u16 = 400;

/// The footer node and the input state it was built from.
type FooterCache = (i64, String, Option<String>, ui::UiNode);

struct Panel {
    open: bool,
    new_text: String,
    input_key: i64,
    error: Option<String>,
    memo: PanelMemo,
    colors: Option<Arc<Colors>>,
    header_cache: Option<(bool, ui::UiNode)>,
    footer_cache: Option<FooterCache>,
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
    row_tokens: Vec<(u64, u64)>,
    deadlines: Vec<i64>,
    scratch_tokens: Vec<(u64, u64)>,
    scratch_deadlines: Vec<i64>,
    sigs: Vec<RowSig>,
    scratch_sigs: Vec<RowSig>,
    texts: RowTexts,
    valid_until: Option<i64>,
    last_now: Option<i64>,
}

/// The timer numbers a row's tokens and deadline were computed from. A row
/// whose numbers did not move keeps its token and deadline across a state
/// change that only relabeled it.
#[derive(Clone, Copy, PartialEq)]
struct RowSig {
    seconds: i64,
    ends_at: Option<i64>,
    paused_ms: Option<i64>,
    paused: bool,
}

impl RowSig {
    const fn of(timer: &Timer) -> Self {
        Self {
            seconds: timer.seconds,
            ends_at: timer.ends_at,
            paused_ms: timer.paused_ms,
            paused: timer.paused,
        }
    }
}

/// Whether every row still carries the numbers its token was computed from.
fn sigs_match(panel: &Panel) -> bool {
    panel.memo.sigs.len() == panel.memo.timers.len()
        && panel
            .memo
            .sigs
            .iter()
            .zip(&panel.memo.timers)
            .all(|(sig, timer)| *sig == RowSig::of(timer))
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
                sigs: Vec::new(),
                scratch_sigs: Vec::new(),
                texts: RowTexts::new(),
                valid_until: None,
                last_now: None,
            },
            colors: None,
            header_cache: None,
            footer_cache: None,
        }
    }
}

static PANEL: Mutex<Panel> = Mutex::new(Panel::new());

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
    let (display_changed, colors_changed) = sync_display_inputs(panel, view);
    let forced_render = forced || state_changed || display_changed;
    if forced_render {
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
    if monotonic
        && rows_aligned(panel)
        && sigs_match(panel)
        && !colors_changed
        && (panel.memo.valid || forced_render)
    {
        // The nearest recorded change has arrived, or a forced pass asks for
        // a fresh tree anyway. Only the rows that were due can draw
        // differently, so only they are recomputed; the rest still draw what
        // the tokens on record say. A forced pass still renders below.
        let unchanged = due_rows_unchanged(panel, view);
        panel.memo.valid = true;
        return unchanged && !forced_render;
    }

    // A backward clock or unaligned caches record every row and compare
    // against the tokens on record, then keep the new ones so the next pass
    // compares against what this one drew.
    let was_valid = panel.memo.valid;
    let changed = record_all(panel, view);
    if was_valid && !changed {
        return true;
    }
    panel.memo.valid = true;
    false
}

const fn rows_aligned(panel: &Panel) -> bool {
    panel.memo.deadlines.len() == panel.memo.timers.len()
        && panel.memo.row_tokens.len() == panel.memo.timers.len()
}
/// Follows the theme, the shell's formats, and the input box, and says whether
/// any of them changed since the last render.
fn sync_display_inputs(panel: &mut Panel, view: &View<'_>) -> (bool, bool) {
    let clock = view.clock;
    let memo = &mut panel.memo;

    let colors_changed = !memo
        .colors
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, view.colors))
        && memo.colors.as_ref() != Some(view.colors);
    if colors_changed {
        memo.colors = Some(Arc::clone(view.colors));
    }
    let formats_changed = memo.time_format.as_deref() != Some(&*clock.time)
        || memo.date_format.as_deref() != Some(&*clock.date);
    if formats_changed {
        memo.time_format = Some(clock.time.clone().into_owned());
        memo.date_format = Some(clock.date.clone().into_owned());
    }
    let controls_changed =
        memo.input_key != panel.input_key || memo.error != panel.error;
    if controls_changed {
        memo.input_key = panel.input_key;
        memo.error.clone_from(&panel.error);
    }

    (
        colors_changed || formats_changed || controls_changed,
        colors_changed,
    )
}

fn record_all(panel: &mut Panel, view: &View<'_>) -> bool {
    let now = view.clock.now;
    let use_urgency = view.colors.use_urgency;
    let memo = &mut panel.memo;
    memo.scratch_tokens.clear();
    memo.scratch_deadlines.clear();
    memo.scratch_sigs.clear();
    let mut earliest = i64::MAX;
    for timer in &memo.timers {
        let (step_token, detailed, delay) = row_values(timer, now, use_urgency);
        memo.scratch_tokens.push((step_token, detailed));
        let deadline = delay.map_or(i64::MAX, |next| now.saturating_add(next));
        earliest = earliest.min(deadline);
        memo.scratch_deadlines.push(deadline);
        memo.scratch_sigs.push(RowSig::of(timer));
    }
    let changed = memo.scratch_tokens != memo.row_tokens;
    mem::swap(&mut memo.scratch_tokens, &mut memo.row_tokens);
    mem::swap(&mut memo.scratch_deadlines, &mut memo.deadlines);
    mem::swap(&mut memo.scratch_sigs, &mut memo.sigs);
    memo.valid_until = Some(earliest);
    memo.last_now = Some(now);
    changed
}

/// Recomputes only the rows whose deadline has arrived, refreshing their
/// tokens and deadlines either way, and says whether every row still draws
/// what the tokens on record say.
fn due_rows_unchanged(panel: &mut Panel, view: &View<'_>) -> bool {
    let now = view.clock.now;
    let use_urgency = view.colors.use_urgency;
    let mut unchanged = true;
    let mut earliest = i64::MAX;
    for ((timer, tokens), deadline) in panel
        .memo
        .timers
        .iter()
        .zip(panel.memo.row_tokens.iter_mut())
        .zip(panel.memo.deadlines.iter_mut())
    {
        if *deadline > now {
            earliest = earliest.min(*deadline);
            continue;
        }
        let (step_token, detailed, delay) = row_values(timer, now, use_urgency);
        if *tokens != (step_token, detailed) {
            unchanged = false;
        }
        *tokens = (step_token, detailed);
        *deadline = delay.map_or(i64::MAX, |next| now.saturating_add(next));
        earliest = earliest.min(*deadline);
    }
    panel.memo.valid_until = Some(earliest);
    panel.memo.last_now = Some(now);
    unchanged
}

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
    let delay = next_row_change_ms(timer, remaining, step, use_urgency);
    (row_token(step, state, long), detailed, delay)
}
const STEP_BITS: u32 = 16;

const STATE_BITS: u32 = 2;

/// Nothing decodes a token, the fields are only compared, so they only have to stay apart.
/// `PANEL_STEPS` stays below `1 << STEP_BITS`, and every `State::token` within `1 << STATE_BITS`.
fn row_token(step: u16, state: u64, long: bool) -> u64 {
    u64::from(step) | ((state | (u64::from(long) << STATE_BITS)) << STEP_BITS)
}

/// Milliseconds until this row would draw differently: the remaining time
/// text, the progress step, the switch from a clock to a date, and, when
/// urgency colors are on, the warning and urgent thresholds.
#[expect(
    clippy::too_many_arguments,
    reason = "the timer, its remaining time and step, and the urgency setting"
)]
fn next_row_change_ms(
    timer: &Timer,
    remaining: i64,
    step: u16,
    use_urgency: bool,
) -> Option<i64> {
    if timer.paused {
        return None;
    }
    let mut next = duration::next_detailed_change_ms(remaining);
    next = earlier(
        next,
        timer.next_fraction_step_from(step, remaining, PANEL_STEPS),
    );
    if remaining > duration::WITHIN_A_DAY_MS {
        next = earlier(
            next,
            Some(remaining.saturating_sub(duration::WITHIN_A_DAY_MS)),
        );
    }
    if use_urgency {
        next =
            earlier(next, urgency::next_threshold_change_ms(timer, remaining));
    }
    next
}

/// The sooner of two change delays, where `None` means that change never
/// comes. `Option::min` cannot say this, because it ranks `None` first and
/// would drop a real deadline beside a change that never happens.
fn earlier(left: Option<i64>, right: Option<i64>) -> Option<i64> {
    match (left, right) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}
/// # Errors
/// The signature matches the entry contract. This handler does not fail.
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
            if ctx.payload.get("id").and_then(Value::as_str) == Some("colors") {
                panel.colors =
                    Some(Arc::new(Colors::from_value(ctx.payload_arg(0))));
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
    let mut ops = Vec::new();
    let colors = panel.colors.take().unwrap_or_else(|| {
        ops.push(Op::state_watch(COLORS_KEY, "colors"));
        Arc::new(Colors::from_value(ctx.host.get("timed_colors")))
    });
    let clock = Clock::read(ctx);
    let view = View {
        colors: &colors,
        clock: &clock,
    };
    if memo_hit(ctx, panel, &view) {
        panel.colors = Some(colors);
        return ops;
    }

    let timers = mem::take(&mut panel.memo.timers);
    let rows = collect_rows(ctx, &timers, &view, &mut panel.memo.texts);
    let header = header_node(ctx, panel, timers.len());
    let controls = footer(ctx, panel);
    let body = body(ctx, rows, &view);

    ops.push(Op::PanelRender {
        tree: ui::column(
            Props::new().int("gap", 12).int("flexGrow", 1),
            vec![header, body, controls],
        ),
    });
    panel.memo.timers = timers;
    panel.colors = Some(colors);
    ops
}

/// The header row, reused while the stop-all button's presence is unchanged:
/// the strings it reads cannot change within a process.
fn header_node(ctx: &Context, panel: &mut Panel, count: usize) -> ui::UiNode {
    let stop_all = count > 1;
    if let Some((cached, node)) = &panel.header_cache
        && *cached == stop_all
    {
        return node.clone();
    }
    let node = header(ctx, count);
    panel.header_cache = Some((stop_all, node.clone()));
    node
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
        panel.colors = Some(Arc::new(Colors::from_value(Some(
            &json!({ "useUrgency": true }),
        ))));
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
            time: "%H:%M".into(),
            date: "%Y-%m-%d".into(),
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
        assert_ne!(row_token(7, 1, false), row_token(7, 1, true));
        assert_ne!(row_token(7, 1, true), row_token(8, 1, true));
        assert_ne!(row_token(7, 1, true), row_token(7, 2, true));
    }

    #[test]
    fn row_deadline_reaches_the_next_step_when_the_text_never_changes() {
        let timer = Timer {
            id: "one".to_owned(),
            seconds: 60,
            label: "1m".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(60_000),
            paused_ms: None,
        };
        // Sixty seconds reads as the one-minute text at every smaller
        // remaining, so the detailed change is None and the step deadline
        // must survive beside it instead of dropping to no deadline.
        let step = timer.fraction_step_ms(60_000, PANEL_STEPS);
        let next = next_row_change_ms(&timer, 60_000, step, true);
        assert!(
            matches!(next, Some(delay) if (1..=150).contains(&delay)),
            "next change {next:?}"
        );
    }
    #[test]
    fn memo_repaints_when_the_clock_moves_backward() {
        let now: i64 = 1_800_000_000_000;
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
        panel.colors = Some(Arc::new(Colors::from_value(Some(
            &json!({ "useUrgency": true }),
        ))));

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
}
