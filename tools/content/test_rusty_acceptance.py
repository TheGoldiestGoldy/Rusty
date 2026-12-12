# SPDX-License-Identifier: GPL-3.0-or-later
"""Fixture tests for rusty_acceptance.py (no audio, no installed content)."""

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rusty_acceptance as ra  # noqa: E402


def patch(name, **kw):
    base = {"pack_id": "toy", "sfz_path": f"{name}.sfz", "patch_name": name, "family": "piano_keys",
            "recording_kind": "recorded_acoustic", "source_instrument_id": f"toy:{name}", "missing_samples": [],
            "generator_samples": 0, "unsupported_opcodes": [], "distinct_samples": 4}
    base.update(kw)
    return base


def ok(name, **kw):
    check = {"regions": 4, "samples": 4, "missing": 0, "memory_mb": 1.5, "max_voices": 3, "unsupported": [],
             "load_ms": 5, "peak": 0.4, "render_x_realtime": 80.0}
    check.update(kw)
    return {"pack_id": "toy", "sfz_path": f"{name}.sfz", "status": "ok", "exit_code": 0, "check": check}


class Judge(unittest.TestCase):
    def status(self, p, e):
        return ra.judge(p, e)["status"]

    def test_clean_patch_is_only_a_candidate(self):
        self.assertEqual(self.status(patch("a"), ok("a")), "candidate")

    def test_synthetic_and_unclassified_are_rejected(self):
        self.assertEqual(self.status(patch("a", recording_kind="synthetic"), ok("a")), "rejected")
        self.assertEqual(self.status(patch("a", family="unclassified"), ok("a")), "rejected")

    def test_missing_samples_reject_and_list_sources(self):
        r = ra.judge(patch("a", missing_samples=["x/1.wav", "x/2.wav"]), ok("a"))
        self.assertEqual(r["status"], "rejected")
        self.assertEqual(r["missing_sources"], ["x/1.wav", "x/2.wav"])
        self.assertIn("missing_samples:2", r["reasons"])

    def test_checker_missing_rejects(self):
        self.assertEqual(self.status(patch("a"), ok("a", missing=3)), "rejected")

    def test_unsupported_opcodes_need_review(self):
        r = ra.judge(patch("a"), ok("a", unsupported=["cutoff"]))
        self.assertEqual(r["status"], "needs_review")
        self.assertIn("unsupported_opcodes:cutoff", r["reasons"])

    def test_failed_checker_rejects_and_skips_are_unverified(self):
        failed = {"pack_id": "toy", "sfz_path": "a.sfz", "status": "failed", "exit_code": 1, "check": None}
        self.assertEqual(self.status(patch("a"), failed), "rejected")
        for word in ("skipped_memory", "timeout"):
            e = {"pack_id": "toy", "sfz_path": "a.sfz", "status": word, "exit_code": None, "check": None}
            self.assertEqual(self.status(patch("a"), e), "unverified")
        self.assertEqual(self.status(patch("a"), None), "unverified")

    def test_disagreement_is_a_warning_not_a_gate(self):
        r = ra.judge(patch("a", distinct_samples=9), ok("a"))
        self.assertEqual(r["status"], "candidate")
        self.assertEqual(len(r["warnings"]), 1)

    def test_rejected_is_never_upgraded_by_a_good_check(self):
        self.assertEqual(self.status(patch("a", generator_samples=1), ok("a")), "rejected")


class Build(unittest.TestCase):
    def test_output_is_deterministic_and_excludes_timings(self):
        cat = {"patches": [patch("b"), patch("a")]}
        ev = {"tool_revision": "abc", "results": [ok("a"), ok("b")]}
        cb, eb = json.dumps(cat).encode(), json.dumps(ev).encode()
        one = ra.render(ra.build(cat, ev, cb, eb))
        two = ra.render(ra.build(cat, ev, cb, eb))
        self.assertEqual(one, two)
        doc = json.loads(one)
        self.assertEqual([p["sfz_path"] for p in doc["patches"]], ["a.sfz", "b.sfz"])
        self.assertNotIn("load_ms", one)
        self.assertNotIn("render_x_realtime", one)
        self.assertEqual(doc["summary"]["by_status"], {"candidate": 2})
        self.assertEqual(doc["summary"]["candidate_distinct_source_instruments"], 2)


if __name__ == "__main__":
    unittest.main()
