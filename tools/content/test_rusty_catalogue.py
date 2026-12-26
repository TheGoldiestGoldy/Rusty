# SPDX-License-Identifier: GPL-3.0-or-later
"""Fixture tests for rusty_catalogue.py. Tiny original fixtures only:
    python3 -I -m unittest discover -s tools/content -p 'test_rusty_catalogue.py'
"""

import json
import sys
import tempfile
import unittest
import wave
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rusty_catalogue as rc  # noqa: E402

RULES = {
    "packs": {
        "toy": {
            "recording_kind": "recorded_acoustic",
            "evidence": "fixture",
            "rules": [
                {"match": "^synth/", "family": "unclassified", "recording_kind": "synthetic", "instrument": "Toy Synth"},
                {"match": "^keys/", "family": "piano_keys"},
            ],
        }
    },
    "packs_without_instruments": {"empty": "fixture pack with kits only"},
}

SFZ_KEYS = """<control>
default_path=Samples\\
<global>
ampeg_release=0.3
<group>
trigger=attack
<region> sample=a one.wav lokey=c3 hikey=e3 pitch_keycenter=d3 lovel=1 hivel=63 seq_length=2 seq_position=1
<region> sample=a one.wav lokey=c3 hikey=e3 pitch_keycenter=d3 lovel=64 hivel=127 seq_length=2 seq_position=2
<region> sample=gone.wav key=60 cutoff=900 sw_last=24
<region> sample=*sine key=61
"""


def write_wav(path: Path, frames: int = 480, channels: int = 2) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(48000)
        w.writeframes(b"\x01\x00" * frames * channels)


def make_pack(root: Path, pid: str, instruments: list[dict], skipped=None) -> Path:
    pack = root / pid
    pack.mkdir(parents=True)
    manifest = {
        "format": 1, "id": pid, "name": pid.title(), "publisher": "Fixture Author", "homepage": "https://example.invalid",
        "license": {"id": "CC0-1.0", "url": "https://creativecommons.org/publicdomain/zero/1.0/",
                    "attribution_required": False, "sharealike": False},
        "source": {"registry_id": pid, "type": "git", "url": "https://example.invalid/repo", "commit": "abc123"},
        "installed_bytes": 1, "instruments": instruments, "skipped_instruments": skipped or [],
    }
    (pack / "pack.json").write_text(json.dumps(manifest))
    (pack / "index.json").write_text(json.dumps({"format": 1, "pack": pid, "assets": []}))
    return pack


class Fixture(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name) / "content"
        pack = make_pack(self.root, "toy", [
            {"name": "Zed", "sfz": "keys/zed.sfz", "family": "Piano"},
            {"name": "Alpha", "sfz": "keys/alpha - soft.sfz", "family": "Piano"},
            {"name": "Beta", "sfz": "synth/beta.sfz", "family": "Synth"},
        ], skipped=[{"sfz": "keys/ghost.sfz", "reason": "upstream does not ship its samples"}])
        for name in ("keys/zed.sfz", "keys/alpha - soft.sfz", "synth/beta.sfz"):
            (pack / name).parent.mkdir(parents=True, exist_ok=True)
        (pack / "keys/zed.sfz").write_text(SFZ_KEYS)
        (pack / "keys/alpha - soft.sfz").write_text(SFZ_KEYS)
        (pack / "synth/beta.sfz").write_text("<region> sample=*saw key=60\n")
        write_wav(pack / "keys/Samples/a one.wav")
        make_pack(self.root, "empty", [])
        early = make_pack(self.root, "aa", [{"name": "Late path", "sfz": "zz/x.sfz"}])
        (early / "zz").mkdir()
        (early / "zz/x.sfz").write_text("<region> sample=*saw key=60\n")
        self.supported = set(rc.supported_opcodes())

    def tearDown(self):
        self._tmp.cleanup()

    def run_build(self):
        return rc.build(self.root, RULES, self.supported, {})

    def test_two_runs_are_byte_identical(self):
        self.assertEqual(rc.render(self.run_build()), rc.render(self.run_build()))

    def test_rows_sorted_by_pack_then_path(self):
        rows = [(p["pack_id"], p["sfz_path"]) for p in self.run_build()["patches"]]
        # Pack id decides first: "aa" with the latest path still precedes "toy".
        self.assertEqual(rows, [("aa", "zz/x.sfz"), ("toy", "keys/alpha - soft.sfz"),
                                ("toy", "keys/zed.sfz"), ("toy", "synth/beta.sfz")])

    def test_static_facts_for_a_mapped_patch(self):
        patch = next(p for p in self.run_build()["patches"] if p["sfz_path"] == "keys/zed.sfz")
        self.assertEqual(patch["distinct_samples"], 1)
        self.assertEqual(patch["pitch_range"], [48, 52])  # c3..e3; regions whose sample is missing or generated are not counted
        self.assertEqual(patch["velocity_layers"], 2)  # (1,63) and (64,127)
        self.assertEqual(patch["round_robin_count"], 2)
        self.assertEqual(patch["missing_samples"], ["Samples/gone.wav"])
        self.assertEqual(patch["generator_samples"], 1)
        self.assertEqual(patch["unsupported_opcodes"], ["cutoff"])
        self.assertIn("keyswitches", patch["articulations"])
        self.assertEqual(patch["installed_bytes"], 480 * 2 * 2 + 44)
        self.assertEqual(patch["decoded_bytes"], 480 * 2 * 2)  # i16, from the WAV header
        self.assertEqual(patch["qualification_status"], "unqualified")

    def test_default_path_with_backslash_and_spaces_resolve(self):
        patch = next(p for p in self.run_build()["patches"] if p["sfz_path"] == "keys/zed.sfz")
        self.assertNotIn("Samples/a one.wav", patch["missing_samples"])

    def test_classification_rules(self):
        by = {p["sfz_path"]: p for p in self.run_build()["patches"]}
        self.assertEqual(by["keys/alpha - soft.sfz"]["family"], "piano_keys")
        self.assertEqual(by["keys/alpha - soft.sfz"]["source_instrument"], "alpha")  # stem before ' - '
        self.assertEqual(by["keys/zed.sfz"]["source_instrument_id"], "toy:zed")
        self.assertEqual(by["synth/beta.sfz"]["recording_kind"], "synthetic")
        self.assertEqual(by["synth/beta.sfz"]["family"], "unclassified")

    def test_unknown_pack_is_never_classified(self):
        c = rc.classify({"packs": {}}, "nope", "x.sfz")
        self.assertEqual((c["family"], c["recording_kind"]), ("unclassified", "unknown"))

    def test_skipped_and_empty_packs_are_reported(self):
        cat = self.run_build()
        self.assertEqual(cat["skipped_instruments"][0]["sfz_path"], "keys/ghost.sfz")
        self.assertEqual(cat["packs_without_instruments"], [{"pack_id": "empty", "reason": "fixture pack with kits only"}])

    def test_distinct_instruments_not_inflated_by_variants(self):
        s = self.run_build()["summary"]
        self.assertEqual(s["patches"], 4)
        self.assertEqual(s["distinct_source_instruments"], 4)  # zed, alpha, toy-synth, late path
        self.assertEqual(s["distinct_source_instruments_recorded"], 2)  # pack "aa" has no rule: unknown

    def test_output_has_no_host_or_clock_data(self):
        text = rc.render(self.run_build())
        self.assertNotIn(str(self.root), text)
        self.assertNotIn(self._tmp.name, text)
        self.assertNotIn("built", json.loads(text))

    def test_check_mode_detects_drift(self):
        out = Path(self._tmp.name) / "cat.json"
        rules = Path(self._tmp.name) / "rules.json"
        rules.write_text(json.dumps(RULES))
        base = ["--content-dir", str(self.root), "--rules", str(rules)]
        self.assertEqual(rc.main(base + ["--out", str(out)]), 0)
        self.assertEqual(rc.main(base + ["--check", str(out)]), 0)
        (self.root / "toy/keys/zed.sfz").write_text(SFZ_KEYS + "<region> sample=a one.wav key=70\n")
        self.assertEqual(rc.main(base + ["--check", str(out)]), 1)


class RustParity(unittest.TestCase):
    """Behaviours the Rust parser has and the first scan lacked (found against rusty-sfz-check)."""

    def make(self, text, others=None):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        root = Path(self._tmp.name) / "content"
        pack = make_pack(root, "toy", [{"name": "p", "sfz": "p.sfz"}])
        (pack / "p.sfz").write_text(text)
        for name, body in (others or {}).items():
            (pack / name).write_text(body)
        write_wav(pack / "one/a.wav")
        write_wav(pack / "two/b.wav")
        return rc.build(root, RULES, set(rc.supported_opcodes()), {})["patches"][0]

    def test_default_path_changes_between_regions(self):
        patch = self.make("<control>\ndefault_path=one\\\n<region> sample=a.wav key=60\n"
                          "<control>\ndefault_path=two/\n<region> sample=b.wav key=62\n")
        self.assertEqual((patch["distinct_samples"], patch["missing_samples"]), (2, []))

    def test_regions_for_other_midi_channels_are_not_loaded(self):
        patch = self.make("<control>\ndefault_path=one/\n<region> sample=a.wav key=60 lochan=2 hichan=2\n"
                          "<region> sample=a.wav key=61\n")
        self.assertEqual(patch["regions"], 1)
        self.assertEqual(patch["regions_not_on_channel_1"], 1)
        self.assertEqual(patch["pitch_range"], [61, 61])

    def test_directives_on_one_line_and_the_sample_folder(self):
        patch = self.make("#define $E wav\n/* #include \"body.txt\"\n<region> sample=no.wav */<control> default_path=one/\n"
                          "<region> #define $K 60 lokey=59 hikey=61 #include \"body.txt\"\n"
                          "<control> default_path=two/\n<region> sample=b.$E key=62 pan_curvecc1=4 pan_curvecc2=9\n",
                          {"body.txt": "sample=a.$E pitch_keycenter=$K\n"})
        self.assertEqual((patch["distinct_samples"], patch["missing_samples"]), (2, []))
        self.assertEqual(patch["pitch_range"], [59, 62])
        self.assertEqual(patch["unsupported_opcodes"], ["pan_curvecc2"])  # its own curve
        patch = self.make("<control> default_path=$sample_dir/\n<region> sample=gone.wav\n")
        self.assertEqual(patch["missing_samples"], ["../Samples/gone.wav"])


class Parsing(unittest.TestCase):
    def test_note_names_follow_the_rust_parser(self):
        self.assertEqual(rc.parse_note("c4"), 60)
        self.assertEqual(rc.parse_note("C#-1"), 1)
        self.assertEqual(rc.parse_note("eb3"), 51)
        self.assertEqual(rc.parse_note("128"), None)

    def test_supported_list_is_read_from_the_rust_source(self):
        ops = rc.supported_opcodes()
        for name in ("sample", "lokey", "seq_length", "ampeg_release"):
            self.assertIn(name, ops)
        self.assertNotIn("cutoff", ops)

    def test_sample_names_with_spaces_and_trailing_opcodes(self):
        facts = list(rc.tokens("<region> sample=My Sample (2).wav lokey=c3 hikey=d3"))
        self.assertEqual(facts[1], ("op", ("sample", "My Sample (2).wav")))
        self.assertEqual(facts[-1], ("op", ("hikey", "d3")))


if __name__ == "__main__":
    unittest.main()
