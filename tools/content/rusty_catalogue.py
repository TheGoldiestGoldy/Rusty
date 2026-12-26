#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Deterministic catalogue of the installed SFZ instruments (brief 400-A).

    rusty_catalogue.py [--content-dir DIR] [--out FILE] [--check FILE]

Read-only: it reads each pack's pack.json and index.json and every SFZ file the
manifest lists. It never touches audio data (sizes come from index.json, or
from a WAV header for files the index does not list), never writes inside the
content directory, and uses only the standard library. The output has no
timestamps, absolute paths or host data, so two runs over the same content give
identical bytes. Rows are sorted by pack id, then SFZ path.

The SFZ scan is a static approximation of crates/daw-core/src/sfz.rs (same
header inheritance, same SUPPORTED_OPCODES read from that file). The Rust
loader and rusty-sfz-check stay the authority for playback; this tool records
what the files declare.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
import wave
from pathlib import Path

SCHEMA_VERSION = 1
GENERATOR = "rusty_catalogue.py 1"
REPO = Path(__file__).resolve().parents[2]
RULES = Path(__file__).with_name("catalogue_rules.json")
SFZ_RS = REPO / "crates/daw-core/src/sfz.rs"
KNOWN_PREFIXES = ("amp_velcurve_", "label_cc")
# Numbered opcode families the Rust parser plays; mirrors is_supported_opcode
# in crates/daw-core/src/sfz.rs (CC conditions, starting values, modulation).
CC_TARGETS = ("amplitude", "pan", "amp_veltrack", "ampeg_release")
CURVES = tuple(f"{target}_curvecc" for target in CC_TARGETS)
CC_FAMILIES = ("locc", "hicc", "set_cc", "set_hdcc", *(f"{target}_oncc" for target in CC_TARGETS), *CURVES)
LAST_BUILT_IN_CURVE = 6
DIRECTIVE = re.compile(r'(?:(?<=[\s>])|^)#(define|include)(?=[\s"$]|$)')
MAX_INCLUDE_DEPTH = 16
COMMENT = re.compile(r"/\*.*?(?:\*/|\Z)|//[^\n]*", re.DOTALL)


def known_opcode(name: str, supported: list[str]) -> bool:
    if name in supported or name.startswith(KNOWN_PREFIXES):
        return True
    for family in CC_FAMILIES:
        suffix = name[len(family):]
        if name.startswith(family) and suffix.isdigit() and int(suffix) <= 127:
            return True
    return False


def custom_curve(name: str, value: str) -> bool:
    """A curve the file defines itself, which Rusty reports and plays as a straight line."""
    return name.startswith(CURVES) and not (value.isdigit() and int(value) <= LAST_BUILT_IN_CURVE)


HEADERS = {"control", "global", "master", "group", "region"}
OPCODE = re.compile(r"(?:(?<=\s)|^)([A-Za-z_][A-Za-z_0-9]*)=")
HEADER = re.compile(r"<([^>]*)>")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def supported_opcodes(path: Path = SFZ_RS) -> list[str]:
    text = path.read_text(encoding="utf-8")
    body = text.split("pub const SUPPORTED_OPCODES", 1)[1].split("];", 1)[0]
    body = re.sub(r"//[^\n]*", "", body)
    return sorted(set(re.findall(r'"([^"]+)"', body)))


def parse_note(value: str) -> int | None:
    value = value.strip()
    if re.fullmatch(r"-?\d+", value):
        n = int(value)
        return n if 0 <= n <= 127 else None
    m = re.fullmatch(r"([a-gA-G])(#|b)?(-?\d+)", value)
    if not m:
        return None
    base = {"c": 0, "d": 2, "e": 4, "f": 5, "g": 7, "a": 9, "b": 11}[m.group(1).lower()]
    shift = {"#": 1, "b": -1, None: 0}[m.group(2)]
    n = (int(m.group(3)) + 1) * 12 + base + shift
    return n if 0 <= n <= 127 else None


def tokens(line: str):
    """Yield ('header', name) or ('op', (name, value)) for one SFZ line."""
    line = line.split("//", 1)[0]
    pos = 0
    pending = None
    marks = []
    for m in HEADER.finditer(line):
        marks.append((m.start(), m.end(), "h", m.group(1).strip()))
    for m in OPCODE.finditer(line):
        if not any(a <= m.start() < b for a, b, _, _ in marks):
            marks.append((m.start(), m.end(), "o", m.group(1)))
    marks.sort()
    for i, (start, end, kind, name) in enumerate(marks):
        if kind == "h":
            yield "header", name
        else:
            stop = marks[i + 1][0] if i + 1 < len(marks) else len(line)
            yield "op", (name, line[end:stop].strip())


def expand(text: str, folder: Path, defines: dict[str, str], depth: int = 0):
    """Yield the file's lines with #define and #include carried out where they stand."""
    if depth > MAX_INCLUDE_DEPTH:
        raise ValueError("#include nested too deeply")

    def substitute(part: str) -> str:
        if "$" in part:
            for name in sorted(defines, key=len, reverse=True):
                part = part.replace(name, defines[name])
        return part

    for rest in COMMENT.sub(lambda m: " " if m.group().startswith("/*") else "", text).splitlines():
        while m := DIRECTIVE.search(rest):
            yield substitute(rest[:m.start()])
            rest = rest[m.end():]
            if m.group(1) == "define":
                words = rest.split(None, 2)
                if len(words) > 1:
                    defines[words[0]] = words[1]
                rest = words[2] if len(words) > 2 else ""
                continue
            quoted = re.match(r'\s*"([^"]*)"', rest)
            name = quoted.group(1) if quoted else rest.strip().strip('"')
            rest = rest[quoted.end():] if quoted else ""
            target = folder / substitute(name)
            if target.is_file():
                yield from expand(target.read_text(encoding="utf-8", errors="replace"), folder, defines, depth + 1)
        yield substitute(rest)


def scan_sfz(path: Path) -> dict:
    """Static facts declared by one SFZ file and the files it includes."""
    # Like the Rust parser: Karoryfer names this folder in a bank file.
    lines = list(expand(path.read_text(encoding="utf-8", errors="replace"), path.parent,
                        {"$sample_dir": "../Samples"}))
    used: dict[str, int] = {}
    bad_headers: dict[str, int] = {}
    curves: set[str] = set()
    control: dict[str, str] = {}
    levels = {"global": {}, "master": {}, "group": {}}
    region: dict[str, str] | None = None
    regions: list[dict[str, str]] = []
    current = None

    def close():
        nonlocal region
        if region is not None:
            merged = {}
            for lv in ("global", "master", "group"):
                merged.update(levels[lv])
            merged.update(region)
            # Like the Rust parser, a region takes the default_path in force when it ends.
            merged["__default_path"] = control.get("default_path", "")
            regions.append(merged)
            region = None

    for line in lines:
        for kind, item in tokens(line):
            if kind == "header":
                if current == "region":
                    close()
                if item not in HEADERS:
                    bad_headers[f"<{item}>"] = bad_headers.get(f"<{item}>", 0) + 1
                    current = "control"
                    continue
                current = item
                if item == "global":
                    levels["global"], levels["master"], levels["group"] = {}, {}, {}
                elif item == "master":
                    levels["group"] = {}
                elif item == "group":
                    levels["group"] = {}
                elif item == "region":
                    region = {}
                continue
            name, value = item
            used[name] = used.get(name, 0) + 1
            if custom_curve(name, value):
                curves.add(name)
            if current == "control":
                control[name] = value
            elif current in levels:
                levels[current][name] = value
            elif current == "region" and region is not None:
                region[name] = value
    if current == "region":
        close()
    return {"regions": regions, "control": control, "used": used, "bad_headers": bad_headers,
            "curves": curves}


def wav_info(path: Path):
    try:
        with wave.open(str(path), "rb") as w:
            return w.getnframes(), w.getnchannels(), w.getframerate()
    except (wave.Error, EOFError, OSError, RuntimeError):  # RuntimeError: a chunk larger than the file
        return None


def analyse_patch(pack_dir: Path, sfz_rel: str, assets: dict, supported: set) -> dict:
    sfz = pack_dir / sfz_rel
    scan = scan_sfz(sfz)
    ctl = scan["control"]
    base = sfz.parent
    present: dict[str, Path] = {}
    missing: set[str] = set()
    generators = 0
    sound_regions = []
    missing_regions = []
    channel_skipped = 0
    for r in scan["regions"]:
        sample = r.get("sample")
        if sample is None:
            continue
        sample = sample.strip()
        if sample.startswith("*"):
            generators += 1
            continue
        # The multisampler plays MIDI channel 1 only (multisample.rs drops the rest).
        if int(r.get("lochan", 1) or 1) > 1 or int(r.get("hichan", 16) or 16) < 1:
            channel_skipped += 1
            continue
        default_path = r.get("__default_path", "").replace("\\", "/")
        rel = os.path.normpath(os.path.join(default_path, sample.replace("\\", "/"))).replace(os.sep, "/")
        target = base / rel
        if target.is_file():
            present[rel] = target
            sound_regions.append(r)
        else:
            missing.add(rel)
            missing_regions.append(r)
    keys, vel, rr_seq, rr_rand = [], set(), 1, set()
    arts = set()
    sw_last = set()
    for r in sound_regions:
        lo = parse_note(r.get("lokey", r.get("key", ""))) if ("lokey" in r or "key" in r) else None
        hi = parse_note(r.get("hikey", r.get("key", ""))) if ("hikey" in r or "key" in r) else None
        if lo is None and hi is None:
            c = parse_note(r.get("pitch_keycenter", "60")) or 60
            lo = hi = c
        lo = 0 if lo is None else lo
        hi = 127 if hi is None else hi
        keys.append((lo, hi))
        try:
            vel.add((int(r.get("lovel", 0)), int(r.get("hivel", 127))))
        except ValueError:
            vel.add((0, 127))
        if "seq_length" in r:
            try:
                rr_seq = max(rr_seq, int(r["seq_length"]))
            except ValueError:
                pass
        if "lorand" in r or "hirand" in r:
            rr_rand.add((r.get("lorand", "0"), r.get("hirand", "1")))
    for r in scan["regions"]:  # articulations are what the file declares, mapped or not
        if "sample" not in r:
            continue
        if "sw_last" in r:
            sw_last.add(r["sw_last"])
        if r.get("trigger") == "release" or r.get("trigger") == "release_key":
            arts.add("release_samples")
        if "locc64" in r or "hicc64" in r:
            arts.add("sustain_pedal")
        if r.get("loop_mode", r.get("loopmode", "")) in ("loop_continuous", "loop_sustain"):
            arts.add("loops")
    if sw_last or "sw_lokey" in scan["used"]:
        arts.add("keyswitches")
    unsupported = sorted(
        n for n in scan["used"] if n in scan["curves"] or not known_opcode(n, supported)
    ) + sorted(scan["bad_headers"])
    lo_all = min((a for a, _ in keys), default=None)
    hi_all = max((b for _, b in keys), default=None)
    installed = decoded = 0
    decoded_known = True
    for rel, target in sorted(present.items()):
        installed += target.stat().st_size
        asset_rel = os.path.normpath(os.path.join(os.path.dirname(sfz_rel), rel)).replace(os.sep, "/")
        a = assets.get(asset_rel)
        if a and a.get("duration_s") is not None and a.get("sample_rate") and a.get("channels"):
            decoded += round(a["duration_s"] * a["sample_rate"]) * a["channels"] * 2
        else:
            info = wav_info(target)
            if info:
                decoded += info[0] * info[1] * 2
            else:
                decoded_known = False
    return {
        "regions": len(sound_regions) + len(missing_regions),
        "distinct_samples": len(present),
        "pitch_range": [lo_all, hi_all] if lo_all is not None else None,
        "velocity_layers": len(vel),
        "round_robin_count": max(rr_seq, len(rr_rand), 1),
        "articulations": sorted(arts),
        "keyswitch_values": len(sw_last),
        "unsupported_opcodes": unsupported,
        "missing_samples": sorted(missing),
        "generator_samples": generators,
        "regions_not_on_channel_1": channel_skipped,
        "installed_bytes": installed,
        "decoded_bytes": decoded if decoded_known else None,
    }


def classify(rules: dict, pack_id: str, sfz_rel: str) -> dict:
    pack = rules["packs"].get(pack_id)
    if not pack:
        return {"family": "unclassified", "recording_kind": "unknown", "instrument": Path(sfz_rel).stem,
                "basis": "no rule for this pack", "note": ""}
    for rule in pack["rules"]:
        m = re.search(rule["match"], sfz_rel) if rule["match"] != ".*" else re.match(".*", sfz_rel)
        if m:
            stem = Path(sfz_rel).stem
            inst = m.expand(rule["instrument"]) if "instrument" in rule else stem.split(" - ")[0].strip()
            return {"family": rule["family"], "recording_kind": rule.get("recording_kind", pack["recording_kind"]),
                    "instrument": inst, "basis": pack["evidence"], "note": rule.get("note", "")}
    return {"family": "unclassified", "recording_kind": "unknown", "instrument": Path(sfz_rel).stem,
            "basis": "no rule matched this path", "note": ""}


def slug(text: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")


def revision_of(source: dict, lock: dict) -> tuple[str, str]:
    if source.get("commit"):
        return "git_commit", source["commit"]
    entry = lock.get(source.get("registry_id", ""), {})
    if entry.get("sha256"):
        return "archive_sha256", entry["sha256"]
    if source.get("sha1"):  # DevSkim: ignore DS126858 - upstream metadata only; SHA-256 is preferred
        return "archive_sha1_upstream_only", source["sha1"]  # DevSkim: ignore DS126858 - upstream metadata only; SHA-256 is preferred
    return "unrecorded", ""


def registry_licenses(path: Path) -> dict:
    if not path.is_file():
        return {}
    reg = json.loads(path.read_text(encoding="utf-8"))
    return {s["id"]: s for s in reg.get("sources", [])}


def build(content: Path, rules: dict, supported: set, lock: dict, registry: dict | None = None) -> dict:
    registry = registry or {}
    patches, skipped, packs_out, excluded_packs = [], [], [], []
    for manifest_path in sorted(content.glob("*/pack.json")):
        pack_dir = manifest_path.parent
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        index_path = pack_dir / "index.json"
        index_bytes = index_path.read_bytes()
        assets = {a["path"]: a for a in json.loads(index_bytes)["assets"]}
        pid = manifest["id"]
        rev_kind, rev = revision_of(manifest.get("source", {}), lock)
        lic = manifest["license"]
        packs_out.append({
            "pack_id": pid, "name": manifest["name"], "publisher": manifest["publisher"],
            "source_url": manifest["source"].get("url", ""), "revision_kind": rev_kind, "revision": rev,
            "license_spdx": lic["id"], "license_url": lic["url"],
            "attribution_required": lic["attribution_required"], "sharealike": lic["sharealike"],
            "license_evidence": f"{pid}/LICENSE and {pid}/ATTRIBUTION.md (installed copies); registry check in CONTENT_SOURCES.json",
            "license_file_present": (pack_dir / "LICENSE").is_file(),
            "attribution_file_present": (pack_dir / "ATTRIBUTION.md").is_file(),
            "registry_status": registry.get(pid, {}).get("status", "not_in_registry"),
            "registry_license_spdx": registry.get(pid, {}).get("license", ""),
            "license_matches_registry": registry.get(pid, {}).get("license") == lic["id"],
            "pack_json_sha256": sha256_bytes(manifest_path.read_bytes()),
            "index_json_sha256": sha256_bytes(index_bytes),
            "manifest_instruments": len(manifest["instruments"]),
            "installed_bytes": manifest["installed_bytes"],
        })
        if not manifest["instruments"]:
            excluded_packs.append({"pack_id": pid, "reason": rules["packs_without_instruments"].get(
                pid, "no SFZ instruments in the manifest")})
        for item in sorted(manifest["instruments"], key=lambda i: i["sfz"]):
            c = classify(rules, pid, item["sfz"])
            facts = analyse_patch(pack_dir, item["sfz"], assets, supported)
            patches.append({
                "pack_id": pid, "sfz_path": item["sfz"], "patch_name": item["name"],
                "family": c["family"], "source_instrument_id": f"{pid}:{slug(c['instrument'])}",
                "source_instrument": c["instrument"], "source_url": manifest["source"].get("url", ""),
                "revision_or_archive_sha256": rev, "license_spdx": lic["id"], "author": manifest["publisher"],
                "license_evidence": f"{pid}/LICENSE", "recording_kind": c["recording_kind"],
                "recording_kind_basis": c["basis"], "classification_note": c["note"],
                "manifest_family": item.get("family", ""), **facts,
                "qualification_status": "unqualified", "evidence_path": "",
            })
        for item in sorted(manifest.get("skipped_instruments", []), key=lambda i: i["sfz"]):
            skipped.append({"pack_id": pid, "sfz_path": item["sfz"], "reason": item["reason"]})
    patches.sort(key=lambda p: (p["pack_id"], p["sfz_path"]))
    packs_out.sort(key=lambda p: p["pack_id"])
    skipped.sort(key=lambda s: (s["pack_id"], s["sfz_path"]))
    for pk in packs_out:
        rows = [p for p in patches if p["pack_id"] == pk["pack_id"]]
        pk["patches"] = len(rows)
        pk["patches_by_recording_kind"] = dict(sorted(
            {k: sum(p["recording_kind"] == k for p in rows) for k in {p["recording_kind"] for p in rows}}.items()))
        pk["distinct_source_instruments"] = len({p["source_instrument_id"] for p in rows})
        pk["patches_with_missing_samples"] = sum(bool(p["missing_samples"]) for p in rows)
        pk["skipped_by_pack_tool"] = sum(s["pack_id"] == pk["pack_id"] for s in skipped)
    summary = summarise(patches)
    return {"schema_version": SCHEMA_VERSION, "generator": GENERATOR,
            "supported_opcodes_sha256": sha256_bytes("\n".join(sorted(supported)).encode()),
            "rules_sha256": sha256_bytes(RULES.read_bytes()),
            "packs": packs_out, "packs_without_instruments": excluded_packs,
            "skipped_instruments": skipped, "summary": summary, "patches": patches}


def summarise(patches: list[dict]) -> dict:
    kinds: dict[str, int] = {}
    fams: dict[str, int] = {}
    distinct: dict[str, set] = {}
    for p in patches:
        kinds[p["recording_kind"]] = kinds.get(p["recording_kind"], 0) + 1
        fams[p["family"]] = fams.get(p["family"], 0) + 1
        distinct.setdefault(p["recording_kind"], set()).add(p["source_instrument_id"])
    rec = ("recorded_acoustic", "recorded_electric")
    return {
        "patches": len(patches),
        "patches_by_recording_kind": dict(sorted(kinds.items())),
        "patches_by_family": dict(sorted(fams.items())),
        "distinct_source_instruments": len({p["source_instrument_id"] for p in patches}),
        "distinct_source_instruments_recorded": len(set().union(*(distinct.get(k, set()) for k in rec))),
        "patches_with_missing_samples": sum(bool(p["missing_samples"]) for p in patches),
        "patches_with_unsupported_opcodes": sum(bool(p["unsupported_opcodes"]) for p in patches),
        "patches_with_generator_samples": sum(p["generator_samples"] > 0 for p in patches),
    }


def markdown_table(cat: dict) -> str:
    head = ("| pack | licence | registry | LICENSE / ATTRIBUTION | patches | distinct instruments | kinds | "
            "missing-sample patches | skipped by pack tool | note |\n|---|---|---|---|---:|---:|---|---:|---:|---|")
    reasons = {e["pack_id"]: e["reason"] for e in cat["packs_without_instruments"]}
    rows = []
    for p in cat["packs"]:
        reg = "match" if p["license_matches_registry"] else f"MISMATCH ({p['registry_license_spdx'] or 'absent'})"
        files = ("yes" if p["license_file_present"] else "NO") + " / " + ("yes" if p["attribution_file_present"] else "NO")
        kinds = ", ".join(f"{k} {v}" for k, v in p["patches_by_recording_kind"].items()) or "-"
        rows.append(f"| {p['pack_id']} | {p['license_spdx']} | {reg} | {files} | {p['patches']} | "
                    f"{p['distinct_source_instruments']} | {kinds} | {p['patches_with_missing_samples']} | "
                    f"{p['skipped_by_pack_tool']} | {reasons.get(p['pack_id'], '')} |")
    return head + "\n" + "\n".join(rows) + "\n"


def render(catalogue: dict) -> str:
    return json.dumps(catalogue, indent=1, sort_keys=True, ensure_ascii=False) + "\n"


def default_content() -> Path:
    env = os.environ.get("RUSTY_CONTENT_DIR")
    if env:
        return Path(env)
    return Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "rusty/content"


def load_lock(path: Path | None) -> dict:
    if path and path.is_file():
        return json.loads(path.read_text())
    return {}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--content-dir", type=Path, default=default_content())
    ap.add_argument("--rules", type=Path, default=RULES)
    ap.add_argument("--lock", type=Path, default=None,
                    help="sources.lock.json (adds archive SHA-256 for non-git packs)")
    ap.add_argument("--registry", type=Path, default=REPO / "CONTENT_SOURCES.json")
    ap.add_argument("--markdown", action="store_true", help="print the per-pack licence and count table")
    ap.add_argument("--out", type=Path, help="write the catalogue here (default: stdout)")
    ap.add_argument("--check", type=Path, help="exit 1 unless this file equals a fresh run")
    args = ap.parse_args(argv)
    rules = json.loads(args.rules.read_text(encoding="utf-8"))
    cat = build(args.content_dir, rules, set(supported_opcodes()), load_lock(args.lock), registry_licenses(args.registry))
    if args.markdown:
        sys.stdout.write(markdown_table(cat))
        return 0
    text = render(cat)
    if args.check:
        same = args.check.read_text(encoding="utf-8") == text
        print("catalogue matches" if same else "catalogue DIFFERS", file=sys.stderr)
        return 0 if same else 1
    if args.out:
        args.out.write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
