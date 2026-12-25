#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Keep the source in real modules of a readable size.

Fails when
- Rust source is pasted in with `include!` instead of declared as a module,
- a file grows past its limit, or
- interface code starts a program and waits for it on the interface thread,
- `Studio` gains a field, or interface code gains a `self.dirty = true`,
- an `unsafe` block, impl, trait or extern block has no `SAFETY` comment in the few lines above it.

Files that were already too long have their own limit below. Never raise one:
move code into a new module, and lower or delete the entry when it shrinks.
"""

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from ui_modules import mask  # noqa: E402

LIMIT = 2500
TEST_LIMIT = 4500
LONG_FILES = {
    "crates/daw-core/src/chord_dictionary.rs": 4100,
    "crates/daw-core/src/mastering.rs": 2700,
    "crates/daw-core/src/midi_file.rs": 2700,
    "crates/daw-core/src/model.rs": 5000,
    "crates/daw-engine/src/beat_effects.rs": 3800,
    "crates/daw-engine/src/bin/render-previews.rs": 4300,
    "crates/daw-engine/src/effects.rs": 3500,
    "crates/daw-engine/src/engine.rs": 6600,
    "crates/daw-engine/src/graph.rs": 7900,
    "crates/daw-engine/src/graph/warped_clip.rs": 2800,
    "crates/daw-engine/src/live_plugin.rs": 3300,
    "crates/daw-engine/src/session.rs": 3500,
    "crates/daw-engine/tests/rt_no_alloc.rs": 6300,
    "crates/daw-plugin-host/src/clap_stream.rs": 2700,
    "crates/daw-plugin-host/src/vst3_stream.rs": 2800,
    "crates/daw-ui/src/studio.rs": 5800,
    "crates/daw-ui/src/studio_factory.rs": 5000,
    "crates/daw-ui/src/studio_library_dnd.rs": 4600,
    "crates/daw-ui/src/studio_library_dnd_tests.rs": 17000,
    "crates/daw-ui/src/studio_midi_input.rs": 6900,
    "crates/daw-ui/src/studio_recorder_tests.rs": 19600,
    "crates/daw-ui/src/studio_recording.rs": 9400,
    "crates/daw-ui/src/studio_views.rs": 2950,
}
# How many waiting calls a file may have. These run on their own thread or
# stop after a short limit. Never raise a number for a call that doesn't.
MAY_WAIT = {
    "crates/daw-ui/src/studio.rs": 4,
    "crates/daw-ui/src/studio_audio_health.rs": 3,
    "crates/daw-ui/src/studio_plugin_discovery.rs": 1,
    "crates/daw-ui/src/studio_plugin_render.rs": 1,
}
# `Studio` is being split by state ownership. These are upper limits that only
# go down: lower them after a batch of moves, never raise them.
STUDIO_FIELDS = 266
STUDIO_DIRTY = 163
# An `unsafe` block, impl, trait or extern block needs a `// SAFETY:` comment on its line or within
# this many lines above it. Each file with undocumented ones has an exact count
# here. Document one and lower its count; never raise a count.
SAFETY_WINDOW = 5
UNSAFE_UNDOCUMENTED = {
    "crates/daw-engine/tests/pipewire_duplex.rs": 4,
    "crates/daw-plugin-host/tests/fixtures/rusty-test-clap/src/lib.rs": 33,
    "crates/daw-plugin-host/tests/fixtures/rusty-test-vst3/src/lib.rs": 14,
    "crates/daw-ui/src/studio_factory_tests.rs": 1,
}
UNSAFE_BLOCK = re.compile(r"\bunsafe\s*(?:\{|impl\b|trait\b|extern\s*\{)")
SAFETY = re.compile(r"//.*\bSAFETY\b")
PASTED = re.compile(r"\binclude!\s*[(\[{]")
GENERATED = re.compile(r"include!\s*\(\s*concat!\s*\(\s*env!\(\"OUT_DIR\"\)")
WAITS = re.compile(r"\.(?:output|status|wait_with_output)\(\)|\bcommand_output_within\(")
# Formatted code closes a top-level module at the start of a line.
TESTS = re.compile(r"^#\[cfg\(test\)\]\s*\n(?:#\[[^\n]*\]\s*\n)*(?:pub\S* )?mod \w+ \{.*?^\}", re.M | re.S)


STUDIO = re.compile(r"\bstruct Studio \{\n(.*?)^\}", re.M | re.S)
FIELD = re.compile(r"^    (?:pub(?:\([^)]*\))? )?(?:r#)?\w+:(?!:)", re.M)
DIRTY = re.compile(r"\bself\.dirty = true\b")


def is_test(name):
    return "/tests/" in name or name.endswith(("_tests.rs", "/tests.rs"))


def undocumented_unsafe(text):
    """Line numbers of unsafe blocks, impls, traits or extern blocks with no SAFETY comment nearby."""
    raw = text.split("\n")
    code = mask(text)
    lines = []
    for found in UNSAFE_BLOCK.finditer(code):
        line = code.count("\n", 0, found.start())
        near = raw[max(0, line - SAFETY_WINDOW) : line + 1]
        if not any(SAFETY.search(row) for row in near):
            lines.append(line + 1)
    return lines


def studio_fields(root):
    """How many fields `struct Studio` declares, read from formatted code."""
    path = root / "crates/daw-ui/src/studio.rs"
    code = mask(path.read_text()) if path.is_file() else ""
    body = STUDIO.search(code)
    return len(FIELD.findall(body[1])) if body else None


def studio_dirty(root):
    """How many production lines in the interface set `self.dirty = true`."""
    count = 0
    for path in root.glob("crates/daw-ui/src/**/*.rs"):
        if not is_test(path.relative_to(root).as_posix()):
            count += len(DIRTY.findall(TESTS.sub("", mask(path.read_text()))))
    return count


def problems(root):
    found = []
    for path in sorted(root.glob("crates/**/*.rs")):
        name = path.relative_to(root).as_posix()
        text = path.read_text()
        lines = text.count("\n")
        limit = LONG_FILES.get(name, TEST_LIMIT if is_test(name) else LIMIT)
        if lines > limit:
            found.append(f"{name}: {lines} lines, the limit is {limit}. Move code into a new module.")
        interface = name.startswith("crates/daw-ui/src/") and not is_test(name)
        pasted = "include!" in text
        # Only these need the slower look without comments and strings.
        if not (pasted or interface and WAITS.search(text)):
            continue
        code = mask(text)
        if any(not GENERATED.match(text, paste.start()) for paste in PASTED.finditer(code)):
            found.append(f"{name}: `include!` pastes source. Declare it with `mod` instead.")
        if interface and len(WAITS.findall(TESTS.sub("", code))) > MAY_WAIT.get(name, 0):
            found.append(f"{name}: waits for another program. Use a thread, or `FileWindow` for a file dialog.")
    unsafe_counts = {}
    for path in sorted(root.glob("crates/**/*.rs")):
        name = path.relative_to(root).as_posix()
        lines = undocumented_unsafe(path.read_text())
        if lines or name in UNSAFE_UNDOCUMENTED:
            unsafe_counts[name] = lines
    for name in sorted(set(unsafe_counts) | set(UNSAFE_UNDOCUMENTED)):
        lines = unsafe_counts.get(name, [])
        allowed = UNSAFE_UNDOCUMENTED.get(name, 0)
        where = ", ".join(str(number) for number in lines) or "none"
        if not (root / name).is_file():
            found.append(f"{name}: is gone. Delete its count from UNSAFE_UNDOCUMENTED in scripts/check-source-layout.py.")
        elif len(lines) > allowed:
            found.append(f"{name}: unsafe block, impl, trait or extern block without a SAFETY comment at line {where}. Add a `// SAFETY:` comment that says why it is sound.")
        elif len(lines) < allowed:
            found.append(f"{name}: {len(lines)} undocumented unsafe items, the allowance is {allowed}. Lower its count in scripts/check-source-layout.py.")
    for name in LONG_FILES:
        if not (root / name).is_file():
            found.append(f"{name}: is gone. Delete its limit from scripts/check-source-layout.py.")
    fields = studio_fields(root)
    # Small trees in the script tests have no interface crate at all.
    if fields is None and (root / "crates/daw-ui/Cargo.toml").is_file():
        found.append("crates/daw-ui/src/studio.rs: cannot find `struct Studio`. If it moved, point `studio_fields` in scripts/check-source-layout.py at it.")
    elif fields is not None and fields > STUDIO_FIELDS:
        found.append(f"crates/daw-ui/src/studio.rs: `Studio` has {fields} fields, the limit is {STUDIO_FIELDS}. Put new state in a type with private fields in its own module, inside a struct `Studio` already owns.")
    marks = studio_dirty(root)
    if marks > STUDIO_DIRTY:
        found.append(f"crates/daw-ui/src: {marks} `self.dirty = true` lines, the limit is {STUDIO_DIRTY}. Make the project change through an existing method that already marks the song unsaved.")
    return found


if __name__ == "__main__":
    found = problems(Path(__file__).resolve().parents[1])
    print("\n".join(found) or "Source layout is fine.")
    sys.exit(bool(found))
