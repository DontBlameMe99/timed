use noctalia_rs::Context;
use serde_json::{Value, json};

use super::Launcher;
use crate::duration;
use crate::i18n::tr;
use crate::redraw::Redraw;
use crate::timer::{self, Clock, Timer, message_or_label};

/// Unlike `PublishedCache::follow`, this keeps the published list while a revision
/// answers for it, so a disappearing revision is still caught by comparing the list.
pub(super) struct RowCache {
    verb: String,
    revision: Option<i64>,
    state: Option<Value>,
    timers: Vec<Timer>,
    redraw: Redraw<(u64, bool)>,
    time: String,
    date: String,
    rows: Vec<Value>,
}

struct QueryKey<'a> {
    verb: &'a str,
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
    fn cached_rows(&mut self, key: &QueryKey<'_>) -> Option<Vec<Value>> {
        if self.verb != key.verb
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

fn stop_all_subtitle(ctx: &Context, count: usize) -> String {
    if count == 1 {
        return tr(ctx, "launcher.one_timer", &[]);
    }
    tr(
        ctx,
        "launcher.active_count",
        &[("count", &count.to_string())],
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one argument per field a launcher row shows"
)]
fn row(id: &str, title: &str, subtitle: &str, glyph: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "subtitle": subtitle,
        "glyph": glyph,
    })
}
fn empty_row(ctx: &Context) -> Value {
    row(
        "empty",
        &tr(ctx, "launcher.no_matching", &[]),
        &tr(ctx, "launcher.hint", &[]),
        "clock",
    )
}

fn start_hint_row(ctx: &Context) -> Value {
    let mut hint = row(
        "new",
        &tr(ctx, "launcher.start_new", &[]),
        &tr(ctx, "launcher.hint", &[]),
        "plus",
    );
    if let Some(map) = hint.as_object_mut() {
        map.insert("query".to_owned(), json!(" "));
    }
    hint
}

pub(super) fn start_row(ctx: &Context, query: &str) -> Value {
    let Some((seconds, message)) = duration::split(query) else {
        return row(
            "invalid",
            &tr(ctx, "launcher.invalid", &[]),
            &tr(ctx, "launcher.hint", &[]),
            "alert-triangle",
        );
    };
    start_row_from(ctx, seconds, message.as_deref())
}

/// The row that starts a timer of `seconds`, saying so with its message.
pub(super) fn start_row_from(
    ctx: &Context,
    seconds: i64,
    message: Option<&str>,
) -> Value {
    let label = duration::human(seconds);
    let subtitle = message.map_or_else(
        || label.clone(),
        |text| {
            tr(
                ctx,
                "launcher.message",
                &[("duration", &label), ("message", text)],
            )
        },
    );
    row(
        &format!("start:{seconds}:{}", message.unwrap_or_default()),
        &tr(ctx, "launcher.start", &[("time", &label)]),
        &subtitle,
        "clock",
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, verb, timer, and clock"
)]
fn action_row(
    ctx: &Context,
    name: &str,
    timer: &Timer,
    clock: &Clock,
) -> Value {
    let remaining = timer.remaining_seconds(clock.now);
    let subtitle = if timer.paused {
        let duration = duration::approx(remaining);
        tr(ctx, "launcher.paused_at", &[("duration", &duration)])
    } else {
        let time = timer.ends_at_text(ctx, clock);
        let duration = duration::approx(remaining);
        tr(
            ctx,
            "launcher.ends_at",
            &[("time", &time), ("duration", &duration)],
        )
    };
    let glyph = match name {
        "pause" => "player-pause",
        "resume" => "player-play",
        "stop" | "stop-all" => "player-stop",
        _ => "clock",
    };
    row(
        &format!("{name}:{}", timer.id),
        &format!(
            "{} {}",
            tr(ctx, &format!("launcher.{name}"), &[]),
            message_or_label(ctx, timer, "launcher.timer")
        ),
        &subtitle,
        glyph,
    )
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
    for timer in timers {
        let remaining = timer.remaining_ms(now);
        let long = remaining > duration::WITHIN_A_DAY_MS;
        tokens.push((duration::approx_token_ms(remaining), long));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the context, verb, pause filter, and row cache"
)]
fn rows_for(
    ctx: &Context,
    verb: &str,
    paused: Option<bool>,
    cache: &mut Option<RowCache>,
) -> Vec<Value> {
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
        verb,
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
    let mut timers = cache.take().map_or_else(Vec::new, |old| old.timers);
    timer::list_into(ctx, &mut timers);
    let mut tokens = Vec::with_capacity(timers.len());
    record_time_tokens(&timers, clock.now, &mut tokens);
    let built: Vec<Value> = timers
        .iter()
        .filter(|timer| paused.is_none_or(|want| timer.paused == want))
        .map(|timer| action_row(ctx, verb, timer, &clock))
        .collect();
    let rows = if built.is_empty() {
        vec![empty_row(ctx)]
    } else {
        built
    };
    *cache = Some(RowCache {
        verb: verb.to_owned(),
        revision,
        state: state.cloned(),
        timers,
        redraw: Redraw::showing(tokens),
        time: clock.time.into_owned(),
        date: clock.date.into_owned(),
        rows: rows.clone(),
    });
    rows
}

pub(super) fn rows(
    ctx: &Context,
    text: &str,
    launcher: &mut Launcher,
) -> Vec<Value> {
    let query = text.trim_ascii();
    match query {
        "" => vec![start_hint_row(ctx)],
        "pause" => rows_for(ctx, "pause", Some(false), &mut launcher.cache),
        "resume" => rows_for(ctx, "resume", Some(true), &mut launcher.cache),
        "stop" => rows_for(ctx, "stop", None, &mut launcher.cache),
        "stop all" => {
            let total = timer::list(ctx).len();
            if total == 0 {
                vec![empty_row(ctx)]
            } else {
                vec![row(
                    "stop-all",
                    &tr(ctx, "launcher.stop_all", &[]),
                    &stop_all_subtitle(ctx, total),
                    "player-stop",
                )]
            }
        }
        _ => {
            if let Some((cached, cached_rows)) = &launcher.start_cache
                && cached == query
            {
                return cached_rows.clone();
            }
            let rows = vec![start_row(ctx, query)];
            launcher.start_cache = Some((query.to_owned(), rows.clone()));
            rows
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::Launcher;
    use crate::test_context;

    #[test]
    fn rows_cover_every_query_and_cache_tracks_the_shown_values() {
        let mut launcher = Launcher::new();
        let ctx = test_context::empty("query");
        assert_eq!(rows(&ctx, "", &mut launcher)[0]["id"], json!("new"));
        assert_eq!(rows(&ctx, "pause", &mut launcher)[0]["id"], json!("empty"));
        assert_eq!(
            rows(&ctx, "resume", &mut launcher)[0]["id"],
            json!("empty")
        );
        assert_eq!(rows(&ctx, "stop", &mut launcher)[0]["id"], json!("empty"));
        assert_eq!(
            rows(&ctx, "stop all", &mut launcher)[0]["id"],
            json!("empty")
        );
        assert_eq!(
            rows(&ctx, "5", &mut launcher)[0]["id"],
            json!("start:300:")
        );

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

        let first = rows(&ctx, "pause", &mut launcher);
        ctx.now_ms = now.saturating_add(1_000);
        assert_eq!(rows(&ctx, "pause", &mut launcher), first);

        ctx.now_ms = now.saturating_add(31_000);
        let later = rows(&ctx, "pause", &mut launcher);
        assert_ne!(later, first);
        assert!(serde_json::to_string(&later).expect("row").contains("9m"));

        ctx.now_ms = now;
        ctx.state = timers("changed");
        let changed = rows(&ctx, "pause", &mut launcher);
        assert_ne!(changed, first);
        assert!(
            serde_json::to_string(&changed)
                .expect("row")
                .contains("changed")
        );
    }

    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn start_rows_round_trip_through_activate() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let piece = prop::sample::select(vec![
            "1", "h", "5m", ".5h", "2,5m", " ", "walk", "a:b", "x",
        ]);
        let strategy = collection::vec(piece, 0..6);
        TestRunner::default()
            .run(&strategy, |pieces| {
                let query: String = pieces.concat();
                let ctx = test_context::context(
                    "query",
                    json!({}),
                    json!({}),
                    json!({}),
                );
                let row = start_row(&ctx, &query);
                let id = row["id"].as_str().expect("row id");
                match duration::split(&query) {
                    None => prop_assert_eq!(id, "invalid"),
                    Some((seconds, message)) => {
                        prop_assert_eq!(
                            id,
                            &format!(
                                "start:{seconds}:{}",
                                message.clone().unwrap_or_default()
                            )
                        );
                        let ops = super::super::activate(&ctx, id);
                        prop_assert_eq!(ops.len(), 1);
                        let value = serde_json::to_value(&ops[0]).expect("op");
                        prop_assert_eq!(
                            &value["value"]["seconds"],
                            &json!(seconds)
                        );
                        match &message {
                            None => prop_assert!(
                                value["value"].get("message").is_none()
                            ),
                            Some(text) => prop_assert_eq!(
                                &value["value"]["message"],
                                &json!(text)
                            ),
                        }
                    }
                }
                Ok(())
            })
            .expect("start row round trip property");
    }

    /// Fifty maximal messages, all quotes so JSON escaping doubles every
    /// byte, must keep the serialized launcher rows under the shell's
    /// 64 KiB bridge line.
    #[test]
    fn maximal_messages_fit_the_launcher_bridge_line() {
        let now: i64 = 1_800_000_000_000;
        let message = "\"".repeat(timer::MAX_MESSAGE_BYTES);
        let timers: Vec<Value> = (0..timer::MAX_TIMERS)
            .map(|index| {
                json!({
                    "id": index.to_string(),
                    "seconds": 600,
                    "label": "10m",
                    "message": message,
                    "paused": false,
                    "endsAt": now + 600_000,
                })
            })
            .collect();
        let host = json!({
            "now_ms": now,
            "setting": {
                "shell.time_format": "%H:%M",
                "shell.date_format": "%Y-%m-%d",
            },
        });
        let ctx = test_context::context(
            "query",
            json!({}),
            json!({ "timers": timers }),
            host,
        );
        let mut launcher = Launcher::new();
        let listed = rows(&ctx, "stop", &mut launcher);
        let encoded = serde_json::to_string(&listed).expect("rows");
        assert!(
            encoded.len() < 64 * 1024,
            "launcher rows are {} bytes",
            encoded.len()
        );
    }
}
