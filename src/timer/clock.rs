//! The render clock and the cache of formatted timer end times.

use std::borrow::Cow;
use std::cell::RefCell;

use noctalia_rs::Context;
use serde_json::Value;

type TimeCache = Vec<(String, i64, String)>;

const CACHE_CAPACITY: usize = 64;

thread_local! {
    static TIMES: RefCell<TimeCache> = const { RefCell::new(Vec::new()) };
}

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

#[derive(Clone, Debug, Default, Hash)]
pub struct Clock<'a> {
    pub now: i64,
    pub time: Cow<'a, str>,
    pub date: Cow<'a, str>,
}

impl<'a> Clock<'a> {
    #[must_use]
    pub fn read(ctx: &'a Context) -> Self {
        let setting = ctx.host.get("setting");
        let format = |key: &str| {
            setting
                .and_then(|host| host.get(key))
                .and_then(Value::as_str)
                .map_or(Cow::Borrowed(""), Cow::Borrowed)
        };
        Self {
            now: ctx.now_ms,
            time: format("shell.time_format"),
            date: format("shell.date_format"),
        }
    }
}
