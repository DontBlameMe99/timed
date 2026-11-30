//! The render clock and the cache of formatted timer end times.

use std::cell::RefCell;

use noctalia_rs::Context;
use serde_json::Value;

type TimeCache = Vec<(String, i64, String)>;

/// How many formatted end times the cache keeps.
///
/// A render formats one end time per visible timer, and the same few end times
/// come back every second, so a handful of entries covers a bar plus an open
/// panel. The cap only stops a long-lived shell from accumulating every distinct
/// end time it ever drew.
const CACHE_CAPACITY: usize = 64;

thread_local! {
    static TIMES: RefCell<TimeCache> = const { RefCell::new(Vec::new()) };
}

/// Formats a timer end time. The shell asks for the same end time on every
/// render, so keep the last few results instead of formatting through chrono
/// again each second.
#[must_use]
pub fn format_time(ctx: &Context, format: &str, seconds: i64) -> String {
    if let Some(cached) = TIMES.with(|times| {
        times
            .borrow()
            .iter()
            .find(|(pattern, at, _)| pattern == format && *at == seconds)
            .map(|(_, _, text)| text.clone())
    }) {
        return cached;
    }
    let text = ctx.format_time_at(format, Some(seconds), None);
    TIMES.with(|slot| {
        let mut cache = slot.borrow_mut();
        if cache.len() >= CACHE_CAPACITY {
            cache.remove(0);
        }
        cache.push((format.to_owned(), seconds, text.clone()));
    });
    text
}

/// The render clock and the shell's time and date formats, read once per
/// event.
#[derive(Clone, Debug, Default, Hash)]
pub struct Clock {
    pub now: i64,
    pub time: String,
    pub date: String,
}

impl Clock {
    #[must_use]
    pub fn read(ctx: &Context) -> Self {
        Self {
            now: ctx.now_ms,
            time: ctx
                .setting("shell.time_format")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            date: ctx
                .setting("shell.date_format")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }
    }
}
