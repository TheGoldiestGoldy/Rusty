#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Verified-baseline and excluded-candidate ledger for the recorded catalogue (brief 400-C).

    rusty_baseline_ledger.py [--catalogue FILE] [--acceptance FILE] [--out FILE] [--check FILE]

Derives, from the committed 400-A catalogue and acceptance files only, one row
per installed pack (immutable revision, licence, hashes, candidate and rejected
patch counts) and a ledger of every excluded patch with its reason. It never
reads audio or the network, uses the standard library, and writes no
timestamps or paths, so two runs give identical bytes.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CATALOGUE = REPO / "docs/catalogue/recorded-catalogue-v1.json"
ACCEPTANCE = REPO / "docs/catalogue/recorded-acceptance-v1.json"
OUT = REPO / "docs/catalogue/recorded-baseline-v1.json"
TARGET_LOW, TARGET_HIGH = 400, 500


def build(catalogue: dict, acceptance: dict) -> dict:
    candidate: dict[str, int] = {}
    rejected: dict[str, int] = {}
    excluded = []
    for patch in acceptance["patches"]:
        pack = patch["pack_id"]
        if patch["status"] == "candidate":
            candidate[pack] = candidate.get(pack, 0) + 1
        else:
            rejected[pack] = rejected.get(pack, 0) + 1
            excluded.append({
                "pack_id": pack,
                "sfz_path": patch["sfz_path"],
                "reason": "; ".join(patch.get("reasons", [])) or "rejected by the 400-A audit",
                "kind": "rejected",
            })
    for skipped in catalogue.get("skipped_instruments", []):
        excluded.append({
            "pack_id": skipped["pack_id"],
            "sfz_path": skipped["sfz_path"],
            "reason": skipped["reason"],
            "kind": "skipped",
        })
    excluded.sort(key=lambda row: (row["pack_id"], row["sfz_path"], row["kind"]))
    packs = []
    for pack in sorted(catalogue["packs"], key=lambda p: p["pack_id"]):
        pid = pack["pack_id"]
        packs.append({
            "pack_id": pid,
            "name": pack["name"],
            "license_spdx": pack["license_spdx"],
            "revision": pack["revision"],
            "revision_kind": pack["revision_kind"],
            "source_url": pack["source_url"],
            "installed_bytes": pack["installed_bytes"],
            "pack_json_sha256": pack["pack_json_sha256"],
            "index_json_sha256": pack["index_json_sha256"],
            "candidate_patches": candidate.get(pid, 0),
            "rejected_patches": rejected.get(pid, 0),
        })
    total = sum(candidate.values())
    return {
        "schema_version": 1,
        "generator": "rusty_baseline_ledger.py 1",
        "catalogue_rules_sha256": catalogue.get("rules_sha256", ""),
        "packs": packs,
        "excluded": excluded,
        "summary": {
            "candidate_patches": total,
            "packs_with_candidate_patches": sum(1 for v in candidate.values() if v),
            "excluded_rows": len(excluded),
            "target_range": [TARGET_LOW, TARGET_HIGH],
            "gap_to_target_low": max(0, TARGET_LOW - total),
            "expansion": "batch 1 done: 22 licence-checked sources added; count is what rusty-sfz-check and the acceptance rules admit",
        },
    }


def render(data: dict) -> str:
    return json.dumps(data, indent=2, sort_keys=True) + "\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--catalogue", type=Path, default=CATALOGUE)
    parser.add_argument("--acceptance", type=Path, default=ACCEPTANCE)
    parser.add_argument("--out", type=Path, default=None)
    parser.add_argument("--check", type=Path, default=None)
    args = parser.parse_args(argv)
    text = render(build(json.loads(args.catalogue.read_text()), json.loads(args.acceptance.read_text())))
    if args.check:
        if args.check.read_text() != text:
            print(f"{args.check} is out of date; rerun without --check", file=sys.stderr)
            return 1
        print("baseline ledger is up to date")
        return 0
    if args.out:
        args.out.write_text(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
