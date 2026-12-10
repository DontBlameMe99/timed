//! The notification a finished timer posts.
//!
//! A `notify` op asks the shell for a toast, and the shell gives a plugin toast
//! one fixed timeout, so a timer that ends while the screen is off scrolls away
//! unread. The shell's IPC takes that timeout, and `0` keeps the toast until it
//! is dismissed, so the completion is posted through the IPC instead.
//!
//! The command, its reply, and the payload are all outside this plugin's
//! control, so a refused or unavailable post falls back to the toast: a timer
//! that ends silently is worse than one that scrolls away.

use std::process::{Command, Stdio};

use serde_json::json;

/// The application the notification is filed under.
const APP_NAME: &str = "Timed";

/// Posts the completion through the shell, and reports whether it was accepted.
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

/// The payload `notification-show` reads: the timer's text, and the timeout
/// that keeps the toast on screen.
fn payload(title: &str, body: &str) -> String {
    json!({
        "app_name": APP_NAME,
        "summary": title,
        "body": body,
        "timeout_ms": 0,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn payload_keeps_the_toast_and_carries_the_text() {
        let value: Value =
            serde_json::from_str(&payload("Timed", "5m timer finished"))
                .expect("json");

        assert_eq!(value["app_name"], json!(APP_NAME));
        assert_eq!(value["summary"], json!("Timed"));
        assert_eq!(value["body"], json!("5m timer finished"));
        assert_eq!(value["timeout_ms"], json!(0));
    }

    /// A finished timer's toast must stay until dismissed (#41), whatever
    /// text the user gave it: the payload always carries timeout 0 and the
    /// exact title and body.
    #[test]
    fn payload_round_trips_arbitrary_text() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let text = collection::vec(any::<char>(), 0..24)
            .prop_map(|chars| chars.into_iter().collect::<String>());
        let strategy = (text.clone(), text);
        TestRunner::default()
            .run(&strategy, |(title, body)| {
                let value: Value =
                    serde_json::from_str(&payload(&title, &body))
                        .expect("json");
                prop_assert_eq!(value.as_object().expect("object").len(), 4);
                prop_assert_eq!(&value["app_name"], &json!(APP_NAME));
                prop_assert_eq!(&value["summary"], &json!(&title));
                prop_assert_eq!(&value["body"], &json!(&body));
                prop_assert_eq!(&value["timeout_ms"], &json!(0));
                Ok(())
            })
            .expect("payload property");
    }
}
