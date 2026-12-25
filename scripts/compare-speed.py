#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Compare benchmark programs built from two versions on the same machine.

    python3 scripts/compare-speed.py [--base-has-benchmarks] BASE_DIR HEAD_DIR

Each program prints rows like `| scenario | 123 ms | ...`. The two versions
run in turn and each scenario keeps its fastest time, because other work on a
shared machine only ever adds time. A scenario fails when head takes more than
RATIO times as long as base and also more than FLOOR_MS longer.

The run also fails when nothing was compared although the base has benchmarks:
BASE_DIR holds a program, or --base-has-benchmarks says the base has their
sources, even if none of them built.
"""

import re
import subprocess
import sys
from pathlib import Path

RUNS = 5
RATIO = 1.5
FLOOR_MS = 5.0
ROW = re.compile(r"^\| (.+?) \| ([0-9.]+) ms \|", re.M)


def warn(message):
    print(f"::warning::{message}")


def run(program):
    """Times by scenario, or None when the program fails."""
    done = subprocess.run([program], capture_output=True, text=True, timeout=600)
    if done.returncode:
        print(done.stdout[-2000:], done.stderr[-2000:], file=sys.stderr)
        return None
    return {name: float(ms) for name, ms in ROW.findall(done.stdout)}


def fastest(base, head):
    """Fastest times of both programs, or None for one that failed."""
    best = {base: {}, head: {}}
    for turn in range(RUNS):
        # Swap who goes first, so that drift favours neither.
        for program in (base, head) if turn % 2 == 0 else (head, base):
            if best[program] is None:
                continue
            times = run(program)
            if times is None:
                best[program] = None
                continue
            for name, ms in times.items():
                best[program][name] = min(ms, best[program].get(name, ms))
    return best[base], best[head]


def main(base_dir, head_dir, base_has_benchmarks=False):
    programs = sorted(Path(head_dir).resolve().iterdir())
    failed = not programs
    base_has_benchmarks |= any(Path(base_dir).iterdir())
    compared = 0
    print("| Scenario | Base ms | Head ms | Head / base | Result |")
    print("| --- | --- | --- | --- | --- |")
    for head in programs:
        base = Path(base_dir).resolve() / head.name
        if not base.is_file():
            warn(f"{head.name}: the base has no such program, so it was not compared.")
            continue
        before, after = fastest(base, head)
        if after is None:
            print(f"| {head.name} | - | - | - | FAILED TO RUN |")
            failed = True
        elif before is None:
            warn(f"{head.name}: the base program failed, so it was not compared.")
        elif not before:
            print(f"| {head.name} | - | - | - | NO TIMES |")
            failed = True
        else:
            compared += 1
            for name, old in before.items():
                label = f"{head.name}: {name}"
                new = after.get(name)
                if new is None:
                    print(f"| {label} | {old:.1f} | - | - | MISSING |")
                    failed = True
                    continue
                slower = new > old * RATIO and new - old > FLOOR_MS
                failed |= slower
                ratio = new / old if old else 0.0
                print(f"| {label} | {old:.1f} | {new:.1f} | {ratio:.2f} | {'SLOWER' if slower else 'ok'} |")
            for name in sorted(set(after) - set(before)):
                print(f"| {head.name}: {name} | - | {after[name]:.1f} | - | new |")
    if base_has_benchmarks and not compared:
        print("::error::Nothing was compared, although the base has benchmarks.")
        failed = True
    print(f"\nFails above {RATIO} times the base and {FLOOR_MS:.0f} ms more. Fastest of {RUNS} runs each.")
    return int(failed)


if __name__ == "__main__":
    args = sys.argv[1:]
    has_benchmarks = args[:1] == ["--base-has-benchmarks"]
    if has_benchmarks:
        del args[0]
    if len(args) != 2:
        sys.exit(__doc__)
    sys.exit(main(*args, has_benchmarks))
