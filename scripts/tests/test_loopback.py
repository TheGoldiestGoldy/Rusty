# SPDX-License-Identifier: GPL-3.0-or-later
"""Keep network probes local and explicit in Rust tests and their fixtures."""

import re
import unittest
from pathlib import Path


class LoopbackTests(unittest.TestCase):
    def test_no_literal_local_endpoints(self):
        root = Path(__file__).resolve().parents[2]
        endpoint = re.compile(r'"(?:127\.0\.0\.1|[lL]ocalhost|0\.0\.0\.0|\[::1?\])(?=[:"])')
        hits = []
        for path in sorted((root / "crates").glob("*/tests/**/*.rs")):
            for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                if endpoint.search(line):
                    hits.append(f"{path.relative_to(root)}:{number}")
        if hits:
            self.fail(f"Use a typed loopback address and port zero at {hits}")
