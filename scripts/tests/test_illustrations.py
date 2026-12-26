# SPDX-License-Identifier: GPL-3.0-or-later
"""Check the two copies that visitors see before and after the Pages build."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
MANUAL = ROOT / "site" / "manual"
EXPLAINER = ROOT / "docs" / "explainer"


class Illustrations(unittest.TestCase):
    def test_pages_copy_preserves_manual_pictures(self):
        for path in (EXPLAINER / "img").glob("*.jpg"):
            target = MANUAL / "img" / path.name
            if target.exists():
                with self.subTest(picture=path.name):
                    self.assertEqual(path.read_bytes(), target.read_bytes())

    def test_print_and_web_sources_have_all_pictures(self):
        for source in (EXPLAINER / "rusty.html", MANUAL / "index.html"):
            sources = re.findall(r'<img\b[^>]*\bsrc="([^"]+)"', source.read_text())
            self.assertTrue(sources)
            for image in sources:
                self.assertTrue((source.parent / image).is_file(), image)

    def test_manual_and_architecture_guide_are_separate_downloads(self):
        html = (MANUAL / "index.html").read_text()
        for filename in ("rusty-manual.pdf", "rusty-architecture-explainer.pdf"):
            self.assertTrue(f'href="{filename}"' in html, filename)
            self.assertTrue((MANUAL / filename).read_bytes().startswith(b"%PDF-"))

    @unittest.skipUnless(shutil.which("pdftoppm"), "needs Poppler")
    def test_every_download_page_has_a_dark_background(self):
        for name, count in (("rusty-manual", 15), ("rusty-architecture-explainer", 51)):
            with self.subTest(pdf=name), tempfile.TemporaryDirectory() as folder:
                subprocess.run([
                    "pdftoppm", "-scale-to", "96", "-gray",
                    MANUAL / f"{name}.pdf", Path(folder) / "page",
                ], check=True)
                pages = sorted(Path(folder).glob("*.pgm"))
                self.assertEqual(len(pages), count)
                for page in pages:
                    with self.subTest(page=page.name):
                        header, dimensions, maximum, pixels = page.read_bytes().split(b"\n", 3)
                        self.assertEqual((header, maximum), (b"P5", b"255"))
                        width, height = map(int, dimensions.split())
                        self.assertEqual(len(pixels), width * height)
                        # Even the pages with light instrument panels have dark margins.
                        self.assertLess(max(pixels[width + 1], pixels[-width - 2]), 60)
                        self.assertLess(sum(pixels) / len(pixels), 110)
