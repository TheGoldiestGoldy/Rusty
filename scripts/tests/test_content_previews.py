# SPDX-License-Identifier: GPL-3.0-or-later
"""The factory build must invoke the preview renderer and propagate failures."""

import argparse
import importlib.util
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("rusty_content", ROOT / "tools/content/rusty_content.py")
CONTENT = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CONTENT)


class PreviewBuildTests(unittest.TestCase):
    def test_build_renders_catalog_and_propagates_renderer_failure(self):
        with tempfile.TemporaryDirectory() as temp:
            args = argparse.Namespace(work_dir=temp + "/work", content_dir=temp + "/content", ids=[], tier=None, budget_gb=1)
            with patch.object(CONTENT, "load_registry", return_value={"sources": []}), \
                 patch.dict(os.environ, {"RUSTY_PREVIEW_RENDERER": "/test/renderer"}), \
                 patch.object(CONTENT.subprocess, "run", side_effect=subprocess.CalledProcessError(1, "renderer")) as run:
                with self.assertRaises(subprocess.CalledProcessError):
                    CONTENT.cmd_build(args)
            run.assert_called_once_with(
                ["/test/renderer", "--root", args.content_dir, "--set", "all", "--yes"],
                cwd=ROOT, check=True,
            )


if __name__ == "__main__":
    unittest.main()
