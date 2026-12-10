//! Timed bar widget. Shows the nearest timer as a progress ring with the timer
//! count inside, plus the estimated remaining time. Left-clicking opens the
//! panel; right-clicking pauses or resumes the nearest timer.
//!
//! This file owns the entry point and the state a bar process keeps between
//! events. A pass is split over four submodules:
//!
//! - `memo` decides whether a pass would draw the picture already on screen. It
//!   follows the published timers, the theme, and the settings, and the tokens
//!   it records are the comparison.
//! - `render` turns a pass that misses into ops: the color subscription, the
//!   bar visibility, the ring or its text fallback, the tooltip, and the
//!   interval.
//! - `schedule` picks that interval, which is how long the host may sleep the
//!   widget before anything it shows can move.
//! - `ring` owns the picture the widget writes and shows, and `label` owns
//!   everything the widget says: the bar text, its color, the count badge, and
//!   the tooltip.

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

/// The panel a click opens. A panel is addressed by plugin id and entry id, and
/// `noctalia.toml` spells this one out as its `[[panel]]` entry, so the manifest
/// and this constant have to change together.
const PANEL_ID: &str = "dontblameme/timed:panel";

/// What one bar process remembers between events: the render cache, the ring
/// file and the picture in it, and the text, color, tooltip, and interval it
/// already pushed, so a pass only repeats what moved.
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
    tooltip: Option<String>,
    tooltip_tokens: Vec<u64>,
    tooltip_ids: Vec<String>,
    tooltip_cache: Vec<label::TooltipEntry>,
    text: Option<String>,
    color: Option<String>,
    interval: Option<i64>,
    memo: Memo,
}

impl Widget {
    fn new() -> Self {
        Self {
            path: None,
            published: urgency::Published::new(),
            ring: None,
            image_set: false,
            fallback: false,
            tooltip: None,
            tooltip_tokens: Vec::new(),
            tooltip_ids: Vec::new(),
            tooltip_cache: Vec::new(),
            text: None,
            color: None,
            interval: None,
            memo: Memo::default(),
        }
    }
}

static WIDGET: LazyLock<Mutex<Widget>> =
    LazyLock::new(|| Mutex::new(Widget::new()));

/// Handles one widget event.
///
/// # Errors
/// The signature matches the entry contract; this handler does not fail.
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

    /// The timer every widget test draws: a running one with time left.
    pub(super) fn running() -> Timer {
        Timer {
            id: "one".to_owned(),
            seconds: 100,
            label: "1m 40s".to_owned(),
            message: None,
            paused: false,
            ends_at: Some(1_100_000),
            remaining_ms: None,
        }
    }
}
