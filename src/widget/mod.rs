mod label;
mod memo;
mod render;
mod ring;
mod schedule;

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use noctalia_rs::{Context, Op, Result};
use serde_json::Value;

use self::memo::Memo;
use self::render::render;
use self::ring::{Picture, cleanup};
use crate::sync::lock;
use crate::timer;
use crate::urgency;

/// Change together with the `[[panel]]` id in `noctalia.toml`, or clicks target a missing panel.
const PANEL_ID: &str = "dontblameme/timed:panel";

#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent one-time render flags"
)]
struct Widget {
    path: Option<PathBuf>,
    published: urgency::Published,
    ring: Option<Picture>,
    image_set: bool,
    fallback: bool,
    ring_failed: bool,
    tooltip: Option<String>,
    empty_tooltip: Option<String>,
    tooltip_cache: Vec<label::TooltipEntry>,
    config: Option<label::Config>,
    text: Option<String>,
    color: Option<String>,
    interval: Option<i64>,
    memo: Memo,
}

static WIDGET: LazyLock<Mutex<Widget>> =
    LazyLock::new(|| Mutex::new(Widget::default()));

/// # Errors
/// The signature matches the entry contract. This handler does not fail.
pub fn update(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "click" => Ok(vec![Op::TogglePanel {
            id: PANEL_ID.to_owned(),
        }]),
        "right_click" => {
            let id = ctx
                .state
                .get("timers")
                .and_then(Value::as_array)
                .and_then(|timers| timers.first())
                .and_then(|timer| timer.get("id"))
                .and_then(Value::as_str);
            let op = id.and_then(|entry| timer::toggle_id(ctx, entry));
            Ok(op.into_iter().collect())
        }
        "exit" => {
            cleanup(&mut lock(&WIDGET));
            Ok(Vec::new())
        }
        _ => Ok(render(ctx, &mut lock(&WIDGET))),
    }
}

#[cfg(test)]
mod fixtures {
    use crate::timer::Timer;

    pub(super) fn running() -> Timer {
        Timer {
            id: "one".to_owned(),
            seconds: 100,
            label: "1m 40s".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(1_100_000),
            paused_ms: None,
        }
    }
}
