# SPDX-License-Identifier: GPL-3.0-or-later
"""An installer must install the code of the worktree it runs in.

Every worktree builds into one folder, and Cargo takes a file older than the
last build as unchanged, even if another worktree made that build. A stand-in
for Cargo looks at the files here and stops the installation.
"""

import os
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]


class OwnCodeTests(unittest.TestCase):
    def installs_its_own_code(self, script):
        with tempfile.TemporaryDirectory() as folder:
            root, home, tools = (Path(folder, name) for name in ("checkout", "home", "tools"))
            sources = [root / "crates/daw-engine/src/lib.rs", root / "third_party/cpal/src/host/alsa/mod.rs"]
            for place in (home, tools, root / "scripts", *(source.parent for source in sources)):
                place.mkdir(parents=True)
            shutil.copy(SCRIPTS / script, root / "scripts")
            Path(root, "scripts/generate-third-party-notices.py").write_text("")
            for source in sources:
                source.write_text("")
                os.utime(source, (1_000_000_000, 1_000_000_000))
            last_build = Path(folder, "last-build")
            last_build.write_text("")
            os.utime(last_build, (time.time() - 60, time.time() - 60))
            cargo = tools / "cargo"
            cargo.write_text(f'#!/bin/sh\nfind crates third_party -name "*.rs" ! -newer "{last_build}" | sed "s/^/old /"\n'
                             'echo "cargo $1"\nexit 9\n')
            cargo.chmod(0o755)
            env = {"HOME": str(home), "PATH": f"{tools}:{os.environ['PATH']}"}

            def git(*arguments):
                command = ["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid", *arguments]
                return subprocess.run(command, cwd=root, env=env, check=True, stdout=subprocess.PIPE, text=True).stdout

            for arguments in (["init", "-q"], ["add", "."], ["commit", "-qm", "test"]):
                git(*arguments)
            done = subprocess.run(["bash", f"scripts/{script}"], cwd=root, env=env, text=True,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            self.assertEqual((done.returncode, done.stdout), (9, "cargo build\n"))
            self.assertEqual(git("status", "--porcelain"), "", "the worktree stays clean")

    def test_the_installer(self):
        self.installs_its_own_code("install-rusty-local.sh")

    def test_the_preview_installer(self):
        self.installs_its_own_code("install-rusty-factory-preview.sh")


if __name__ == "__main__":
    unittest.main()
