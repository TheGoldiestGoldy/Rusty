#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Tests for the source layout guard and the module conversion."""

import importlib.util
import os
import shutil
import subprocess
import sys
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
        self.write("crates/daw-ui/src/d.rs", 'const A: u8 = include!(\n    concat!(env!("OUT_DIR"), "/a.rs"));\nconst B: &str = "include!(x)";\n')
        self.write("crates/daw-ui/src/a_tests.rs", "fn t() { c.output(); }\n")
        self.write("crates/daw-ui/src/b.rs", "// c.output()\n#[cfg(test)]\nmod tests {\n    fn t() { c.status(); }\n}\n")
        self.assertEqual(layout.problems(self.root), [])

    def test_reports_pasted_source_long_files_and_waiting(self):
        self.write("crates/daw-ui/src/a.rs", 'include!("b.rs");\n')
        self.write("crates/daw-ui/src/a2.rs", 'include! { "b.rs" }\n')
        self.write("crates/daw-core/src/b.rs", "\n" * (layout.LIMIT + 1))
        self.write("crates/daw-ui/src/c.rs", "#[cfg(test)]\nmod t {\n    fn t() {}\n}\nfn f() { Command::new(x).output(); }\n")
        found = layout.problems(self.root)
        self.assertEqual(len(found), 4, found)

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


class PortTests(unittest.TestCase):
    """An older branch meets a main that has the new layout."""

    def git(self, *arguments):
        return subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *arguments],
            cwd=self.root, capture_output=True, text=True, check=True,
        ).stdout

    def commit(self, **files):
        for name, text in files.items():
            path = self.root / {"doc": "doc.md"}.get(name, f"crates/daw-ui/src/{name}.rs")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.unlink() if text is None else path.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", "x")

    def port(self):
        return subprocess.run(
            [sys.executable, ROOT / "scripts/ui_modules.py", "port", "main"],
            cwd=self.root, capture_output=True, text=True,
            env={**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
                 "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com"},
        )

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.git("init", "-qb", "main")
        part = "fn one() -> u8 {\n    1\n}\n\nfn two() -> u8 {\n    2\n}\n"
        self.commit(main="mod studio;\nfn main() {\n    studio::run();\n}\n",
                    studio='use std::fmt;\n\ninclude!("studio_part.rs");\n\npub fn run() {\n    one();\n    two();\n}\n',
                    studio_part=part, doc="a\n")
        self.git("checkout", "-qb", "work")
        self.git("checkout", "-q", "main")
        modules.convert(self.root / "crates/daw-ui/src")
        self.commit()
        self.new = (self.root / "crates/daw-ui/src/studio_part.rs").read_text()
        self.part = part

    def test_joins_edits_from_both_sides(self):
        self.commit(studio_part=self.new.replace("    1", "    10"))
        self.git("checkout", "-q", "work")
        self.commit(studio_part=self.part.replace("    2", "    20"))
        done = self.port()
        self.assertEqual(done.returncode, 0, done.stderr)
        text = (self.root / "crates/daw-ui/src/studio_part.rs").read_text()
        self.assertIn("pub(super) fn one() -> u8 {\n    10", text)
        self.assertIn("    20", text)
        self.assertTrue((self.root / ".git/MERGE_HEAD").exists())

    def test_leaves_real_conflicts_unresolved(self):
        self.commit(studio_part=self.new.replace("    1", "    10"), doc=None)
        self.git("checkout", "-q", "work")
        self.commit(studio_part=self.part.replace("    1", "    11"), doc="a\nb\n")
        done = self.port()
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn("CONFLICT (modify/delete)", done.stdout)
        self.assertEqual(
            self.git("diff", "--name-only", "--diff-filter=U").split(),
            ["crates/daw-ui/src/studio_part.rs", "doc.md"],
        )
        with self.assertRaises(subprocess.CalledProcessError):
            self.git("commit", "-qm", "blind")
        self.git("merge", "--abort")
        self.assertEqual(self.git("status", "--porcelain"), "")


if __name__ == "__main__":
    unittest.main()
