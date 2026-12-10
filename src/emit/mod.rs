//! `emit`, with the generated bridge trimmed to what this plugin reads.
//!
//! noctalia-rs snapshots retired color roles and many shell settings in its
//! bridge. The plugin validator scans every `.luau` file for the retired roles,
//! and the host warns on every event for settings that do not exist in the
//! active shell. Neither is needed here, so `emit` removes them. It also keeps
//! only the host fields Timed reads and includes the font in the snapshot so
//! the widget cache works without a synchronous query. Drop this module once
//! noctalia-rs stops listing them.

use std::env;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::process::ExitCode;

use crate::build_plugin;
use crate::timer::{COLORS_KEY, COMMAND_KEY, LAST_COMMAND_KEY, STATE_KEY};
use noctalia_rs::{EntryKind, Plugin};

/// The settings the plugin reads, spelled as the snapshot spells them.
const USED_SETTINGS: &str = include_str!("luau/used_settings.lua");

/// The color roles the plugin draws with, spelled as the snapshot spells them.
const USED_COLORS: &str = include_str!("luau/used_colors.lua");

/// Snapshots only the settings and colors each entry reads, for the events
/// that need them.
const SNAPSHOT: &str = include_str!("luau/snapshot.lua");

/// Encodes a request and spools it to the helper directory, so a key press
/// does not re-encode the whole config and state.
const SPOOL: &str = include_str!("luau/spool.lua");

/// Picks the settings and color roles to snapshot from the entry name, so a
/// launcher query does not ask the shell for bar settings it cannot use.
const ENTRY_SNAPSHOT: &str = include_str!("luau/entry_snapshot.lua");

pub fn run() -> Option<ExitCode> {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("emit") {
        return None;
    }
    let Some(dir) = args.next() else {
        return Some(failure("emit needs a target directory"));
    };
    let Some(helper) = args.next() else {
        return Some(failure("emit needs a helper name"));
    };

    Some(match emit(Path::new(&dir), &helper) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => failure(&error.to_string()),
    })
}

fn failure(message: &str) -> ExitCode {
    eprintln!("noctalia: {message}");
    ExitCode::FAILURE
}

fn emit(dir: &Path, helper: &str) -> io::Result<()> {
    let plugin = build_plugin();
    check_the_widget_entry(&plugin)?;
    plugin.emit(dir, helper)?;

    let bridge_path = dir.join("lib/bridge.luau");
    let source = fs::read_to_string(&bridge_path)?;
    let fixed = prune_bridge(&source)?;
    if fixed != source {
        fs::write(&bridge_path, fixed)?;
    }
    let panel_path = dir.join("panel.luau");
    let source = fs::read_to_string(&panel_path)?;
    let fixed = prune_panel(&source)?;
    if fixed != source {
        fs::write(&panel_path, fixed)?;
    }

    Ok(())
}

/// Both bridge partials branch on the widget's own entry id, and both are
/// written by hand. A manifest rename that misses one silently drops the bar
/// fields, or the widget's colors and font, so `emit` refuses to start on a
/// disagreement.
fn check_the_widget_entry(plugin: &Plugin) -> io::Result<()> {
    let Some(widget) = plugin
        .entries
        .iter()
        .find(|entry| matches!(entry.kind, EntryKind::Widget))
    else {
        return Err(io::Error::other("the plugin has no widget entry"));
    };
    let id = widget.id.as_ref();
    for (partial, source, branch) in [
        (
            "src/emit/luau/snapshot.lua",
            SNAPSHOT,
            format!("if M.entry == \"{id}\""),
        ),
        (
            "src/emit/luau/entry_snapshot.lua",
            ENTRY_SNAPSHOT,
            format!("if entry == \"{id}\""),
        ),
    ] {
        if !source.contains(&branch) {
            return Err(io::Error::other(format!(
                "{partial} does not branch on the widget entry {id}"
            )));
        }
    }
    for key in [COMMAND_KEY, LAST_COMMAND_KEY, COLORS_KEY] {
        if !SNAPSHOT.contains(&format!("\"{key}\"")) {
            return Err(io::Error::other(format!(
                "src/emit/luau/snapshot.lua does not read the state key {key}"
            )));
        }
    }
    let panel = plugin
        .entries
        .iter()
        .find(|entry| matches!(entry.kind, EntryKind::Panel { .. }));
    let service = plugin
        .entries
        .iter()
        .find(|entry| matches!(entry.kind, EntryKind::Service));
    let panel_id = panel.map(|entry| entry.id.as_ref());
    for (name, found) in [("panel", panel), ("service", service)] {
        let Some(entry) = found else {
            return Err(io::Error::other(format!(
                "the plugin has no {name} entry"
            )));
        };
        let id = entry.id.as_ref();
        if !SNAPSHOT.contains(&format!("M.entry == \"{id}\"")) {
            return Err(io::Error::other(format!(
                "src/emit/luau/snapshot.lua does not branch on the {name} entry {id}"
            )));
        }
    }
    if let Some(id) = panel_id
        && !ENTRY_SNAPSHOT.contains(&format!("entry == \"{id}\""))
    {
        return Err(io::Error::other(format!(
            "src/emit/luau/entry_snapshot.lua does not branch on the panel entry {id}"
        )));
    }
    check_the_launcher_entry(plugin)?;
    Ok(())
}

/// The prefixed launcher draws action rows with the shell's time formats, so
/// `entry_snapshot.lua` has to branch on its id. The global launcher only
/// draws the start row and stays on the empty branch by design.
fn check_the_launcher_entry(plugin: &Plugin) -> io::Result<()> {
    let prefixed = plugin.entries.iter().find(|entry| {
        matches!(entry.kind, EntryKind::LauncherProvider { .. })
            && entry
                .config
                .as_ref()
                .and_then(|config| config.include_in_global_search)
                != Some(true)
    });
    let Some(entry) = prefixed else {
        return Err(io::Error::other(
            "the plugin has no prefixed launcher entry",
        ));
    };
    let id = entry.id.as_ref();
    if ENTRY_SNAPSHOT.contains(&format!("entry == \"{id}\"")) {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "src/emit/luau/entry_snapshot.lua does not branch on the launcher entry {id}"
        )))
    }
}

/// Trims the generated bridge down to the parts the plugin reads.
///
/// Every step gets its own function: they are independent text transforms.
///
/// Some steps assert. `drop_host_merge_helpers`, `install_snapshot` and
/// `install_spool_writer` error when the function they replace is gone, each
/// `replace_table` errors when its table is missing or has no end, and the
/// steps that install the per-entry snapshot paths and the cached state texts
/// error when their anchor is gone. Those anchors are structure the plugin
/// needs, so an upstream rename names the step instead of shipping a bridge
/// that fails at runtime.
///
/// The rest only tidy text and are silent by design:
/// `encode_the_response_in_place`, `drop_fixed_snapshot_plumbing` and the
/// three `replace` calls in `prune_panel` use a bare `String::replace`, so
/// they no-op when the text is already absent. That is what lets them stay
/// after the generator stops emitting the code they clean up: the output is
/// the same either way. `prune_panel` keeps one closing check, which errors
/// if the panel would still tick while closed.
fn prune_bridge(source: &str) -> io::Result<String> {
    let mut bridge = source.to_owned();
    replace_table(&mut bridge, "local COLOR_ROLES = {", USED_COLORS)?;
    replace_table(&mut bridge, "local SETTING_PATHS = {", USED_SETTINGS)?;
    encode_the_response_in_place(&mut bridge);
    drop_fixed_snapshot_plumbing(&mut bridge);
    drop_host_merge_helpers(&mut bridge)?;
    install_snapshot(&mut bridge)?;
    install_spool_writer(&mut bridge)?;
    rewrite_setup(&mut bridge)?;
    declare_state_texts(&mut bridge)?;
    refresh_state_texts(&mut bridge)?;
    if !bridge.contains(&format!("local STATE_KEY = \"{STATE_KEY}\"")) {
        return Err(io::Error::other(
            "the bridge STATE_KEY no longer matches the Rust STATE_KEY",
        ));
    }
    Ok(bridge)
}

/// The byte range from `start_marker` through `end_marker`, keeping the
/// marker's trailing character with the text after it.
fn span(
    source: &str,
    start_marker: &str,
    end_marker: &str,
) -> Option<Range<usize>> {
    let start = source.find(start_marker)?;
    let offset = source[start..].find(end_marker)?;
    let end = start
        .saturating_add(offset)
        .saturating_add(end_marker.len().saturating_sub(1));
    Some(start..end)
}

/// Swaps one whole table for `replacement`. An error when the table is
/// missing or has no end, so an upstream rename names the step.
fn replace_table(
    bridge: &mut String,
    marker: &str,
    replacement: &str,
) -> io::Result<()> {
    let Some(range) = span(bridge, marker, "\n}\n") else {
        return Err(io::Error::other(format!("cannot find {marker}")));
    };
    bridge.replace_range(range, replacement);
    Ok(())
}

/// Encodes the response directly: the bridge no longer has a byte copy step,
/// and the value is already a JSON string.
fn encode_the_response_in_place(bridge: &mut String) {
    *bridge = bridge.replace(
        "noctalia.json.encode(encodeBytes(response))",
        "noctalia.json.encode(response)",
    );
}

/// Drops the bookkeeping for a fixed host snapshot the helper no longer sends.
fn drop_fixed_snapshot_plumbing(bridge: &mut String) {
    *bridge = bridge
        .replace("local fixed_host = nil\nlocal fixed_sent = false\n", "")
        .replace("    -- A fresh helper has no cached fixed snapshot.\n", "")
        .replace(
            "    -- The helper may have rejected the request that carried the fixed part,\n    -- so it has to travel again with the next one.\n",
            "",
        )
        .replace("    fixed_sent = false\n", "");
}

/// Removes the helpers that merged a fixed snapshot with a live one, because
/// the bridge now snapshots per request instead.
fn drop_host_merge_helpers(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function sameValue", "")?;
    replace_function(bridge, "local function mergeHost", "")
}

/// Replaces the snapshot with one that asks only for what the entry reads.
fn install_snapshot(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function snapshot()", SNAPSHOT)
}

/// Replaces the spool writer with one that reuses the encoded config and
/// state, and adds the encoder it needs.
fn install_spool_writer(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function writeRequest(request)", SPOOL)
}

/// Teaches `M.setup` to pick the snapshot paths per entry, and drops the
/// fixed snapshot it used to merge into `M.host`.
fn rewrite_setup(bridge: &mut String) -> io::Result<()> {
    *bridge = bridge.replace(
        "  M.entry = entry\n",
        &format!("  M.entry = entry\n{ENTRY_SNAPSHOT}\n"),
    );
    *bridge = bridge.replace(
        "  local host, fixed = snapshot()\n  M.host = mergeHost(fixed, host)\n  startStream()",
        "  startStream()",
    );
    if bridge.contains(ENTRY_SNAPSHOT)
        && !bridge.contains("M.host = mergeHost(fixed, host)")
    {
        Ok(())
    } else {
        Err(io::Error::other(
            "cannot install the entry snapshot in M.setup",
        ))
    }
}

/// Declares the cached config, state, and version texts next to `M.state`.
fn declare_state_texts(bridge: &mut String) -> io::Result<()> {
    *bridge = bridge.replacen(
        "M.state = {}\n",
        "M.state = {}\nlocal CONFIG_JSON = \"{}\"\nlocal STATE_JSON = \"{}\"\nlocal STATE_VERSION = 0\n",
        1,
    );
    if bridge.contains("local CONFIG_JSON =") {
        Ok(())
    } else {
        Err(io::Error::other("cannot declare the cached state texts"))
    }
}

/// Re-encodes the cached texts whenever the state changes, and bumps the
/// version so the plugin can tell a fresh snapshot from a stale one.
fn refresh_state_texts(bridge: &mut String) -> io::Result<()> {
    *bridge = bridge.replace(
        "  M.state = noctalia.state.get(STATE_KEY) or {}\n",
        "  M.state = noctalia.state.get(STATE_KEY) or {}\n  STATE_VERSION += 1\n  CONFIG_JSON = noctalia.json.encode(M.config) or \"{}\"\n  STATE_JSON = noctalia.json.encode(M.state) or \"{}\"\n",
    );
    *bridge = bridge.replace(
        "    M.state = value or {}\n",
        "    M.state = value or {}\n    STATE_VERSION += 1\n    STATE_JSON = noctalia.json.encode(M.state) or \"{}\"\n",
    );
    if bridge.matches("STATE_VERSION += 1").count() >= 2 {
        Ok(())
    } else {
        Err(io::Error::other("cannot refresh the cached state texts"))
    }
}

/// Replaces one whole function, from `start_marker` to the `end` that closes
/// it.
fn replace_function(
    source: &mut String,
    start_marker: &str,
    replacement: &str,
) -> io::Result<()> {
    if !source.contains(start_marker) {
        return Err(io::Error::other(format!("cannot find {start_marker}")));
    }
    let Some(range) = span(source, start_marker, "\nend\n") else {
        return Err(io::Error::other(format!(
            "cannot find the end of {start_marker}"
        )));
    };
    source.replace_range(range, replacement);
    Ok(())
}

/// Ticks the panel only while it is open: the ring and the rows are the only
/// things that need a per-second repaint, and the bar draws its own.
fn prune_panel(source: &str) -> io::Result<String> {
    let fixed = source
        .replace(
            "\npanel.setWantsSecondTicks(true)\nbridge.call(\"render\"",
            "\nbridge.call(\"render\"",
        )
        .replace(
            "function onOpen(context) bridge.call(\"open\", { context = context }) end",
            "function onOpen(context)\n  panel.setWantsSecondTicks(true)\n  bridge.call(\"open\", { context = context })\nend",
        )
        .replace(
            "function onClose() bridge.call(\"close\") end",
            "function onClose()\n  panel.setWantsSecondTicks(false)\n  bridge.call(\"close\")\nend",
        );
    if fixed.contains("panel.setWantsSecondTicks(true)")
        && fixed
            .contains("panel.setWantsSecondTicks(true)\nbridge.call(\"render\"")
    {
        return Err(io::Error::other("the panel still ticks while closed"));
    }
    Ok(fixed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_panel_ticks_only_while_open() {
        let source = "function onOpen(context) bridge.call(\"open\", { context = context }) end\nfunction onClose() bridge.call(\"close\") end\npanel.setWantsSecondTicks(true)\nbridge.call(\"render\", { source = \"load\" })\n";
        let pruned = prune_panel(source).expect("pruned");
        assert!(pruned.contains(
            "function onOpen(context)\n  panel.setWantsSecondTicks(true)"
        ));
        assert!(pruned.contains(
            "function onClose()\n  panel.setWantsSecondTicks(false)"
        ));
        assert!(
            !pruned.contains("panel.setWantsSecondTicks(true)\nbridge.call")
        );
    }

    /// The bridge tables are replaced wholesale with the positive used
    /// tables (#21, #54): whatever a generator lists, only the used roles
    /// and settings survive, and the text around the table is untouched.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn replace_table_swaps_the_whole_table_for_the_used_one() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let marker = prop::sample::select(vec![
            "local COLOR_ROLES = {",
            "local SETTING_PATHS = {",
        ]);
        let strategy = (
            collection::vec(
                (0_u32..10_000).prop_map(|n| format!("zzz_{n}")),
                0..8,
            ),
            marker,
        );
        TestRunner::default()
            .run(&strategy, |(entries, marker)| {
                let replacement = if marker.contains("COLOR_ROLES") {
                    USED_COLORS
                } else {
                    USED_SETTINGS
                };
                let mut bridge = format!("HEAD{marker}\n");
                for entry in &entries {
                    bridge.push_str("  \"");
                    bridge.push_str(entry);
                    bridge.push_str("\",\n");
                }
                bridge.push_str("}\nTAIL");
                replace_table(&mut bridge, marker, replacement)
                    .expect("table replaced");
                prop_assert!(bridge.starts_with("HEAD"));
                prop_assert!(bridge.ends_with("TAIL"));
                prop_assert!(bridge.contains(replacement));
                for entry in &entries {
                    let quoted = format!("\"{entry}\"");
                    prop_assert!(!bridge.contains(&quoted));
                }
                Ok(())
            })
            .expect("replace table property");
    }

    /// A missing table or a missing end must fail the prune loudly (#54):
    /// silently keeping the generator table ships retired roles again.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn replace_table_errors_without_a_complete_table() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (any::<bool>(), any::<bool>());
        TestRunner::default()
            .run(&strategy, |(has_marker, has_end)| {
                let mut bridge = String::new();
                if has_marker {
                    bridge.push_str("local COLOR_ROLES = {\n");
                }
                if has_end {
                    bridge.push_str("}\n");
                }
                let result = replace_table(
                    &mut bridge,
                    "local COLOR_ROLES = {",
                    USED_COLORS,
                );
                prop_assert_eq!(result.is_ok(), has_marker && has_end);
                Ok(())
            })
            .expect("replace table error property");
    }
}
