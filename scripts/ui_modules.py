#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Turn the interface's `include!` files into real, formatted Rust modules.

Main made this change once, on 24 December 2026. A branch that started earlier
still has the old layout, and git cannot merge the two by itself. For such a
branch run, from its own clean worktree:

    git fetch origin
    python3 scripts/ui_modules.py port origin/main

It applies the same conversion to the branch and to its starting point, then
merges main with an ordinary three-way merge. Real conflicts are left for you
to resolve, as after `git merge`; nothing is committed or pushed.

    python3 scripts/ui_modules.py convert <folder with studio.rs>

converts one folder in place. Running it twice changes nothing.
"""

import argparse
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

SRC = "crates/daw-ui/src"
TEST_MODULE_LINES = 200
INCLUDE = re.compile(r'^include!\("([^"]+)"\);[ \t]*\n?', re.M)
TEST_ITEM = re.compile(r"cfg\((?:all\()?test\b")
QUALIFIERS = r'(?:(?:async|unsafe|const|extern(?: "C")?) )*'
ITEM = re.compile(
    r"^([ \t]*)(pub(?:\([^)]*\))? )?(?:"
    + QUALIFIERS
    + r"(fn)|(struct|enum|union|trait|type|const|static(?: mut)?|mod)) (?:r#)?(\w+)"
)


def mask(text):
    """Blank out comments, strings and characters, keeping every offset."""
    out = list(text)
    pattern = re.compile(
        r"""//[^\n]*|/\*|\b(?:b|c)?r(\#*)"|(?:\bb|\bc)?"|'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'\n])'""",
        re.S,
    )
    at = 0
    while found := pattern.search(text, at):
        start, end = found.start(), found.end()
        token = found[0]
        if token == "/*":
            depth = 1
            while depth:
                step = re.compile(r"/\*|\*/").search(text, end)
                depth += 1 if step[0] == "/*" else -1
                end = step.end()
        elif token.startswith("//"):
            pass
        elif token.endswith('"') and found[1] is not None:
            end = text.index('"' + found[1], end) + 1 + len(found[1])
        elif token.endswith('"'):
            end = re.compile(r'(?:[^"\\]|\\.)*"', re.S).match(text, end).end()
        for index in range(start, end):
            if out[index] != "\n":
                out[index] = " "
        at = end
    return "".join(out)


def block_end(masked, start):
    """Offset after the `;` or closing brace of the item that starts here."""
    depth = 0
    for index in range(start, len(masked)):
        char = masked[index]
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
            if depth == 0 and char == "}":
                rest = masked[index + 1 : index + 2]
                return index + (2 if rest == ";" else 1)
        elif char == ";" and depth == 0:
            return index + 1
    return len(masked)


def items(text, masked, start=0, end=None):
    """Yield (attribute start, item start, end) for each item in a block."""
    end = len(text) if end is None else end
    at = start
    while at < end:
        space = re.compile(r"\s*").match(masked, at)
        at = space.end()
        if at >= end:
            return
        first = at
        while masked[at] == "#":
            depth = 0
            for index in range(at, end):
                depth += {"[": 1, "]": -1}.get(masked[index], 0)
                if masked[index] == "]" and depth == 0:
                    break
            at = re.compile(r"\s*").match(masked, index + 1).end()
        stop = block_end(masked, at)
        yield first, at, stop
        at = stop


def rustfmt(folder, name):
    done = subprocess.run(
        ["rustup", "run", "1.97.0", "rustfmt", "--edition", "2024"],
        input=(folder / name).read_text(),
        cwd=folder,
        capture_output=True,
        text=True,
    )
    if done.returncode:
        sys.exit(f"rustfmt {name}: {done.stderr}")
    (folder / name).write_text(done.stdout)


def rustfmt_all(folder, names):
    with ThreadPoolExecutor(6) as pool:
        list(pool.map(lambda name: rustfmt(folder, name), names))


def imported_names(statement):
    body = re.sub(r"^\s*(?:pub(?:\([^)]*\))? )?use ", "", statement.strip()).rstrip(";")
    names = set()
    for part in re.split(r"[{},]", body):
        part = part.strip()
        if not part or part.endswith("::"):
            continue
        name = re.split(r"\bas\b|::", part)[-1].strip()
        if name == "self":
            name = body.split("::{")[0].split("::")[-1]
        names.add(name)
    return names


class File:
    def __init__(self, name, text):
        self.name, self.text = name, text

    def refresh(self):
        self.masked = mask(self.text)
        self.words = set(re.findall(r"\w+", self.masked))
        # The same without tests, which use some names only for themselves.
        code = [
            self.masked[start:stop]
            for first, start, stop in items(self.text, self.masked)
            if not TEST_ITEM.search(self.text[first:start])
        ]
        self.code_words = set(re.findall(r"\w+", " ".join(code)))


def convert(folder):
    folder = Path(folder)
    root = folder / "studio.rs"
    order, pending = [], [root.read_text()]
    while pending:
        for name in INCLUDE.findall(pending.pop(0)):
            order.append(name)
            pending.append((folder / name).read_text())
    if not order:
        return []
    files = []
    rustfmt_all(folder, ["studio.rs", *order])
    for name in ["studio.rs", *order]:
        text = INCLUDE.sub("", (folder / name).read_text())
        file = File(name, text)
        file.refresh()
        files.append(file)
    studio, children = files[0], files[1:]
    crate = [Path("main.rs")]
    crate += [Path(f"{name}.rs") for name in re.findall(r"^mod (\w+);", (folder / "main.rs").read_text(), re.M)]
    outside, private, private_code = set(), set(), set()
    for path in folder.glob("*.rs"):
        if path.name != "studio.rs" and path.name not in order:
            words = set(re.findall(r"\w+", mask(path.read_text())))
            if Path(path.name) in crate:
                outside |= words
            else:
                private |= words
                if "tests" not in path.name:
                    private_code |= words

    def used_elsewhere(name, owner):
        return name in private or any(name in file.words for file in files if file is not owner)

    def used_in_code(name, owner):
        return name in private_code or any(
            name in file.code_words for file in files if file is not owner
        )

    def written_elsewhere(name, owner):
        literal = re.compile(rf"(?<!struct )(?<!impl )(?<!for )\b{name} \{{")
        return any(literal.search(file.masked) for file in files if file is not owner)

    moved = []
    declarations = []
    for file in children:
        file.moved = []
        inserts, cuts = [], []
        exports = test_exports = public = False
        replaced = []
        listed = list(items(file.text, file.masked))
        for first, start, stop in listed:
            head = file.masked[start:stop]
            attributes = file.text[first:start]
            if re.match(r"(?:pub(?:\([^)]*\))? )?use\b", head):
                names = imported_names(file.text[start:stop])
                source = re.match(r"(?:pub\S* )?use (\w+)", head)[1]
                own = re.search(rf"^mod {source};", file.masked, re.M)
                if "*" not in names and not own and ("_" in names or any(used_elsewhere(n, file) for n in names)):
                    file.moved.append(file.text[first:stop])
                    cuts.append((first, stop))
                continue
            found = ITEM.match(head)
            if found:
                kind = found[3] or found[4]
                name = found[5]
                shared = used_elsewhere(name, file) or kind in ("struct", "enum", "union", "trait", "type")
                if used_elsewhere(name, file):
                    if TEST_ITEM.search(attributes) or not used_in_code(name, file):
                        test_exports = True
                    else:
                        exports = True
                if found[2] and name in outside:
                    replaced.append((start, start + len(found[2]), "pub(crate) "))
                    exports = public = True
                if shared and not found[2]:
                    inserts.append(start)
                if kind in ("struct", "union"):
                    inserts += fields(file, start + found.end(), stop, used_elsewhere, written_elsewhere)
                if kind == "mod" and "{" in head:
                    # `super` was the whole interface and is now one file.
                    replaced += [
                        (at.start(), at.end(), "pub(in crate::studio)")
                        for at in re.compile(r"\bpub\(super\)").finditer(file.masked, start, stop)
                    ]
            elif re.match(r"(?:unsafe )?impl\b", head) and not re.search(
                r"\bfor\s+(?!<)", head[: head.index("{")]
            ):
                inserts += methods(file, start, stop, used_elsewhere)
            elif head.startswith("thread_local!"):
                for found in re.finditer(r"^\s*(?=static (\w+))", head, re.M):
                    if used_elsewhere(found[1], file):
                        exports = True
                        inserts.append(start + found.end())
        test_only = bool(listed) and all(
            TEST_ITEM.search(file.text[a:b]) for a, b, _ in listed
        )
        text = file.text
        edits = [(at, at, "pub(super) ") for at in set(inserts)] + [(a, b, "") for a, b in cuts] + replaced
        for a, b, new in sorted(edits, reverse=True):
            text = text[:a] + new + text[b:]
        text = text.replace("pub(super) pub(super) ", "pub(super) ")
        file.text = text
        moved += file.moved
        lead = re.match(r"(?:[ \t]*//[^\n]*\n)*", text).end()
        # A documentation comment belongs to the item below it.
        header = text[:lead]
        doc = re.search(r"^///", header, re.M)
        if doc:
            lead = doc.start()
        module, visible = Path(file.name).stem, ""
        single = test_only and len(listed) == 1
        single = single and re.search(r"^(pub\(super\) )?mod (\w+) \{", mask(text), re.M)
        if single:
            # The file holds one test module; let the file be that module.
            visible, module = single[1] or "", single[2]
            opening = text.index("{", text.index(f"mod {module} ")) + 1
            file.text = text[:lead] + "\n" + text[opening : text.rindex("}")].lstrip("\n")
        else:
            file.text = text[:lead] + ("\n" if lead else "") + "use super::*;\n\n" + text[lead:].lstrip("\n")
        guard = "#[cfg(test)]\n" if test_only else ""
        declaration = f'{guard}#[path = "{file.name}"]\n{visible}mod {module};\n'
        if (exports or test_exports) and not single:
            if not exports:
                guard = "#[cfg(test)]\n"
            declaration += f"{guard}{'pub(crate) ' if public else ''}use {module}::*;\n"
        declarations.append(declaration)

    text = studio.text
    masked = mask(text)
    last_use = max(stop for _, start, stop in items(text, masked) if masked.startswith("use ", start))
    text = (
        text[:last_use]
        + "\n"
        + "\n".join(moved)
        + "\n\n"
        + "\n".join(declarations)
        + text[last_use:]
    )
    studio.text = text
    created = []
    for file in files:
        created += split_tests(folder, file)
        (folder / file.name).write_text(file.text)
    changed = [file.name for file in files] + created
    rustfmt_all(folder, [path.name for path in folder.glob("*.rs")])
    return changed


def fields(file, start, stop, used_elsewhere, written_elsewhere):
    """Offsets of private fields that other files name."""
    masked = file.masked
    header = re.compile(r"[^({;]*").match(masked, start).end()
    # Skip a `where` or generic bound that contains parentheses.
    opening = masked.find("{", start, stop)
    result = []
    # `Name { field, ..rest }` elsewhere needs to see every field.
    name = masked[:start].rsplit(None, 1)[-1]
    literal = written_elsewhere(name, file)
    if masked[header] == "(" and (opening == -1 or header < opening):
        depth, expect = 0, False
        for index in range(header, stop):
            char = masked[index]
            if expect and not char.isspace():
                if char == ")" and depth == 1:
                    break
                if not masked.startswith("pub", index) and char != "#":
                    result.append(index)
                expect = False
            if char in "([{<":
                depth += 1
                expect = depth == 1
            elif char in ")]}" or char == ">" and masked[index - 1] != "-":
                depth -= 1
                if depth == 0:
                    break
            elif char == "," and depth == 1:
                expect = True
        return result
    if opening == -1:
        return []
    for found in re.compile(r"^    (?:r#)?(\w+):", re.M).finditer(masked, opening, stop):
        if literal or used_elsewhere(found[1], file):
            result.append(found.start() + 4)
    return result


def methods(file, start, stop, used_elsewhere):
    masked = file.masked
    pattern = re.compile(r"^    (?:" + QUALIFIERS + r"fn|const) (\w+)", re.M)
    return [
        found.start() + 4
        for found in pattern.finditer(masked, masked.index("{", start), stop)
        if used_elsewhere(found[1], file)
    ]


def split_tests(folder, file):
    """Move large inline test modules into files of their own."""
    created = []
    masked = mask(file.text)
    for first, start, stop in reversed(list(items(file.text, masked))):
        found = re.match(r"(pub\(super\) )?mod (\w+) \{", masked[start:stop])
        if not found or "test" not in file.text[first:start]:
            continue
        body = file.text[start + found.end() : stop - 1]
        if body.count("\n") < TEST_MODULE_LINES:
            continue
        name = f"studio_{found[2]}.rs" if not found[2].startswith("studio_") else f"{found[2]}.rs"
        if (folder / name).exists():
            name = f"{Path(file.name).stem}_{found[2]}.rs"
        head = re.match(r"\s*((?://![^\n]*\n\s*)*)", body)
        (folder / name).write_text(
            "// SPDX-License-Identifier: GPL-3.0-or-later\n" + head[1] + "\n" + body[head.end() :] + "\n"
        )
        created.append(name)
        declaration = f'#[path = "{name}"]\n{found[1] or ""}mod {found[2]};'
        file.text = file.text[:start] + declaration + file.text[stop:]
    return created



def git(*arguments, check=True, **options):
    done = subprocess.run(["git", *arguments], capture_output=True, text=True, **options)
    if check and done.returncode:
        sys.exit(f"git {' '.join(arguments)}: {done.stderr or done.stdout}")
    return done


def converted(commit, scratch):
    """A commit with the same files as `commit`, after the conversion."""
    folder = Path(tempfile.mkdtemp(dir=scratch))
    archive = subprocess.run(["git", "archive", commit, SRC], capture_output=True, check=True)
    subprocess.run(["tar", "-x", "-C", str(folder)], input=archive.stdout, check=True)
    convert(folder / SRC)
    environment = {**os.environ, "GIT_INDEX_FILE": str(folder / "index")}
    git("read-tree", commit, env=environment)
    git("rm", "-r", "-q", "-f", "--cached", SRC, env=environment)
    git("--work-tree", str(folder), "add", "-f", SRC, env=environment)
    tree = git("write-tree", env=environment).stdout.strip()
    return git("commit-tree", tree, "-m", "converted").stdout.strip()


def port(main):
    os.chdir(git("rev-parse", "--show-toplevel").stdout.strip())
    if git("status", "--porcelain").stdout:
        sys.exit("Commit your work first. This needs a clean worktree.")
    if not INCLUDE.search(Path(SRC, "studio.rs").read_text()):
        sys.exit("This branch already has modules. Merge main as usual.")
    if INCLUDE.search(git("show", f"{main}:{SRC}/studio.rs").stdout):
        sys.exit(f"{main} still has the old layout. Merge it as usual.")
    base = git("merge-base", "HEAD", main).stdout.strip()
    head = git("rev-parse", "HEAD").stdout.strip()
    with tempfile.TemporaryDirectory(prefix="rusty-port-") as scratch:
        merged = git(
            "merge-tree",
            "--write-tree",
            f"--merge-base={converted(base, scratch)}",
            converted(head, scratch),
            main,
            check=False,
        )
    if merged.returncode not in (0, 1):
        sys.exit(merged.stderr)
    result, _, messages = merged.stdout.partition("\n\n")
    tree, *stages = result.splitlines()
    git("merge", "--no-commit", "--no-ff", "-s", "ours", main)
    placed = git("read-tree", "-m", "-u", "HEAD", tree, check=False)
    if placed.returncode:
        git("merge", "--abort")
        sys.exit(f"Nothing was changed. {placed.stderr}")
    if stages:
        # Git must know which files still have a conflict.
        names = dict.fromkeys(line.split("\t", 1)[1] for line in stages)
        clear = [f"0 {'0' * 40}\t{name}" for name in names]
        git("update-index", "--index-info", input="\n".join([*clear, *stages]) + "\n")
    print(f"Merged {main}. Nothing is committed yet.")
    if stages:
        print(messages.strip())
        print("Resolve these conflicts and `git add` each file. `git merge --abort` goes back.")
    print("Then run the format, Clippy and test checks, and commit.")
    print("If a name is private now, write `pub(super)` where it is defined.")
    sys.exit(bool(stages))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("convert").add_argument("folder")
    commands.add_parser("port").add_argument("main")
    given = parser.parse_args()
    if given.command == "convert":
        print(f"{len(convert(given.folder))} files converted")
    else:
        port(given.main)
