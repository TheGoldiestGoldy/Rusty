#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests for the source layout guard and the module conversion."""

import importlib.util
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / f"scripts/{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


layout = load("check-source-layout")
modules = load("ui_modules")


class SourceLayoutTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        for name in layout.LONG_FILES:
            self.write(name, "")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_accepts_generated_tables_and_waiting_in_tests(self):
        self.write("crates/daw-ui/src/a.rs", 'const A: u8 = include!(concat!(env!("OUT_DIR"), "/a.rs"));\n')
        self.write("crates/daw-ui/src/a_tests.rs", "fn t() { c.output(); }\n")
        self.write("crates/daw-ui/src/b.rs", "// c.output()\n#[cfg(test)]\nmod tests {\n    fn t() { c.status(); }\n}\n")
        self.assertEqual(layout.problems(self.root), [])

    def test_reports_pasted_source_long_files_and_waiting(self):
        self.write("crates/daw-ui/src/a.rs", 'include!("b.rs");\n')
        self.write("crates/daw-core/src/b.rs", "\n" * (layout.LIMIT + 1))
        self.write("crates/daw-ui/src/c.rs", "fn f() { Command::new(x).output(); }\n")
        found = layout.problems(self.root)
        self.assertEqual(len(found), 3, found)

    def test_reports_a_limit_for_a_missing_file(self):
        (self.root / next(iter(layout.LONG_FILES))).unlink()
        self.assertIn("is gone", layout.problems(self.root)[0])


class MaskTests(unittest.TestCase):
    def test_keeps_offsets_and_code(self):
        text = "let a = \"fn x\"; // say \"key\"\nlet b = r#\"\"mod\"\"#; let c = '\"'; fn real() {}\n"
        masked = modules.mask(text)
        self.assertEqual(len(masked), len(text))
        self.assertNotIn("fn x", masked)
        self.assertNotIn("key", masked)
        self.assertNotIn("mod", masked)
        self.assertEqual(masked.index("fn real"), text.index("fn real"))


if __name__ == "__main__":
    unittest.main()
