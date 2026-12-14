//! Removes retired color roles and nonexistent settings noctalia-rs still snapshots:
//! the validator rejects the former and the host warns on the latter. It keeps only
//! the fields Timed reads, plus the font, so the widget cache needs no synchronous query.
//! Prune steps that only tidy text stay silent, so they keep working when upstream stops
//! emitting that text. Steps replacing structure the plugin needs assert instead.
use std::env;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::process::ExitCode;

use crate::build_plugin;
use crate::timer::{COLORS_KEY, COMMAND_KEY, LAST_COMMAND_KEY, STATE_KEY};
use noctalia_rs::{EntryKind, Plugin};

const USED_SETTINGS: &str = include_str!("luau/used_settings.lua");

const USED_COLORS: &str = include_str!("luau/used_colors.lua");

const SNAPSHOT: &str = include_str!("luau/snapshot.lua");

const SPOOL: &str = include_str!("luau/spool.lua");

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

/// Both bridge partials branch on the widget entry id. A manifest rename missing one
/// silently drops bar fields or widget colors and font, so refuse to start on disagreement.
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
    if !bridge.contains("local function callFn") {
        return Err(io::Error::other(
            "the bridge no longer defines callFn, which snapshot.lua calls",
        ));
    }
    Ok(bridge)
}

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

fn encode_the_response_in_place(bridge: &mut String) {
    *bridge = bridge.replace(
        "noctalia.json.encode(encodeBytes(response))",
        "noctalia.json.encode(response)",
    );
}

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

fn drop_host_merge_helpers(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function sameValue", "")?;
    replace_function(bridge, "local function mergeHost", "")
}

fn install_snapshot(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function snapshot()", SNAPSHOT)
}

fn install_spool_writer(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function writeRequest(request)", SPOOL)
}

fn rewrite_setup(bridge: &mut String) -> io::Result<()> {
    // Both anchors must be present. Without the second, the entry snapshot
    // installs but `startStream()` never runs and events queue forever, and
    // a check on the merged text alone cannot tell that apart from success
    // when the merge line itself was renamed away.
    if !bridge.contains("  M.entry = entry\n")
        || !bridge.contains(
            "  local host, fixed = snapshot()\n  M.host = mergeHost(fixed, host)\n  startStream()",
        )
    {
        return Err(io::Error::other(
            "cannot install the entry snapshot in M.setup",
        ));
    }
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
        && bridge.contains("  startStream()")
    {
        Ok(())
    } else {
        Err(io::Error::other(
            "cannot install the entry snapshot in M.setup",
        ))
    }
}

fn declare_state_texts(bridge: &mut String) -> io::Result<()> {
    *bridge = bridge.replacen(
        "M.state = {}\n",
        "M.state = {}\nlocal CONFIG_JSON = \"{}\"\nlocal STATE_JSON = \"{}\"\nlocal STATE_VERSION = 0\n",
        1,
    );
    if bridge.contains(
        "local CONFIG_JSON = \"{}\"\nlocal STATE_JSON = \"{}\"\nlocal STATE_VERSION = 0\n",
    ) {
        Ok(())
    } else {
        Err(io::Error::other("cannot declare the cached state texts"))
    }
}

fn refresh_state_texts(bridge: &mut String) -> io::Result<()> {
    // Both refresh anchors must be present. Counting version bumps alone
    // cannot tell one anchor firing twice from both sites refreshing.
    if !bridge.contains("  M.state = noctalia.state.get(STATE_KEY) or {}\n")
        || !bridge.contains("    M.state = value or {}\n")
    {
        return Err(io::Error::other("cannot refresh the cached state texts"));
    }
    *bridge = bridge.replace(
        "  M.state = noctalia.state.get(STATE_KEY) or {}\n",
        "  M.state = noctalia.state.get(STATE_KEY) or {}\n  STATE_VERSION += 1\n  CONFIG_JSON = noctalia.json.encode(M.config) or \"{}\"\n  STATE_JSON = noctalia.json.encode(M.state) or \"{}\"\n",
    );
    *bridge = bridge.replace(
        "    M.state = value or {}\n",
        "    M.state = value or {}\n    STATE_VERSION += 1\n    STATE_JSON = noctalia.json.encode(M.state) or \"{}\"\n",
    );
    if bridge.matches("CONFIG_JSON = noctalia.json.encode").count() == 1
        && bridge.matches("STATE_JSON = noctalia.json.encode").count() == 2
    {
        Ok(())
    } else {
        Err(io::Error::other("cannot refresh the cached state texts"))
    }
}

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
    // The tick installs are this plugin's behavior, not cleanup, so a
    // renamed one-liner upstream must fail here instead of shipping a
    // panel that never ticks.
    if !fixed.contains(
        "function onOpen(context)\n  panel.setWantsSecondTicks(true)\n  bridge.call(\"open\", { context = context })\nend",
    ) || !fixed.contains(
        "function onClose()\n  panel.setWantsSecondTicks(false)\n  bridge.call(\"close\")\nend",
    ) {
        return Err(io::Error::other(
            "cannot install panel second ticks on open and close",
        ));
    }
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

    #[test]
    fn prune_steps_error_when_their_anchor_is_gone() {
        // A renamed merge line must not pass as a successful install with
        // `startStream()` missing from setup.
        let mut bridge =
            "  M.entry = entry\n  M.host = mergeHost(fixed, host)\n".to_owned();
        assert!(rewrite_setup(&mut bridge).is_err());
        // One refresh anchor firing cannot stand in for both sites.
        let mut bridge =
            "  M.state = noctalia.state.get(STATE_KEY) or {}\n".to_owned();
        assert!(refresh_state_texts(&mut bridge).is_err());
        // A renamed onOpen one-liner must not ship a panel that never ticks.
        let source = "function onOpenRenamed(context) bridge.call(\"open\", { context = context }) end\nfunction onClose() bridge.call(\"close\") end\n";
        assert!(prune_panel(source).is_err());
    }
}
