#!/usr/bin/env python3
"""Tests for check_pr_screenshots.py."""

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("check_pr_screenshots.py")
SPEC = importlib.util.spec_from_file_location("check_pr_screenshots", SCRIPT)
check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(check)


class ScreenshotTests(unittest.TestCase):
    def test_visible_lines_drops_comments_and_code(self):
        body = (
            "<!-- ![hidden](https://example.com/hidden.png) -->\n"
            "Text `![inline](https://example.com/inline.png)` here.\n"
            "```\n"
            "![fenced](https://example.com/fenced.png)\n"
            "```\n"
            "    ![indented](https://example.com/indented.png)\n"
            "![shown](https://example.com/shown.png)\n"
        )
        visible = check.visible_lines(body)
        self.assertNotIn("hidden.png", visible)
        self.assertNotIn("inline.png", visible)
        self.assertNotIn("fenced.png", visible)
        self.assertNotIn("indented.png", visible)
        self.assertIn("shown.png", visible)

    def test_embedded_images_finds_all_forms_once(self):
        body = (
            "![a](https://example.com/a.png)\n"
            '<img src="https://example.com/b.png">\n'
            "![ref][r]\n"
            "![short]\n"
            "[r]: https://example.com/c.png\n"
            "[short]: https://example.com/d.png\n"
            "![again](https://example.com/a.png)\n"
        )
        self.assertEqual(
            check.embedded_images(body),
            [
                "https://example.com/a.png",
                "https://example.com/b.png",
                "https://example.com/c.png",
                "https://example.com/d.png",
            ],
        )

    def test_media_links_recognizes_media_and_attachments(self):
        body = (
            "See https://example.com/demo.gif and "
            "https://github.com/user-attachments/assets/abc123 "
            "and https://example.com/page.\n"
        )
        self.assertEqual(
            check.media_links(body),
            [
                "https://example.com/demo.gif",
                "https://github.com/user-attachments/assets/abc123",
            ],
        )

    def test_showcase_media_combines_embedded_and_linked(self):
        body = (
            "![a](https://example.com/a.png)\n"
            "https://example.com/b.webp\n"
            "https://example.com/a.png\n"
        )
        self.assertEqual(
            check.showcase_media(body),
            [
                "https://example.com/a.png",
                "https://example.com/b.webp",
            ],
        )

    def test_changed_code_files_filters_documentation(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "changed.txt"
            path.write_text(
                "src/lib.rs\nREADME.md\n.github/workflows/ci.yml\n"
                "Dockerfile\nassets/image.png\n",
                encoding="utf-8",
            )
            self.assertEqual(
                check.changed_code_files(path),
                ["src/lib.rs", ".github/workflows/ci.yml", "Dockerfile"],
            )

    def test_main_with_media_reports_success(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "changed.txt"
            path.write_text("src/lib.rs\n", encoding="utf-8")
            with mock.patch.dict(
                os.environ,
                {"PR_BODY": "![before](https://example.com/a.png)"},
            ):
                with mock.patch.object(
                    check.sys, "argv", ["check_pr_screenshots.py", str(path)]
                ):
                    self.assertEqual(check.main(), 0)

    def test_report_missing_media_sets_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "output.txt"
            with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}):
                with mock.patch("builtins.print") as printer:
                    check.report_missing_media(["src/lib.rs"])
            self.assertIn("missing=true", output.read_text(encoding="utf-8"))
            self.assertTrue(printer.called)


if __name__ == "__main__":
    unittest.main()
