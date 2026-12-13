#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Run rusty-sfz-check over the catalogue's patches, one patch at a time.

    run_sfz_checks.py --bin PATH/rusty-sfz-check --catalogue catalogue.json \
        --out evidence.json [--pack PACK ...] [--min-free-mb 2048]

Storage and memory safe: no --render (no WAV is written), one process at a time,
each patch has a timeout, and a patch whose estimated decoded size would leave
less than --min-free-mb of MemAvailable is recorded as skipped, never run.
The evidence file keeps the exact command, exit status, stdout JSON and stderr
for every patch. It contains host timings, so unlike the catalogue it is
evidence, not a deterministic artefact.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path


def mem_available_mb() -> int:
    for line in Path("/proc/meminfo").read_text().splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1]) // 1024
    return 0


def run_one(binary: Path, sfz: Path, timeout: int, content: Path) -> dict:
    command = [str(binary), str(sfz), "--json"]
    try:
        proc = subprocess.run(command, capture_output=True, text=True, timeout=timeout, check=False)
    except subprocess.TimeoutExpired:
        return {"status": "timeout", "exit_code": None, "stdout": "", "stderr": f"timeout after {timeout}s"}
    # Keep host paths (and the user name in them) out of committed evidence.
    scrub = lambda text: text.replace(str(content), "<content>")  # noqa: E731
    result = {"exit_code": proc.returncode, "stdout": scrub(proc.stdout.strip()),
              "stderr": scrub(proc.stderr.strip())[:400]}
    try:
        result["check"] = json.loads(result["stdout"]) if result["stdout"] else None
    except json.JSONDecodeError:
        result["check"] = None
    result["status"] = "ok" if proc.returncode == 0 and result["check"] else "failed"
    return result


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", type=Path, required=True)
    ap.add_argument("--catalogue", type=Path, required=True)
    ap.add_argument("--content-dir", type=Path,
                    default=Path(os.environ.get("RUSTY_CONTENT_DIR") or
                                 Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "rusty/content"))
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--pack", action="append", default=[])
    ap.add_argument("--timeout", type=int, default=300)
    ap.add_argument("--min-free-mb", type=int, default=2048)
    ap.add_argument("--tool-revision", default="", help="git SHA the binary was built from")
    args = ap.parse_args(argv)
    args.content_dir = args.content_dir.resolve()
    cat = json.loads(args.catalogue.read_text(encoding="utf-8"))
    rows = [p for p in cat["patches"] if not args.pack or p["pack_id"] in args.pack]
    results = []
    for i, p in enumerate(rows, 1):
        sfz = args.content_dir / p["pack_id"] / p["sfz_path"]
        need_mb = (p["decoded_bytes"] or 0) // (1 << 20)
        base = {"pack_id": p["pack_id"], "sfz_path": p["sfz_path"],
                "command": f"rusty-sfz-check '<content>/{p['pack_id']}/{p['sfz_path']}' --json"}
        if need_mb + args.min_free_mb > mem_available_mb():
            results.append({**base, "status": "skipped_memory", "exit_code": None,
                            "stderr": f"needs ~{need_mb} MB decoded; MemAvailable {mem_available_mb()} MB"})
            print(f"[{i}/{len(rows)}] skipped (memory) {p['sfz_path']}", flush=True)
            continue
        r = run_one(args.bin, sfz, args.timeout, args.content_dir)
        results.append({**base, **r})
        print(f"[{i}/{len(rows)}] {r['status']:8} {p['pack_id']}/{p['sfz_path']}", flush=True)
    args.out.write_text(json.dumps({
        "schema_version": 1, "tool": "rusty-sfz-check", "tool_revision": args.tool_revision,
        "catalogue_rules_sha256": cat.get("rules_sha256"), "results": results}, indent=1, sort_keys=True) + "\n",
        encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
