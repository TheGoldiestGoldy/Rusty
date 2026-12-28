#!/usr/bin/env python3
"""Omit reviewed DevSkim false positives before uploading results to GitHub."""

import argparse
import json
import re
from collections import Counter
from functools import cache
from pathlib import Path


# Generated provenance and evidence files with known revision and checksum fields.
# The two legacy field names are matched as text for provenance review.
PROVENANCE_FIELDS = {
    "CONTENT_SOURCES.json": {"commit": (40,), "sha1": (40,)},  # DevSkim: ignore DS126858
    "docs/catalogue/recorded-catalogue-v1.json": {
        "revision": (40, 64),
        "revision_or_archive_sha256": (40, 64),
        "supported_opcodes_sha256": (64,),
        "rules_sha256": (64,),
        "pack_json_sha256": (64,),
        "index_json_sha256": (64,),
    },
    "docs/catalogue/recorded-baseline-v1.json": {
        "revision": (40, 64),
        "catalogue_rules_sha256": (64,),
        "pack_json_sha256": (64,),
        "index_json_sha256": (64,),
    },
    "docs/catalogue/recorded-acceptance-v1.json": {
        "tool_revision": (40,),
        "evidence_sha256": (64,),
        "catalogue_sha256": (64,),
    },
    "docs/catalogue/sfz-check-evidence.json": {
        "tool_revision": (40,),
        "catalogue_rules_sha256": (64,),
    },
    "third_party/vst3-host/.cargo_vcs_info.json": {"sha1": (40,)},  # DevSkim: ignore DS126858
}
SNAPSHOT = "docs/source-snapshot-sha256.json"
JSON_FIELD = re.compile(r'\s*"(?P<key>[^"\\]+)":\s*"(?P<value>[^"\\]+)",?\s*')
PUBLIC_LICENSE = re.compile(r"https://github\.com/[\w.-]+/[\w.-]+/blob/[0-9a-f]{40}/LICENSE")
LV2_DECLARATION = re.compile(
    r'pub const LV2_[A-Z0-9_]+: &str =\s*"http://lv2plug\.in/ns/'  # DevSkim: ignore DS137138
    r'(?:ext/[a-z-]+|lv2core)#[A-Za-z0-9]+";'
)

# These literals identify local LV2 plug-ins in tests or the SVG DOM namespace.
# The identifier strings are part of those interfaces and are never fetched.
URI_LINES = {
    "crates/daw-core/src/preset.rs": {
        'class_id: "http://example.com/plugin".into(),',  # DevSkim: ignore DS137138
    },
    "crates/daw-ui/src/studio_live_clap_tests.rs": {
        '"http://lsp-plug.in/plugins/lv2/compressor_stereo",',  # DevSkim: ignore DS137138
        '"http://gareus.org/oss/lv2/dpl#stereo",',  # DevSkim: ignore DS137138
    },
    "site/drums.js": {
        'const SVG = "http://www.w3.org/2000/svg";',  # DevSkim: ignore DS137138
    },
    "site/manual/manual.js": {
        'const SVG = "http://www.w3.org/2000/svg";',  # DevSkim: ignore DS137138
    },
}
LV2_BINDINGS = "crates/daw-plugin-host/src/lv2_sys.rs"

# Third-party sources keep their own comments, so exceptions for them live here.
# DS176209 only reports reminder comments, which are not a security risk.
# It is hidden for the whole folder, including files with a RUSTY-PATCH.md.
VENDORED = ("third_party/", "crates/daw-stretch/vendor/")
COMMENT_RULE = "DS176209"
# Reviewed copies: both buffers hold hSize complex values.
VENDORED_LINES = {
    "crates/daw-stretch/vendor/signalsmith-linear/fft.h": {
        "std::memcpy(static_cast<void *>(tmpTime.data()), static_cast<const void *>(time), sizeof(Complex)*hSize);",
        "std::memcpy(static_cast<void *>(time), static_cast<const void *>(tmpTime.data()), sizeof(Complex)*hSize);",
    },
}
# A FLAC file holds an MD5 checksum of its own samples, to notice damage. It protects no secret.
# These rules report the name wherever it stands, so the files of Symphonia that have it are listed.
CHECKSUM_RULES = {"DS109733", "DS126858"}
CHECKSUM_FILES = {
    "third_party/symphonia/core/src/checksum/md5.rs",  # DevSkim: ignore DS126858
    "third_party/symphonia/core/src/checksum/mod.rs",
    "third_party/symphonia/core/src/codecs.rs",
    "third_party/symphonia/format-isomp4/src/atoms/flac.rs",
}


def reviewed_metadata(rule, path, line, snippet):
    field = JSON_FIELD.fullmatch(line)
    if not field:
        return False

    key, value = field["key"], field["value"]
    if rule == "DS117838":
        return (
            path == "CONTENT_SOURCES.json"
            and key == "license_evidence"
            and PUBLIC_LICENSE.fullmatch(value) is not None
            and snippet == f'{key}": "{value.removesuffix("/LICENSE")}'
        )

    lengths = PROVENANCE_FIELDS.get(path, {}).get(key, ())
    if path == SNAPSHOT and (key.startswith("crates/") or key in {"Cargo.toml", "Cargo.lock"}):
        lengths = (64,)
    return (
        len(value) in lengths
        and re.fullmatch(r"[a-f0-9]+", value) is not None
        and snippet == f'"{value}"'
    )


def filter_results(sarif, root):
    @cache
    def source_lines(path):
        try:
            return (root / path).read_text(encoding="utf-8").split("\n")
        except (OSError, UnicodeError):
            return []

    def is_reviewed(result):
        rule = result.get("ruleId")
        if rule not in {"DS117838", "DS173237", "DS137138", "DS121708", COMMENT_RULE} | CHECKSUM_RULES:
            return False
        locations = result.get("locations", [])
        if len(locations) != 1:
            return False
        location = locations[0].get("physicalLocation", {})
        path = location.get("artifactLocation", {}).get("uri")
        if rule == COMMENT_RULE:
            return isinstance(path, str) and path.startswith(VENDORED) and ".." not in path
        if rule in CHECKSUM_RULES:
            return path in CHECKSUM_FILES
        if (
            path not in PROVENANCE_FIELDS
            and path not in VENDORED_LINES
            and path not in URI_LINES
            and path not in {SNAPSHOT, LV2_BINDINGS}
        ):
            return False

        region = location.get("region", {})
        line_number = region.get("startLine", 0)
        lines = source_lines(path)
        if not 1 <= line_number <= len(lines) or region.get("endLine", line_number) != line_number:
            return False
        line = lines[line_number - 1]
        snippet = region.get("snippet", {}).get("text", "")
        if not snippet or snippet not in line:
            return False

        if rule == "DS121708":
            return line.strip() in VENDORED_LINES.get(path, ())
        if rule != "DS137138":
            return reviewed_metadata(rule, path, line, snippet)

        if not snippet.startswith("http://"):
            return False
        if path == LV2_BINDINGS:
            declaration = line.strip()
            if declaration.startswith('"') and line_number > 1:
                declaration = lines[line_number - 2].strip() + " " + declaration
            return LV2_DECLARATION.fullmatch(declaration) is not None
        return line.strip() in URI_LINES.get(path, ())

    removed = Counter()
    for run in sarif["runs"]:
        if run["tool"]["driver"]["name"].lower() != "devskim":
            continue
        kept = []
        for result in run["results"]:
            if is_reviewed(result):
                removed[result["ruleId"]] += 1
            else:
                kept.append(result)
        run["results"] = kept
    return removed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    args = parser.parse_args()
    sarif = json.loads(args.input.read_text(encoding="utf-8-sig"))
    removed = filter_results(sarif, args.root)
    args.output.write_text(json.dumps(sarif) + "\n", encoding="utf-8")
    print(f"Reviewed DevSkim false positives omitted: {sum(removed.values())}")
    for rule, count in sorted(removed.items()):
        print(f"  {rule}: {count}")


if __name__ == "__main__":
    main()
