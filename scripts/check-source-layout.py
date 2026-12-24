#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Keep the source in real modules of a readable size.

Fails when
- Rust source is pasted in with `include!` instead of declared as a module,
- a file grows past its limit, or
- interface code starts a program and waits for it on the interface thread.

Files that were already too long have their own limit below. Never raise one:
move code into a new module, and lower or delete the entry when it shrinks.
"""

import re
import sys
from pathlib import Path

LIMIT = 2500
TEST_LIMIT = 4500
LONG_FILES = {
    "crates/daw-core/src/chord_dictionary.rs": 4100,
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
    "crates/daw-ui/src/studio.rs": 7400,
    "crates/daw-ui/src/studio_factory.rs": 5000,
    "crates/daw-ui/src/studio_library_dnd.rs": 4600,
    "crates/daw-ui/src/studio_library_dnd_tests.rs": 17000,
    "crates/daw-ui/src/studio_midi_input.rs": 6900,
    "crates/daw-ui/src/studio_recorder_tests.rs": 19600,
    "crates/daw-ui/src/studio_recording.rs": 9400,
    "crates/daw-ui/src/studio_views.rs": 5300,
}
# These two run on their own thread.
MAY_WAIT = {
    "crates/daw-ui/src/studio_plugin_discovery.rs",
    "crates/daw-ui/src/studio_plugin_render.rs",
}
COMMENT = re.compile(r"^\s*//.*$", re.M)
PASTED = re.compile(r"\binclude!\s*\(\s*(?!concat!\s*\(\s*env!\(\"OUT_DIR\"\))")
WAITS = re.compile(r"\.(?:output|status)\(\)")
TESTS = re.compile(r"^#\[cfg\(test\)\]\s*\n(?:#\[[^\n]*\]\s*\n)*(?:pub\S* )?mod \w+ \{", re.M)


def is_test(name):
    return "/tests/" in name or name.endswith(("_tests.rs", "/tests.rs"))


def problems(root):
    found = []
    for path in sorted(root.glob("crates/**/*.rs")):
        name = path.relative_to(root).as_posix()
        text = path.read_text()
        code = COMMENT.sub("", text)
        lines = text.count("\n")
        limit = LONG_FILES.get(name, TEST_LIMIT if is_test(name) else LIMIT)
        if lines > limit:
            found.append(f"{name}: {lines} lines, the limit is {limit}. Move code into a new module.")
        if PASTED.search(code):
            found.append(f"{name}: `include!` pastes source. Declare it with `mod` instead.")
        interface = name.startswith("crates/daw-ui/src/") and not is_test(name)
        if interface and name not in MAY_WAIT and WAITS.search(TESTS.split(code)[0]):
            found.append(f"{name}: waits for another program. Use a thread, or `FileWindow` for a file dialog.")
    for name in LONG_FILES:
        if not (root / name).is_file():
            found.append(f"{name}: is gone. Delete its limit from scripts/check-source-layout.py.")
    return found


if __name__ == "__main__":
    found = problems(Path(__file__).resolve().parents[1])
    print("\n".join(found) or "Source layout is fine.")
    sys.exit(bool(found))
