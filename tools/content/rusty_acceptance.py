#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Per-patch acceptance for the recorded-instrument catalogue (brief 400-A).

    rusty_acceptance.py --catalogue C.json --evidence E.json [--out A.json | --check A.json]

A pure function of the catalogue and the rusty-sfz-check evidence file: no clock,
no host data, no timings. Status words:

    candidate     recorded, classified, no missing or unsupported sample data, and
                  rusty-sfz-check loaded it and rendered a non-silent phrase.
                  NOT final acceptance: brief 400-B must still run the D-RI6 sweeps.
    needs_review  loads, but uses opcodes the multisampler does not play.
    rejected      not a recorded instrument, unclassified, missing samples, or the
                  checker failed or heard silence. `missing_sources` lists what is absent.
    unverified    no usable checker result (skipped for memory, timed out, not run).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

RECORDED = {"recorded_acoustic", "recorded_electric"}
SCHEMA_VERSION = 1


def judge(patch: dict, entry: dict | None) -> dict:
    reasons: list[str] = []
    warnings: list[str] = []
    status = "candidate"
    measured = None
    if patch["recording_kind"] not in RECORDED:
        status = "rejected"
        reasons.append(f"recording_kind:{patch['recording_kind']}")
    if patch["family"] == "unclassified":
        status = "rejected"
        reasons.append("family:unclassified")
    if patch["missing_samples"]:
        status = "rejected"
        reasons.append(f"missing_samples:{len(patch['missing_samples'])}")
    if patch["generator_samples"]:
        status = "rejected"
        reasons.append(f"generator_samples:{patch['generator_samples']}")
    check = (entry or {}).get("check")
    if entry is None:
        if status == "candidate":
            status = "unverified"
        reasons.append("sfz_check:not_run")
    elif entry["status"] != "ok" or not check:
        if status == "candidate":
            status = "unverified" if entry["status"] in ("skipped_memory", "timeout") else "rejected"
        reasons.append(f"sfz_check:{entry['status']}")
    else:
        measured = {"regions": check["regions"], "samples": check["samples"], "missing": check["missing"],
                    "decoded_mb": check["memory_mb"], "max_voices": check["max_voices"],
                    "unsupported": sorted(check["unsupported"])}
        if check["missing"]:
            status = "rejected"
            reasons.append(f"sfz_check_missing:{check['missing']}")
        if check["unsupported"] or patch["unsupported_opcodes"]:
            if status == "candidate":
                status = "needs_review"
            reasons.append("unsupported_opcodes:" + ",".join(sorted(set(check["unsupported"]) | set(patch["unsupported_opcodes"]))))
        if check["samples"] != patch["distinct_samples"]:
            warnings.append(f"static_samples:{patch['distinct_samples']}!=checker_samples:{check['samples']}")
    return {"pack_id": patch["pack_id"], "sfz_path": patch["sfz_path"], "patch_name": patch["patch_name"],
            "family": patch["family"], "recording_kind": patch["recording_kind"],
            "source_instrument_id": patch["source_instrument_id"], "status": status, "reasons": reasons,
            "warnings": warnings, "missing_sources": list(patch["missing_samples"]), "measured": measured}


def build(catalogue: dict, evidence: dict, catalogue_bytes: bytes, evidence_bytes: bytes) -> dict:
    by_key = {(r["pack_id"], r["sfz_path"]): r for r in evidence["results"]}
    rows = [judge(p, by_key.get((p["pack_id"], p["sfz_path"]))) for p in catalogue["patches"]]
    rows.sort(key=lambda r: (r["pack_id"], r["sfz_path"]))
    counts: dict[str, int] = {}
    fams: dict[str, int] = {}
    for r in rows:
        counts[r["status"]] = counts.get(r["status"], 0) + 1
        if r["status"] == "candidate":
            fams[r["family"]] = fams.get(r["family"], 0) + 1
    cand = {r["source_instrument_id"] for r in rows if r["status"] == "candidate"}
    return {"schema_version": SCHEMA_VERSION,
            "catalogue_sha256": hashlib.sha256(catalogue_bytes).hexdigest(),
            "evidence_sha256": hashlib.sha256(evidence_bytes).hexdigest(),
            "tool_revision": evidence.get("tool_revision", ""),
            "summary": {"patches": len(rows), "by_status": dict(sorted(counts.items())),
                        "candidate_by_family": dict(sorted(fams.items())),
                        "candidate_distinct_source_instruments": len(cand)},
            "patches": rows}


def render(doc: dict) -> str:
    return json.dumps(doc, indent=1, sort_keys=True, ensure_ascii=False) + "\n"


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--catalogue", type=Path, required=True)
    ap.add_argument("--evidence", type=Path, required=True)
    ap.add_argument("--out", type=Path)
    ap.add_argument("--check", type=Path)
    args = ap.parse_args(argv)
    cb, eb = args.catalogue.read_bytes(), args.evidence.read_bytes()
    text = render(build(json.loads(cb), json.loads(eb), cb, eb))
    if args.check:
        same = args.check.read_text(encoding="utf-8") == text
        print("acceptance matches" if same else "acceptance DIFFERS", file=sys.stderr)
        return 0 if same else 1
    if args.out:
        args.out.write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
