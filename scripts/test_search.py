#!/usr/bin/env python3
"""Tests for scripts/search.py. Standard library only."""

from __future__ import annotations

import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import search


def run_cli(*args: str) -> tuple[int, str, str]:
    out = StringIO()
    err = StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = search.main(list(args))
    return code, out.getvalue(), err.getvalue()


class SearchTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        (self.root / "a.txt").write_text("alpha NEEDLE\n", encoding="utf-8")
        (self.root / "sub").mkdir()
        (self.root / "sub" / "b.txt").write_text("beta needle\n", encoding="utf-8")

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_literal_search(self) -> None:
        code, out, _err = run_cli("NEEDLE", str(self.root))
        self.assertEqual(code, 0)
        self.assertIn("a.txt:1:alpha NEEDLE", out)
        self.assertNotIn("b.txt", out)

    def test_ignore_case(self) -> None:
        code, out, _err = run_cli("needle", str(self.root), "--ignore-case")
        self.assertEqual(code, 0)
        self.assertIn("a.txt", out)
        self.assertIn("b.txt", out)

    def test_glob_filter(self) -> None:
        code, out, _err = run_cli(
            "needle", str(self.root), "--ignore-case", "--glob", "b.txt"
        )
        self.assertEqual(code, 0)
        self.assertIn("b.txt", out)
        self.assertNotIn("a.txt", out)

    def test_files_only_matches_name(self) -> None:
        code, out, _err = run_cli("b.txt", str(self.root), "--files-only", "--regex")
        self.assertEqual(code, 0)
        self.assertIn("b.txt", out)

    def test_no_match_exits_one(self) -> None:
        code, out, _err = run_cli("missing", str(self.root))
        self.assertEqual(code, 1)
        self.assertIn("No matches", out)


if __name__ == "__main__":
    unittest.main()
