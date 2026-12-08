"""Browser acceptance for the public tour; requires Playwright and a local HTTP server."""
from pathlib import Path
import os
from playwright.sync_api import sync_playwright, expect

out = Path("/tmp/rusty-site-checks")
out.mkdir(exist_ok=True)
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.environ["CHROME_BIN"], args=["--no-sandbox"])
    for width, height in [(320, 568), (390, 844), (844, 390), (768, 1024), (1280, 900)]:
        mobile = width <= 900
        page = browser.new_page(viewport={"width": width, "height": height}, is_mobile=mobile, has_touch=mobile)
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.goto("http://127.0.0.1:8765/#play")
        steps = page.locator("#seq .step")
        expect(steps).to_have_count(128)
        expect(page.locator("#seq .step:visible")).to_have_count(32 if mobile else 128)
        if mobile:
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1"), f"page overflow at {width}"
            assert page.locator(".step:visible").first.bounding_box()["width"] >= 43.9
            assert page.locator(".step:visible").first.bounding_box()["height"] >= 43.9
        page.locator("#clearBtn").click()
        first = page.get_by_role("button", name="Kick step 1", exact=True)
        if mobile:
            first.tap()
        else:
            first.click()
        expect(first).to_have_attribute("aria-pressed", "true")
        if mobile:
            page.get_by_role("button", name="Edit steps 13 to 16").tap()
        last = page.get_by_role("button", name="Kick step 16", exact=True)
        if mobile:
            last.tap()
            page.get_by_role("button", name="Edit steps 1 to 4").tap()
        else:
            last.click()
        expect(first).to_have_attribute("aria-pressed", "true")
        expect(last).to_have_attribute("aria-pressed", "true")
        page.locator("#presetBtn").click()
        page.locator("#bpm").fill("140")
        expect(page.locator("#bpmOut")).to_have_text("140")
        page.locator("#swing").fill("65")
        expect(page.locator("#swingOut")).to_have_text("65%")
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("■ STOP", timeout=20000)
        expect(page.locator("#seq .step.play").first).to_be_attached(timeout=10000)
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("▶ PLAY")
        assert not errors, errors
        page.locator(".device").screenshot(path=str(out / f"sequencer-{width}.png"))
        page.close()
    browser.close()
