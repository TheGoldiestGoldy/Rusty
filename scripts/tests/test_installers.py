# SPDX-License-Identifier: GPL-3.0-or-later
"""An installer must install the code of the worktree it runs in.

Every worktree builds into one folder, and Cargo takes a file older than the
last build as unchanged, even if another worktree made that build. A stand-in
for Cargo looks at the files here and stops the installation.
"""

import fcntl
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
INSTALLERS = {"install-rusty-local.sh": "rusty", "install-rusty-factory-preview.sh": "rusty-factory-preview"}


class OwnCodeTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root, self.home, tools = (Path(folder.name, name) for name in ("checkout", "home", "tools"))
        self.sources = [self.root / "crates/daw-engine/src/lib.rs", self.root / "third_party/cpal/src/host/alsa/mod.rs"]
        for place in (self.home, tools, self.root / "scripts", *(source.parent for source in self.sources)):
            place.mkdir(parents=True)
        for script in INSTALLERS:
            shutil.copy(SCRIPTS / script, self.root / "scripts")
        Path(self.root, "scripts/generate-third-party-notices.py").write_text("")
        for source in self.sources:
            source.write_text("")
        self.make_the_sources_old()
        last_build = Path(folder.name, "last-build")
        last_build.write_text("")
        os.utime(last_build, (time.time() - 60, time.time() - 60))
        cargo = tools / "cargo"
        cargo.write_text(f'#!/bin/sh\nfind crates third_party -name "*.rs" ! -newer "{last_build}" | sed "s/^/old /"\n'
                         'echo "cargo $1"\nexit 9\n')
        cargo.chmod(0o755)
        self.env = {"HOME": str(self.home), "PATH": f"{tools}:{os.environ['PATH']}"}
        for arguments in (["init", "-q"], ["add", "."], ["commit", "-qm", "test"]):
            self.git(*arguments)

    def make_the_sources_old(self):
        for source in self.sources:
            os.utime(source, (1_000_000_000, 1_000_000_000))

    def git(self, *arguments):
        command = ["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid", *arguments]
        return subprocess.run(command, cwd=self.root, env=self.env, check=True, stdout=subprocess.PIPE, text=True).stdout

    def install(self, script):
        return subprocess.Popen(["bash", f"scripts/{script}"], cwd=self.root, env=self.env, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def installs_its_own_code(self, script):
        installer = self.install(script)
        printed, _ = installer.communicate(timeout=60)
        self.assertEqual((installer.returncode, printed), (9, "cargo build\n"))
        self.assertEqual(self.git("status", "--porcelain"), "", "the worktree stays clean")

    def test_the_installer(self):
        self.installs_its_own_code("install-rusty-local.sh")

    def test_the_preview_installer(self):
        self.installs_its_own_code("install-rusty-factory-preview.sh")

    def test_only_one_installer_builds_at_a_time(self):
        # Files that get their new time during another build look old after it,
        # so the wait comes first.
        for script, prefix in INSTALLERS.items():
            with self.subTest(script):
                self.make_the_sources_old()
                versions = self.home / ".local/opt" / prefix / "versions"
                versions.mkdir(parents=True)
                other = os.open(versions, os.O_RDONLY)
                try:
                    fcntl.flock(other, fcntl.LOCK_EX)
                    installer = self.install(script)
                    with self.assertRaises(subprocess.TimeoutExpired, msg="it must wait for the other one"):
                        installer.communicate(timeout=1)
                    self.assertEqual({source.stat().st_mtime for source in self.sources}, {1_000_000_000})
                finally:
                    os.close(other)
                printed, _ = installer.communicate(timeout=60)
                self.assertEqual((installer.returncode, printed), (9, "cargo build\n"))


if __name__ == "__main__":
    unittest.main()
