import importlib.util
import tempfile
import unittest
from pathlib import Path


spec = importlib.util.spec_from_file_location(
    "filter_devskim_sarif", Path(__file__).resolve().parents[1] / "filter-devskim-sarif.py"
)
filter_module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(filter_module)


def finding(rule, path, line_number, snippet):
    return {
        "ruleId": rule,
        "locations": [{
            "physicalLocation": {
                "artifactLocation": {"uri": path},
                "region": {"startLine": line_number, "snippet": {"text": snippet}},
            }
        }],
    }


class FilterDevSkimSarifTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name)

    def write(self, path, contents):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(contents, encoding="utf-8")

    def filter(self, *results, tool="devskim"):
        run = {"tool": {"driver": {"name": tool}}, "results": list(results)}
        removed = filter_module.filter_results({"runs": [run]}, self.root)
        return removed, run["results"]

    def test_only_reviewed_metadata_is_omitted(self):
        path = "CONTENT_SOURCES.json"
        digest = "a1" * 20
        quoted = f'"{digest}"'
        self.write(path, f'{{\n  "commit": {quoted},\n  "token": {quoted}\n}}\n')
        self.write("other.json", f'{{\n  "commit": {quoted}\n}}\n')
        approved = finding("DS173237", path, 2, quoted)
        retained = [
            finding("DS173237", path, 3, quoted),
            finding("DS173237", "other.json", 2, quoted),
            finding("DS173237", path, 2, f'"{"b2" * 20}"'),
            finding("DS173237", path, 20, quoted),
            finding("OTHER", path, 2, quoted),
        ]
        self.assertEqual(self.filter(approved, *retained), ({"DS173237": 1}, retained))
        self.assertEqual(self.filter(approved, tool="CodeQL"), ({}, [approved]))

    def test_comment_findings_are_omitted_only_in_vendored_sources(self):
        vendored = [
            finding("DS176209", "third_party/cpal/src/lib.rs", 1, "TODO"),  # DevSkim: ignore DS176209 - test text
            finding("DS176209", "crates/daw-stretch/vendor/signalsmith-stretch.h", 1, "TODO"),  # DevSkim: ignore DS176209 - test text
        ]
        retained = [
            finding("DS176209", "crates/daw-core/src/lib.rs", 1, "TODO"),  # DevSkim: ignore DS176209 - test text
            finding("DS176209", "third_party/../crates/daw-core/src/lib.rs", 1, "TODO"),  # DevSkim: ignore DS176209 - test text
            finding("DS154189", "third_party/cpal/src/lib.rs", 1, "strcpy"),
        ]
        self.assertEqual(self.filter(*vendored, *retained), ({"DS176209": 2}, retained))

    def test_vendored_copy_exception_requires_the_reviewed_line(self):
        path = "crates/daw-stretch/vendor/signalsmith-linear/fft.h"
        reviewed = sorted(filter_module.VENDORED_LINES[path])[0]
        self.write(path, f"\t{reviewed}\n\tstd::memcpy(a, b, n);\n")
        approved = finding("DS121708", path, 1, "memcpy(")
        retained = [
            finding("DS121708", path, 2, "memcpy("),
            finding("DS173237", path, 1, "memcpy("),
        ]
        self.assertEqual(self.filter(approved, *retained), ({"DS121708": 1}, retained))

    def test_checksum_findings_are_omitted_only_in_the_flac_reader(self):
        reader = "third_party/symphonia/core/src/checksum/mod.rs"
        reviewed = [finding("DS126858", reader, 1, "x"), finding("DS109733", reader, 1, "x")]
        retained = [
            finding("DS126858", "third_party/symphonia/core/src/io/mod.rs", 1, "x"),
            finding("DS126858", "third_party/cpal/src/lib.rs", 1, "x"),
            finding("DS109733", "crates/daw-core/src/project.rs", 1, "x"),
            finding("DS154189", reader, 1, "x"),
        ]
        expected = {"DS126858": 1, "DS109733": 1}
        self.assertEqual(self.filter(*reviewed, *retained), (expected, retained))

    def test_license_exception_requires_a_public_commit_permalink(self):
        path = "CONTENT_SOURCES.json"
        url = "https://github.com/" + "owner/repo/blob/" + "a1" * 20
        self.write(path, f'{{\n  "license_evidence": "{url}/LICENSE?token=sample"\n}}\n')
        result = finding("DS117838", path, 2, f'license_evidence": "{url}')
        self.assertEqual(self.filter(result), ({}, [result]))
        self.write(path, f'{{\n  "license_evidence": "{url}/LICENSE"\n}}\n')
        self.assertEqual(self.filter(result), ({"DS117838": 1}, []))

    def test_lv2_exception_requires_a_namespace_constant(self):
        path = filter_module.LV2_BINDINGS
        host = "http://" + "lv2plug.in"
        uri = host + "/ns/ext/atom#URID"
        self.write(path, f'pub const LV2_ATOM__URID: &str =\n    "{uri}";\nfetch("{uri}");\n')
        namespace = finding("DS137138", path, 2, host)
        request = finding("DS137138", path, 3, host)
        self.assertEqual(self.filter(namespace, request), ({"DS137138": 1}, [request]))


if __name__ == "__main__":
    unittest.main()
