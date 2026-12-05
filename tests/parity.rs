//! Real-host parity for the emitted plugin.
//!
//! This starts a private headless Umbriel compositor and the real Noctalia
//! shell, installs `timed/`, drives the service and panel, and captures real
//! screenshots. It is ignored by default because it needs the host commands on
//! `PATH` and a Linux Wayland host.

use std::process::Command;

#[test]
#[ignore = "needs umbriel, noctalia, grim, dbus-run-session, and noctalia-harness"]
fn real_host_parity() {
    let status = Command::new("noctalia-harness")
        .args([
            "parity",
            "scenarios/timed.json",
            "--out",
            "target/parity/shots",
            "--trace",
            "target/parity/trace.json",
        ])
        .status()
        .expect("run noctalia-harness");
    assert!(status.success(), "parity run failed");
}
