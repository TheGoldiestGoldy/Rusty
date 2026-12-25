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
        for name, count in layout.UNSAFE_UNDOCUMENTED.items():
            self.write(name, "unsafe { f() }\n" * count)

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


class UnsafeCommentTests(unittest.TestCase):
    """Every unsafe block, impl, trait or extern block needs a SAFETY comment nearby; the allowance is exact."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        for name in layout.LONG_FILES:
            self.write(name, "")
        for name, count in layout.UNSAFE_UNDOCUMENTED.items():
            self.write(name, "unsafe { f() }\n" * count)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_accepts_documented_blocks_and_ignores_comments_and_fns(self):
        self.write(
            "crates/daw-ui/src/ok.rs",
            "// SAFETY: the pointer is live.\nunsafe { f() }\n"
            "// SAFETY: owned by this value.\nunsafe impl Send for X {}\n"
            "unsafe fn g() {}\nunsafe extern \"C\" fn h() {}\n"
            "let s = \"unsafe { }\"; // unsafe { in a comment\n",
        )
        self.write("scripts/not_checked.rs", "unsafe { f() }\n")
        self.assertEqual(layout.problems(self.root), [])

    def test_reports_an_undocumented_block_and_impl(self):
        self.write("crates/daw-ui/src/bad.rs", "fn f() {\n    unsafe { g() }\n}\nunsafe impl Send for X {}\n")
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn("crates/daw-ui/src/bad.rs", found[0])
        self.assertIn("line 2, 4", found[0])

    def test_reports_an_undocumented_extern_block_and_trait(self):
        self.write(
            "crates/daw-ui/src/bad.rs",
            'unsafe extern "C" {\n    fn f();\n}\n\nunsafe extern {\n    fn g();\n}\n\npub unsafe trait Y {}\n',
        )
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn("line 1, 5, 9", found[0])

    def test_accepts_a_documented_extern_block_and_trait_and_ignores_pointer_types(self):
        self.write(
            "crates/daw-ui/src/ok.rs",
            '// SAFETY: matches the C header.\n#[link(name = "x")]\nunsafe extern "C" {\n    fn f();\n}\n'
            "// SAFETY: implementors keep the pointer live.\nunsafe trait Y {}\n"
            '\n\n\n\n\n\ntype F = Option<unsafe extern "C" fn(u32)>;\npub unsafe extern "C" fn h() {}\n',
        )
        self.assertEqual(layout.problems(self.root), [])

    def test_the_word_outside_a_comment_does_not_count(self):
        self.write("crates/daw-ui/src/bad.rs", 'let s = "SAFETY";\nunsafe { f() }\n')
        self.assertEqual(len(layout.problems(self.root)), 1)

    def test_comment_counts_only_within_the_window(self):
        window = layout.SAFETY_WINDOW
        self.write("crates/daw-ui/src/near.rs", "// SAFETY: ok.\n" + "\n" * (window - 1) + "unsafe { f() }\n")
        self.write("crates/daw-ui/src/far.rs", "// SAFETY: ok.\n" + "\n" * window + "unsafe { f() }\n")
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn("far.rs", found[0])

    def test_allowance_is_exact_in_both_directions(self):
        name = next(iter(layout.UNSAFE_UNDOCUMENTED))
        count = layout.UNSAFE_UNDOCUMENTED[name]
        self.write(name, "unsafe { f() }\n" * (count + 1))
        self.assertIn(name, layout.problems(self.root)[0])
        self.write(name, "unsafe { f() }\n" * (count - 1))
        self.assertIn("Lower its count", layout.problems(self.root)[0])

    def test_documenting_a_block_must_lower_its_count(self):
        name = next(iter(layout.UNSAFE_UNDOCUMENTED))
        count = layout.UNSAFE_UNDOCUMENTED[name]
        self.write(name, "// SAFETY: documented.\nunsafe { f() }\n" + "unsafe { f() }\n" * (count - 1))
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn("Lower its count", found[0])

    def test_reports_an_allowed_file_that_is_gone(self):
        name = next(iter(layout.UNSAFE_UNDOCUMENTED))
        (self.root / name).unlink()
        self.assertIn("is gone", layout.problems(self.root)[0])

    def test_the_real_tree_matches_its_allowance(self):
        self.assertEqual(layout.problems(ROOT), [])


class StudioRatchetTests(unittest.TestCase):
    """`Studio` may lose fields and hand-set `dirty` lines, never gain them."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        for name in layout.LONG_FILES:
            self.write(name, "")
        for name, count in layout.UNSAFE_UNDOCUMENTED.items():
            self.write(name, "unsafe { f() }\n" * count)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def studio(self, fields):
        body = "".join(f"    pub(super) f{index}: HashMap<u8, u8>,\n" for index in range(fields))
        self.write("crates/daw-ui/src/studio.rs", f"pub struct Studio {{\n{body}}}\n")

    def test_accepts_the_field_limit_and_fewer(self):
        for fields in (layout.STUDIO_FIELDS, layout.STUDIO_FIELDS - 1):
            self.studio(fields)
            self.assertEqual(layout.problems(self.root), [])

    def test_reports_one_field_too_many(self):
        self.studio(layout.STUDIO_FIELDS + 1)
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn(f"{layout.STUDIO_FIELDS + 1} fields", found[0])
        self.assertIn("its own module", found[0])

    def test_counts_each_field_once(self):
        self.write(
            "crates/daw-ui/src/studio.rs",
            "struct Other {\n    a: u8,\n}\n\npub struct Studio {\n"
            "    // note: not a field\n    /* b: u8, } */\n    #[cfg(test)]\n    a: u8,\n"
            "    pub b: Vec<(\n        std::path::PathBuf,\n        u8,\n    )>,\n"
            "    pub(crate) r#type: [u8; 2],\n}\n\nfn f() {\n    Studio {\n    a: 1,\n    };\n}\n",
        )
        self.assertEqual(layout.studio_fields(self.root), 3)

    def test_accepts_the_dirty_limit_outside_tests(self):
        mark = "    self.dirty = true;\n"
        self.write("crates/daw-ui/src/a.rs", "fn f() {\n" + mark * layout.STUDIO_DIRTY + "}\n"
                   "// self.dirty = true\nconst S: &str = \"self.dirty = true\";\n"
                   f"#[cfg(test)]\nmod tests {{\n    fn t() {{\n{mark}    }}\n}}\n")
        self.write("crates/daw-ui/src/a_tests.rs", mark)
        self.write("crates/daw-core/src/c.rs", mark)
        self.assertEqual(layout.problems(self.root), [])

    def test_reports_one_dirty_line_too_many(self):
        self.write("crates/daw-ui/src/a.rs", "self.dirty = true;\n" * layout.STUDIO_DIRTY)
        self.write("crates/daw-ui/src/b.rs", "self.dirty = true;\n")
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn(f"{layout.STUDIO_DIRTY + 1} `self.dirty = true`", found[0])

    def test_reports_a_studio_it_cannot_find(self):
        self.write("crates/daw-ui/Cargo.toml", "[package]\n")
        self.write("crates/daw-ui/src/studio.rs", "pub struct Renamed {\n    a: u8,\n}\n")
        found = layout.problems(self.root)
        self.assertEqual(len(found), 1, found)
        self.assertIn("cannot find `struct Studio`", found[0])

    def test_reports_a_studio_file_that_moved(self):
        self.write("crates/daw-ui/Cargo.toml", "[package]\n")
        (self.root / "crates/daw-ui/src/studio.rs").unlink(missing_ok=True)
        found = layout.problems(self.root)
        self.assertTrue(any("cannot find `struct Studio`" in line for line in found), found)

    def test_finds_studio_in_the_real_tree(self):
        self.assertGreater(layout.studio_fields(ROOT), 0)


if __name__ == "__main__":
    unittest.main()
