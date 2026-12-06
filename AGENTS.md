# Timed

Noctalia plugin written in Rust with
[noctalia-rs](https://github.com/lumi673/noctalia-rs). The plugin logic lives in
`src/`. `timed/` is the directory Noctalia loads: generated entry stubs, the
shared bridge, `plugin.toml`, translations, assets, and the static helper.

`noctalia.toml` is the manifest source. `timed/plugin.toml` and
`catalog.toml` must match, so metadata and settings live in `noctalia.toml` and
`catalog.toml`, and `timed/` is regenerated rather than edited.

## Source

`src/` is one module per concern, and a module becomes a directory once it
outgrows a screenful. Read the `//!` doc at the top of a module before you
change it; each one says what that file owns.

- `timer/` — the saved timer shape and its arithmetic (`mod.rs`), the shell
  clock and the formatted end times (`clock.rs`), the command channel the
  entries publish to the service (`commands.rs`).
- `service/` — the loop that owns the list and the wake-ups (`mod.rs`), command
  and IPC handling (`commands.rs`), load, normalize, and publish (`store.rs`),
  and the notification a finished timer posts (`notify.rs`).
- `widget/` — the bar entry (`mod.rs`), the render cache (`memo.rs`), the tree
  and its ops (`render.rs`), when to wake again (`schedule.rs`), the ring
  picture and its file (`ring.rs`), config to label, badge, and tooltip
  (`label.rs`).
- `panel/` — the panel entry and its render cache (`mod.rs`), rows and the
  values they draw (`rows.rs`), the new-timer controls (`controls.rs`).
- `launcher/` — the launcher and global entries (`mod.rs`), the rows and their
  cache (`rows.rs`).
- `duration/` — units and the public surface (`mod.rs`), parsing (`parse.rs`),
  drawn text (`format.rs`), when that text next changes (`schedule.rs`).
- `urgency.rs` — the urgency levels, the threshold rule, and the theme colors.
- `redraw.rs` — what a render cache shares: the compare-and-swap that skips a
  pass drawing the same picture, and the check that follows the published list.
- `emit/` — the generated plugin tree, with the Luau snippets as real files
  under `luau/`.
- `i18n.rs`, `translations.rs`, `file.rs`, `math.rs`, `sync.rs` — the shared
  small pieces.

Tests sit next to the code they exercise, and the three rules that used to be
copied per entry now have one home each: the "longer than a day left" boundary
is `duration::WITHIN_A_DAY_MS`, the urgency threshold is
`urgency::next_threshold_change_ms`, and every cache's "would this draw the same
picture" check goes through `redraw`. Change a rule there, not at a call site.

## Checks

CI runs these:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --release
python3 .github/scripts/check-catalog.py
cargo deny check
cargo run --release -- emit "$TMP/plugin" timed-helper
diff -r --exclude=timed-helper "$TMP/plugin" timed
```

`nix flake check` runs the build, clippy, test, and format checks in one go.

The lint, format, and dependency rules are copied from
`~/projects/project_templates/rust`. `src/` and `tests/` follow the strict
workspace lints, including checked arithmetic and no panics outside tests.
Format with stable rustfmt: the nightly-only keys in `.rustfmt.toml` are
ignored, and CI uses stable.

The plugin is GPL-3.0-or-later because the helper links noctalia-rs. Keep
`catalog.toml` and the workspace license in sync.

Regenerate the plugin directory after changing `noctalia.toml`, `src/`, the
translations, or the assets:

```sh
cargo run --release -- emit timed timed-helper
```

The committed `timed/timed-helper` is a static x86_64 build. The release
workflow rebuilds it. Do not edit anything under `timed/` by hand.

## Parity

Check `scenarios/` and `tests/parity.rs` first. Reuse the closest existing scenario and extend it if needed; do not add a duplicate. The committed set is a small shared suite, and every committed scenario is run by the remote parity job.

For a one-off check, write a temporary scenario under `target/` and do not commit it. Add a committed scenario only for a distinct behavior, and add it to `tests/parity.rs`.

A scenario is JSON steps: `send`, `wait`, `settle`, `shot`, `panel_open`, `panel_close`. `noctalia-harness init <plugin-dir>` writes a starter and `noctalia-harness schema` prints the step schema. Run it with:

```sh
noctalia-harness parity my-scenario.json --out target/parity/my-case --trace target/parity/my-case.trace.json
```

The trace is the JSON result. `shot` steps are the only thing that writes PNGs, so omit them for behavior-only runs and add them for PR images. Each run is a fresh private shell. It needs `umbriel`, `noctalia`, `grim`, `dbus-run-session`, and `noctalia-harness` on `PATH`.

## Release

`workflow_dispatch` on `.github/workflows/release.yml` is the only release
path. It bumps `Cargo.toml` and `catalog.toml`, runs the checks, builds the
static musl helper, regenerates `timed/` from the bumped source, commits both,
tags, and publishes. `dry_run=true` stops before any push.

`timed/timed-helper` must always be the static build of the committed source.
The workflow replaces it, and CI fails when the committed file is dynamically
linked. The release also needs the `RELEASE_DEPLOY_KEY` secret.

Regenerating `timed/` with the host helper is fine for manifest or handler
changes, because `emit` only writes the manifest, stubs, bridge,
translations, and assets:

```sh
cargo run --release -- emit timed timed-helper
```

A version bump or a release also needs the static helper. Build the musl target
and copy that binary, as the workflow does:

```sh
python3 .github/scripts/bump-version.py patch
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C link-self-contained=yes" \
  cargo build --release --target x86_64-unknown-linux-musl
./target/x86_64-unknown-linux-musl/release/timed emit timed timed-helper
cp target/x86_64-unknown-linux-musl/release/timed timed/timed-helper
python3 .github/scripts/check-catalog.py
```

## API

`docs/noctalia-plugins.md` links the API pages and `noctalia.d.luau`. In Rust,
read the `noctalia_rs` crate (`Context`, `Op`, `ui`, `Setting`, `EntryConfig`)
instead of guessing at the host surface. The generated bridge is the only Luau
in the plugin directory, and `emit` owns it.

## Python

PyYAML is not installed. Read `catalog.toml` and `timed/plugin.toml` with
`tomllib`. Do not parse YAML with Python.

## Pull requests with code changes

Any pull request that changes code must show the result. When the change is visible, embed two images in the PR description: a **Before** screenshot and an **After** screenshot. Label both images so reviewers know which is which.

CI treats every change to a source or workflow file as a code change and fails the PR when the description has fewer than two embedded images. Documentation-only PRs are exempt.
