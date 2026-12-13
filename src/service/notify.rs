//! The shell gives a plugin toast one fixed timeout, so completion posts through IPC,
//! where timeout `0` keeps the toast until dismissed. A refused post falls back to the toast.
use std::process::{Command, Stdio};

use serde_json::json;

const APP_NAME: &str = "Timed";

#[must_use]
pub(super) fn post(title: &str, body: &str) -> bool {
    Command::new("noctalia")
        .args(["msg", "notification-show"])
        .arg(payload(title, body))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn payload(title: &str, body: &str) -> String {
    json!({
        "app_name": APP_NAME,
        "summary": title,
        "body": body,
        "timeout_ms": 0,
    })
    .to_string()
}
