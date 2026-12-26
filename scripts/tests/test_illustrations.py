# SPDX-License-Identifier: GPL-3.0-or-later
"""Check the two copies that visitors see before and after the Pages build."""
import re
import shutil
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET
from math import ceil, floor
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

    @unittest.skipUnless(shutil.which("pdfinfo") and shutil.which("pdftotext"),
                         "needs Poppler")
    def test_print_points_to_the_interactive_lab(self):
        html = (MANUAL / "index.html").read_text()
        self.assertIn('id="knob-lab"', html)
        pdf = MANUAL / "rusty-manual.pdf"
        links = subprocess.check_output(["pdfinfo", "-url", pdf], text=True)
        self.assertIn("https://thegoldiestgoldy.github.io/Rusty/manual/#knob-lab", links)
        text = subprocess.check_output(["pdftotext", pdf, "-"], text=True)
        self.assertNotIn("Try the four below", " ".join(text.split()))

    @unittest.skipUnless(shutil.which("pdftoppm"), "needs Poppler")
    def test_every_download_page_has_a_dark_background(self):
        for name, count in (("rusty-manual", 17), ("rusty-architecture-explainer", 51)):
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

    @unittest.skipUnless(shutil.which("pdftoppm") and shutil.which("pdftotext"),
                         "needs Poppler")
    def test_explainer_download_is_legible_on_dark_print(self):
        pdf = MANUAL / "rusty-manual.pdf"
        arguments = ["-f", "17", "-l", "17"]
        positions = ET.fromstring(subprocess.check_output(
            ["pdftotext", *arguments, "-bbox-layout", pdf, "-"]
        ))
        link = next(
            line for line in positions.iterfind(".//{*}line")
            if " ".join(word.text for word in line) == "download the explainer (pdf)"
        )
        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder) / "link"
            subprocess.run([
                "pdftoppm", *arguments, "-r", "72", "-gray", "-singlefile", pdf, output
            ], check=True)
            _, dimensions, _, pixels = output.with_suffix(".pgm").read_bytes().split(b"\n", 3)
        width, _ = map(int, dimensions.split())
        left, top = (floor(float(link.get(key))) for key in ("xMin", "yMin"))
        right, bottom = (ceil(float(link.get(key))) for key in ("xMax", "yMax"))
        link_pixels = b"".join(pixels[row * width + left:row * width + right]
                               for row in range(top, bottom))
        self.assertGreater(max(link_pixels) - min(link_pixels), 95)
