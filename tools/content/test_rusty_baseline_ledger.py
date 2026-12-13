# SPDX-License-Identifier: GPL-3.0-or-later
import json
import unittest
from pathlib import Path

import rusty_baseline_ledger as ledger

REPO = Path(__file__).resolve().parents[2]


def pack(pid, rev="r"):
    return {"pack_id": pid, "name": pid, "license_spdx": "CC0-1.0", "revision": rev,
            "revision_kind": "git_commit", "source_url": "https://example.invalid/" + pid,
            "installed_bytes": 10, "pack_json_sha256": "a", "index_json_sha256": "b"}


class BaselineLedger(unittest.TestCase):
    def fixture(self):
        catalogue = {"packs": [pack("b"), pack("a")], "rules_sha256": "x",
                     "skipped_instruments": [{"pack_id": "b", "sfz_path": "z.sfz", "reason": "no samples"}]}
        acceptance = {"patches": [
            {"pack_id": "a", "sfz_path": "1.sfz", "status": "candidate"},
            {"pack_id": "a", "sfz_path": "2.sfz", "status": "rejected", "reasons": ["synthetic"]},
            {"pack_id": "b", "sfz_path": "3.sfz", "status": "candidate"},
        ]}
        return catalogue, acceptance

    def test_counts_sorting_and_reasons(self):
        data = ledger.build(*self.fixture())
        self.assertEqual([p["pack_id"] for p in data["packs"]], ["a", "b"])
        self.assertEqual([(p["candidate_patches"], p["rejected_patches"]) for p in data["packs"]], [(1, 1), (1, 0)])
        self.assertEqual(data["summary"]["candidate_patches"], 2)
        self.assertEqual(data["summary"]["gap_to_target_low"], 398)
        self.assertEqual([(r["pack_id"], r["kind"], r["reason"]) for r in data["excluded"]],
                         [("a", "rejected", "synthetic"), ("b", "skipped", "no samples")])

    def test_output_is_deterministic(self):
        one = ledger.render(ledger.build(*self.fixture()))
        two = ledger.render(ledger.build(*self.fixture()))
        self.assertEqual(one, two)

    def test_committed_ledger_matches_the_catalogue(self):
        catalogue = json.loads((REPO / "docs/catalogue/recorded-catalogue-v1.json").read_text())
        acceptance = json.loads((REPO / "docs/catalogue/recorded-acceptance-v1.json").read_text())
        expected = ledger.render(ledger.build(catalogue, acceptance))
        self.assertEqual((REPO / "docs/catalogue/recorded-baseline-v1.json").read_text(), expected)
        data = json.loads(expected)
        self.assertEqual(data["summary"]["candidate_patches"], 279)
        self.assertEqual(len(data["packs"]), 15)


if __name__ == "__main__":
    unittest.main()
