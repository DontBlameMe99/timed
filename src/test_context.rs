//! Test contexts: a plugin request without the bridge.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};

use noctalia_rs::Context;
use noctalia_rs::compat::Parts;
use serde_json::{Value, json};

use crate::timer::Timer;

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn data_dir() -> PathBuf {
    let index = NEXT.fetch_add(1, Ordering::Relaxed);
    let path =
        env::temp_dir().join(format!("timed-test-{}-{index}", process::id()));
    let _ = fs::remove_dir_all(&path);
    let _ = fs::create_dir_all(&path);
    path
}

#[expect(
    clippy::too_many_arguments,
    reason = "one argument per request part the handler reads"
)]
#[must_use]
pub fn context(
    event: &str,
    config: Value,
    state: Value,
    host: Value,
) -> Context {
    Context::new(
        Parts {
            entry: "test".to_owned(),
            event: event.to_owned(),
            payload: json!({}),
            config,
            state,
            host,
            data_dir: data_dir(),
        },
        super::build_plugin().translations_value(),
    )
}

/// A context with empty config, state, and host.
#[must_use]
pub fn empty(event: &str) -> Context {
    context(event, json!({}), json!({}), json!({}))
}

/// A running timer with ten minutes left, for tests that draw one.
#[must_use]
pub fn running_timer() -> Timer {
    Timer {
        id: "one".to_owned(),
        seconds: 600,
        label: "10m".to_owned(),
        message: None,
        paused: false,
        ends_at: Some(601_000),
        paused_ms: None,
    }
}

/// The host snapshot the widget, panel, and bench tests draw against.
#[must_use]
pub fn host(now: i64) -> Value {
    json!({
        "now_ms": now,
        "pluginDir": "/plugin",
        "pluginDataDir": "/data",
        "bar": { "vertical": false, "output_name": "DP-1" },
        "colors": {
            "primary": "#CBA6F7",
            "secondary": "#F9E2AF",
            "tertiary": "#8BD5CA",
            "error": "#F38BA8",
            "on_surface": "#CDD6F4",
            "on_surface_variant": "#A6ADC8",
            "outline_variant": "#4C4F69",
        },
        "setting": {
            "shell.font_family": "sans-serif",
            "shell.time_format": "%H:%M",
            "shell.date_format": "%Y-%m-%d",
        },
        "timed_state_version": 0,
    })
}

/// The widget settings every entry test starts from.
#[must_use]
pub fn widget_config() -> Value {
    json!({
        "show_text": true,
        "show_count": true,
        "show_progress": true,
        "hide_when_idle": false,
        "use_urgency_colors": true,
        "safe_color": "tertiary",
        "warning_color": "secondary",
        "urgent_color": "error",
        "idle_color": "primary",
    })
}
