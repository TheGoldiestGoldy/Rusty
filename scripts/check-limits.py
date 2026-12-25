#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Fail when a change raises a limit in check-source-layout.py.

    check-limits.py <base commit>

The limits may only go down. When the owner approves a raise, they add the
`limits-approved` label to the pull request and rerun the failed job.
CI runs the base commit's copy of this file, so a change cannot loosen its own check.
"""

import ast
import subprocess
import sys
from pathlib import Path

LAYOUT = "scripts/check-source-layout.py"
NUMBERS = ("LIMIT", "TEST_LIMIT", "STUDIO_FIELDS", "STUDIO_DIRTY", "SAFETY_WINDOW")
TABLES = ("LONG_FILES", "MAY_WAIT", "UNSAFE_UNDOCUMENTED")


def read(source):
    """The limits as written, and the names that are not one plain literal."""
    tree = ast.parse(source)
    values, plain, unclear = {}, set(), set()
    for node in tree.body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name):
            name = node.targets[0].id
            if name in NUMBERS + TABLES and name not in values:
                try:
                    values[name] = ast.literal_eval(node.value)
                    plain.add(node.targets[0])
                except ValueError:
                    pass
    for node in ast.walk(tree):
        # Any other write: again, `+=`, `table[key] =`, or `table.update(...)`.
        target = None
        if isinstance(node, ast.Name) and isinstance(node.ctx, (ast.Store, ast.Del)) and node not in plain:
            target = node
        elif isinstance(node, ast.Subscript) and isinstance(node.ctx, (ast.Store, ast.Del)):
            target = node.value
        elif isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute):
            if node.func.attr in ("update", "setdefault", "__setitem__"):
                target = node.func.value
        if isinstance(target, ast.Name) and target.id in NUMBERS + TABLES:
            unclear.add(target.id)
        # Names reached as strings hide a write.
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in ("globals", "vars", "exec", "eval", "setattr"):
            unclear.update(NUMBERS + TABLES)
    # A table may only be read in place. Anything else could hand it a second name.
    reads = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Attribute) and node.attr in ("get", "items"):
            reads.add(node.value)
        elif isinstance(node, ast.Compare):
            reads.update(node.comparators)
        elif isinstance(node, (ast.For, ast.comprehension)):
            reads.add(node.iter)
        elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in ("set", "sorted"):
            reads.update(node.args)
    unclear.update(
        node.id
        for node in ast.walk(tree)
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load) and node.id in TABLES and node not in reads
    )
    unclear.update(name for name in NUMBERS + TABLES if name not in values)
    return values, unclear


def raised(base_source, head_source):
    base, _ = read(base_source)
    head, unclear = read(head_source)
    found = [f"{name}: write it once, as a plain literal, so it can be compared." for name in sorted(unclear)]
    for name in NUMBERS:
        if name in unclear or name not in base:
            continue
        if head[name] > base[name]:
            found.append(f"{name}: raised from {base[name]} to {head[name]}.")
    for name in TABLES:
        if name in unclear or name not in base:
            continue
        # A file without an entry has the ordinary limit, or an allowance of none.
        for key, value in sorted(head[name].items()):
            default = 0
            if name == "LONG_FILES":
                # The same rule as `is_test` in the layout check.
                test = "/tests/" in key or key.endswith(("_tests.rs", "/tests.rs"))
                default = base["TEST_LIMIT"] if test else base["LIMIT"]
            allowed = base[name].get(key, default)
            if value > allowed:
                found.append(f"{name}: {key} raised from {allowed} to {value}.")
    return found


def main(argv):
    if len(argv) != 2:
        sys.exit("usage: check-limits.py <base commit>")
    show = subprocess.run(["git", "show", f"{argv[1]}:{LAYOUT}"], capture_output=True, text=True, check=True)
    found = raised(show.stdout, Path(LAYOUT).read_text())
    for line in found:
        print(line)
    if found:
        print("Limits only go down. Move code instead, or ask the owner to add the `limits-approved` label.")
    else:
        print("No limit was raised.")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
