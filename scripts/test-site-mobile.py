"""Browser acceptance for the continuous horizontal drum timeline."""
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
        expect(page.locator("#seq .step:visible")).to_have_count(128)
        expect(page.locator("#seq .seq-count")).to_have_count(16)
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1"), f"page overflow at {width}"
        first = page.get_by_role("button", name="Kick step 1", exact=True)
        last = page.get_by_role("button", name="Kick step 16", exact=True)
        # The #play anchor scrolls smoothly. Compare all five rectangles in one frame.
        kick_start, kick_end, snare_start, pads, seq = page.evaluate("""() => [
            '[aria-label="Kick step 1"]', '[aria-label="Kick step 16"]',
            '[aria-label="Snare step 1"]', '#pads', '#seq'
        ].map(selector => document.querySelector(selector).getBoundingClientRect().toJSON())""")
        assert kick_start["width"] >= 43.9 and kick_start["height"] >= 43.9
        assert abs(kick_start["y"] - kick_end["y"]) < 1 and kick_end["x"] > kick_start["x"]
        assert abs(kick_start["x"] - snare_start["x"]) < 1 and snare_start["y"] > kick_start["y"]
        assert pads["y"] < seq["y"]
        page.locator("#clearBtn").click()
        first.tap() if mobile else first.click()
        expect(first).to_have_attribute("aria-pressed", "true")
        scroller = page.locator("#seqScroll")
        scroller.evaluate("(el) => el.scrollLeft = el.scrollWidth")
        last.tap() if mobile else last.click()
        expect(last).to_have_attribute("aria-pressed", "true")
        scroller.evaluate("(el) => el.scrollLeft = 0")
        expect(first).to_have_attribute("aria-pressed", "true")
        expect(last).to_have_attribute("aria-pressed", "true")
        page.locator("#presetBtn").click()
        page.locator("#bpm").focus()
        page.keyboard.press("End")
        expect(page.locator("#bpmOut")).to_have_text("160")
        page.locator("#swing").focus()
        page.keyboard.press("End")
        expect(page.locator("#swingOut")).to_have_text("75%")
        page.locator("#seqFollow").click()
        expect(page.locator("#seqFollow")).to_have_attribute("aria-pressed", "true")
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("■ STOP", timeout=20000)
        expect(page.locator("#seq .step.play").first).to_be_attached(timeout=10000)
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("▶ PLAY")
        assert not errors, errors
        scroller.evaluate("(el) => el.scrollLeft = 0")
        page.locator(".device").screenshot(path=str(out / f"sequencer-{width}.png"))
        page.close()
    browser.close()
