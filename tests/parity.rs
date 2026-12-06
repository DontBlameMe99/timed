//! Real-host parity for the emitted plugin.
//!
//! This starts a private headless Umbriel compositor and the real Noctalia
//! shell, installs `timed/`, drives the service and panels, and captures real
//! screenshots. It is ignored by default because it needs the host commands on
//! `PATH` and a Linux Wayland host.

use std::process::Command;

fn run(name: &str) {
    let scenario = format!("scenarios/{name}.json");
    let out = format!("target/parity/{name}");
    let trace = format!("target/parity/{name}.trace.json");
    let ok = Command::new("noctalia-harness")
        .args(["parity", &scenario, "--out", &out, "--trace", &trace])
        .status()
        .is_ok_and(|status| status.success());
    assert!(ok, "{name} parity run failed");
}

#[test]
#[ignore = "needs umbriel, noctalia, grim, dbus-run-session, and noctalia-harness"]
fn real_host_parity() {
    for name in [
        "timed",
        "timed-edge",
        "timed-expiry",
        "timed-countdown",
        "timed-settings-idle-hidden",
        "timed-settings-idle-shown",
        "timed-settings-text-off",
        "timed-settings-count-off",
        "timed-settings-ring-off",
        "timed-settings-idle-color",
        "timed-settings-colors-off",
        "timed-settings-custom-colors",
        "timed-format",
        "timed-format-day",
        "timed-format-week",
        "timed-format-month",
        "timed-format-year",
        "timed-expire-live",
        "timed-expire-many",
        "timed-100y",
        "timed-empty",
        "timed-launcher-global",
    ] {
        run(name);
    }
}
