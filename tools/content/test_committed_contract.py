# SPDX-License-Identifier: GPL-3.0-or-later
"""The committed catalogue contract must be internally consistent (no installed content needed)."""

import hashlib
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rusty_acceptance as ra  # noqa: E402

DOCS = Path(__file__).resolve().parents[2] / "docs/catalogue"
CATALOGUE = DOCS / "recorded-catalogue-v1.json"
EVIDENCE = DOCS / "sfz-check-evidence.json"
ACCEPTANCE = DOCS / "recorded-acceptance-v1.json"


class CommittedContract(unittest.TestCase):
    def test_acceptance_is_exactly_what_the_tool_derives(self):
        cb, eb = CATALOGUE.read_bytes(), EVIDENCE.read_bytes()
        expected = ra.render(ra.build(json.loads(cb), json.loads(eb), cb, eb))
        self.assertEqual(ACCEPTANCE.read_text(encoding="utf-8"), expected)

    def test_hashes_bind_the_three_files(self):
        acc = json.loads(ACCEPTANCE.read_text(encoding="utf-8"))
        self.assertEqual(acc["catalogue_sha256"], hashlib.sha256(CATALOGUE.read_bytes()).hexdigest())
        self.assertEqual(acc["evidence_sha256"], hashlib.sha256(EVIDENCE.read_bytes()).hexdigest())

    def test_catalogue_shape_and_order(self):
        cat = json.loads(CATALOGUE.read_text(encoding="utf-8"))
        self.assertEqual(cat["schema_version"], 1)
        keys = [(p["pack_id"], p["sfz_path"]) for p in cat["patches"]]
        self.assertEqual(keys, sorted(keys))
        self.assertEqual(len(keys), len(set(keys)))
        self.assertEqual(cat["summary"]["patches"], len(keys))
        for field in ("pack_id", "sfz_path", "patch_name", "family", "source_instrument_id", "source_url",
                      "revision_or_archive_sha256", "license_spdx", "author", "license_evidence", "recording_kind",
                      "distinct_samples", "pitch_range", "velocity_layers", "round_robin_count", "articulations",
                      "unsupported_opcodes", "missing_samples", "installed_bytes", "decoded_bytes",
                      "qualification_status", "evidence_path"):
            self.assertTrue(all(field in p for p in cat["patches"]), field)

    def test_no_host_paths_or_secrets(self):
        for path in (CATALOGUE, ACCEPTANCE):
            text = path.read_text(encoding="utf-8")
            self.assertNotIn("/home/", text)
        commands = "".join(r["command"] for r in json.loads(EVIDENCE.read_text())["results"])
        self.assertNotIn("/home/", commands)

    def test_evidence_covers_every_patch_once(self):
        cat = json.loads(CATALOGUE.read_text(encoding="utf-8"))
        ev = json.loads(EVIDENCE.read_text(encoding="utf-8"))
        self.assertEqual([(r["pack_id"], r["sfz_path"]) for r in ev["results"]],
                         [(p["pack_id"], p["sfz_path"]) for p in cat["patches"]])

    def test_rejected_patches_are_never_candidates_and_candidates_are_recorded(self):
        acc = json.loads(ACCEPTANCE.read_text(encoding="utf-8"))
        for p in acc["patches"]:
            if p["status"] == "candidate":
                self.assertIn(p["recording_kind"], ra.RECORDED)
                self.assertNotEqual(p["family"], "unclassified")
                self.assertEqual(p["missing_sources"], [])


if __name__ == "__main__":
    unittest.main()
