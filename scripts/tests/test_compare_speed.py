#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests for the base-against-head speed comparison."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "compare-speed.py"


class CompareSpeedTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        (self.root / "base").mkdir()
        (self.root / "head").mkdir()

    def program(self, side, body, name="bench"):
        path = self.root / side / name
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def rows(self, side, name="bench", **times):
        self.program(side, "\n".join(f"echo '| {row} | {ms} ms | 1.0% |'" for row, ms in times.items()), name)

    def compare(self, *flags):
        done = subprocess.run(
            [sys.executable, SCRIPT, *flags, self.root / "base", self.root / "head"],
            capture_output=True, text=True,
        )
        return done.returncode, done.stdout + done.stderr

    def test_passes_when_close(self):
        self.rows("base", mix=100)
        self.rows("head", mix=140)
        code, text = self.compare()
        self.assertEqual(code, 0, text)
        self.assertIn("| bench: mix | 100.0 | 140.0 | 1.40 | ok |", text)

    def test_fails_when_much_slower(self):
        self.rows("base", mix=100, save=100)
        self.rows("head", mix=160, save=100)
        code, text = self.compare()
        self.assertEqual(code, 1, text)
        self.assertIn("| bench: mix | 100.0 | 160.0 | 1.60 | SLOWER |", text)
        self.assertIn("| bench: save | 100.0 | 100.0 | 1.00 | ok |", text)

    def test_ignores_a_large_ratio_of_a_tiny_time(self):
        self.rows("base", mix=1)
        self.rows("head", mix=4)
        self.assertEqual(self.compare()[0], 0)

    def test_takes_the_fastest_of_the_runs(self):
        # Slow on the first run only, as a busy machine can be.
        count = self.root / "count"
        self.program("head", f"if [ -e {count} ]; then t=100; else t=900; : > {count}; fi\necho \"| mix | $t ms |\"")
        self.rows("base", mix=100)
        code, text = self.compare()
        self.assertEqual(code, 0, text)

    def test_fails_when_head_no_longer_renders_a_scenario(self):
        self.rows("base", mix=100, other=100)
        self.program("head", "echo '| mix | refused: TooBig | - |'\necho '| other | 100 ms |'")
        code, text = self.compare()
        self.assertEqual(code, 1, text)
        self.assertIn("MISSING", text)

    def test_skips_a_program_the_base_does_not_have(self):
        self.rows("head", mix=100)
        code, text = self.compare()
        self.assertEqual(code, 0, text)
        self.assertIn("::warning::", text)

    def test_skips_a_base_program_that_crashes(self):
        self.program("base", "exit 3")
        self.rows("head", mix=100)
        self.rows("base", "other", save=100)
        self.rows("head", "other", save=100)
        code, text = self.compare()
        self.assertEqual(code, 0, text)
        self.assertIn("::warning::", text)

    def test_fails_when_every_base_program_crashes(self):
        self.program("base", "exit 3")
        self.rows("head", mix=100)
        code, text = self.compare()
        self.assertEqual(code, 1, text)
        self.assertIn("Nothing was compared", text)

    def test_fails_when_no_base_benchmark_was_built(self):
        self.rows("head", mix=100)
        code, text = self.compare("--base-has-benchmarks")
        self.assertEqual(code, 1, text)
        self.assertIn("Nothing was compared", text)

    def test_passes_with_the_flag_when_something_was_compared(self):
        self.rows("base", mix=100)
        self.rows("head", mix=100)
        self.rows("head", "added", save=100)
        code, text = self.compare("--base-has-benchmarks")
        self.assertEqual(code, 0, text)

    def test_fails_when_a_head_program_crashes(self):
        self.rows("base", mix=100)
        self.program("head", "exit 3")
        self.assertEqual(self.compare()[0], 1)

    def test_fails_when_nothing_could_be_read(self):
        self.program("base", "echo hello")
        self.program("head", "echo hello")
        self.assertEqual(self.compare()[0], 1)

    def test_fails_without_head_programs(self):
        self.assertEqual(self.compare()[0], 1)


if __name__ == "__main__":
    unittest.main()
