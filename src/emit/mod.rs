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
use std::path::Path;
use std::process::ExitCode;

use crate::build_plugin;
use crate::timer::{COLORS_KEY, COMMAND_KEY, LAST_COMMAND_KEY, STATE_KEY};
use noctalia_rs::{EntryKind, Plugin};

/// Color roles noctalia-rs retired. The plugin validator reads every `.luau`
/// file, so a role that survives here fails the check instead of a render.
const RETIRED_COLOR_ROLES: [&str; 2] = ["surface_variant", "outline"];

/// Only the font and the two time formats are read from the host snapshot.
const UNUSED_SETTINGS: [&str; 15] = [
    "shell.offline_mode",
    "shell.lang",
    "shell.language",
    "shell.corner_radius_scale",
    "shell.show_close_buttons",
    "general.language",
    "bar",
    "bar.order",
    "widget",
    "desktop_widgets",
    "desktop_widgets.widget",
    "theme.source",
    "theme.pure_black_dark",
    "theme.wallpaper_scheme",
    "system.monitor.network_poll_seconds",
];

/// The color roles the plugin draws with, spelled as the snapshot spells them.
const USED_COLORS: &str = include_str!("luau/used_colors.lua");

/// Builds a request out of the parts the bridge already encoded, so a key
/// press does not re-encode the whole config and state.
const ENCODE_REQUEST: &str = include_str!("luau/encode_request.lua");

/// Snapshots only the settings and colors each entry reads, for the events
/// that need them.
const SNAPSHOT: &str = include_str!("luau/snapshot.lua");

/// Spools one request to the helper directory; `ENCODE_REQUEST` has already
/// defined the encoder by the time this runs.
const WRITE_REQUEST: &str = include_str!("luau/write_request.lua");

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

    rewrite_file(&dir.join("lib/bridge.luau"), prune_bridge)?;
    rewrite_file(&dir.join("panel.luau"), prune_panel)?;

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

/// Rewrites one generated file in place, leaving it untouched when the
/// transform changes nothing.
fn rewrite_file(
    path: &Path,
    transform: fn(&str) -> io::Result<String>,
) -> io::Result<()> {
    let source = fs::read_to_string(path)?;
    let fixed = transform(&source)?;
    if fixed != source {
        fs::write(path, fixed)?;
    }
    Ok(())
}

/// Trims the generated bridge down to the parts the plugin reads.
///
/// Every step gets its own function: they are independent text transforms.
///
/// Some steps assert. `drop_listed_lines` errors when a listed table entry
/// survives, `drop_host_merge_helpers`, `install_snapshot` and
/// `install_spool_writer` error when the function they replace is gone,
/// `keep_only_used_color_roles` errors when `COLOR_ROLES` has no table or no
/// end, and the steps that install the font setting, the per-entry snapshot
/// paths, and the cached state texts error when their anchor is gone. Those
/// anchors are structure the plugin needs, so an upstream rename names the
/// step instead of shipping a bridge that fails at runtime.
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
    drop_listed_lines(
        &mut bridge,
        &RETIRED_COLOR_ROLES,
        "the bridge still lists",
    )?;
    drop_listed_lines(&mut bridge, &UNUSED_SETTINGS, "the bridge still reads")?;
    add_font_family_setting(&mut bridge)?;
    keep_only_used_color_roles(&mut bridge)?;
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

/// Removes the quoted, comma-terminated table entries named in `listed`.
///
/// `rejection` opens the error message, so a leftover entry names the check it
/// would fail.
fn drop_listed_lines(
    bridge: &mut String,
    listed: &[&str],
    rejection: &str,
) -> io::Result<()> {
    for entry in listed {
        let line = format!("  \"{entry}\",\n");
        *bridge = bridge.replace(&line, "");
        if bridge.contains(&line) {
            return Err(io::Error::other(format!("{rejection} {entry}")));
        }
    }
    Ok(())
}

/// Puts the font next to the two time formats, because the widget cache reads
/// it from the snapshot instead of asking the shell for it.
fn add_font_family_setting(bridge: &mut String) -> io::Result<()> {
    let time_format = "  \"shell.time_format\",\n";
    let font = "  \"shell.font_family\",\n";
    if bridge.contains(time_format) && !bridge.contains(font) {
        *bridge = bridge.replace(time_format, &format!("{time_format}{font}"));
    }
    if bridge.contains(font) {
        Ok(())
    } else {
        Err(io::Error::other(
            "cannot find shell.time_format to add shell.font_family next to",
        ))
    }
}

/// Swaps the snapshot's color role table for the roles the plugin draws with.
fn keep_only_used_color_roles(bridge: &mut String) -> io::Result<()> {
    let Some(start) = bridge.find("local COLOR_ROLES = {") else {
        return Err(io::Error::other("cannot find COLOR_ROLES"));
    };
    let Some(offset) = bridge[start..].find("\n}\n") else {
        return Err(io::Error::other("cannot find the end of COLOR_ROLES"));
    };
    let end = start.saturating_add(offset).saturating_add(3);
    bridge.replace_range(start..end, &format!("{USED_COLORS}\n"));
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
    replace_function(bridge, "local function sameValue", "\nend\n", "")?;
    replace_function(bridge, "local function mergeHost", "\nend\n", "")
}

/// Replaces the snapshot with one that asks only for what the entry reads.
fn install_snapshot(bridge: &mut String) -> io::Result<()> {
    replace_function(bridge, "local function snapshot()", "\nend\n", SNAPSHOT)
}

/// Replaces the spool writer with one that reuses the encoded config and
/// state, and adds the encoder it needs.
fn install_spool_writer(bridge: &mut String) -> io::Result<()> {
    replace_function(
        bridge,
        "local function writeRequest(request)",
        "\nend\n",
        &format!("{ENCODE_REQUEST}\n\n{WRITE_REQUEST}"),
    )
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

/// Replaces one whole function, from `start_marker` to the `end_marker` that
/// closes it.
#[expect(
    clippy::too_many_arguments,
    reason = "the source, function markers, and replacement text"
)]
fn replace_function(
    source: &mut String,
    start_marker: &str,
    end_marker: &str,
    replacement: &str,
) -> io::Result<()> {
    let Some(start) = source.find(start_marker) else {
        return Err(io::Error::other(format!("cannot find {start_marker}")));
    };
    let Some(offset) = source[start..].find(end_marker) else {
        return Err(io::Error::other(format!(
            "cannot find the end of {start_marker}"
        )));
    };
    // Keep the marker's trailing newline; it belongs to the text after the function.
    let end = start
        .saturating_add(offset)
        .saturating_add(end_marker.len().saturating_sub(1));
    source.replace_range(start..end, replacement);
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

    fn bridge_source() -> String {
        r#"local COLOR_ROLES = {
  "surface_variant",
  "outline",
  "primary",
  "shadow",
}
local SETTING_PATHS = {
  "shell.time_format",
  "shell.date_format",
  "shell.lang",
  "bar",
}
local STATE_KEY = "timed.state"
M.state = {}
local fixed_host = nil
local fixed_sent = false
local function sameValue(left, right)
  return left == right
end
local function mergeHost(fixed, live)
  return fixed
end
local function snapshot()
  local host = {
    now_ms = invoke(noctalia, "nowMs") or 0,
    dark = invoke(noctalia, "isDarkMode"),
    pluginDir = invoke(noctalia, "pluginDir"),
    setting = {},
    bar = {},
    colors = {},
  }
  return host, host
end
local function writeRequest(request)
  local host, fixed = snapshot()
  M.host = mergeHost(fixed, host)
  request.host = host
  request.host_fixed = fixed
  local ok, err = noctalia.writeFile(target, noctalia.json.encode(encodeBytes(request)))
  if not ok then
    noctalia.log(err)
  end
end
function M.setup(entry, configKeys)
  M.state = noctalia.state.get(STATE_KEY) or {}
  M.entry = entry
  local host, fixed = snapshot()
  M.host = mergeHost(fixed, host)
  startStream()
end
function M.watch_state(rerender)
  noctalia.state.watch(STATE_KEY, function(value)
    M.state = value or {}
    rerender()
  end)
end
noctalia.json.encode(encodeBytes(response))
"#
        .to_owned()
    }

    #[test]
    fn prune_bridge_keeps_the_settings_the_plugin_reads() {
        let pruned = prune_bridge(&bridge_source()).expect("pruned");
        assert!(pruned.contains(
            "local SETTING_PATHS = {\n  \"shell.time_format\",\n  \"shell.font_family\",\n  \"shell.date_format\",\n}"
        ));
        assert!(!pruned.contains("shell.lang"));
        assert!(pruned.contains(ENTRY_SNAPSHOT));
    }

    #[test]
    fn prune_bridge_snapshots_only_what_each_entry_reads() {
        let pruned = prune_bridge(&bridge_source()).expect("pruned");
        assert!(pruned.contains(USED_COLORS));
        assert!(!pruned.contains("shadow"));
        assert!(!pruned.contains("isDarkMode"));
        assert!(!pruned.contains("pluginDir = invoke"));
        assert!(pruned.contains(SNAPSHOT));
        assert_eq!(pruned.matches("snapshot(request.event)").count(), 1);
        assert!(!pruned.contains("local host, fixed = snapshot()"));
        assert!(pruned.contains("M.entry = entry\n"));
        assert!(pruned.contains("  startStream()"));
    }

    #[test]
    fn prune_bridge_encodes_json_values_without_copying_them() {
        let pruned = prune_bridge(&bridge_source()).expect("pruned");
        assert!(pruned.contains(ENCODE_REQUEST));
        assert!(pruned.contains(WRITE_REQUEST));
        assert_eq!(pruned.matches("encodeBytes(request)").count(), 1);
        assert!(pruned.contains("noctalia.json.encode(response)"));
        assert!(!pruned.contains("host_fixed"));
        assert!(!pruned.contains("sameValue"));
        assert!(!pruned.contains("mergeHost"));
        assert!(pruned.contains("local STATE_VERSION = 0"));
        assert!(pruned.contains("local CONFIG_JSON = \"{}\""));
        assert!(
            pruned.contains("CONFIG_JSON = noctalia.json.encode(M.config)")
        );
        assert_eq!(
            pruned
                .matches("STATE_JSON = noctalia.json.encode(M.state)")
                .count(),
            2
        );
        assert_eq!(pruned.matches("STATE_VERSION += 1").count(), 2);
        assert!(pruned.contains("live.timed_last_command"));
        assert!(pruned.contains("live.timed_command"));
        assert!(pruned.contains("live.timed_colors"));
    }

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
}
