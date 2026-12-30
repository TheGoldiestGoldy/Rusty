# SPDX-License-Identifier: GPL-3.0-or-later
"""Check the homepage and manual for axe WCAG A/AA violations."""

import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import IPv4Address
import os
from pathlib import Path
from socket import INADDR_LOOPBACK
from threading import Thread
from urllib.parse import urlunsplit

from playwright.sync_api import expect, sync_playwright


SITE = Path(__file__).resolve().parents[1] / "site"
VIEWPORTS = [(1280, 900), (390, 844)]
WCAG_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]


class SiteHandler(SimpleHTTPRequestHandler):
    def log_message(self, _format, *_args):
        pass


def check_site(address, axe_script):
    failures = []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ["CHROME_BIN"])
        for width, height in VIEWPORTS:
            page = browser.new_page(
                viewport={"width": width, "height": height},
                is_mobile=width < 900,
                has_touch=width < 900,
                reduced_motion="reduce",
            )
            for path in ("/", "/manual/", "/#studio"):
                response = page.goto(address + path)
                assert response is not None and response.ok, f"Could not load {path}"
                expect(page.locator("[data-fx] canvas")).to_have_count(6)
                if path == "/":
                    expect(page.locator("#pads button")).to_have_count(16)
                if path == "/#studio":
                    page.locator('.studio-cell[data-track="chords"][data-section="intro"]').click()
                    if width < 900:
                        page.locator('[data-studio-view="notes"]').click()
                    expect(page.locator("#studioChordBank")).to_be_visible()
                    page.locator("#studioScaleRoot").select_option("5")
                    page.locator("#studioScaleMode").select_option("NaturalMinor")
                page.evaluate("document.fonts.ready.then(() => undefined)")
                page.add_script_tag(path=axe_script)
                result = page.evaluate(
                    "([target, tags]) => axe.run(target ? document.querySelector(target) : document, {runOnly: {type: 'tag', values: tags}})",
                    ["#studioNotes" if path == "/#studio" else None, WCAG_TAGS],
                )
                before = len(failures)
                for violation in result["violations"]:
                    rule = violation["id"]
                    for node in violation["nodes"]:
                        target = node["target"]
                        failures.append(
                            f"{path} at {width}×{height} {rule}: {target!r}\n"
                            f"{node['failureSummary']}\n{violation['helpUrl']}"
                        )
                print(f"{path} at {width}×{height}: {len(failures) - before} violations")
            page.close()
        browser.close()
    if failures:
        raise SystemExit("\n\n".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("axe_script", type=Path)
    args = parser.parse_args()
    handler = partial(SiteHandler, directory=SITE)
    with ThreadingHTTPServer((str(IPv4Address(INADDR_LOOPBACK)), 0), handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        host, port = server.server_address
        try:
            address = urlunsplit(("http", f"{host}:{port}", "", "", ""))
            check_site(address, args.axe_script.resolve())
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
