# SPDX-License-Identifier: GPL-3.0-or-later
"""Check the homepage and manual for new axe WCAG A/AA violations."""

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
# The drum rack puts the printed keyboard shortcut and the pad name inside the
# button, while its accessible name contains only the pad name. Keep the known
# name mismatches scoped to these buttons until the rack's labels are updated.
KNOWN_PAD_NAMES = {
    "Kick", "Rim", "Snare", "Snare B", "Low Tom", "Closed Hat",
    "Pedal Hat", "High Tom", "Open Hat",
}
KNOWN_PAD_TARGETS = [[f'button[aria-label="{name} pad"]'] for name in KNOWN_PAD_NAMES]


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
            for path in ("/", "/manual/"):
                response = page.goto(address + path)
                assert response is not None and response.ok, f"Could not load {path}"
                expect(page.locator("[data-fx] canvas")).to_have_count(6)
                if path == "/":
                    expect(page.locator("#pads button")).to_have_count(16)
                page.evaluate("document.fonts.ready.then(() => undefined)")
                page.add_script_tag(path=axe_script)
                result = page.evaluate(
                    "(tags) => axe.run({runOnly: {type: 'tag', values: tags}})",
                    WCAG_TAGS,
                )
                known = 0
                before = len(failures)
                for violation in result["violations"]:
                    rule = violation["id"]
                    for node in violation["nodes"]:
                        target = node["target"]
                        if (
                            path == "/"
                            and rule == "label-content-name-mismatch"
                            and target in KNOWN_PAD_TARGETS
                        ):
                            known += 1
                            continue
                        failures.append(
                            f"{path} at {width}×{height} {rule}: {target!r}\n"
                            f"{node['failureSummary']}\n{violation['helpUrl']}"
                        )
                print(f"{path} at {width}×{height}: {len(failures) - before} new, {known} known violations")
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
