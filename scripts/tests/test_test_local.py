# SPDX-License-Identifier: GPL-3.0-or-later
"""test-local.py judges a test program by its own exit code.

xvfb-run can fail while it stops its X server, after the tests have passed.
A stand-in xvfb-run plays that part here, so this needs no X server.
"""

import importlib.util
import os
import shutil
import subprocess
import tempfile
import threading
import time
import unittest
import warnings
from concurrent.futures import ThreadPoolExecutor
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

    # `shift` drops the display-option flag that run() passes.
    WORKS = 'shift; "$@"'
    CLEANUP_FAILS = 'shift; "$@"; echo "kill: No such process" >&2; exit 1'

    def test_a_failed_cleanup_does_not_fail_a_passing_program(self):
        program = 'printf "[%s]" "$@"; printf "\\ntest result: ok."'
        code, output = self.run_program(program, self.CLEANUP_FAILS)
        self.assertEqual(code, 0, output)
        self.assertIn("[one two][three]", output)
        self.assertIn("No such process", output)

    def test_files_a_program_leaves_behind_are_removed(self):
        program = 'mkdir "$TMPDIR/left"; echo x > "$TMPDIR/left/file"; echo "in $TMPDIR"; echo "test result: ok."'
        code, output = self.run_program(program, self.WORKS)
        self.assertEqual(code, 0, output)
        folder = Path(output.split("in ", 1)[1].splitlines()[0])
        self.assertNotEqual(folder, Path(tempfile.gettempdir()))
        self.assertFalse(folder.exists())

    def test_a_program_gets_an_empty_home_of_its_own(self):
        program = ('echo "home $HOME"; echo "files $(ls -A "$HOME" | wc -l)"; '
                   'echo "config [$XDG_CONFIG_HOME] data [$XDG_DATA_HOME]"; echo "test result: ok."')
        real = {"XDG_CONFIG_HOME": "/real/config", "XDG_DATA_HOME": "/real/data"}
        with mock.patch.object(test_local, "ENV", {**test_local.ENV, **real}):
            code, output = self.run_program(program, self.WORKS)
        self.assertEqual(code, 0, output)
        home = Path(output.split("home ", 1)[1].splitlines()[0])
        self.assertNotEqual(home, Path.home())
        self.assertFalse(home.exists(), "it goes when the program ends")
        self.assertIn("files 0\n", output)
        self.assertIn("config [] data []", output)

    @unittest.skipUnless(shutil.which("bwrap"), "needs bubblewrap")
    def test_the_real_home_is_read_only_apart_from_the_checkout(self):
        def writable(place):
            command = [*test_local.QUIET, "test", "-w", str(place)]
            return subprocess.run(command, capture_output=True).returncode == 0

        self.assertTrue(writable(test_local.ROOT))
        places = [Path.home(), Path.home() / ".config", Path.home() / ".local/share/rustie"]
        for place in filter(Path.is_dir, places):
            self.assertFalse(writable(place), place)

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

    def test_debian_style_wrapper_uses_supported_auto_server_option(self):
        wrapper = ('if [ "$1" = --help ]; then echo "  -a, --auto-servernum"; exit 0; fi; '
                   '[ "$1" = -a ] || exit 6; echo "flag $1"; shift; "$@"')
        code, output = self.run_program('echo "test result: ok."', wrapper)
        self.assertEqual(code, 0, output)
        self.assertIn("flag -a\n", output)

    def test_the_x_server_reserves_its_own_display(self):
        # With -a, programs that start together all get the same display, and
        # the first to finish stops the server that the others still use.
        wrapper = ('if [ "$1" = --help ]; then echo "  -d, --displayfd"; exit 0; fi; '
                   'echo "flag $1"; shift; "$@"')
        code, output = self.run_program('echo "test result: ok."', wrapper)
        self.assertEqual(code, 0, output)
        self.assertIn("flag -d\n", output)

    def test_auto_server_fallback_serializes_parallel_programs(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            wrapper = path / "xvfb-run"
            wrapper.write_text(
                '#!/bin/sh\n'
                'if [ "$1" = --help ]; then echo "  -a, --auto-servernum"; exit 0; fi\n'
                '[ "$1" = -a ] || exit 6\n'
                'mkdir "$TEST_GUARD" || exit 7\n'
                "trap 'rmdir \"$TEST_GUARD\"' EXIT\n"
                'shift; sleep 0.1; "$@"\n'
            )
            wrapper.chmod(0o755)
            program = path / "program"
            program.write_text('#!/bin/sh\necho "test result: ok."\n')
            program.chmod(0o755)
            env = {
                **test_local.ENV,
                "PATH": f"{folder}{os.pathsep}{os.environ['PATH']}",
                "TEST_GUARD": str(path / "guard"),
            }
            start = threading.Barrier(2)

            def run_one(_):
                start.wait(timeout=5)
                return test_local.run((str(program), folder))

            with mock.patch.object(test_local, "QUIET", []), mock.patch.object(test_local, "ENV", env):
                with ThreadPoolExecutor(2) as pool:
                    results = list(pool.map(run_one, range(2)))
            self.assertEqual([code for code, _ in results], [0, 0], results)

    def test_a_paced_program_runs_with_no_other_program(self):
        running, seen, lock = set(), {}, threading.Lock()

        def fake(program, *_):
            name = program[0]
            with lock:
                running.add(name)
                for other in running:
                    seen.setdefault(other, set()).update(running - {other})
            time.sleep(0.05)
            with lock:
                running.discard(name)
            return 0, "test result: ok."

        paced = "/target/warp_16_voice_workload-0123abcd"
        programs = [(name, ".") for name in ("/target/a-1", paced, "/target/b-2", "/target/c-3")]
        with mock.patch.object(test_local, "run", fake):
            results = test_local.run_all(programs)
        self.assertEqual(sorted(program for program, _ in results), sorted(programs))
        self.assertEqual(seen[paced], set())
        self.assertTrue(seen["/target/a-1"], "other programs still run side by side")


class SharedFolderTests(unittest.TestCase):
    def test_a_shared_build_folder_gets_this_checkouts_own_code(self):
        # Cargo takes a file older than the last build as unchanged, even if
        # another worktree made that build.
        with tempfile.TemporaryDirectory() as folder:
            root, shared = Path(folder, "checkout"), Path(folder, "shared")
            shared.mkdir()
            sources = [root / "crates/daw-ui/src/main.rs", root / "third_party/cpal/src/host/alsa/mod.rs"]
            for source in sources:
                source.parent.mkdir(parents=True)
                source.write_text("")
                os.utime(source, (1_000_000_000, 1_000_000_000))
            last_build = time.time() - 60
            old = []

            def build(_):
                old.extend(str(source) for source in sources if source.stat().st_mtime < last_build)
                return []

            with (warnings.catch_warnings(),
                  mock.patch.multiple(test_local, ROOT=root, SHARED=shared, check_storage=lambda: None, build=build),
                  mock.patch.dict(test_local.ENV), mock.patch("sys.argv", ["test-local.py", "-p", "daw-ui"]),
                  mock.patch("builtins.print"), self.assertRaises(SystemExit) as done):
                # The lock stays open until the program ends.
                warnings.simplefilter("ignore", ResourceWarning)
                test_local.main()
            self.assertFalse(done.exception.code)
            self.assertEqual(old, [])


if __name__ == "__main__":
    unittest.main()
