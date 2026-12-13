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
pub struct Clock {
    pub now: i64,
    pub time: String,
    pub date: String,
}

impl Clock {
    #[must_use]
    pub fn read(ctx: &Context) -> Self {
        let setting = |key: &str| {
            ctx.setting(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Self {
            now: ctx.now_ms,
            time: setting("shell.time_format"),
            date: setting("shell.date_format"),
        }
    }
}
