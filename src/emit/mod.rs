//! Removes retired color roles and nonexistent settings noctalia-rs still snapshots:
//! the validator rejects the former and the host warns on the latter. It keeps only
//! the fields Timed reads, plus the font, so the widget cache needs no synchronous query.
//! Prune steps that only tidy text stay silent, so they keep working when upstream stops
//! emitting that text. Steps replacing structure the plugin needs assert instead.
use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use crate::build_plugin;
use crate::timer::{COLORS_KEY, COMMAND_KEY, LAST_COMMAND_KEY, STATE_KEY};
use noctalia_rs::{Entry, EntryKind, Plugin};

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
    check_the_entries(&plugin)?;
    plugin.emit(dir, helper)?;
    rewrite(&dir.join("lib/bridge.luau"), prune_bridge)?;
    rewrite(&dir.join("panel.luau"), prune_panel)
}

/// Reads one generated file, runs `transform` over it, and writes it back
/// only when the transform changed it.
fn rewrite(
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

/// The entry of the kind `pred` picks, or an error naming what is missing.
fn entry_id<'a>(
    plugin: &'a Plugin,
    what: &str,
    pred: impl Fn(&Entry) -> bool,
) -> io::Result<&'a str> {
    plugin
        .entries
        .iter()
        .find(|entry| pred(entry))
        .map(|entry| entry.id.as_ref())
        .ok_or_else(|| {
            io::Error::other(format!("the plugin has no {what} entry"))
        })
}

/// One entry-check row: partial name, its source, the branch prefix the
/// partial spells before the entry id, the id, and the kind name the
/// error reports.
type BranchRow<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str);

/// Fails on the first row whose partial does not contain the branch
/// needle `prefix` and the quoted entry id, naming the partial, the
/// entry kind, and the id.
fn check_branches(rows: &[BranchRow<'_>]) -> io::Result<()> {
    for &(partial, source, prefix, id, what) in rows {
        if !source.contains(&format!("{prefix}\"{id}\"")) {
            return Err(io::Error::other(format!(
                "{partial} does not branch on the {what} entry {id}"
            )));
        }
    }
    Ok(())
}
/// Both bridge partials branch on entry ids by kind, and both are written
/// by hand. A manifest rename that misses one silently drops the bar
/// fields, the widget's colors and font, or the shell time formats, so
/// `emit` refuses to start on a disagreement. The prefixed launcher draws
/// action rows with those formats and must branch; the global launcher
/// only draws the start row and stays on the empty branch by design.
fn check_the_entries(plugin: &Plugin) -> io::Result<()> {
    let widget = entry_id(plugin, "widget", |entry| {
        matches!(entry.kind, EntryKind::Widget)
    })?;
    let panel = entry_id(plugin, "panel", |entry| {
        matches!(entry.kind, EntryKind::Panel { .. })
    })?;
    let service = entry_id(plugin, "service", |entry| {
        matches!(entry.kind, EntryKind::Service)
    })?;
    let launcher = entry_id(plugin, "prefixed launcher", |entry| {
        matches!(entry.kind, EntryKind::LauncherProvider { .. })
            && entry
                .config
                .as_ref()
                .and_then(|config| config.include_in_global_search)
                != Some(true)
    })?;
    // Each row: partial name, its source, the branch prefix the partial
    // spells before the entry id, the id, and the kind name the error
    // reports. Checked in table order, widget rows first.
    check_branches(&[
        (
            "src/emit/luau/snapshot.lua",
            SNAPSHOT,
            "if M.entry == ",
            widget,
            "widget",
        ),
        (
            "src/emit/luau/entry_snapshot.lua",
            ENTRY_SNAPSHOT,
            "if entry == ",
            widget,
            "widget",
        ),
    ])?;
    for key in [COMMAND_KEY, LAST_COMMAND_KEY, COLORS_KEY] {
        if !SNAPSHOT.contains(&format!("\"{key}\"")) {
            return Err(io::Error::other(format!(
                "src/emit/luau/snapshot.lua does not read the state key {key}"
            )));
        }
    }
    check_branches(&[
        (
            "src/emit/luau/snapshot.lua",
            SNAPSHOT,
            "M.entry == ",
            panel,
            "panel",
        ),
        (
            "src/emit/luau/snapshot.lua",
            SNAPSHOT,
            "M.entry == ",
            service,
            "service",
        ),
        (
            "src/emit/luau/entry_snapshot.lua",
            ENTRY_SNAPSHOT,
            "entry == ",
            panel,
            "panel",
        ),
        (
            "src/emit/luau/entry_snapshot.lua",
            ENTRY_SNAPSHOT,
            "entry == ",
            launcher,
            "launcher",
        ),
    ])?;
    Ok(())
}

/// Trims the generated bridge down to the parts the plugin reads.
///
/// Assertive steps error when the function or anchor they replace is
/// gone: the table swaps, the function swaps, and the setup and
/// state-text installs. Those anchors are structure the plugin needs,
/// so an upstream rename names the step instead of shipping a bridge
/// that fails at runtime. The silent replaces only tidy text and no-op
/// when the text is already absent, which lets them stay after the
/// generator stops emitting the code they clean up. `prune_panel` keeps
/// one closing check, which errors if the panel would still tick while
/// closed.
fn prune_bridge(source: &str) -> io::Result<String> {
    let mut bridge = source.to_owned();
    replace_block(&mut bridge, "local COLOR_ROLES = {", "\n}\n", USED_COLORS)?;
    replace_block(
        &mut bridge,
        "local SETTING_PATHS = {",
        "\n}\n",
        USED_SETTINGS,
    )?;
    bridge = bridge.replace(
        "noctalia.json.encode(encodeBytes(response))",
        "noctalia.json.encode(response)",
    );
    bridge = bridge
        .replace("local fixed_host = nil\nlocal fixed_sent = false\n", "")
        .replace("    -- A fresh helper has no cached fixed snapshot.\n", "")
        .replace(
            "    -- The helper may have rejected the request that carried the fixed part,\n    -- so it has to travel again with the next one.\n",
            "",
        )
        .replace("    fixed_sent = false\n", "");
    replace_block(&mut bridge, "local function sameValue", "\nend\n", "")?;
    replace_block(&mut bridge, "local function mergeHost", "\nend\n", "")?;
    replace_block(
        &mut bridge,
        "local function snapshot()",
        "\nend\n",
        SNAPSHOT,
    )?;
    replace_block(
        &mut bridge,
        "local function writeRequest(request)",
        "\nend\n",
        SPOOL,
    )?;
    drop_timer_scheduler(&mut bridge)?;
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

/// Drops the bridge timer scheduler and the op handlers Timed never
/// emits (`timer_start`, `timer_cancel`, `open_settings`,
/// `desktop_widget_render`, `layer_*`): Timed sets one interval with
/// `set_interval` and never starts bridge timers, so the scheduler and
/// its tables are unreachable. `timer_base` collapses to `apply_tick`,
/// which was its no-timers case. The function swaps assert; the
/// declaration, handler, and call-site removals are silent replaces
/// that no-op if the generator stops emitting them.
fn drop_timer_scheduler(bridge: &mut String) -> io::Result<()> {
    for (marker, replacement) in [
        ("local function schedule_timers()", ""),
        ("local function timer_tick()", ""),
        (
            "local function timer_start(handle, ms, callback, every)",
            "",
        ),
        ("local function timer_cancel(handle)", ""),
        (
            "local function timer_base(ms)",
            "local function timer_base(ms)\n  apply_tick(ms)\nend",
        ),
    ] {
        replace_block(bridge, marker, "\nend\n", replacement)?;
    }
    *bridge = bridge
        .replace("local timer_base_ms = 1000\n", "")
        .replace(
            "local timer_last_now = nil\nlocal timers = {}\nlocal cancelled = {}\nlocal due_handles = {}\n",
            "",
        )
        .replace(
            "  timer_start = function(op)\n    timer_start(op.handle, op.ms, materialize(op.callback), op.recurring == true)\n  end,\n",
            "",
        )
        .replace(
            "  timer_cancel = function(op) timer_cancel(op.handle) end,\n",
            "",
        )
        .replace(
            "  open_settings = function(op) noctalia.openSettings() end,\n",
            "",
        )
        .replace(
            "  desktop_widget_render = function(op)\n    desktopWidget.render(render_node(op.tree))\n  end,\n",
            "",
        )
        .replace(
            "  layer_show = function(op) noctalia.layer.show(op.id) end,\n",
            "",
        )
        .replace(
            "  layer_hide = function(op) noctalia.layer.hide(op.id) end,\n",
            "",
        )
        .replace(
            "  layer_render = function(op) layer.render(render_node(op.tree)) end,\n",
            "",
        )
        .replace(
            "  layer_configure = function(op) noctalia.layer.configure(op.id, op.props) end,\n",
            "",
        )
        .replace(
            "    if boot ~= nil and boot ~= message.boot then\n      -- The helper restart restarts its timer ids from 1, so stale local\n      -- timers could replace or suppress the new ones.\n      timers = {}\n      cancelled = {}\n      due_handles = {}\n      apply_tick(timer_base_ms)\n    end\n",
            "",
        )
        .replace("  timer_tick(false)\n", "");
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the string, both markers, and the replacement"
)]
fn replace_block(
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
    let end = start
        .saturating_add(offset)
        .saturating_add(end_marker.len().saturating_sub(1));
    source.replace_range(start..end, replacement);
    Ok(())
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
    fn replace_block_keeps_the_end_markers_last_character() {
        let mut source = "keep\nend\nrest".to_owned();
        replace_block(&mut source, "keep", "\nend\n", "swapped")
            .expect("block");
        assert_eq!(source, "swapped\nrest");
        assert!(replace_block(&mut source, "missing", "\nend\n", "").is_err());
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
