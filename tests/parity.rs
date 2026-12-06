//! Real-host parity for the emitted plugin.
//!
//! These start a private headless Umbriel compositor and the real Noctalia
//! shell, install `timed/`, drive the service and panels, and capture real
//! screenshots. Run them by hand with `cargo test --test parity -- --ignored`.

use std::process::Command;

const SCENARIO_TIMEOUT_SECS: &str = "60";

fn run(name: &str) {
    let scenario = format!("scenarios/{name}.json");
    let out = format!("target/parity/{name}");
    let trace = format!("target/parity/{name}.trace.json");
    let ok = Command::new("timeout")
        .args([
            SCENARIO_TIMEOUT_SECS,
            "noctalia-harness",
            "parity",
            &scenario,
            "--out",
            &out,
            "--trace",
            &trace,
        ])
        .status()
        .is_ok_and(|status| status.success());
    assert!(ok, "{name} parity run failed");
}

#[test]
#[ignore = "needs umbriel, noctalia, grim, dbus-run-session, and noctalia-harness"]
fn real_host_parity() {
    for name in ["timed", "timed-edge", "timed-expiry"] {
        run(name);
    }
}
