#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Fixture tests for the repository licensing and content guard."""

from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CHECKER = ROOT / "scripts" / "check-license-compliance.py"

SPEC = importlib.util.spec_from_file_location("check_license_compliance", CHECKER)
assert SPEC is not None and SPEC.loader is not None
checker = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(checker)


class ComplianceFixtureTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        for name in checker.REQUIRED_RELEASE_FILES:
            self.touch(name, "fixture\n")
        self.touch(checker.PORTED_LICENCE_FILE, "MIT fixture\n")

    def tearDown(self) -> None:
        self.temp.cleanup()

    def touch(self, relative: str, body: str = "fixture\n") -> Path:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body, encoding="utf-8")
        return path

    def write_registry(
        self,
        *,
        sources: list[dict] | None = None,
        repository_content: list[dict] | None = None,
        allowed: list[str] | None = None,
        repository_allowed: list[str] | None = None,
    ) -> None:
        registry = {
            "allowed_licenses": allowed if allowed is not None else ["CC0-1.0", "CC-BY-4.0"],
            "allowed_repository_licenses": (
                repository_allowed
                if repository_allowed is not None
                else ["CC0-1.0", "GPL-3.0-or-later", "MIT"]
            ),
            "sources": sources or [],
            "repository_content": repository_content or [],
        }
        self.touch("CONTENT_SOURCES.json", json.dumps(registry))

    def content_problems(self) -> list[str]:
        problems: list[str] = []
        checker.check_content(self.root, problems)
        return problems

    def repository_entry(self, **overrides: object) -> dict:
        entry = {
            "id": "original-kit",
            "name": "Original kit",
            "author": "Rusty contributors",
            "source": "crates/daw-engine/examples/demo.rs",
            "license": "GPL-3.0-or-later",
            "status": "ships",
            "files": ["site/media/kits/kick.wav"],
            "source_files": ["crates/daw-engine/examples/demo.rs"],
        }
        entry.update(overrides)
        return entry

    def test_valid_registry_passes(self) -> None:
        self.touch("site/media/kits/kick.wav")
        self.touch("crates/daw-engine/examples/demo.rs")
        self.write_registry(repository_content=[self.repository_entry()])
        self.assertEqual(self.content_problems(), [])

    def test_spdx_accepts_authored_source_and_credited_port(self) -> None:
        authored = self.touch("crates/daw-core/src/lib.rs", f"{checker.SPDX}\n//! fixture\n")
        ported = self.touch(
            "crates/daw-engine/src/native/mda_dx10.rs",
            f"{checker.SPDX}\n//! Port of mda DX10.\n//! Original C++ (c) 2008 Paul Kellett, MIT licensed.\n",
        )
        problems: list[str] = []
        checker.check_spdx(self.root, problems, [authored, ported])
        self.assertEqual(problems, [])

    def test_uncovered_content_file_fails(self) -> None:
        self.touch("site/media/kits/kick.wav")
        self.write_registry()
        self.assertIn("has no CONTENT_SOURCES.json entry", "\n".join(self.content_problems()))

    def test_pattern_matching_nothing_fails(self) -> None:
        self.touch("crates/daw-engine/examples/demo.rs")
        self.write_registry(repository_content=[self.repository_entry()])
        self.assertIn("pattern matches nothing", "\n".join(self.content_problems()))

    def test_duplicate_asset_match_fails(self) -> None:
        self.touch("site/media/kits/kick.wav")
        self.touch("crates/daw-engine/examples/demo.rs")
        self.write_registry(
            repository_content=[
                self.repository_entry(),
                self.repository_entry(id="second-kit"),
            ]
        )
        self.assertIn("covered by multiple entries", "\n".join(self.content_problems()))

    def test_unsupported_download_licence_fails(self) -> None:
        self.write_registry(
            sources=[
                {
                    "id": "bad-pack",
                    "license": "CC-BY-NC-4.0",
                    "status": "approved",
                    "license_evidence": {"file": "LICENSE"},
                    "fetch": {"type": "git", "commit": "0123456"},
                }
            ]
        )
        problems = "\n".join(self.content_problems())
        self.assertIn("non-allowed licence", problems)
        self.assertIn("rejected licence terms", problems)

    def test_unspecified_repository_licence_fails(self) -> None:
        self.touch("site/media/kits/kick.wav")
        self.touch("crates/daw-engine/examples/demo.rs")
        self.write_registry(
            repository_content=[self.repository_entry(license="Unspecified")]
        )
        problems = "\n".join(self.content_problems())
        self.assertIn(
            "repository content original-kit has non-allowed licence: Unspecified", problems
        )

    def test_repository_licence_outside_explicit_allowlist_fails(self) -> None:
        self.touch("site/media/kits/kick.wav")
        self.touch("crates/daw-engine/examples/demo.rs")
        self.write_registry(
            repository_content=[self.repository_entry()],
            repository_allowed=["MIT"],
        )
        self.assertIn("non-allowed licence: GPL-3.0-or-later", "\n".join(self.content_problems()))

    def test_missing_repository_licence_allowlist_fails(self) -> None:
        registry = {
            "allowed_licenses": ["CC0-1.0"],
            "sources": [],
            "repository_content": [self.repository_entry()],
        }
        self.touch("CONTENT_SOURCES.json", json.dumps(registry))
        self.assertIn(
            "allowed_repository_licenses must be a non-empty list",
            "\n".join(self.content_problems()),
        )

    def test_rejected_licence_in_repository_allowlist_fails(self) -> None:
        self.write_registry(repository_allowed=["CC-BY-NC-4.0"])
        problems = "\n".join(self.content_problems())
        self.assertIn("allowed_repository_licenses contains rejected licence terms", problems)
        self.assertIn("CC-BY-NC-4.0", problems)

    def test_unregistered_flac_fails(self) -> None:
        self.touch("crates/daw-engine/assets/unregistered.flac")
        self.write_registry()
        self.assertIn(
            "content file has no CONTENT_SOURCES.json entry",
            "\n".join(self.content_problems()),
        )

    def test_all_supported_content_suffixes_are_audited(self) -> None:
        suffixes = (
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
        )
        for suffix in suffixes:
            self.touch(f"site/media/unregistered{suffix}")
        self.touch("site/media/unregistered-uppercase.FLAC")
        self.write_registry()
        problems = "\n".join(self.content_problems())
        for suffix in suffixes:
            self.assertIn(f"unregistered{suffix}", problems)
        self.assertIn("unregistered-uppercase.FLAC", problems)

    def test_missing_source_file_fails(self) -> None:
        self.touch("site/media/kits/kick.wav")
        self.write_registry(
            repository_content=[
                self.repository_entry(
                    source_files=["crates/daw-engine/examples/missing.rs"]
                )
            ]
        )
        self.assertIn("missing source file", "\n".join(self.content_problems()))

    def test_missing_spdx_header_fails(self) -> None:
        authored = self.touch("crates/daw-core/src/lib.rs", "//! fixture without a header\n")
        problems: list[str] = []
        checker.check_spdx(self.root, problems, [authored])
        self.assertIn("missing Rust SPDX header", "\n".join(problems))

    def test_vendored_pulseaudio_needs_its_upstream_licence(self) -> None:
        vendored = self.touch("third_party/pulseaudio/src/lib.rs", "//! upstream\n")
        problems: list[str] = []
        checker.check_spdx(self.root, problems, [vendored])
        self.assertIn("missing upstream MIT licence", "\n".join(problems))
        self.touch("third_party/pulseaudio/LICENSE.md", "MIT fixture\n")
        problems.clear()
        checker.check_spdx(self.root, problems, [vendored])
        self.assertEqual(problems, [])

    def test_vendored_symphonia_needs_its_licence_and_headers(self) -> None:
        header = "// This Source Code Form is subject to the terms of the Mozilla Public\n"
        kept = self.touch("third_party/symphonia/core/src/lib.rs", header)
        problems: list[str] = []
        checker.check_spdx(self.root, problems, [kept])
        self.assertIn("missing upstream MPL-2.0 licence", "\n".join(problems))
        self.touch("third_party/symphonia/LICENSE", "MPL fixture\n")
        problems.clear()
        checker.check_spdx(self.root, problems, [kept])
        self.assertEqual(problems, [])
        stripped = self.touch("third_party/symphonia/core/src/io.rs", "//! no header\n")
        checker.check_spdx(self.root, problems, [stripped])
        self.assertIn("lost its MPL-2.0 header", "\n".join(problems))

    def test_missing_original_port_notice_fails(self) -> None:
        ported = self.touch(
            "crates/daw-engine/src/native/mda_piano.rs",
            f"{checker.SPDX}\n//! A port with no upstream credit.\n",
        )
        problems: list[str] = []
        checker.check_spdx(self.root, problems, [ported])
        self.assertIn("lost its original notice", "\n".join(problems))

    def test_malformed_metadata_fails_without_raising(self) -> None:
        self.touch("CONTENT_SOURCES.json", "{not valid json\n")
        problems: list[str] = []
        checker.check_content(self.root, problems)
        self.assertIn("cannot read CONTENT_SOURCES.json", "\n".join(problems))

    def test_malformed_allowed_licences_fails_without_raising(self) -> None:
        self.touch(
            "CONTENT_SOURCES.json",
            json.dumps({"allowed_licenses": "CC0-1.0", "sources": [], "repository_content": []}),
        )
        problems: list[str] = []
        checker.check_content(self.root, problems)
        self.assertIn("allowed_licenses must be a non-empty list", "\n".join(problems))

    def test_missing_release_or_port_notice_fails(self) -> None:
        (self.root / "THIRD_PARTY_LICENSES.txt").unlink()
        (self.root / checker.PORTED_LICENCE_FILE).unlink()
        problems: list[str] = []
        checker.check_release_files(self.root, problems)
        joined = "\n".join(problems)
        self.assertIn("THIRD_PARTY_LICENSES.txt", joined)
        self.assertIn(checker.PORTED_LICENCE_FILE, joined)


if __name__ == "__main__":
    unittest.main()
