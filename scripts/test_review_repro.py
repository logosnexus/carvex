#!/usr/bin/env python3
"""Regression tests for the review_repro.py runner (H-26).

The runner must keep failures visible, treat only a missing external fixture as
a skip, and never turn an available tool into a failing scenario.
"""

from __future__ import annotations

import contextlib
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import review_repro


class ReviewReproRunnerTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="carvex-review-test-")
        self.root = Path(self.temp.name)
        self.carvex = self.root / "carvex"
        self.carvex.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
        self.carvex.chmod(0o755)
        self.corpus = self.root / "corpus"
        self.corpus.mkdir()

    def tearDown(self) -> None:
        self.temp.cleanup()

    def _run_main(self, cases, *extra: str) -> tuple[int, str]:
        old_cases = review_repro.CASES
        old_argv = sys.argv
        review_repro.CASES = cases
        sys.argv = [
            "review_repro.py",
            "--carvex",
            str(self.carvex),
            "--corpus",
            str(self.corpus),
            "--assert",
            *extra,
        ]
        output = io.StringIO()
        try:
            with contextlib.redirect_stdout(output):
                code = review_repro.main()
        finally:
            review_repro.CASES = old_cases
            sys.argv = old_argv
        return code, output.getvalue()

    def test_x17_passes_when_qemu_img_is_present(self) -> None:
        tools = self.root / "bin"
        tools.mkdir()
        qemu = tools / "qemu-img"
        qemu.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        qemu.chmod(0o755)
        path = f"{tools}{os.pathsep}{os.environ.get('PATH', '')}"
        with mock.patch.dict(os.environ, {"PATH": path}):
            error = review_repro.case_x17(
                self.carvex, self.root, self.corpus, None
            )
        self.assertEqual(error, "", "an available tool must not fail the scenario")

    def test_missing_fixtures_are_skips_not_failures(self) -> None:
        cases = [
            ("R7", "missing NTFS fixture", lambda *_: "SKIP: no NTFS image"),
            ("R8", "missing FAT32 fixture", lambda *_: "SKIP: no FAT32 image"),
        ]
        code, output = self._run_main(cases)
        self.assertEqual(code, 0)
        self.assertIn("0 failure(s)", output)
        self.assertIn("2 skipped", output)

    def test_require_all_turns_skips_into_failures(self) -> None:
        cases = [("R7", "missing fixture", lambda *_: "SKIP: no NTFS image")]
        code, output = self._run_main(cases, "--require-all")
        self.assertEqual(code, 1)
        self.assertIn("1 failure(s)", output)
        self.assertIn("FAIL", output)

    def test_real_failure_is_still_detected(self) -> None:
        cases = [("R1", "broken scenario", lambda *_: "the scenario failed")]
        code, output = self._run_main(cases)
        self.assertEqual(code, 1)
        self.assertIn("1 failure(s)", output)

    def test_xpass_is_still_detected(self) -> None:
        xfail = self.root / "xfail.txt"
        xfail.write_text("R1\n", encoding="utf-8")
        cases = [("R1", "now passing", lambda *_: "")]
        code, output = self._run_main(cases, "--xfail", str(xfail))
        self.assertEqual(code, 1)
        self.assertIn("1 XPASS", output)


if __name__ == "__main__":
    unittest.main()
