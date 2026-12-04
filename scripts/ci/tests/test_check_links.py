"""Tests of scripts/ci/check_links.py on temporary repository trees."""

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import check_links  # noqa: E402
import repofiles  # noqa: E402


def write(root, rel, text):
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))


class CheckLinksTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        # The temporary tree is not a git checkout: list it by walking the directory.
        patcher = mock.patch.object(repofiles, "_git_files", return_value=None)
        patcher.start()
        self.addCleanup(patcher.stop)

    def run_check(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = check_links.main(["--root", str(self.root)])
        return status, out.getvalue()

    def test_relative_links_and_anchors(self):
        write(self.root, "a.md", "# Title\n\n[b](b.md#second-part) and [self](#title)\n")
        write(self.root, "b.md", "# First\n\n## Second part\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_missing_relative_target_fails(self):
        write(self.root, "a.md", "[gone](gone.md)\n")
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn("gone.md", output)

    def test_site_link_to_an_existing_page(self):
        write(self.root, "site/content/index.md", "[guide](@/getting-started.md)\n")
        write(self.root, "site/content/getting-started.md", "# Guide\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_site_link_in_a_subfolder_and_from_another_folder(self):
        write(self.root, "site/content/features/trading.md", "[home](@/_index.md) [m](@/features/manager.md)\n")
        write(self.root, "site/content/_index.md", "# Home\n")
        write(self.root, "site/content/features/manager.md", "# Manager\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_site_link_ignores_the_fragment(self):
        write(self.root, "site/content/index.md", "[x](@/page.md#no-such-heading)\n")
        write(self.root, "site/content/page.md", "# Page\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_site_link_to_a_missing_page_fails(self):
        write(self.root, "site/content/index.md", "[x](@/missing.md#part)\n")
        status, output = self.run_check()
        self.assertEqual(status, 1)
        self.assertIn("@/missing.md#part", output)
        self.assertIn("site/content/", output)

    def test_site_link_cannot_leave_the_content_folder(self):
        write(self.root, "README.md", "# Readme\n")
        write(self.root, "site/content/index.md", "[x](@/../../README.md)\n")
        status, _ = self.run_check()
        self.assertEqual(status, 1)

    def test_site_link_inside_code_is_not_checked(self):
        write(self.root, "site/content/index.md", "`[x](@/missing.md)`\n\n```\n[y](@/missing.md)\n```\n")
        status, output = self.run_check()
        self.assertEqual(status, 0, output)

    def test_site_link_form_does_not_resolve_a_page_outside_the_content_folder(self):
        write(self.root, "page.md", "# Page\n")
        write(self.root, "site/content/index.md", "[x](@/page.md)\n")
        status, _ = self.run_check()
        self.assertEqual(status, 1)


if __name__ == "__main__":
    unittest.main()
