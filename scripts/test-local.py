#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Run the tests on a computer that has a sound card, as CI does without one.

    python3 scripts/test-local.py                    # the whole workspace
    python3 scripts/test-local.py -p daw-ui          # one crate
    python3 scripts/test-local.py -p daw-ui -- midi  # only tests named so

It builds once and runs up to three test programs side by side when xvfb-run
can reserve a display, otherwise one at a time. Each gets an empty home folder
of its own. In the real one it can write only to this checkout and the build
folder, so no test run this way reaches your songs or settings. Plain `cargo test` has
no such protection. Programs that pace audio work
against the clock (ALONE) run afterwards with no other test program. Each uses a private X server
without access to sound devices or the desktop's sound server.
Tests with a time limit can miss it under this load, so each failure runs once
more alone; only a test that fails twice counts. Needs bubblewrap and Xvfb.

On a computer whose worktrees share ~/.cache/rusty-build, it uses that folder
and holds its lock throughout, so no other build can swap the programs.
"""

import fcntl
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHARED = Path.home() / ".cache/rusty-build"
ENV = {
    **os.environ,
    "RUST_MIN_STACK": "16777216",
    "RUSTY_REQUIRE_X11_TEST": "1",
    "RUSTY_EDITOR_TEST_USE_DISPLAY": "1",
}
QUIET = ["bwrap", "--dev-bind", "/", "/", "--tmpfs", "/dev/snd", "--tmpfs", f"/run/user/{os.getuid()}",
         "--ro-bind", str(Path.home()), str(Path.home())]
# Nor the list of the computer's sound cards and who has them open.
if Path("/proc/asound").is_dir():
    QUIET += ["--tmpfs", "/proc/asound"]
# Some tests keep scratch folders here, inside the home folder.
WRITABLE = (ROOT, Path(os.environ.get("CARGO_TARGET_DIR", SHARED / "target" if SHARED.is_dir() else ROOT / "target")))
QUIET += [part for place in WRITABLE if place.is_dir() for part in ("--bind", str(place), str(place))]
# These would lead back to the real folders although HOME is private.
PROFILE = ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME")
AUTO_SERVER_LOCK = threading.Lock()
# These time their own work against the audio clock in an unoptimized build,
# so other test programs beside them make their worker threads fall behind.
ALONE = {"warp_16_voice_workload"}


def check_storage():
    guard = Path.home() / "Desktop/Rustie-launch-plan/storage-guard.py"
    if guard.is_file() and subprocess.run([sys.executable, guard, "--check"], stdout=subprocess.DEVNULL).returncode:
        sys.exit("Stopped: Rusty's folders are over the storage limit.")


def build(arguments):
    command = ["cargo", "test", "--locked", "--no-run", "--message-format=json-render-diagnostics"]
    done = subprocess.run([*command, *arguments], cwd=ROOT, env=ENV, stdout=subprocess.PIPE, text=True)
    if done.returncode:
        sys.exit(done.returncode)
    programs = []
    for line in done.stdout.splitlines():
        message = json.loads(line)
        if message["reason"] == "compiler-artifact" and message["profile"]["test"] and message["executable"]:
            programs.append((message["executable"], str(Path(message["manifest_path"]).parent)))
    return programs


def run(program, *arguments):
    """Run one test program. Returns its own exit code and what it printed."""
    executable, folder = program
    with tempfile.TemporaryFile() as output, tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch:
        status = Path(scratch, "status")
        # The tests leave files behind. Here they go when the program ends.
        temporary = Path(scratch, "tmp")
        temporary.mkdir()
        home = Path(scratch, "home")
        home.mkdir()
        private = {name: value for name, value in ENV.items() if name not in PROFILE}
        private.update(CARGO_MANIFEST_DIR=folder, TMPDIR=str(temporary), HOME=str(home))
        # xvfb-run can fail while it stops its X server, after the tests have
        # passed, so a shell inside it notes how the program itself ended.
        record = ["sh", "-c", '"$@"; echo $? > "$0"', str(status)]
        # Its own X server: a client that quits must not reset another's.
        # Some wrappers support -d (server-selected display), but Debian's
        # does not. Use its portable -a option one program at a time in this
        # runner so parallel starts cannot race over the same display.
        help_text = subprocess.run(
            ["xvfb-run", "--help"], cwd=folder, env=ENV, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, text=True, errors="replace"
        ).stdout
        reserves_display = re.search(r"(?m)^\s*-d(?=[,\s]|$)", help_text) is not None
        display_option = "-d" if reserves_display else "-a"
        command = [*QUIET, "xvfb-run", display_option, *record, executable, *arguments]
        with nullcontext() if reserves_display else AUTO_SERVER_LOCK:
            code = subprocess.run(
                command, cwd=folder, env=private, stdout=output, stderr=output
            ).returncode
        # With nothing noted the program never ran to an end: always a failure.
        code = int(status.read_text()) if status.is_file() and status.stat().st_size else code or 1
        output.seek(0)
        printed = output.read().decode(errors="replace")
        # A test program that stops early can still exit with success.
        if not code and not re.search(r"^test result: ", printed, re.M):
            code = 1
        return code, printed


def documentation():
    """Compile and run the documentation tests, with a private home as well."""
    tools = {"CARGO_HOME": Path.home() / ".cargo", "RUSTUP_HOME": Path.home() / ".rustup"}
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as home:
        env = {name: value for name, value in ENV.items() if name not in PROFILE}
        env.update({name: os.environ.get(name, str(place)) for name, place in tools.items()}, HOME=home)
        command = [*QUIET, "cargo", "test", "--locked", "--doc", "--workspace", "-q"]
        return subprocess.run(command, cwd=ROOT, env=env).returncode


def run_all(programs, *arguments):
    """Run up to three programs side by side, then each of ALONE by itself."""
    alone = [program for program in programs if Path(program[0]).name.rsplit("-", 1)[0] in ALONE]
    together = [program for program in programs if program not in alone]
    with ThreadPoolExecutor(3) as pool:
        results = list(pool.map(lambda program: run(program, *arguments), together))
    results += [run(program, *arguments) for program in alone]
    return list(zip(together + alone, results))


def main():
    arguments = sys.argv[1:]
    if {"-h", "--help"} & set(arguments):
        sys.exit(__doc__)
    split = arguments.index("--") if "--" in arguments else len(arguments)
    packages, filters = arguments[:split] or ["--workspace"], arguments[split + 1 :]
    if SHARED.is_dir():
        check_storage()
        lock = open(SHARED / "build.lock", "w")
        fcntl.flock(lock, fcntl.LOCK_EX)
        ENV.update(CARGO_TARGET_DIR=str(SHARED / "target"), CARGO_INCREMENTAL="0")
        # Another worktree may have built newer files into the shared folder.
        for source in (*ROOT.glob("crates/**/*.rs"), *ROOT.glob("third_party/**/*.rs")):
            source.touch()
    programs = build(packages)
    # Start with the longest.
    programs.sort(key=lambda program: "/daw_ui-" not in program[0])
    passed, broken = 0, []
    for program, (code, output) in run_all(programs, *filters):
        passed += sum(map(int, re.findall(r"^test result: .*?(\d+) passed", output, re.M)))
        if not code:
            continue
        failed = re.findall(r"^test (\S+) (?:- should panic )?\.\.\. FAILED", output, re.M)
        # After a crash the remaining tests never ran.
        if not failed or code != 101 or "\ntest result: " not in output:
            broken.append(program[0])
            print(output[-3000:])
        for name in failed:
            again, output = run(program, "--exact", name)
            if again or "1 passed" not in output:
                broken.append(name)
                print(output[-3000:])
            else:
                passed += 1
                print(f"passed alone: {name}")
    if packages == ["--workspace"] and not filters:
        if documentation():
            broken.append("documentation tests")
    print(f"{passed} passed, {len(broken)} failed", *broken, sep="\n  ")
    check_storage()
    sys.exit(bool(broken))


if __name__ == "__main__":
    main()
