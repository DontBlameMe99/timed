//! The rows the launcher lists: one per timer action, plus the hints and the
//! row that starts a new timer.
//!
//! The launcher redraws on every keystroke and every state event, so the rows
//! are remembered along with the values they were built from.

use noctalia_rs::Context;
use serde_json::{Value, json};

use crate::duration;
use crate::i18n::tr;
use crate::redraw::Redraw;
use crate::timer::{self, Clock, Timer, message_or_label};

/// The rows the last query produced, and the values they were built from.
///
/// A query repeats several times a second while a message is typed, and the
/// host sends a state event for every tick, so a hit skips the translation
/// lookups and the JSON build.
pub(super) struct RowCache {
    query: String,
    revision: Option<i64>,
    state: Option<Value>,
    timers: Vec<Timer>,
    redraw: Redraw<(u64, bool)>,
    time: String,
    date: String,
    rows: Vec<Value>,
}

/// What a query asks for this pass: the verb it lists, the clock its rows would
/// draw, and the published list behind them.
///
/// The caller reads it once and hands it to the cache, so a hit compares against
/// the same values the rows were built from without reading the host again.
struct QueryKey<'a> {
    name: &'a str,
    now: i64,
    time: &'a str,
    date: &'a str,
    revision: Option<i64>,
    state: Option<&'a Value>,
}

impl RowCache {
    /// The remembered rows, when nothing a row shows has changed.
    ///
    /// The tokens are recorded even on a token miss, so the next query compares
    /// against the times this one drew. The caller reads the key once and hands
    /// it in, so a hit does not read the host's settings a second time.
    ///
    /// The revision check stays local, and differs from
    /// [`crate::redraw::PublishedCache::follow`] on purpose: this cache keeps
    /// the published list even while a revision answers for it, so a revision
    /// that disappears is still caught by comparing the list, and a hit is only
    /// possible when the rows would really repeat. The panel and the widget
    /// drop the list while a revision is there, which is why their check needs
    /// the extra clause and this one does not.
    fn cached_rows(&mut self, key: &QueryKey<'_>) -> Option<Vec<Value>> {
        if self.query != key.name
            || match (self.revision, key.revision) {
                (Some(previous), Some(current)) => previous != current,
                _ => self.state.as_ref() != key.state,
            }
            || self.time != key.time
            || self.date != key.date
        {
            return None;
        }
        record_time_tokens(&self.timers, key.now, self.redraw.begin());
        if self.redraw.unchanged() {
            return Some(self.rows.clone());
        }
        None
    }
}

/// One verb offered on one timer, such as pausing the two hour timer.
struct Action<'a> {
    name: &'a str,
    timer: &'a Timer,
}

/// The timer's message when it has one, else its duration label, which is what
/// the shell shows for a timer across every entry.
fn title(ctx: &Context, timer: &Timer) -> String {
    message_or_label(ctx, timer, "launcher.timer")
}

/// "1 timer" or "3 timers", which the stop-all row shows as its subtitle.
fn count_text(ctx: &Context, count: usize) -> String {
    if count == 1 {
        return tr(ctx, "launcher.one_timer", &[]);
    }
    tr(
        ctx,
        "launcher.active_count",
        &[("count", count.to_string())],
    )
}

/// Shown when a filter matches no timer, so the list is never blank.
fn empty_row(ctx: &Context) -> Value {
    json!({
        "id": "empty",
        "title": tr(ctx, "launcher.no_matching", &[]),
        "subtitle": tr(ctx, "launcher.hint", &[]),
        "glyph": "clock",
    })
}

/// Shown for an empty query: there is nothing to list, so the row explains how
/// to start a timer.
fn start_hint_row(ctx: &Context) -> Value {
    json!({
        "id": "new",
        "title": tr(ctx, "launcher.start_new", &[]),
        "subtitle": tr(ctx, "launcher.hint", &[]),
        "glyph": "plus",
        "query": " ",
    })
}

/// The row that starts the timer the query describes, or the one that says the
/// query is not a duration.
pub(super) fn start_row(ctx: &Context, query: &str) -> Value {
    let Some((seconds, message)) = duration::split(query) else {
        return json!({
            "id": "invalid",
            "title": tr(ctx, "launcher.invalid", &[]),
            "subtitle": tr(ctx, "launcher.hint", &[]),
            "glyph": "alert-triangle",
        });
    };
    let label = duration::human(seconds);
    let subtitle = message.as_ref().map_or_else(
        || label.clone(),
        |text| {
            tr(
                ctx,
                "launcher.message",
                &[("duration", label.clone()), ("message", text.clone())],
            )
        },
    );
    json!({
        "id": format!("start:{seconds}:{}", message.unwrap_or_default()),
        "title": tr(ctx, "launcher.start", &[("time", label)]),
        "subtitle": subtitle,
        "glyph": "clock",
    })
}

/// One timer's row for one verb, saying when the timer ends or, while paused,
/// where it stopped.
fn action_row(ctx: &Context, action: &Action<'_>, clock: &Clock) -> Value {
    let timer = action.timer;
    let remaining = timer.remaining_seconds(clock.now);
    let subtitle = if timer.paused {
        tr(
            ctx,
            "launcher.paused_at",
            &[("duration", duration::approx(remaining))],
        )
    } else {
        tr(
            ctx,
            "launcher.ends_at",
            &[
                ("time", timer.ends_at_text(ctx, clock)),
                ("duration", duration::approx(remaining)),
            ],
        )
    };
    let glyph = match action.name {
        "pause" => "player-pause",
        "resume" => "player-play",
        "stop" | "stop-all" => "player-stop",
        _ => "clock",
    };
    json!({
        "id": format!("{}:{}", action.name, timer.id),
        "title": format!("{} {}", tr(ctx, &format!("launcher.{}", action.name), &[]), title(ctx, timer)),
        "subtitle": subtitle,
        "glyph": glyph,
    })
}

/// Records the values a row's time text is built from, so a redraw can tell
/// whether anything on screen would change.
///
/// The flag marks a timer that still has more than a day to run, because the
/// drawn text switches to days there.
fn record_time_tokens(
    timers: &[Timer],
    now: i64,
    tokens: &mut Vec<(u64, bool)>,
) {
    tokens.clear();
    for timer in timers {
        let remaining = timer.remaining_ms(now);
        let long = remaining > duration::WITHIN_A_DAY_MS;
        tokens.push((duration::approx_token_ms(remaining), long));
    }
}

/// The rows for one verb, reusing the cached rows while the timers, the state
/// revision, and the two clock formats still match.
#[expect(
    clippy::too_many_arguments,
    reason = "the context, query name, pause filter, and row cache"
)]
fn rows_for(
    ctx: &Context,
    name: &str,
    paused: Option<bool>,
    cache: &mut Option<RowCache>,
) -> Vec<Value> {
    // The cache check compares borrowed format strings, so a hit allocates
    // no clock; the owned clock is read only on the miss path that builds
    // rows from it.
    let now = ctx.now_ms;
    let time = ctx
        .setting("shell.time_format")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let date = ctx
        .setting("shell.date_format")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let revision = timer::state_revision(ctx);
    let state = ctx.state.get("timers");
    let key = QueryKey {
        name,
        now,
        time,
        date,
        revision,
        state,
    };
    if let Some(rows) = cache.as_mut().and_then(|entry| entry.cached_rows(&key))
    {
        return rows;
    }

    let clock = Clock::read(ctx);
    let timers = timer::list(ctx);
    let mut tokens = Vec::with_capacity(timers.len());
    record_time_tokens(&timers, clock.now, &mut tokens);
    let rows: Vec<Value> = timers
        .iter()
        .filter(|timer| paused.is_none_or(|want| timer.paused == want))
        .map(|timer| action_row(ctx, &Action { name, timer }, &clock))
        .collect();
    if rows.is_empty() {
        return vec![empty_row(ctx)];
    }
    *cache = Some(RowCache {
        query: name.to_owned(),
        revision,
        state: state.cloned(),
        timers,
        redraw: Redraw::showing(tokens),
        time: clock.time,
        date: clock.date,
        rows: rows.clone(),
    });
    rows
}

/// The rows a query shows: the start hint for an empty query, one action row
/// per timer for a verb, and the start row for anything else.
pub(super) fn rows(
    ctx: &Context,
    text: &str,
    cache: &mut Option<RowCache>,
) -> Vec<Value> {
    let query = text.trim_ascii();
    match query {
        "" => vec![start_hint_row(ctx)],
        "pause" => rows_for(ctx, "pause", Some(false), cache),
        "resume" => rows_for(ctx, "resume", Some(true), cache),
        "stop" => rows_for(ctx, "stop", None, cache),
        "stop all" => {
            let total = timer::list(ctx).len();
            if total == 0 {
                vec![empty_row(ctx)]
            } else {
                vec![json!({
                    "id": "stop-all",
                    "title": tr(ctx, "launcher.stop_all", &[]),
                    "subtitle": count_text(ctx, total),
                    "glyph": "player-stop",
                })]
            }
        }
        _ => vec![start_row(ctx, query)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::Launcher;
    use crate::test_context;

    #[test]
    fn start_row_reports_duration_and_message() {
        let ctx =
            test_context::context("query", json!({}), json!({}), json!({}));
        let row = start_row(&ctx, "1h5 wake up");
        assert_eq!(row["id"], json!("start:3900:wake up"));
        assert_eq!(row["title"], json!("Start timer 1h 5m"));
        assert_eq!(row["subtitle"], json!("1h 5m - wake up"));
    }

    #[test]
    fn start_row_reports_invalid_input() {
        let ctx =
            test_context::context("query", json!({}), json!({}), json!({}));
        let row = start_row(&ctx, "nope");
        assert_eq!(row["id"], json!("invalid"));
    }

    #[test]
    fn rows_cover_every_query() {
        let mut launcher = Launcher::new();
        let ctx =
            test_context::context("query", json!({}), json!({}), json!({}));
        assert_eq!(rows(&ctx, "", &mut launcher.cache)[0]["id"], json!("new"));
        assert_eq!(
            rows(&ctx, "pause", &mut launcher.cache)[0]["id"],
            json!("empty")
        );
        assert_eq!(
            rows(&ctx, "resume", &mut launcher.cache)[0]["id"],
            json!("empty")
        );
        assert_eq!(
            rows(&ctx, "stop", &mut launcher.cache)[0]["id"],
            json!("empty")
        );
        assert_eq!(
            rows(&ctx, "stop all", &mut launcher.cache)[0]["id"],
            json!("empty")
        );
        assert_eq!(
            rows(&ctx, "5", &mut launcher.cache)[0]["id"],
            json!("start:300:")
        );
    }
    #[test]
    fn cache_tracks_the_values_the_rows_show() {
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
        let host = json!({
            "now_ms": now,
            "setting": {
                "shell.time_format": "%H:%M",
                "shell.date_format": "%Y-%m-%d",
            },
        });
        let mut ctx =
            test_context::context("query", json!({}), timers("10m"), host);
        let mut launcher = Launcher::new();

        let first = rows(&ctx, "pause", &mut launcher.cache);
        ctx.now_ms = now.saturating_add(1_000);
        assert_eq!(rows(&ctx, "pause", &mut launcher.cache), first);

        ctx.now_ms = now.saturating_add(31_000);
        let later = rows(&ctx, "pause", &mut launcher.cache);
        assert_ne!(later, first);
        assert!(serde_json::to_string(&later).expect("row").contains("9m"));

        ctx.now_ms = now;
        ctx.state = timers("changed");
        let changed = rows(&ctx, "pause", &mut launcher.cache);
        assert_ne!(changed, first);
        assert!(
            serde_json::to_string(&changed)
                .expect("row")
                .contains("changed")
        );
    }
}
