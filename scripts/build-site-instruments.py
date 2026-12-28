#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build the website's instruments from the app's.

    python3 scripts/build-site-instruments.py          everything but the Tines recordings
    python3 scripts/build-site-instruments.py --tines  cut the Tines recordings again too
    python3 scripts/build-site-instruments.py --check  only say whether the site's files fit together

It needs `rustup target add wasm32-unknown-unknown`, and `flac` for --tines.
Set CARGO to use a wrapper instead of `cargo`. The steps are:

1. The engine writes what its instruments play, and their names and readouts,
   to scripts/fixtures/site-instruments-reference.json.
2. crates/daw-web-instruments becomes site/media/studio/instruments.wasm.
3. The recordings are copied or cut into site/media/studio/.
4. The catalogue and file versions go into site/studio-instruments.js.

Then run scripts/test-site-instruments.mjs.
"""
import argparse
import array
import hashlib
import json
import math
import os
import shutil
import subprocess
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
STUDIO = SITE / "media/studio"
ASSETS = ROOT / "crates/daw-engine/assets"
REFERENCE = ROOT / "scripts/fixtures/site-instruments-reference.json"
SCRIPT = SITE / "studio-instruments.js"
START, END = "/* generated */", "/* end generated */"

# A long Tines note rings for up to 25 seconds. The website keeps eight, exact
# until the fade, which cuts the bank from 38 to 19 MB.
RATE = 44_100
KEEP_SECONDS = 8.0
FADE_SECONDS = 2.5
ZONES = 15
# The layer around velocity 100 covers every key. It loads before the first
# note, and the others when a note needs them.
FIRST_LAYER = 3
PIANO_SLOT, EPIANO_SLOT = 75, 76


def cargo(*arguments, **env):
    subprocess.run([os.environ.get("CARGO", "cargo"), *arguments], cwd=ROOT, check=True, env={**os.environ, **env})


def write_reference():
    cargo("test", "--release", "--locked", "-p", "daw-engine", "--test", "site_instruments_reference", RUSTY_WRITE_SITE_INSTRUMENTS="1")


def build_engine():
    # Panic messages would otherwise carry this computer's folders.
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True, check=True).stdout.strip()
    home = os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))
    hide = " ".join(f"--remap-path-prefix={path}={name}" for path, name in ((home, "cargo"), (ROOT, "."), (sysroot, "rust")))
    cargo(
        "build", "--release", "--locked", "--target", "wasm32-unknown-unknown", "-p", "daw-web-instruments",
        RUSTFLAGS=hide, CARGO_PROFILE_RELEASE_LTO="fat", CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1",
        CARGO_PROFILE_RELEASE_STRIP="symbols", CARGO_PROFILE_RELEASE_PANIC="abort",
    )
    meta = subprocess.run([os.environ.get("CARGO", "cargo"), "metadata", "--no-deps", "--format-version=1"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    # A wrapper may print around the JSON.
    folder = json.loads(next(line for line in meta.splitlines() if line.startswith("{")))["target_directory"]
    built = Path(folder) / "wasm32-unknown-unknown/release/daw_web_instruments.wasm"
    data = built.read_bytes()
    for private in (str(Path.home()), str(ROOT)):
        if private.encode() in data:
            sys.exit(f"{built} contains the path {private}")
    (STUDIO / "instruments.wasm").write_bytes(data)


def regions():
    """The recording of each Tines slot, softest layer first."""
    return (ASSETS / "tines/regions.txt").read_text().split()


def web_name(recording):
    return recording.lower().replace("__", "-").replace("-st.flac", ".flac")


def cut(recording):
    raw = ["--force-raw-format", "--endian=little", "--sign=signed"]
    pcm = array.array("h")
    pcm.frombytes(subprocess.run(["flac", "-s", "-d", "-c", *raw, ASSETS / "tines" / recording], capture_output=True, check=True).stdout)
    if sys.byteorder == "big":
        pcm.byteswap()
    keep, fade = int(KEEP_SECONDS * RATE), int(FADE_SECONDS * RATE)
    if len(pcm) > keep * 2:
        pcm = pcm[: keep * 2]
        for i in range(fade):
            gain = 0.5 + 0.5 * math.cos(math.pi * (i + 1) / fade)
            for at in (2 * (keep - fade + i), 2 * (keep - fade + i) + 1):
                pcm[at] = round(pcm[at] * gain)
    if sys.byteorder == "big":
        pcm.byteswap()
    subprocess.run(
        ["flac", "-s", "-f", "-8", "-e", "-p", "--no-padding", "--no-seektable", *raw, "--channels=2", "--bps=16",
         f"--sample-rate={RATE}", "-o", STUDIO / "tines" / web_name(recording), "-"],
        input=pcm.tobytes(), check=True,
    )


def copy_recordings(tines):
    for name in ("piano.i16", "epiano.i16"):
        shutil.copyfile(ASSETS / "mda" / name, STUDIO / name)
    (STUDIO / "tines").mkdir(exist_ok=True)
    notices = (
        (ASSETS / "mda/LICENSE.txt", "LICENSE-mda.txt"),
        (ROOT / "crates/daw-engine/src/native/LICENSE-rusted-moog.txt", "LICENSE-rusted-moog.txt"),
        (ASSETS / "tines/LICENSE", "tines/LICENSE"),
    )
    for source, destination in notices:
        lines = source.read_text(encoding="utf-8").splitlines()
        (STUDIO / destination).write_text(
            "\n".join(line.rstrip() for line in lines) + "\n", encoding="utf-8", newline="\n",
        )
    if tines:
        with ProcessPoolExecutor() as pool:
            list(pool.map(cut, sorted(set(regions()))))


def flac_frames(path):
    info = path.read_bytes()[18:26]
    return int.from_bytes(info, "big") & (1 << 36) - 1


def asset(path, **more):
    data = path.read_bytes()
    return {"path": path.relative_to(SITE).as_posix(), "version": hashlib.sha256(data).hexdigest()[:10], "bytes": len(data), **more}


def generated():
    reference = json.loads(REFERENCE.read_text())
    recordings = [
        asset(STUDIO / "piano.i16", instrument="piano", slots=[PIANO_SLOT], first=True),
        asset(STUDIO / "epiano.i16", instrument="epiano", slots=[EPIANO_SLOT], first=True),
    ]
    names = regions()
    for name in dict.fromkeys(names):
        slots = [slot for slot, other in enumerate(names) if other == name]
        path = STUDIO / "tines" / web_name(name)
        recordings.append(asset(path, instrument="tines", slots=slots, frames=flac_frames(path), first=any(slot // ZONES == FIRST_LAYER for slot in slots)))
    line = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    rows = lambda values: "[\n" + "".join(f"    {line(value)},\n" for value in values) + "  ]"
    return (
        f"{START} const {{ catalog, assets }} = {{ catalog: {rows(reference['catalog'])}, assets: {{\n"
        f"    engine: {line(asset(STUDIO / 'instruments.wasm'))},\n"
        f"    worklet: {line(asset(SITE / 'studio-instruments-worklet.js'))},\n"
        f"    recordings: {rows(recordings)},\n"
        f"    tinesCorrelations: {line([round(value, 9) for value in reference['tinesCorrelations']])},\n"
        f"  }} }}; {END}"
    )


def with_generated(text):
    before, rest = text.split(START)
    return before + generated() + rest.split(END)[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--tines", action="store_true")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--catalog", action="store_true", help="only write the catalogue and file versions")
    options = parser.parse_args()
    text = SCRIPT.read_text()
    if options.check:
        if with_generated(text) != text:
            sys.exit("site/studio-instruments.js is out of date. Run scripts/build-site-instruments.py.")
        print("PASS the site's instrument files fit together")
        return
    if not options.catalog:
        STUDIO.mkdir(parents=True, exist_ok=True)
        write_reference()
        build_engine()
        copy_recordings(options.tines)
    SCRIPT.write_text(with_generated(text))


if __name__ == "__main__":
    main()
