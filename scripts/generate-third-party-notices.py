#!/usr/bin/env python3
"""Generate the third-party licence bundle for the Rusty binaries.

Reads the locked dependency graph with `cargo metadata --locked`, keeps the
packages that are compiled into the shipped binaries (`daw-ui`,
`daw-plugin-host`) on x86_64 Linux through normal (non-dev, non-build)
dependency edges, and writes:

  THIRD_PARTY_LICENSES.txt  every shipped crate, its declared licence, and the
                            full licence and notice texts it publishes, plus
                            the fonts embedded in the binary.
  docs/DEPENDENCIES.md      the full locked inventory, marking what ships.

When a published crate has no licence file, the canonical SPDX text from
`licenses/` is used, with a copyright line naming the crate's authors.

  --check   regenerate in memory and fail if the committed files differ.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "x86_64-unknown-linux-gnu"
SHIPPED_ROOTS = ("daw-ui", "daw-plugin-host")
LICENSE_NAME = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT|OFL|UFL)", re.I)
NESTED_NAME = re.compile(r"(LICEN[CS]E|COPYING|NOTICE|OFL|UFL)", re.I)
# Fonts compiled into egui's default font set ship inside the binary.
EXTRA_FILES = {"epaint_default_fonts": ["fonts/Hack-Regular.txt"]}
SPDX_TEXTS = {"MIT", "Apache-2.0", "MPL-2.0", "CC0-1.0", "Unlicense"}
EMBEDDED_ASSETS = [
    ("Familjen Grotesk Medium and Bold", "OFL-1.1", "assets/fonts/OFL-FamiljenGrotesk.txt"),
    ("Doto Black", "OFL-1.1", "assets/fonts/OFL-Doto.txt"),
    ("Red Hat Mono Regular and Medium", "OFL-1.1", "assets/fonts/OFL-RedHatMono.txt"),
]
NON_CARGO_COMPONENTS = [
    {
        "component": "jRhodes3d stereo recordings by Jeffrey Learman (Rusty Tines 73)",
        "licence": "CC-BY-4.0",
        "linkage": "Stereo FLAC samples decoded losslessly to 16-bit PCM and embedded in Rusty. CC0 mapping adapted for the native player and effects.",
        "source": "https://github.com/sfzinstruments/jlearman.jRhodes3d/tree/4508215a0ec6613a2af19d6f4dc7b329e0e7bba0",
        "notice": "crates/daw-engine/assets/tines/LICENSE",
    },
    {
        "component": "LDR-3, adapted from rusted-moog by gpasquero",
        "licence": "MIT",
        "linkage": "Adapted DSP and normalized factory patches compiled into rusty",
        "source": "https://github.com/gpasquero/rusted-moog/tree/4eb89e60de6804ee7bc3c2e434cf7140ed9e9493",
        "notice": "crates/daw-engine/src/native/LICENSE-rusted-moog.txt",
    },
    {
        "component": "mda Piano, ePiano, JX10 and DX10 ports and sample tables",
        "licence": "MIT",
        "linkage": "Ported/vendored source and two sample tables compiled into rusty",
        "source": "https://github.com/hollance/mda-plugins-juce/tree/5527024",
        "notice": "crates/daw-engine/assets/mda/LICENSE.txt",
    },
    {
        "component": "Signalsmith Stretch (time-stretch and pitch-shift algorithm, header-only C++)",
        "licence": "MIT",
        "linkage": "Vendored headers compiled into crates/daw-stretch (brief 240 slice 1; linked into a shipped binary once the engine uses it)",
        "source": "https://github.com/Signalsmith-Audio/signalsmith-stretch/tree/88061fd4eda56a2353c5d65c74aa3f4ccf76f9da",
        "notice": "crates/daw-stretch/vendor/LICENSE-signalsmith-stretch.txt",
    },
    {
        "component": "Signalsmith Linear (FFT and STFT headers used by Signalsmith Stretch)",
        "licence": "MIT",
        "linkage": "Vendored headers compiled into crates/daw-stretch (brief 240 slice 1)",
        "source": "https://github.com/Signalsmith-Audio/linear/tree/7bb1c8f36794d6980080ce817c91f8da8fe56a66",
        "notice": "crates/daw-stretch/vendor/LICENSE-signalsmith-linear.txt",
    },
    {
        "component": "GNU C++ standard library (libstdc++)",
        "licence": "GPL-3.0-or-later WITH GCC-exception-3.1",
        "linkage": "Statically linked into shipped binaries (daw-stretch build.rs, cpp_link_stdlib_static); the GCC Runtime Library Exception permits this without copyleft spread to Rusty code",
        "source": "https://gcc.gnu.org/",
    },
    {
        "component": "ALSA libasound",
        "licence": "LGPL-2.1-or-later",
        "linkage": "System dynamic library reached through cpal/alsa-sys and midir",
        "source": "https://www.alsa-project.org/",
    },
    {
        "component": "PulseAudio libpulse",
        "licence": "LGPL-2.1-or-later",
        "linkage": "System dynamic library reached through cpal and pulseaudio-rs",
        "source": "https://www.freedesktop.org/wiki/Software/PulseAudio/",
    },
    {
        "component": "JACK libjack",
        "licence": "LGPL-2.1-or-later",
        "linkage": "System dynamic client library reached through cpal/jack-sys",
        "source": "https://jackaudio.org/",
    },
    {
        "component": "LAME MP3 encoder (libmp3lame)",
        "licence": "LGPL-2.0-or-later",
        "linkage": "Optional system dynamic library loaded for MP3 export",
        "source": "https://lame.sourceforge.io/",
    },
    {
        "component": "Lilv (liblilv-0)",
        "licence": "ISC (individual Serd/Sord files also BSD-3-Clause)",
        "linkage": "System dynamic library linked by daw-plugin-host for LV2 discovery and hosting (launch 290)",
        "source": "https://github.com/lv2/lilv",
    },
    {
        "component": "LV2 headers and specification bundles",
        "licence": "ISC",
        "linkage": "Build/runtime data for the LV2 worker and in-tree test plug-ins; not linked into the UI",
        "source": "https://github.com/lv2/lv2",
    },
    {
        "component": "X11 client libraries (Xlib, Xcursor, Xi, Xinerama, Xrandr)",
        "licence": "MIT/X11 family",
        "linkage": "System dynamic libraries reached through eframe/winit/glutin",
        "source": "https://www.x.org/",
    },
    {
        "component": "Wayland client libraries",
        "licence": "MIT",
        "linkage": "System dynamic libraries reached through eframe/winit/glutin",
        "source": "https://wayland.freedesktop.org/",
    },
    {
        "component": "libxkbcommon",
        "licence": "MIT/X11 family",
        "linkage": "System dynamic library reached through winit",
        "source": "https://xkbcommon.org/",
    },
    {
        "component": "OpenGL implementation (normally Mesa on Linux)",
        "licence": "System implementation; Mesa is primarily MIT",
        "linkage": "System dynamic graphics library reached through eframe/glutin",
        "source": "https://www.mesa3d.org/",
    },
    {
        "component": "GNU C Library and math library (glibc: libc, libm, ld-linux)",
        "licence": "LGPL-2.1-or-later",
        "linkage": "System dynamic C runtime used by Rust std and the libc crate",
        "source": "https://www.gnu.org/software/libc/",
    },
    {
        "component": "GNU Compiler Collection runtime (libgcc_s)",
        "licence": "GPL-3.0-or-later WITH GCC-exception-3.1",
        "linkage": "System dynamic unwinding runtime linked by the Rust toolchain",
        "source": "https://gcc.gnu.org/",
    },
]


def metadata() -> dict:
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return json.loads(out)


def shipped_ids(meta: dict) -> set[str]:
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    stack = [i for i in meta["workspace_members"] if packages[i]["name"] in SHIPPED_ROOTS]
    seen: set[str] = set()
    while stack:
        current = stack.pop()
        if current in seen:
            continue
        seen.add(current)
        for dep in nodes[current]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                stack.append(dep["pkg"])
    return seen


def licence_files(package: dict) -> list[Path]:
    base = Path(package["manifest_path"]).parent
    found = [p for p in base.iterdir() if p.is_file() and LICENSE_NAME.match(p.name)]
    for child in base.iterdir():
        if child.is_dir() and child.name not in {"src", "tests", "benches", "examples", "target"}:
            found += [p for p in child.iterdir() if p.is_file() and NESTED_NAME.search(p.name)]
    for extra in EXTRA_FILES.get(package["name"], []):
        path = base / extra
        if path.is_file() and path not in found:
            found.append(path)
    return sorted(set(found), key=lambda p: str(p.relative_to(base)).lower())


def spdx_ids(expression: str | None) -> list[str]:
    if not expression:
        return []
    ids = re.findall(r"[A-Za-z0-9.\-+]+", expression.replace("/", " OR "))
    return [i for i in dict.fromkeys(ids) if i not in {"OR", "AND", "WITH"}]


def read_text(path: Path) -> str:
    return path.read_bytes().decode("utf-8", errors="replace").replace("\r\n", "\n").strip() + "\n"


def build(meta: dict) -> tuple[str, str, list[str]]:
    packages = {p["id"]: p for p in meta["packages"]}
    workspace = set(meta["workspace_members"])
    ships = shipped_ids(meta)
    shipped = sorted(
        (packages[i] for i in ships if i not in workspace),
        key=lambda p: (p["name"], p["version"]),
    )
    problems: list[str] = []
    texts: dict[str, tuple[str, str]] = {}  # digest -> (label, text)

    def text_ref(label: str, text: str) -> str:
        digest = hashlib.sha256(text.encode()).hexdigest()[:12]
        texts.setdefault(digest, (label, text))
        return digest

    entries = []
    for package in shipped:
        name, version = package["name"], package["version"]
        files = licence_files(package)
        base = Path(package["manifest_path"]).parent
        refs = []
        for path in files:
            refs.append((str(path.relative_to(base)), text_ref(f"{name} {path.name}", read_text(path))))
        # No top-level licence file: the crate's own code licence is missing,
        # even if nested files cover bundled assets (fonts, for example).
        if not any(path.parent == base for path in files):
            ids = spdx_ids(package.get("license"))
            authors = ", ".join(package.get("authors") or []) or f"the {name} authors"
            for licence in ids:
                source = ROOT / "licenses" / f"{licence}.txt"
                if licence not in SPDX_TEXTS or not source.is_file():
                    if not files:
                        problems.append(f"{name} {version}: no licence file and no canonical text for {licence}")
                    continue
                text = read_text(source)
                if licence == "MIT":
                    text = text.replace("<year> <copyright holders>", authors)
                refs.append((f"{licence} (canonical SPDX text; the crate ships no licence file)", text_ref(f"{name} {licence}", text)))
        if not refs:
            problems.append(f"{name} {version}: no licence text found")
        entries.append((package, refs))

    lines = [
        "THIRD-PARTY SOFTWARE NOTICES AND LICENCES FOR RUSTY",
        "=" * 52,
        "",
        "Rusty (Rustie) is licensed under GPL-3.0-or-later; see LICENSE. The",
        "binaries `rusty` (daw-ui) and `rusty-plugin-host`",
        "(daw-plugin-host) include the third-party components listed below.",
        "",
        "Generated by scripts/generate-third-party-notices.py from Cargo.lock",
        f"and the explicit non-Cargo register for {TARGET}. Only packages",
        "compiled into the shipped binaries are listed; development and",
        "build-time tools are not distributed. Do not edit by hand: run the",
        "script after changing dependencies.",
        "",
        "Where a crate is offered under a choice of licences (\"A OR B\"), Rusty",
        "redistributes it under any one of them; all published texts are kept.",
        "See part 2 for the embedded jRhodes3d recordings and mda sample tables.",
        "",
        "",
        "PART 1. ASSETS EMBEDDED IN THE BINARY",
        "-" * 37,
        "",
    ]
    for label, licence, path in EMBEDDED_ASSETS:
        source = ROOT / path
        if not source.is_file():
            problems.append(f"missing asset licence {path}")
            continue
        ref = text_ref(label, read_text(source))
        lines += [f"{label}", f"  Licence: {licence}", f"  Source: {path}", f"  Text: [{ref}]", ""]
    lines += ["", "PART 2. NON-CARGO SOURCE AND SYSTEM INTERFACES", "-" * 46, ""]
    lines += [
        "System libraries below are dynamically linked and supplied by the Linux",
        "distribution; they are not copied into Rusty's repository or binaries.",
        "The jRhodes3d and mda notices are reproduced below.",
        "",
    ]
    for component in NON_CARGO_COMPONENTS:
        lines += [
            component["component"],
            f"  Licence: {component['licence']}",
            f"  Linkage: {component['linkage']}",
            f"  Source: {component['source']}",
        ]
        if notice_path := component.get("notice"):
            source = ROOT / notice_path
            if not source.is_file():
                problems.append(f"missing non-Cargo notice {notice_path}")
            else:
                ref = text_ref(component["component"], read_text(source))
                lines.append(f"  Notice: {notice_path} [{ref}]")
        lines.append("")
    lines += ["", f"PART 3. RUST CRATES ({len(entries)})", "-" * 24, ""]
    for package, refs in entries:
        lines.append(f"{package['name']} {package['version']}")
        lines.append(f"  Licence: {package.get('license') or package.get('license_file') or 'UNDECLARED'}")
        if package.get("repository"):
            lines.append(f"  Repository: {package['repository']}")
        for file_label, ref in refs:
            lines.append(f"  {file_label}: [{ref}]")
        lines.append("")
    lines += ["", f"PART 4. LICENCE AND NOTICE TEXTS ({len(texts)} unique)", "-" * 40, ""]
    for digest, (label, text) in sorted(texts.items(), key=lambda item: item[1][0].lower()):
        lines += ["=" * 72, f"[{digest}] first used by: {label}", "=" * 72, "", text.rstrip("\n"), ""]
    bundle = "\n".join(lines).rstrip("\n") + "\n"

    inventory = [
        "# Locked dependency inventory",
        "",
        "Generated by `scripts/generate-third-party-notices.py` from `Cargo.lock` "
        f"for `{TARGET}`. **Ships** marks packages compiled into the released binaries; "
        "the others are development, test or build-time only. Full licence texts for "
        "everything that ships are in [`THIRD_PARTY_LICENSES.txt`](../THIRD_PARTY_LICENSES.txt).",
        "",
        "| Package | Version | Declared licence | Ships |",
        "|---|---|---|---|",
    ]
    for package in sorted(
        (p for i, p in packages.items() if i not in workspace),
        key=lambda p: (p["name"], p["version"]),
    ):
        ships_mark = "yes" if package["id"] in ships else "no"
        inventory.append(
            f"| {package['name']} | {package['version']} | {package.get('license') or 'UNDECLARED'} | {ships_mark} |"
        )
    inventory += [
        "",
        "## Non-Cargo source and system interfaces",
        "",
        "System libraries are resolved dynamically from the Linux distribution and are not bundled. "
        "The binary embeds the mda tables (MIT) and jRhodes3d recordings (CC BY 4.0).",
        "",
        "| Component | Licence | Linkage | Upstream |",
        "|---|---|---|---|",
    ]
    for component in NON_CARGO_COMPONENTS:
        inventory.append(
            f"| {component['component']} | {component['licence']} | {component['linkage']} | {component['source']} |"
        )
    return bundle, "\n".join(inventory) + "\n", problems


def main() -> int:
    check = "--check" in sys.argv[1:]
    bundle, inventory, problems = build(metadata())
    outputs = {ROOT / "THIRD_PARTY_LICENSES.txt": bundle, ROOT / "docs" / "DEPENDENCIES.md": inventory}
    for problem in problems:
        print(f"licence problem: {problem}", file=sys.stderr)
    if check:
        stale = [p for p, text in outputs.items() if not p.is_file() or p.read_text() != text]
        for path in stale:
            print(f"out of date: {path.relative_to(ROOT)} (run scripts/generate-third-party-notices.py)", file=sys.stderr)
        return 1 if stale or problems else 0
    for path, text in outputs.items():
        path.write_text(text)
        print(f"wrote {path.relative_to(ROOT)} ({len(text)} bytes)")
    return 1 if problems else 0


if __name__ == "__main__":
    os.chdir(ROOT)
    sys.exit(main())
