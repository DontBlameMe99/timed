#!/usr/bin/env python3
"""Tests for check-catalog.py."""

import contextlib
import importlib.util
import io
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("check-catalog.py")
SPEC = importlib.util.spec_from_file_location("check_catalog", SCRIPT)
check_catalog = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check_catalog)

PLUGIN = {
    "id": "example/timed",
    "name": "Timed",
    "version": "1.2.3",
    "plugin_api": 48,
    "author": "Example",
    "license": "GPL-3.0-or-later",
    "dependencies": [],
    "tags": ["timer"],
    "icon": "clock",
    "description": "A timer",
    "deprecated": False,
}


def toml_value(value):
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, list):
        return "[" + ", ".join(toml_value(item) for item in value) + "]"
    return f'"{value}"'


def write_catalog(root, entry=None):
    data = dict(PLUGIN if entry is None else entry)
    lines = ["[[plugin]]"]
    for key, value in data.items():
        lines.append(f"{key} = {toml_value(value)}")
    (root / "catalog.toml").write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_manifest(root, manifest=None):
    data = dict(PLUGIN if manifest is None else manifest)
    path = root / "timed" / "plugin.toml"
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = [f"{key} = {toml_value(value)}" for key, value in data.items()]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_cargo(root, version="1.2.3", license_name="GPL-3.0-or-later"):
    (root / "Cargo.toml").write_text(
        "[workspace.package]\n"
        f'version = "{version}"\n'
        f'license = "{license_name}"\n'
        "\n[package]\n"
        "version.workspace = true\n"
        "license.workspace = true\n",
        encoding="utf-8",
    )


def run(root):
    stderr = io.StringIO()
    with contextlib.redirect_stderr(stderr):
        code = check_catalog.main(root)
    return code, stderr.getvalue()


class CheckCatalogTests(unittest.TestCase):
    def test_valid_catalog_passes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_catalog(root)
            write_manifest(root)
            write_cargo(root)
            code, stderr = run(root)
            self.assertEqual(code, 0)
            self.assertEqual(stderr, "")

    def test_manifest_mismatch_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_catalog(root)
            write_manifest(root, {**PLUGIN, "version": "9.9.9"})
            write_cargo(root)
            code, stderr = run(root)
            self.assertEqual(code, 1)
            self.assertIn("version is", stderr)

    def test_missing_manifest_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_catalog(root)
            write_cargo(root)
            code, stderr = run(root)
            self.assertEqual(code, 1)
            self.assertIn("has no plugin manifest", stderr)

    def test_cargo_version_mismatch_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_catalog(root)
            write_manifest(root)
            write_cargo(root, version="9.9.9")
            code, stderr = run(root)
            self.assertEqual(code, 1)
            self.assertIn("Cargo.toml", stderr)

    def test_cargo_license_mismatch_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_catalog(root)
            write_manifest(root)
            write_cargo(root, license_name="MIT")
            code, stderr = run(root)
            self.assertEqual(code, 1)
            self.assertIn("Cargo.toml", stderr)

    def test_missing_catalog_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            code, stderr = run(root)
            self.assertEqual(code, 1)
            self.assertIn("is missing", stderr)


if __name__ == "__main__":
    unittest.main()
