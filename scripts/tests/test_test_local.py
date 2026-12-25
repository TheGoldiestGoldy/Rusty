# SPDX-License-Identifier: GPL-3.0-or-later
"""test-local.py judges a test program by its own exit code.

xvfb-run can fail while it stops its X server, after the tests have passed.
A stand-in xvfb-run plays that part here, so this needs no X server.
"""

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "test-local.py"
spec = importlib.util.spec_from_file_location("test_local", SCRIPT)
test_local = importlib.util.module_from_spec(spec)
spec.loader.exec_module(test_local)


class ExitCodeTests(unittest.TestCase):
    def run_program(self, program, wrapper):
        """Run `program` (a shell script) under a stand-in xvfb-run."""
        with tempfile.TemporaryDirectory() as folder:
            for name, body in (("xvfb-run", wrapper), ("program", program)):
                path = Path(folder, name)
                path.write_text(f"#!/bin/sh\n{body}\n")
                path.chmod(0o755)
            env = {**test_local.ENV, "PATH": f"{folder}{os.pathsep}{os.environ['PATH']}"}
            with mock.patch.object(test_local, "QUIET", []), mock.patch.object(test_local, "ENV", env):
                return test_local.run((str(Path(folder, "program")), folder), "one two", "three")

    # `shift` drops the -d that run() passes.
    WORKS = 'shift; "$@"'
    CLEANUP_FAILS = 'shift; "$@"; echo "kill: No such process" >&2; exit 1'

    def test_a_failed_cleanup_does_not_fail_a_passing_program(self):
        program = 'printf "[%s]" "$@"; printf "\\ntest result: ok."'
        code, output = self.run_program(program, self.CLEANUP_FAILS)
        self.assertEqual(code, 0, output)
        self.assertIn("[one two][three]", output)
        self.assertIn("No such process", output)

    def test_a_failing_program_keeps_its_code(self):
        for wrapper in (self.WORKS, self.CLEANUP_FAILS, 'shift; "$@"; exit 0'):
            self.assertEqual(self.run_program("exit 101", wrapper)[0], 101, wrapper)

    def test_a_crash_is_still_a_failure(self):
        code, output = self.run_program("kill -SEGV $$", 'shift; "$@"; exit 0')
        self.assertEqual(code, 128 + 11, output)

    def test_success_without_a_test_result_is_a_failure(self):
        code, output = self.run_program('echo "running 3 tests"', self.WORKS)
        self.assertNotEqual(code, 0, output)

    def test_a_program_that_never_ran_is_a_failure(self):
        for wrapper in ("exit 3", "exit 0"):
            self.assertNotEqual(self.run_program("exit 0", wrapper)[0], 0, wrapper)

    def test_the_x_server_reserves_its_own_display(self):
        # With -a, programs that start together all get the same display, and
        # the first to finish stops the server that the others still use.
        code, output = self.run_program('echo "test result: ok."', 'echo "flag $1"; shift; "$@"')
        self.assertEqual(code, 0, output)
        self.assertIn("flag -d\n", output)


if __name__ == "__main__":
    unittest.main()
