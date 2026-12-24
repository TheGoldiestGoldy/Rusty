#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Acquire, verify and package Rusty's third-party factory content.

    rusty_content.py list
    rusty_content.py fetch  [SOURCE ...] [--tier core]
    rusty_content.py build  [SOURCE ...] [--tier core]
    rusty_content.py verify [PACK ...]
    rusty_content.py remove PACK
    rusty_content.py report

Sources come from CONTENT_SOURCES.json (repository root). Downloads go to
--work-dir and finished packs to --content-dir, which Rusty reads.

Safety rules this tool keeps:
- It never runs anything it downloads. Git checkouts run no hooks, and only
  git and the Python standard library touch the files.
- Archives are unpacked member by member. Absolute paths, '..', links and
  device files are refused, and so is an archive bigger than its budget.
- A source ships only when its licence is in the allowed list and the
  licence evidence (a file in the download or archive.org's metadata) agrees.
  NC or ND wording anywhere in that evidence rejects it.
- Downloads resume from a .part file. Each archive's SHA-256 is checked
  against the publisher's checksum (see sha1_file) and then pinned in
  sources.lock.json; a later mismatch is an error, never a silent update.
- Nothing is uploaded anywhere.
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import time
import urllib.request
import zipfile
from datetime import datetime, timezone
from pathlib import Path, PurePosixPath

TOOL_VERSION = "1.0.0"
REPO = Path(__file__).resolve().parents[2]
REGISTRY = REPO / "CONTENT_SOURCES.json"
AUDIO_EXT = {".wav", ".flac", ".ogg", ".aif", ".aiff", ".mp3"}
TEXT_KEEP = {".sfz", ".txt", ".md", ".json", ".pdf", ".html"}
FORBIDDEN_LICENCE_WORDS = re.compile(
    r"non-?commercial|noderiv|no derivatives|by-nc|by-nd|cc-nc|nc-sa|nc-nd", re.I
)
UA = "rusty-content/" + TOOL_VERSION


def data_home() -> Path:
    return Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")


def log(msg: str) -> None:
    print(f"[{datetime.now().strftime('%H:%M:%S')}] {msg}", flush=True)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def sha1_file(path: Path) -> str:  # DevSkim: ignore DS126858 - strongest checksum the publisher offers; SHA-256 is pinned after the first download
    h = hashlib.sha1()  # DevSkim: ignore DS126858 - strongest checksum the publisher offers; SHA-256 is pinned after the first download
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def load_registry() -> dict:
    with open(REGISTRY, encoding="utf-8") as f:
        return json.load(f)


def select(sources: list[dict], ids: list[str], tier: str | None) -> list[dict]:
    chosen = [s for s in sources if s.get("status") == "approved"]
    if ids:
        known = {s["id"] for s in sources}
        for i in ids:
            if i not in known:
                sys.exit(f"unknown source: {i}")
        chosen = [s for s in chosen if s["id"] in ids]
    if tier:
        chosen = [s for s in chosen if s.get("tier") == tier]
    return chosen


# ------------------------------------------------------------------ fetch


class Lock:
    def __init__(self, path: Path):
        self.path = path
        self.data = json.loads(path.read_text()) if path.exists() else {}

    def save(self) -> None:
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps(self.data, indent=2, sort_keys=True))
        tmp.replace(self.path)


def free_bytes(path: Path) -> int:
    path.mkdir(parents=True, exist_ok=True)
    st = os.statvfs(path)
    return st.f_bavail * st.f_frsize


def download(url: str, dest: Path, size: int | None) -> None:
    part = dest.with_name(dest.name + ".part")
    have = part.stat().st_size if part.exists() else 0
    if size and have == size:
        part.replace(dest)
        return
    for attempt in range(6):
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        if have:
            req.add_header("Range", f"bytes={have}-")
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                if have and resp.status != 206:
                    have = 0  # server ignored Range; start over
                mode = "ab" if have else "wb"
                total = size or (int(resp.headers.get("Content-Length", 0)) + have)
                last = time.time()
                with open(part, mode) as out:
                    while True:
                        chunk = resp.read(1 << 20)
                        if not chunk:
                            break
                        out.write(chunk)
                        have += len(chunk)
                        if time.time() - last > 10:
                            pct = f"{100 * have / total:.0f}%" if total else ""
                            log(f"  {dest.name}: {have / 1e6:.0f} MB {pct}")
                            last = time.time()
            if size and have != size:
                raise IOError(f"short download {have} of {size}")
            part.replace(dest)
            return
        except Exception as error:  # noqa: BLE001 - retry any network error
            log(f"  retry {attempt + 1}: {error}")
            time.sleep(min(60, 5 * 2**attempt))
            have = part.stat().st_size if part.exists() else 0
    raise SystemExit(f"download failed: {url}")


def safe_extract(archive: Path, target: Path, budget: int) -> None:
    """Unpack without trusting member names or types."""
    tmp = target.with_name(target.name + ".extracting")
    if tmp.exists():
        shutil.rmtree(tmp)
    tmp.mkdir(parents=True)
    total = 0

    def check(name: str) -> Path:
        p = PurePosixPath(name.replace("\\", "/"))
        if p.is_absolute() or ".." in p.parts or name.startswith("/"):
            raise SystemExit(f"refusing unsafe path in {archive.name}: {name!r}")
        return tmp.joinpath(*p.parts)

    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as z:
            for info in z.infolist():
                dest = check(info.filename)
                mode = (info.external_attr >> 16) & 0o170000
                if mode == 0o120000:
                    raise SystemExit(f"refusing symlink in {archive.name}: {info.filename}")
                if info.is_dir():
                    dest.mkdir(parents=True, exist_ok=True)
                    continue
                total += info.file_size
                if total > budget:
                    raise SystemExit(f"{archive.name} unpacks to more than {budget} bytes")
                dest.parent.mkdir(parents=True, exist_ok=True)
                with z.open(info) as src, open(dest, "wb") as out:
                    shutil.copyfileobj(src, out, 1 << 20)
    else:
        with tarfile.open(archive) as t:
            for member in t:
                dest = check(member.name)
                if member.isdir():
                    dest.mkdir(parents=True, exist_ok=True)
                    continue
                if not member.isfile():
                    raise SystemExit(f"refusing {member.type!r} member in {archive.name}: {member.name}")
                total += member.size
                if total > budget:
                    raise SystemExit(f"{archive.name} unpacks to more than {budget} bytes")
                dest.parent.mkdir(parents=True, exist_ok=True)
                src = t.extractfile(member)
                with src, open(dest, "wb") as out:
                    shutil.copyfileobj(src, out, 1 << 20)
    if target.exists():
        shutil.rmtree(target)
    tmp.replace(target)


def git(*args: str, cwd: Path) -> None:
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
    subprocess.run(["git", "-c", "core.hooksPath=/dev/null", "-c", "advice.detachedHead=false", *args],
                   cwd=cwd, check=True, env=env)


def fetch_source(src: dict, work: Path, lock: Lock, budget: int) -> Path:
    fetch = src["fetch"]
    root = work / "sources" / src["id"]
    done = root / ".rusty-fetched"
    if done.exists() and done.read_text().strip() == json.dumps(fetch, sort_keys=True):
        log(f"{src['id']}: already fetched")
        return root / "tree"
    root.mkdir(parents=True, exist_ok=True)
    need = int(fetch.get("size", 0)) * 3
    if need and free_bytes(work) < need + (2 << 30):
        raise SystemExit(f"{src['id']}: not enough disk space (need about {need / 1e9:.1f} GB)")
    tree = root / "tree"
    if fetch["type"] == "git":
        tree.mkdir(exist_ok=True)
        if not (tree / ".git").exists():
            git("init", "-q", cwd=tree)
            git("remote", "add", "origin", fetch["url"], cwd=tree)
        git("sparse-checkout", "set", "--no-cone", *["/" + p for p in fetch["paths"]], cwd=tree)
        log(f"{src['id']}: git fetch {fetch['commit'][:10]}")
        git("fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", fetch["commit"], cwd=tree)
        git("checkout", "-q", "--force", fetch["commit"], cwd=tree)
        lock.data[src["id"]] = {"type": "git", "commit": fetch["commit"], "url": fetch["url"]}
    else:
        name = fetch["url"].rstrip("/").split("/")[-1]
        archive = root / name
        if not archive.exists():
            log(f"{src['id']}: downloading {name}")
            download(fetch["url"], archive, fetch.get("size"))
        log(f"{src['id']}: verifying {name}")
        digest = sha256_file(archive)
        if fetch.get("sha1") and sha1_file(archive) != fetch["sha1"]:  # DevSkim: ignore DS126858 - strongest checksum the publisher offers; SHA-256 is pinned after the first download
            archive.rename(archive.with_suffix(".bad"))
            raise SystemExit(f"{src['id']}: SHA-1 does not match upstream metadata")  # DevSkim: ignore DS126858 - strongest checksum the publisher offers; SHA-256 is pinned after the first download
        pinned = fetch.get("sha256") or lock.data.get(src["id"], {}).get("sha256")
        if pinned and pinned != digest:
            raise SystemExit(f"{src['id']}: SHA-256 {digest} differs from pinned {pinned}")
        lock.data[src["id"]] = {"type": "http", "url": fetch["url"], "sha256": digest,
                                "bytes": archive.stat().st_size}
        log(f"{src['id']}: extracting")
        safe_extract(archive, tree, budget)
    lock.save()
    check_licence(src, tree)
    done.write_text(json.dumps(fetch, sort_keys=True))
    return tree


def check_licence(src: dict, tree: Path) -> None:
    allowed = set(load_registry()["allowed_licenses"])
    if src["license"] not in allowed:
        raise SystemExit(f"{src['id']}: licence {src['license']} is not allowed")
    ev = src["license_evidence"]
    if "file" in ev:
        candidates = [tree / ev["file"]]
        if ev.get("search"):
            candidates += sorted(tree.rglob(ev["file"]))
        texts = [c.read_text(errors="replace") for c in candidates if c.is_file()]
        if not texts:
            raise SystemExit(f"{src['id']}: licence evidence {ev['file']} missing")
        text = texts[0]
        for needle in ev["must_contain"]:
            if needle not in text:
                raise SystemExit(f"{src['id']}: {ev['file']} does not say {needle!r}")
        if FORBIDDEN_LICENCE_WORDS.search(text):
            raise SystemExit(f"{src['id']}: licence text mentions NC/ND terms; rejected")
    elif "archive_org" in ev:
        url = f"https://archive.org/metadata/{ev['archive_org']}"
        with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": UA}), timeout=60) as r:
            meta = json.load(r)["metadata"]
        lic = meta.get("licenseurl", "")
        if ev["licenseurl_contains"] not in lic or FORBIDDEN_LICENCE_WORDS.search(lic):
            raise SystemExit(f"{src['id']}: archive.org licence is {lic!r}")
        (tree / ".archive-org-metadata.json").write_text(json.dumps(meta, indent=2))
    log(f"{src['id']}: licence {src['license']} verified")


# ------------------------------------------------------------------ audio inspection


def wav_info(path: Path) -> dict:
    info: dict = {}
    with open(path, "rb") as f:
        head = f.read(12)
        if head[:4] not in (b"RIFF", b"RF64") or head[8:12] != b"WAVE":
            return info
        while True:
            chunk = f.read(8)
            if len(chunk) < 8:
                break
            cid, size = chunk[:4], struct.unpack("<I", chunk[4:])[0]
            if cid == b"fmt ":
                fmt = f.read(size)
                tag, ch, rate, _, _, bits = struct.unpack("<HHIIHH", fmt[:16])
                info.update(channels=ch, sample_rate=rate, bit_depth=bits, format_tag=tag)
            elif cid == b"data":
                info["data_bytes"] = size
                f.seek(size + (size & 1), 1)
            elif cid == b"smpl":
                body = f.read(size)
                if len(body) >= 36:
                    unity = struct.unpack("<I", body[12:16])[0]
                    loops = struct.unpack("<I", body[28:32])[0]
                    info["root_note_file"] = unity
                    if loops and len(body) >= 36 + 24:
                        _, _, start, end, _, _ = struct.unpack("<IIIIII", body[36:60])
                        info["loop_start"], info["loop_end"] = start, end
                if size & 1:
                    f.read(1)
            else:
                f.seek(size + (size & 1), 1)
    if "data_bytes" in info and info.get("channels") and info.get("bit_depth"):
        frames = info["data_bytes"] // (info["channels"] * max(1, info["bit_depth"] // 8))
        info["frames"] = frames
        info["duration_s"] = round(frames / max(1, info["sample_rate"]), 4)
    return info


def flac_info(path: Path) -> dict:
    with open(path, "rb") as f:
        if f.read(4) != b"fLaC":
            return {}
        header = f.read(4)
        block = f.read(34)
    if len(block) < 18 or header[0] & 0x7F != 0:
        return {}
    bits = int.from_bytes(block[10:18], "big")
    rate = bits >> 44
    channels = ((bits >> 41) & 0x7) + 1
    depth = ((bits >> 36) & 0x1F) + 1
    frames = bits & 0xFFFFFFFFF
    return {"sample_rate": rate, "channels": channels, "bit_depth": depth, "frames": frames,
            "duration_s": round(frames / max(1, rate), 4)}


def ffprobe_info(path: Path) -> dict:
    if not shutil.which("ffprobe"):
        return {}
    try:
        out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries",
                              "stream=sample_rate,channels,duration,bits_per_raw_sample", "-of", "json",
                              str(path)], capture_output=True, text=True, timeout=30, check=True)
        s = json.loads(out.stdout)["streams"][0]
        return {"sample_rate": int(s["sample_rate"]), "channels": int(s["channels"]),
                "duration_s": round(float(s.get("duration", 0)), 4),
                "bit_depth": int(s["bits_per_raw_sample"]) if s.get("bits_per_raw_sample", "N/A").isdigit() else None}
    except Exception:  # noqa: BLE001
        return {}


def audio_info(path: Path) -> dict:
    ext = path.suffix.lower()
    info = wav_info(path) if ext == ".wav" else flac_info(path) if ext == ".flac" else {}
    return info or ffprobe_info(path)


BPM_RE = re.compile(r"(?<!\d)(\d{2,3})\s*-?_?\s*bpm", re.I)
KEY_RE = re.compile(r"(?:^|[\s_-])([A-G](?:#|b)?)\s*(?:_|-|\s)?(maj|min|major|minor|m)(?=$|[\s_.-])", re.I)
NOTE_NAMES = {"c": 0, "d": 2, "e": 4, "f": 5, "g": 7, "a": 9, "b": 11}


def filename_tags(rel: str) -> dict:
    stem = Path(rel).stem
    meta: dict = {}
    m = BPM_RE.search(stem)
    if m and 50 <= int(m.group(1)) <= 220:
        meta["bpm"] = int(m.group(1))
        meta["bpm_source"] = "filename"
    k = KEY_RE.search(" " + stem)
    if k:
        quality = "minor" if k.group(2).lower() in ("min", "minor", "m") else "major"
        meta["key"] = f"{k.group(1)[0].upper()}{k.group(1)[1:]} {quality}"
        meta["key_source"] = "filename"
    words = re.split(r"[\s_/().,-]+", rel.lower())
    meta["tags"] = sorted({w for w in words if w and not w.isdigit() and len(w) > 1
                           and w not in {"wav", "flac", "ogg", "samples", "sample"}})[:16]
    return meta


# ------------------------------------------------------------------ drum kit roles

ROLES = [
    # role, GM note, words (checked against lowercase path)
    ("open hat", 46, ["open hat", "hat open", "hihat open", "open-hat", "oh", "hh_open", "open"]),
    ("pedal hat", 44, ["pedal"]),
    ("closed hat", 42, ["closed", "hat", "hihat", "hh", "hats"]),
    ("kick", 36, ["kick", "bd", "bass drum", "bassdrum"]),
    ("rim", 37, ["rim", "side stick", "sidestick"]),
    ("clap", 39, ["clap", "snap"]),
    ("snare", 38, ["snare", "sd"]),
    ("crash", 49, ["crash"]),
    ("ride", 51, ["ride"]),
    ("cymbal", 49, ["cymbal"]),
    ("tom", 45, ["tom"]),
    ("perc", 0, ["perc", "cowbell", "shaker", "tamb", "conga", "bongo", "clave", "blip", "tick", "darbuka", "noise"]),
]
TOM_NOTES = [41, 45, 48, 43, 47, 50]
PAD_NOTES = list(range(36, 52))


def classify(rel: str) -> tuple[str, int] | None:
    """Guess a drum role from the file name first, then its folders."""
    parts = rel.lower().replace("_", " ").replace("-", " ").split("/")
    for text in (parts[-1].rsplit(".", 1)[0], " ".join(parts[:-1])):
        tokens = [t for t in re.split(r"[\s.]+", text) if t]
        for role, note, words in ROLES:
            for w in words:
                if " " in w:
                    if w in text:
                        return role, note
                elif any(t == w or (len(w) >= 3 and t.startswith(w)) or (len(w) >= 4 and w in t) for t in tokens):
                    return role, note
    return None


def kit_groups(kit: dict, pool: list[str]) -> list[list[str]]:
    """'group_by': 'prefix' makes one kit per file-name prefix (e.g. distkit-kick.wav)."""
    if kit.get("group_by") != "prefix":
        return [pool]
    groups: dict[str, list[str]] = {}
    for f in pool:
        stem = f.rsplit("/", 1)[-1]
        groups.setdefault(re.split(r"[-_ ]", stem, 1)[0].lower(), []).append(f)
    return [g for _, g in sorted(groups.items()) if len(g) >= 4]


def build_kits(spec: dict, files: list[str]) -> list[dict]:
    kits = []
    for kit in spec.get("kits", []):
        pool = [f for f in files if f.startswith(kit["from"].rstrip("/") + "/")]
        groups = kit_groups(kit, pool)
        for gi, group in enumerate(groups):
            kits.extend(build_group_kits(kit, group, gi if len(groups) > 1 else None))
    return kits


def build_group_kits(kit: dict, pool: list[str], group: int | None) -> list[dict]:
    kits = []
    by_role: dict[str, list[str]] = {}
    for f in sorted(pool):
        c = classify(f[len(kit["from"]):])
        if c:
            by_role.setdefault(c[0], []).append(f)
    prefer = kit.get("prefer")
    if prefer:
        for role, items in by_role.items():
            items.sort(key=lambda f: next((i for i, w in enumerate(prefer) if w in f.lower()), 99))
    for v in range(kit.get("variants", 1)):
        pads: dict[int, dict] = {}
        used_perc = 0

        def put(note: int, path: str, role: str, choke: int | None = None) -> None:
            if note in pads:
                return
            pads[note] = {"note": note, "path": path, "role": role, **({"choke": choke} if choke else {})}

        for role, note, _ in ROLES:
            items = by_role.get(role, [])
            if not items:
                continue
            if role == "tom":
                for i, n in enumerate(TOM_NOTES[: min(len(items), 3)]):
                    put(n, items[(v + i) % len(items)], "tom")
                continue
            if role == "perc":
                continue
            choke = 1 if role in ("closed hat", "pedal hat", "open hat") else None
            put(note, items[v % len(items)], role, choke)
        if "clap" not in [p["role"] for p in pads.values()] and len(by_role.get("snare", [])) > 1:
            put(40, by_role["snare"][(v + 1) % len(by_role["snare"])], "snare")
        percs = by_role.get("perc", []) + by_role.get("cymbal", [])
        for note in PAD_NOTES:
            if note not in pads and used_perc < len(percs):
                put(note, percs[(v * 3 + used_perc) % len(percs)], "perc")
                used_perc += 1
        if len(pads) < 4:
            continue
        n = v + 1 if group is None else group + 1
        name = kit["name"] if (kit.get("variants", 1) == 1 and group is None) else f"{kit['name']} {n}"
        kits.append({"name": name, "pads": sorted(pads.values(), key=lambda p: p["note"]),
                     "mapping": "inferred from file and folder names by rusty_content.py",
                     "preview_role": kit.get("preview_role", "")})
    return kits


# ------------------------------------------------------------------ build


SFZ_SAMPLE = re.compile(r"sample=(.+?)(?=\s+[A-Za-z_0-9]+=|\s*<|\s*$)")


def sfz_missing_samples(sfz: Path) -> str | None:
    """A short reason when none of the samples an SFZ names exist (an upstream
    file shipped without its audio), else None. Files using #include or
    default_path are left for the player to judge."""
    text = sfz.read_text(errors="replace")
    if "#include" in text or "default_path" in text:
        return None
    names = []
    for line in text.splitlines():
        line = line.split("//", 1)[0]
        names += [m.group(1).strip() for m in SFZ_SAMPLE.finditer(line)]
    names = [n for n in names if not n.startswith("*")]
    if not names:
        return None
    found = sum((sfz.parent / n.replace("\\", "/")).is_file() for n in names)
    return None if found else f"0 of {len(names)} sample files present"


def match(rel: str, pattern: str) -> bool:
    return fnmatch.fnmatchcase(rel, pattern) or (pattern.startswith("**/") and fnmatch.fnmatchcase(rel, pattern[3:]))


def link_or_copy(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.exists():
        dst.unlink()
    try:
        os.link(src, dst)
    except OSError:
        shutil.copy2(src, dst)


def strip_common_root(files: list[str]) -> str:
    """Archives often wrap everything in one folder. Drop it from pack paths."""
    tops = {f.split("/", 1)[0] for f in files if "/" in f}
    if len(tops) == 1 and all("/" in f for f in files):
        return tops.pop() + "/"
    return ""


def build_pack(src: dict, tree: Path, content: Path, dedup: dict) -> dict:
    spec = src["pack"]
    pack_dir = content / spec["id"]
    staging = content / (spec["id"] + ".building")
    if staging.exists():
        shutil.rmtree(staging)
    staging.mkdir(parents=True)
    all_files = sorted(str(p.relative_to(tree)).replace(os.sep, "/") for p in tree.rglob("*")
                       if p.is_file() and ".git" not in p.relative_to(tree).parts)
    prefix = strip_common_root(all_files)
    excludes = spec.get("exclude", [])
    provenance = {}
    if src.get("provenance_file") and (tree / src["provenance_file"]).exists():
        for sound in json.loads((tree / src["provenance_file"]).read_text()).get("sounds", []):
            provenance[sound["file"]] = sound
    assets, audio_rel, instruments = [], [], []
    for rel in all_files:
        short = rel[len(prefix):] if rel.startswith(prefix) else rel
        ext = Path(rel).suffix.lower()
        if any(match(short, e) for e in excludes):
            continue
        if ext not in AUDIO_EXT and ext not in TEXT_KEEP and Path(rel).name.upper() not in ("LICENSE", "COPYING"):
            continue
        source_file = tree / rel
        link_or_copy(source_file, staging / short)
        if ext not in AUDIO_EXT:
            continue
        rule = next((r for r in spec["assets"] if match(short, r["glob"])), None)
        if not rule:
            continue
        digest = sha256_file(source_file)
        info = audio_info(source_file)
        if not info.get("sample_rate"):
            log(f"  skip undecodable header: {short}")
            continue
        asset = {
            "id": f"{spec['id']}:{short}",
            "path": short,
            "name": Path(short).stem.replace("_", " ").strip(),
            "kind": rule["kind"],
            "family": rule.get("family", ""),
            "sha256": digest,
            "bytes": source_file.stat().st_size,
            "sample_rate": info.get("sample_rate"),
            "bit_depth": info.get("bit_depth"),
            "channels": info.get("channels"),
            "duration_s": info.get("duration_s"),
            "modified": False,
            "verification": "licence-verified,header-read",
            "preview_role": rule.get("preview_role", ""),
        }
        for key in ("loop_start", "loop_end", "root_note_file"):
            if key in info:
                asset[key] = info[key]
        asset.update(filename_tags(short))
        prov_key = short[len("pack/"):] if short.startswith("pack/") else short
        if prov_key in provenance:
            p = provenance[prov_key]
            asset["upstream"] = p.get("sources", [])
            asset["processing"] = p.get("processing")
            asset["modified"] = bool(p.get("processing"))
        if digest in dedup and dedup[digest] != asset["id"]:
            asset["duplicate_of"] = dedup[digest]
        else:
            dedup[digest] = asset["id"]
        assets.append(asset)
        audio_rel.append(short)
    skipped: list[dict] = []
    for rule in spec.get("instruments", []):
        for sfz in sorted(p for p in (staging).rglob("*.sfz")):
            rel = str(sfz.relative_to(staging)).replace(os.sep, "/")
            if match(rel, rule["sfz_glob"]) and not any(i["sfz"] == rel for i in instruments):
                missing = sfz_missing_samples(sfz)
                if missing:
                    skipped.append({"sfz": rel, "reason": f"upstream does not ship its samples ({missing})"})
                    log(f"{src['id']}: skipping {rel}: samples missing upstream ({missing})")
                    continue
                instruments.append({"name": sfz.stem.replace("_", " "), "sfz": rel,
                                    "family": rule.get("family", ""),
                                    "preview_role": rule.get("preview_role", "")})
    kits = build_kits(spec, audio_rel)
    sharealike = "SA" in src["license"]
    licence_text = next((p for p in sorted(staging.rglob("LICENSE*"), key=lambda p: len(p.parts)) if p.is_file()), None)
    if licence_text and licence_text != staging / "LICENSE":
        shutil.copy2(licence_text, staging / "LICENSE.tmp")
        (staging / "LICENSE.tmp").replace(staging / "LICENSE")
    elif not licence_text:
        (staging / "LICENSE").write_text(
            f"{src['name']} is licensed under {src['license']}.\nFull licence: {src['license_url']}\n"
            f"Evidence: {json.dumps(src['license_evidence'])}\n")
    (staging / "ATTRIBUTION.md").write_text(
        f"# {spec['name']}\n\n{spec['attribution']}\n\n"
        f"- Licence: {src['license']} ({src['license_url']})\n"
        f"- Source: {src['homepage']}\n"
        f"- Publisher: {src['publisher']}\n"
        + ("- ShareAlike: adaptations of these recordings (for example an edited or re-pitched copy of a sample) "
           "must be shared under the same licence. Music you make by playing them is your own work, but keep this credit.\n"
           if sharealike else "")
        + (f"- Notes: {src['notes']}\n" if src.get("notes") else "")
        + "\nPackaged for Rusty by tools/content/rusty_content.py. Files are unmodified copies of the upstream release "
          "unless an asset's entry in index.json says otherwise.\n")
    size = sum(p.stat().st_size for p in staging.rglob("*") if p.is_file())
    unique = [a for a in assets if "duplicate_of" not in a]
    manifest = {
        "format": 1,
        "id": spec["id"],
        "name": spec["name"],
        "version": src["fetch"].get("commit", "")[:12] or src["fetch"]["url"].split("/")[-2],
        "category": spec["category"],
        "description": spec["description"],
        "publisher": src["publisher"],
        "homepage": src["homepage"],
        "license": {"id": src["license"], "url": src["license_url"],
                    "attribution_required": src["license"] != "CC0-1.0", "sharealike": sharealike},
        "attribution": spec["attribution"],
        "source": {"registry_id": src["id"], **src["fetch"]},
        "installed_bytes": size,
        "asset_count": len(assets),
        "unique_asset_count": len(unique),
        "kits": kits,
        "instruments": instruments,
        "skipped_instruments": skipped,
        "built": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "tool": f"rusty_content.py {TOOL_VERSION}",
    }
    (staging / "index.json").write_text(json.dumps({"format": 1, "pack": spec["id"], "assets": assets}, indent=1))
    (staging / "pack.json").write_text(json.dumps(manifest, indent=2))
    if pack_dir.exists():
        shutil.rmtree(pack_dir)
    staging.replace(pack_dir)
    log(f"{spec['id']}: {len(assets)} assets, {len(kits)} kits, {len(instruments)} instruments, {size / 1e6:.0f} MB")
    return manifest


def load_dedup(content: Path) -> dict:
    dedup = {}
    for index in sorted(content.glob("*/index.json")):
        for a in json.loads(index.read_text()).get("assets", []):
            if "duplicate_of" not in a:
                dedup.setdefault(a["sha256"], a["id"])
    return dedup


# ------------------------------------------------------------------ commands


def cmd_list(args) -> None:
    for s in load_registry()["sources"]:
        print(f"{s['id']:32} {s.get('status', '?'):10} {s.get('tier', '-'):6} {s.get('license', '?'):14} {s['name']}")


def cmd_fetch(args) -> None:
    reg = load_registry()
    work = Path(args.work_dir)
    work.mkdir(parents=True, exist_ok=True)
    lock = Lock(work / "sources.lock.json")
    for src in select(reg["sources"], args.ids, args.tier):
        try:
            fetch_source(src, work, lock, int(args.budget_gb * 1e9))
        except SystemExit as error:
            log(f"{src['id']}: FAILED: {error}")
            (work / "failures.log").open("a").write(f"{datetime.now().isoformat()} {src['id']} {error}\n")


def cmd_build(args) -> None:
    reg = load_registry()
    work, content = Path(args.work_dir), Path(args.content_dir).resolve()
    content.mkdir(parents=True, exist_ok=True)
    work.mkdir(parents=True, exist_ok=True)
    lock = Lock(work / "sources.lock.json")
    dedup = load_dedup(content)
    for src in select(reg["sources"], args.ids, args.tier):
        tree = fetch_source(src, work, lock, int(args.budget_gb * 1e9))
        build_pack(src, tree, content, dedup)
    write_registry(content)
    # A failed renderer must fail the build, rather than advertise a
    # complete factory library with missing auditions.
    renderer = os.environ.get("RUSTY_PREVIEW_RENDERER") or shutil.which("render-previews")
    command = ([renderer] if renderer else [
        "cargo", "run", "--release", "--locked", "-p", "daw-engine", "--bin", "render-previews", "--"
    ])
    subprocess.run(command + ["--root", str(content), "--set", "all", "--yes"], cwd=REPO, check=True)


def write_registry(content: Path) -> None:
    packs = []
    for manifest in sorted(content.glob("*/pack.json")):
        m = json.loads(manifest.read_text())
        packs.append({k: m[k] for k in ("id", "name", "version", "category", "license", "installed_bytes", "asset_count")})
    (content / "installed.json").write_text(json.dumps({"format": 1, "packs": packs}, indent=2))


def cmd_verify(args) -> None:
    content = Path(args.content_dir)
    bad = 0
    for manifest in sorted(content.glob("*/pack.json")):
        pack = manifest.parent
        if args.ids and pack.name not in args.ids:
            continue
        assets = json.loads((pack / "index.json").read_text())["assets"]
        missing = [a for a in assets if not (pack / a["path"]).is_file()]
        corrupt = [a for a in assets if (pack / a["path"]).is_file() and sha256_file(pack / a["path"]) != a["sha256"]]
        bad += len(missing) + len(corrupt)
        print(f"{pack.name}: {len(assets)} assets, {len(missing)} missing, {len(corrupt)} changed")
    sys.exit(1 if bad else 0)


def cmd_remove(args) -> None:
    content = Path(args.content_dir)
    for i in args.ids:
        target = content / i
        if (target / "pack.json").is_file():
            shutil.rmtree(target)
            log(f"removed {i}")
    write_registry(content)


def cmd_report(args) -> None:
    content = Path(args.content_dir)
    totals = {"assets": 0, "unique": 0, "bytes": 0, "kits": 0, "instruments": 0, "loops": 0, "by_licence": {}}
    for manifest in sorted(content.glob("*/pack.json")):
        m = json.loads(manifest.read_text())
        assets = json.loads((manifest.parent / "index.json").read_text())["assets"]
        unique = [a for a in assets if "duplicate_of" not in a]
        totals["assets"] += len(assets)
        totals["unique"] += len(unique)
        totals["bytes"] += m["installed_bytes"]
        totals["kits"] += len(m["kits"])
        totals["instruments"] += len(m["instruments"])
        totals["loops"] += sum(a["kind"] == "loop" for a in unique)
        lic = m["license"]["id"]
        totals["by_licence"][lic] = totals["by_licence"].get(lic, 0) + len(unique)
        print(f"{m['id']:28} {lic:12} {len(assets):6} assets {len(m['kits']):3} kits {len(m['instruments']):3} instr {m['installed_bytes'] / 1e6:8.0f} MB")
    print(json.dumps(totals, indent=2))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--content-dir", default=os.environ.get("RUSTY_CONTENT_DIR") or str(data_home() / "rusty/content"))
    ap.add_argument("--work-dir", default=str(data_home() / "rusty/content-work"))
    ap.add_argument("--budget-gb", type=float, default=60.0, help="largest unpacked size allowed per archive")
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("list").set_defaults(fn=cmd_list)
    for name, fn in (("fetch", cmd_fetch), ("build", cmd_build)):
        p = sub.add_parser(name)
        p.add_argument("ids", nargs="*")
        p.add_argument("--tier")
        p.set_defaults(fn=fn)
    for name, fn in (("verify", cmd_verify), ("remove", cmd_remove)):
        p = sub.add_parser(name)
        p.add_argument("ids", nargs="*")
        p.set_defaults(fn=fn)
    sub.add_parser("report").set_defaults(fn=cmd_report)
    args = ap.parse_args()
    args.fn(args)


if __name__ == "__main__":
    main()
