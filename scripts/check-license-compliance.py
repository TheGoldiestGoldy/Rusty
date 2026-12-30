#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Fail when source headers or content provenance fall out of compliance."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPDX = "// SPDX-License-Identifier: GPL-3.0-or-later"
REJECTED_LICENSE_MARKERS = ("-NC", "NonCommercial", "proprietary", "SSPL", "BUSL")
# Formats Rusty can load as factory content or demo audio. Keep this aligned
# with tools/content/rusty_content.py AUDIO_EXT and the file picker so a new
# format cannot quietly bypass the provenance scan.
REPOSITORY_CONTENT_SUFFIXES = {
    ".aif",
    ".aiff",
    ".caf",
    ".flac",
    ".i16",
    ".m4a",
    ".mid",
    ".midi",
    ".mkv",
    ".mov",
    ".mp3",
    ".ogg",
    ".sf2",
    ".sfz",
    ".wav",
}
REQUIRED_RELEASE_FILES = (
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
    "THIRD_PARTY_LICENSES.txt",
    "THIRD_PARTY_CONTENT.md",
    "CONTENT_SOURCES.json",
)
# Rust ports must keep the original project's credit next to the GPL header.
# Adding only an SPDX line is not enough to preserve upstream attribution.
PORTED_SOURCE_NOTICES = {
    "crates/daw-engine/src/native/mda_dx10.rs": ("Paul Kellett", "MIT"),
    "crates/daw-engine/src/native/mda_epiano.rs": ("Paul Kellett", "MIT"),
    "crates/daw-engine/src/native/mda_jx10.rs": ("Paul Kellett", "MIT"),
    "crates/daw-engine/src/native/mda_piano.rs": ("Paul Kellett", "MIT"),
}
PORTED_LICENCE_FILE = "crates/daw-engine/assets/mda/LICENSE.txt"


def repository_content_roots(root: Path) -> tuple[Path, ...]:
    return (
        root / "assets",
        root / "crates" / "daw-engine" / "assets",
        root / "crates" / "daw-engine" / "tests" / "fixtures",
        root / "site" / "media",
    )


def tracked_rust_files(root: Path) -> list[Path]:
    output = subprocess.run(
        ["git", "ls-files", "*.rs"], cwd=root, check=True, capture_output=True, text=True
    ).stdout
    return [root / line for line in output.splitlines() if line]


def check_spdx(root: Path, problems: list[str], rust_files: list[Path] | None = None) -> None:
    files = rust_files if rust_files is not None else tracked_rust_files(root)
    for path in files:
        lines = path.read_text(errors="replace").splitlines()[:16]
        relative = path.relative_to(root).as_posix()
        if relative.startswith("third_party/vst3-host/src/"):
            if not (root / "third_party/vst3-host/LICENSE").is_file():
                problems.append(f"missing upstream MIT licence: {relative}")
            continue
        if relative.startswith("third_party/cpal/"):
            if not (root / "third_party/cpal/LICENSE").is_file():
                problems.append(f"missing upstream Apache-2.0 licence: {relative}")
            continue
        if relative.startswith("third_party/pulseaudio/src/"):
            if not (root / "third_party/pulseaudio/LICENSE.md").is_file():
                problems.append(f"missing upstream MIT licence: {relative}")
            continue
        if relative.startswith("third_party/symphonia/"):
            if not (root / "third_party/symphonia/LICENSE").is_file():
                problems.append(f"missing upstream MPL-2.0 licence: {relative}")
            if not any("Mozilla Public" in line for line in lines):
                problems.append(f"lost its MPL-2.0 header: {relative}")
            continue
        if relative == "crates/daw-plugin-host/tests/fixtures/rusty-test-vst3/src/lib.rs":
            if "// SPDX-License-Identifier: MIT OR Apache-2.0" not in lines or not all(
                (path.parent.parent / name).is_file() for name in ("LICENSE-MIT", "LICENSE-APACHE")
            ):
                problems.append(f"missing upstream VST3 fixture attribution: {relative}")
            continue
        if SPDX not in lines:
            problems.append(f"missing Rust SPDX header: {relative}")
        required = PORTED_SOURCE_NOTICES.get(relative)
        if required is not None:
            header = "\n".join(lines)
            for token in required:
                if token not in header:
                    problems.append(
                        f"ported source lost its original notice ({token}): {relative}"
                    )


def expand(root: Path, pattern: str) -> set[Path]:
    return {path for path in root.glob(pattern) if path.is_file()}


def load_registry(root: Path, problems: list[str]) -> dict | None:
    try:
        registry = json.loads((root / "CONTENT_SOURCES.json").read_text())
    except (OSError, json.JSONDecodeError) as error:
        problems.append(f"cannot read CONTENT_SOURCES.json: {error}")
        return None
    if not isinstance(registry, dict):
        problems.append("CONTENT_SOURCES.json must contain a JSON object")
        return None
    return registry


def license_list(registry: dict, key: str, problems: list[str]) -> set[str] | None:
    value = registry.get(key)
    if (
        not isinstance(value, list)
        or not value
        or not all(isinstance(item, str) and item.strip() for item in value)
    ):
        problems.append(f"CONTENT_SOURCES.json {key} must be a non-empty list of strings")
        return None
    rejected = [
        licence
        for licence in value
        if any(marker.lower() in licence.lower() for marker in REJECTED_LICENSE_MARKERS)
    ]
    for licence in rejected:
        problems.append(f"CONTENT_SOURCES.json {key} contains rejected licence terms: {licence}")
    if rejected:
        return None
    return set(value)


def check_content(root: Path, problems: list[str]) -> None:
    registry = load_registry(root, problems)
    if registry is None:
        return
    allowed = license_list(registry, "allowed_licenses", problems)
    allowed_repository = license_list(registry, "allowed_repository_licenses", problems)
    if allowed is None or allowed_repository is None:
        return
    source_entries = registry.get("sources", [])
    if not isinstance(source_entries, list):
        problems.append("CONTENT_SOURCES.json sources must be a list")
        source_entries = []
    source_ids: set[str] = set()
    for source in source_entries:
        if not isinstance(source, dict):
            problems.append("CONTENT_SOURCES.json sources contains a non-object entry")
            continue
        source_id = source.get("id", "<missing>")
        if source_id in source_ids:
            problems.append(f"duplicate content source id: {source_id}")
        source_ids.add(source_id)
        licence = source.get("license", "")
        if licence not in allowed:
            problems.append(f"download source {source_id} has non-allowed licence: {licence or 'missing'}")
        if source.get("status") == "approved" and not source.get("license_evidence"):
            problems.append(f"approved download source {source_id} lacks license_evidence")
        fetch = source.get("fetch", {})
        if not isinstance(fetch, dict):
            problems.append(f"download source {source_id} has malformed fetch metadata")
            continue
        if fetch.get("type") == "git" and not fetch.get("commit"):
            problems.append(f"approved git source {source_id} is not pinned to a commit")
        text = json.dumps(source, sort_keys=True)
        if any(marker.lower() in text.lower() for marker in REJECTED_LICENSE_MARKERS):
            problems.append(f"download source {source_id} contains rejected licence terms")

    repository_entries = registry.get("repository_content", [])
    if not isinstance(repository_entries, list):
        problems.append("CONTENT_SOURCES.json repository_content must be a list")
        repository_entries = []
    covered: dict[Path, list[str]] = {}
    repo_ids: set[str] = set()
    for entry in repository_entries:
        if not isinstance(entry, dict):
            problems.append("CONTENT_SOURCES.json repository_content contains a non-object entry")
            continue
        entry_id = entry.get("id", "<missing>")
        if entry_id in repo_ids:
            problems.append(f"duplicate repository content id: {entry_id}")
        repo_ids.add(entry_id)
        for field in ("name", "author", "source", "license", "status", "files"):
            if not entry.get(field):
                problems.append(f"repository content {entry_id} lacks {field}")
        licence = entry.get("license")
        if licence and licence not in allowed_repository:
            problems.append(
                f"repository content {entry_id} has non-allowed licence: {licence}"
            )
        files = entry.get("files", [])
        source_files = entry.get("source_files", [])
        if not isinstance(files, list) or not all(isinstance(pattern, str) for pattern in files):
            problems.append(f"repository content {entry_id} has malformed files metadata")
            continue
        if not isinstance(source_files, list) or not all(
            isinstance(source_file, str) for source_file in source_files
        ):
            problems.append(f"repository content {entry_id} has malformed source_files metadata")
            continue
        text = json.dumps(entry, sort_keys=True)
        if any(marker.lower() in text.lower() for marker in REJECTED_LICENSE_MARKERS):
            problems.append(f"repository content {entry_id} contains rejected licence terms")
        for source_file in source_files:
            if not (root / source_file).is_file():
                problems.append(f"repository content {entry_id} has missing source file: {source_file}")
        matched: set[Path] = set()
        for pattern in files:
            matches = expand(root, pattern)
            if not matches:
                problems.append(f"repository content {entry_id} pattern matches nothing: {pattern}")
            matched.update(matches)
        for path in matched:
            covered.setdefault(path, []).append(entry_id)

    audited = {
        path
        for content_root in repository_content_roots(root)
        if content_root.exists()
        for path in content_root.rglob("*")
        if path.is_file() and path.suffix.lower() in REPOSITORY_CONTENT_SUFFIXES
    }
    for path in sorted(audited - covered.keys()):
        problems.append(f"content file has no CONTENT_SOURCES.json entry: {path.relative_to(root)}")
    for path, entries in sorted(covered.items()):
        if len(entries) != 1:
            problems.append(
                f"content file is covered by multiple entries ({', '.join(entries)}): {path.relative_to(root)}"
            )


def check_release_files(root: Path, problems: list[str]) -> None:
    for name in (*REQUIRED_RELEASE_FILES, PORTED_LICENCE_FILE):
        if not (root / name).is_file():
            problems.append(f"required licence file is missing: {name}")


def main() -> int:
    problems: list[str] = []
    check_spdx(ROOT, problems)
    check_content(ROOT, problems)
    check_release_files(ROOT, problems)
    for problem in problems:
        print(f"compliance error: {problem}", file=sys.stderr)
    if problems:
        print(f"compliance check failed with {len(problems)} problem(s)", file=sys.stderr)
        return 1
    print("compliance check passed: Rust SPDX headers, content provenance, release files")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
