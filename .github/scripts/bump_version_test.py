#!/usr/bin/env python3
"""Tests for bump-version.py."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("bump-version.py")


def write_versions(root, cargo_version, catalog_version=None):
    (root / "Cargo.toml").write_text(
        '[workspace.package]\nversion = "' + cargo_version + '"\n',
        encoding="utf-8",
    )
    (root / "catalog.toml").write_text(
        '[[plugin]]\nversion = "'
        + (catalog_version or cargo_version)
        + '"\n',
        encoding="utf-8",
    )


def run(root, bump):
    return subprocess.run(
        [sys.executable, str(SCRIPT), bump],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )


class BumpVersionTests(unittest.TestCase):
    def test_patch_bump(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_versions(root, "1.2.3")
            result = run(root, "patch")
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stdout.strip(), "1.2.4")
            self.assertIn('version = "1.2.4"', (root / "Cargo.toml").read_text())
            self.assertIn('version = "1.2.4"', (root / "catalog.toml").read_text())

    def test_minor_and_major_bumps(self):
        for bump, expected in (("minor", "1.3.0"), ("major", "2.0.0")):
            with self.subTest(bump=bump), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                write_versions(root, "1.2.3")
                result = run(root, bump)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout.strip(), expected)

    def test_mismatched_versions_fail(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_versions(root, "1.2.3", "1.2.4")
            result = run(root, "patch")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("differ", result.stderr)
            self.assertIn('version = "1.2.3"', (root / "Cargo.toml").read_text())

    def test_unknown_bump_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            write_versions(root, "1.2.3")
            result = run(root, "release")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("unknown bump", result.stderr)


if __name__ == "__main__":
    unittest.main()
