# SPDX-License-Identifier: GPL-3.0-or-later
"""A change may lower the source layout limits, never raise them."""

import importlib.util
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("check_limits", SCRIPTS / "check-limits.py")
limits = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(limits)

BASE = """LIMIT = 2500
TEST_LIMIT = 4500
LONG_FILES = {"a.rs": 4000}
MAY_WAIT = {"a.rs": 1}
STUDIO_FIELDS = 266
STUDIO_DIRTY = 163
SAFETY_WINDOW = 5
UNSAFE_UNDOCUMENTED = {"a.rs": 2}
"""


class CheckLimitsTests(unittest.TestCase):
    def raised(self, old, new):
        self.assertIn(old, BASE)
        return limits.raised(BASE, BASE.replace(old, new))

    def test_accepts_no_change_and_lower_limits(self):
        self.assertEqual(limits.raised(BASE, BASE), [])
        for old, new in [("2500", "2000"), ('{"a.rs": 4000}', "{}"), ("266", "200"), ('{"a.rs": 2}', '{"a.rs": 1}')]:
            self.assertEqual(self.raised(old, new), [], (old, new))

    def test_reports_each_raised_limit(self):
        for old, new, name in [
            ("LIMIT = 2500\nTEST", "LIMIT = 2501\nTEST", "LIMIT"),
            ("4500", "4600", "TEST_LIMIT"),
            ('{"a.rs": 4000}', '{"a.rs": 4100}', "LONG_FILES"),
            ('{"a.rs": 4000}', '{"a.rs": 4000, "b.rs": 2600}', "b.rs"),
            ('{"a.rs": 1}', '{"a.rs": 1, "b.rs": 1}', "MAY_WAIT"),
            ("266", "267", "STUDIO_FIELDS"),
            ("163", "164", "STUDIO_DIRTY"),
            ("SAFETY_WINDOW = 5", "SAFETY_WINDOW = 50", "SAFETY_WINDOW"),
            ('{"a.rs": 2}', '{"a.rs": 3}', "UNSAFE_UNDOCUMENTED"),
        ]:
            found = self.raised(old, new)
            self.assertEqual(len(found), 1, (old, new, found))
            self.assertIn(name, found[0])

    def test_accepts_a_new_long_file_entry_that_is_no_looser_than_the_default(self):
        self.assertEqual(self.raised('{"a.rs": 4000}', '{"a.rs": 4000, "b.rs": 2500}'), [])

    def test_reports_a_limit_it_cannot_read_or_that_is_changed_later(self):
        for extra in ['STUDIO_FIELDS += 100\n', 'STUDIO_FIELDS = 999\n', 'LONG_FILES["b.rs"] = 9000\n', 'LONG_FILES.update({"b.rs": 9000})\n']:
            self.assertTrue(limits.raised(BASE, BASE + extra), extra)
        self.assertTrue(self.raised("STUDIO_FIELDS = 266", "STUDIO_FIELDS = 133 * 3"))
        self.assertTrue(self.raised("STUDIO_DIRTY = 163\n", ""))

    def test_a_name_containing_tests_is_not_a_test_file(self):
        self.assertTrue(self.raised('{"a.rs": 4000}', '{"a.rs": 4000, "src/contests.rs": 4500}'))
        for name in ["src/a_tests.rs", "crate/tests/a.rs", "src/tests.rs"]:
            self.assertEqual(self.raised('{"a.rs": 4000}', '{"a.rs": 4000, "%s": 4500}' % name), [], name)

    def test_reports_writes_through_another_name(self):
        for extra in ['t = LONG_FILES\nt["b.rs"] = 99999\n', '(t := LONG_FILES)\n', 'for t in [LONG_FILES]:\n    pass\n', 'def f(t=LONG_FILES):\n    pass\n', 'take(MAY_WAIT)\n', 'globals()["STUDIO_FIELDS"] = 999\n']:
            self.assertTrue(limits.raised(BASE, BASE + extra), extra)

    def test_reads_the_real_script(self):
        real = (SCRIPTS / "check-source-layout.py").read_text()
        self.assertEqual(limits.raised(real, real), [])


if __name__ == "__main__":
    unittest.main()
