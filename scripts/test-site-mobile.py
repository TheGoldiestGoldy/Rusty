"""Browser acceptance for the continuous horizontal drum timeline."""
from pathlib import Path
import os
from playwright.sync_api import sync_playwright, expect

out = Path(os.environ.get("RUSTY_SITE_SCREENSHOTS", "/tmp/rusty-site-checks"))
url = os.environ.get("RUSTY_SITE_URL", "http://127.0.0.1:8765")
out.mkdir(exist_ok=True)
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.environ["CHROME_BIN"], args=["--no-sandbox"])
    for width, height in [(320, 568), (390, 844), (844, 390), (768, 1024), (1280, 900)]:
        mobile = width <= 900
        page = browser.new_page(viewport={"width": width, "height": height}, is_mobile=mobile, has_touch=mobile)
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.goto(f"{url}/#play")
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
        page.locator("#meter").select_option("6/8")
        expect(page.locator("#seq .seq-count")).to_have_count(12)
        expect(page.locator("#seq .seq-count.beat")).to_have_count(6)
        expect(page.locator("#seq .seq-count.group")).to_have_count(2)
        expect(first).to_have_attribute("aria-pressed", "true")
        page.locator("#meter").select_option("4/4")
        expect(last).to_have_attribute("aria-pressed", "true")
        page.locator("#presetBtn").click()
        page.locator("#bpm").focus()
        page.keyboard.press("Home")
        expect(page.locator("#bpmOut")).to_have_text("50 bpm")
        page.keyboard.press("End")
        expect(page.locator("#bpmOut")).to_have_text("240 bpm")
        page.locator("#swing").focus()
        page.keyboard.press("End")
        expect(page.locator("#swingOut")).to_have_text("75%")
        page.locator("#bpm").evaluate("el => { el.value = 112; el.dispatchEvent(new Event('input', { bubbles: true })); }")
        page.locator("#seqFollow").click()
        expect(page.locator("#seqFollow")).to_have_attribute("aria-pressed", "true")
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("■ stop", timeout=20000)
        expect(page.locator("#seq .step.play").first).to_be_attached(timeout=10000)
        expect(page.locator("#beatScreen")).to_have_attribute("data-pose", "b")
        expect(page.locator("#beatCatStep")).to_have_text("01")
        expect(page.locator("#beatScreen")).to_have_attribute("data-pose", "a", timeout=2000)
        expect(page.locator("#beatCatStep")).to_have_text("02", timeout=2000)
        page.locator("#meter").select_option("7/8")
        expect(page.locator("#seq .seq-count")).to_have_count(14)
        expect(page.locator("#rackPosition")).to_contain_text("/ 14")
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("▶ play")
        expect(page.locator("#seq .step.play")).to_have_count(0)
        page.locator("#meter").select_option("4/4")
        print(f"PASS {width}×{height} continuous timeline, meter and playback")
        assert not errors, errors
        scroller.evaluate("(el) => el.scrollLeft = 0")
        page.locator(".device").screenshot(path=str(out / f"sequencer-{width}.png"))
        page.close()
    page = browser.new_page(viewport={"width": 1280, "height": 900}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(f"{url}/#play")
    pads = page.locator("#pads")
    pads.scroll_into_view_if_needed()
    expect(pads.locator(".pad")).to_have_count(16)
    assert pads.bounding_box()["x"] < page.locator(".pad-editor").bounding_box()["x"]
    page.locator("#clearBtn").click()
    row = page.locator('#seq button[aria-label^="Closed Hat step "]')
    row.nth(0).scroll_into_view_if_needed()

    def drag_steps(start, end):
        first_box, last_box = row.nth(start).bounding_box(), row.nth(end).bounding_box()
        page.mouse.move(first_box["x"] + first_box["width"] / 2, first_box["y"] + first_box["height"] / 2)
        page.mouse.down()
        page.mouse.move(last_box["x"] + last_box["width"] / 2, last_box["y"] + last_box["height"] / 2)
        page.mouse.up()

    drag_steps(0, 7)
    expect(row.and_(page.locator('[aria-pressed="true"]'))).to_have_count(8)
    # Older browsers can dispatch a mouse click without a pointerType.
    row.nth(7).dispatch_event("click", {"detail": 1})
    expect(row.and_(page.locator('[aria-pressed="true"]'))).to_have_count(8)
    drag_steps(7, 0)
    expect(row.and_(page.locator('[aria-pressed="true"]'))).to_have_count(0)
    page.locator("#undoBtn").click()
    expect(row.and_(page.locator('[aria-pressed="true"]'))).to_have_count(8)
    row.nth(0).focus()
    page.keyboard.press("Space")
    expect(row.nth(0)).to_have_attribute("aria-pressed", "false")

    pads.scroll_into_view_if_needed()
    page.keyboard.press("Numpad1")
    expect(page.locator("#padName")).to_have_text("kick")
    page.keyboard.press("C")
    expect(page.locator("#padName")).to_have_text("snare")
    page.locator("#padTune").press("End")
    expect(page.locator("#padTuneOut")).to_have_text("+12 st")
    page.locator("#padRepeat").press("End")
    expect(page.locator("#padRepeatOut")).to_have_text("4×")
    page.locator("#padPan").press("Home")
    expect(page.locator("#padPanOut")).to_have_text("100 L")
    page.locator("#padLevel").press("Home")
    expect(page.locator("#padLevelOut")).to_have_text("0%")

    page.locator("#seqLanes").click()
    expect(page.locator("#seq .row-name")).to_have_count(16)
    page.locator("#seqLanes").click()
    expect(page.locator("#seq .row-name")).to_have_count(8)
    selector = page.locator("#kitSelect")
    expect(selector.locator("option")).to_have_count(11)
    for name in ("Studio Rock", "Tape Room", "Dry Break", "Live House"):
        with page.expect_response(lambda response: response.url.endswith("-kit/ride.mp3") and response.ok):
            selector.select_option(name)
        expect(page.locator("#kitStatus")).to_have_text("")
        expect(page.locator("#padDuration")).to_contain_text(" ms")
    print("PASS mouse paint/erase, undo, keyboard, selected pad controls, lanes and four synthesized kits")

    clap = page.get_by_role("button", name="Clap step 1", exact=True)
    clap.press("Space")
    expect(clap).to_have_attribute("aria-pressed", "true")
    expect(selector.locator('optgroup[label="Recorded kits"] option')).to_have_count(2)
    responses = []
    page.on("response", lambda response: responses.append(response))
    for kit, slug, articulation in (
        ("Big Rusty Drums", "big-rusty-drums-kit", "Rimshot"),
        ("Virtuosity Drums", "virtuosity-drums-kit", "Stickshot"),
    ):
        selector.select_option(kit)
        expect(page.locator("#kitStatus")).to_have_text("")
        mp3s = {response.url for response in responses if response.ok and f"/{slug}/" in response.url}
        assert len(mp3s) == 16, (kit, mp3s)
        expect(page.get_by_role("button", name=f"{articulation} step 1", exact=True)).to_have_attribute("aria-pressed", "true")
        page.get_by_role("button", name=f"{articulation} pad", exact=True).click()
        expect(page.locator("#padName")).to_have_text(articulation.lower())
        expect(page.locator("#padDuration")).to_contain_text(" ms")
        page.locator("#playBtn").click()
        expect(page.locator("#rackPosition")).to_contain_text("/ 16")
        page.locator("#playBtn").click()
    page.locator("#playBtn").click()
    expect(page.locator("#playBtn")).to_have_text("■ stop", timeout=20000)
    page.wait_for_timeout(1300)
    expect(page.locator("#beatScreen")).to_have_attribute("data-pose", "a")
    expect(page.locator("#beatCatStep")).to_have_text("—")
    page.locator("#playBtn").click()
    page.set_viewport_size({"width": 320, "height": 568})
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
    selector.select_option("Boom")
    expect(clap).to_have_attribute("aria-pressed", "true")
    assert not errors, errors
    print("PASS 32 recorded sample responses, decoded waveforms, kit labels, stable patterns and playback")
    # The demo, instrument previews and drum sequencer share one audio lane.
    page = browser.new_page(viewport={"width": 390, "height": 844}, is_mobile=True, has_touch=True)
    page.add_init_script("""window.demoAudio = [];
        const NativeAudio = window.Audio;
        window.Audio = class extends NativeAudio {
            constructor(...args) {
                super(...args);
                window.demoAudio.push(this);
            }
        };
    """)
    page.goto(f"{url}/#listen")
    hero = page.locator("#soundToggle")
    song = page.locator(".card.song")
    song_button = song.locator(".play")
    piano = page.locator('.card[data-src$="/pno-1.mp3"] .play')
    sequencer = page.locator("#playBtn")
    hero.tap()
    expect(hero).to_have_attribute("aria-pressed", "true")
    page.wait_for_function("document.querySelector('#heroVideo').currentTime > 0.1")
    song.get_by_role("button", name="0:26 · solo").tap()
    expect(hero).to_have_attribute("aria-pressed", "false")
    expect(song_button).to_have_attribute("aria-label", "Pause EMBER NIGHT")
    page.wait_for_function("""() => window.demoAudio.some(audio =>
        audio.src.includes('/ember-night.mp3') && !audio.paused &&
        audio.currentTime >= 25.7 && audio.currentTime < 28)""")
    piano.tap()
    expect(song_button).to_have_attribute("aria-label", "Play EMBER NIGHT")
    expect(piano).to_have_attribute("aria-label", "Pause PNO-1")
    sequencer.tap()
    expect(piano).to_have_attribute("aria-label", "Play PNO-1")
    expect(sequencer).to_have_text("■ stop", timeout=20000)
    song_button.tap()
    expect(sequencer).to_have_text("▶ play")
    expect(song_button).to_have_attribute("aria-label", "Pause EMBER NIGHT")
    with page.expect_download() as downloaded:
        song.get_by_role("link", name="Download the Rusty project (ZIP)").tap()
    assert downloaded.value.suggested_filename == "ember-night.zip"
    assert downloaded.value.failure() is None
    print("PASS Ember Night video, section cue, playback exclusion and project download")
    browser.close()
