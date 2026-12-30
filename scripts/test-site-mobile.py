"""Browser acceptance for the compact drum timeline and variable step resolution."""
from pathlib import Path
import os
from playwright.sync_api import sync_playwright, expect

out = Path(os.environ.get("RUSTY_SITE_SCREENSHOTS", "/tmp/rusty-site-checks"))
url = os.environ.get("RUSTY_SITE_URL", "http://127.0.0.1:8765")  # DevSkim: ignore DS162092 - local test server
out.mkdir(exist_ok=True)

def check_rack_defaults(page):
    page.goto(f"{url}/#play")
    page.evaluate("document.fonts.ready")
    expect(page.locator("#bpm")).to_have_value("80")
    expect(page.locator("#swing")).to_have_value("63")
    expect(page.locator("#kitSelect")).to_have_value("Big Rusty Drums")
    assert page.locator("#kitSelect option").all_text_contents()[:2] == [
        "Big Rusty Drums", "Virtuosity Drums"
    ]
    selectors = ["#padWave", "#padLevel", "#padTune", "#padPan", "#padRepeat", "#pads"]
    boxes = [page.locator(selector).bounding_box() for selector in selectors]
    wave, *controls, pads = boxes
    assert wave["y"] + wave["height"] <= min(box["y"] for box in controls)
    assert max(box["y"] + box["height"] for box in controls) <= pads["y"]
    assert [box["x"] for box in controls] == sorted(box["x"] for box in controls)
    expect(page.locator("#seq .row-name")).to_have_count(10)
    expect(page.get_by_role("button", name="Audition Ride", exact=True)).to_be_visible()
    expect(page.get_by_role("button", name="Audition Low Tom", exact=True)).to_be_visible()
    timeline = page.locator("#seq").bounding_box()
    assert abs(boxes[-1]["y"] + boxes[-1]["height"] - timeline["y"] - timeline["height"]) <= 4

    names = ("Floor Tom", "Crash", "Stack", "Ride", "Pedal Hat", "High Tom",
             "Open Hat", "Ride Bell", "Brush Snare", "Low Tom", "Closed Hat",
             "Mid Tom", "Kick", "Sidestick", "Snare", "Rimshot")
    typing = [f"Digit{i}" for i in range(1, 5)] + [f"Key{c}" for c in "QWERASDFZXCV"]
    keypad = ["Numpad" + key for key in ("0", "Divide", "Multiply", "Subtract",
              "7", "8", "9", "Add", "4", "5", "6", "Enter", "1", "2", "3", "Decimal")]
    page.locator("#pads").scroll_into_view_if_needed()
    page.locator("#play").focus()
    for codes in (typing, keypad):
        for code, name in zip(codes, names):
            assert page.evaluate("""code => !document.activeElement.dispatchEvent(
                new KeyboardEvent('keydown', {code, bubbles: true, cancelable: true})
            )""", code), code
            expect(page.locator("#padName")).to_have_text(name.lower())
    page.get_by_role("button", name="Kick pad", exact=True).click()
    page.keyboard.press("NumpadEnter")
    expect(page.locator("#padName")).to_have_text("mid tom")
    expect(page.locator("#pads .pad")).to_have_count(16)
    print("PASS recorded-kit defaults, rack alignment and all 32 physical drum shortcuts")


def check_grooves(page):
    page.goto(f"{url}/#play")
    meter = page.locator("#meter")
    viewport = page.viewport_size
    page.set_viewport_size({"width": 390, "height": 844})
    visible_voices = page.locator('#seq .step[data-step="0"]').evaluate_all(
        "steps => steps.map(step => Number(step.dataset.voice))"
    )
    page.set_viewport_size(viewport)
    page.locator("#seqLanes").click()
    resolution = page.locator("#seqResolution")
    resolution.select_option("32")
    initial_meter = meter.input_value()
    signatures = meter.locator("option").all_text_contents()
    signatures.remove(initial_meter)
    for signature in [initial_meter, *signatures]:
        meter.select_option(signature)
        beats, denominator = map(int, signature.split("/"))
        count = 20 if signature == "4/4" else 16
        draws = page.evaluate("""count => {
            const button = document.querySelector("#presetBtn");
            const snapshot = () => ({
                name: document.querySelector("#grooveName")?.textContent,
                hits: Array.from(document.querySelectorAll("#seq .step.on"),
                    ({ dataset }) => [Number(dataset.voice), Number(dataset.step)]),
            });
            const loaded = snapshot();
            const draws = loaded.name ? [loaded] : [];
            while (draws.length <= count) {
                button.click();
                draws.push(snapshot());
            }
            return draws;
        }""", count)
        first_round = draws[:count]
        assert len({draw.get("name") for draw in first_round}) == count, (signature, draws)
        assert len({tuple(map(tuple, draw["hits"])) for draw in first_round}) == count, signature
        # Each groove should look distinct even on the default phone lanes and grid.
        eighth_patterns = {
            tuple((voice, step) for voice, step in draw["hits"] if step % 4 == 0 and voice in visible_voices)
            for draw in first_round
        }
        assert len(eighth_patterns) == count and () not in eighth_patterns, signature
        assert draws[-1]["name"] != draws[-2]["name"], signature
        assert all(draw["hits"] for draw in draws), signature
        assert all(0 <= step < beats * 32 // denominator and step % 2 == 0
                   for draw in draws for _, step in draw["hits"]), signature
        if signature == "6/8":
            classic = next(draw for draw in first_round if draw["name"] == "slow blues")
            assert [hit for hit in classic["hits"] if hit[0] in (0, 2)] == [[0, 0], [2, 12]], classic
    meter.select_option("5/4")
    # Load a named pattern in this meter before testing undo.
    page.locator("#presetBtn").click()
    before = page.locator("#seq .step.on").evaluate_all("els => els.map(el => el.getAttribute('aria-label'))")
    name_before = page.locator("#grooveName").text_content()
    page.locator("#presetBtn").press("Space")
    expect(page.locator("#grooveName")).not_to_have_text(name_before)
    assert not page.evaluate("rustyDrums.playing()")
    meter.select_option("7/4")
    ticks = page.locator("#seq .step.on").evaluate_all("els => els.map(el => Number(el.dataset.step))")
    assert ticks and max(ticks) < 40, ticks
    meter.select_option("5/4")
    page.locator("#undoBtn").click()
    expect(page.locator("#grooveName")).to_have_text(name_before)
    assert page.locator("#seq .step.on").evaluate_all("els => els.map(el => el.getAttribute('aria-label'))") == before
    print("PASS at least 16 unique grooves per meter, shuffle boundaries, 6/8 blues, groove button and undo")


def check_refill_after_undo(page):
    page.goto(f"{url}/#play")
    expect(page.locator("#meter")).to_have_value("4/4")
    expect(page.locator("#grooveName")).to_have_text("studio pop")
    restored, last, picked = page.evaluate("""() => {
        const button = document.querySelector("#presetBtn");
        const name = () => document.querySelector("#grooveName").textContent;
        const random = Math.random;
        try {
            Math.random = () => 0;
            for (let i = 0; i < 19; i++) button.click();
            const last = name();
            document.querySelector("#undoBtn").click();
            const restored = name();
            Math.random = () => 0.99999;
            button.click();
            return [restored, last, name()];
        } finally {
            Math.random = random;
        }
    }""")
    assert len({restored, last, picked}) == 3, (restored, last, picked)
    print("PASS shuffle refill after Undo skips the last draw and the restored groove")


def check_space_transport(page):
    page.goto(f"{url}/#play")
    timeline = page.locator("#seqScroll")
    timeline.scroll_into_view_if_needed()
    timeline.focus()
    scroll_before = page.evaluate("scrollY")
    page.keyboard.down("Space")
    page.keyboard.down("Space")  # held-key repeat must not stop playback or scroll
    page.keyboard.up("Space")
    play = page.locator("#playBtn")
    expect(play).to_have_text("■ stop", timeout=20000)
    assert page.evaluate("scrollY") == scroll_before
    page.keyboard.press("Space")
    expect(play).to_have_text("▶ play")
    step = page.get_by_role("button", name="Kick step 1", exact=True)
    step.focus()
    page.keyboard.press("Space")
    expect(play).to_have_text("■ stop")
    expect(step).to_have_attribute("aria-pressed", "true")
    page.keyboard.press("Space")
    expect(play).to_have_text("▶ play")
    page.evaluate("document.activeElement.blur()")
    page.locator("#seq .seq-count").first.hover()
    page.keyboard.press("Space")
    expect(play).to_have_text("■ stop")
    page.keyboard.press("Space")
    expect(play).to_have_text("▶ play")
    for slider in ("#bpm", "#swing", "#seq .knob"):
        page.locator(slider).first.focus()
        scroll_before = page.evaluate("scrollY")
        page.keyboard.press("Space")
        expect(play).to_have_text("■ stop")
        assert page.evaluate("scrollY") == scroll_before, slider
        page.keyboard.press("Space")
        expect(play).to_have_text("▶ play")
    page.locator("#meter").focus()
    page.keyboard.press("Space")
    assert not page.evaluate("rustyDrums.playing()")
    page.keyboard.press("Escape")
    page.evaluate("""() => {
        document.activeElement.blur();
        document.querySelector("#play").scrollIntoView({ behavior: "instant" });
    }""")
    page.mouse.move(1, 1)
    scroll_before = page.evaluate("scrollY")
    page.keyboard.press("Space")
    page.wait_for_function("before => scrollY > before + 50", arg=scroll_before)
    assert not page.evaluate("rustyDrums.playing()")
    print("PASS Space toggles transport in the timeline without scrolling and scrolls outside the rack")


with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.environ["CHROME_BIN"], args=["--no-sandbox"])
    for check in (check_rack_defaults, check_space_transport, check_grooves, check_refill_after_undo):
        page = browser.new_page(viewport={"width": 1280, "height": 900}, reduced_motion="reduce")
        check(page)
        page.close()
    for width, height in [(320, 568), (390, 844), (667, 375), (844, 390), (932, 430), (768, 1024),
                          (1024, 600), (1280, 720)]:
        mobile = width <= 932
        page = browser.new_page(viewport={"width": width, "height": height},
                                is_mobile=mobile, has_touch=mobile, reduced_motion="reduce")
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.goto(f"{url}/#play")
        steps = page.locator("#seq .step")
        default_steps = 8 if mobile else 16
        default_lanes = 8 if mobile else 10
        grid = page.get_by_role("combobox", name="Step resolution")
        expect(grid).to_have_value(str(default_steps))
        expect(steps).to_have_count(default_steps * default_lanes)
        expect(page.locator("#seq .step:visible")).to_have_count(default_steps * default_lanes)
        expect(page.locator("#seq .seq-count")).to_have_count(default_steps)
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1"), f"page overflow at {width}"
        first = page.get_by_role("button", name="Kick step 1", exact=True)
        last = page.get_by_role("button", name=f"Kick step {default_steps}", exact=True)
        page.evaluate("document.fonts.ready")
        page.locator("#play").evaluate("(el) => el.scrollIntoView({behavior: 'instant'})")
        rack = page.locator(".device").bounding_box()
        assert rack["y"] >= -1 and rack["y"] + rack["height"] <= height + 1, (width, height, rack)
        scroller = page.locator("#seqScroll")
        assert rack["x"] >= 0 and rack["x"] + rack["width"] <= width + 1, (width, rack)
        assert scroller.evaluate("(el) => el.scrollWidth <= el.clientWidth + 1"), width
        expect(page.locator("#seqFollow")).to_be_hidden()
        page.locator(".device").screenshot(path=str(out / f"sequencer-{width}.png"))
        kick_start, kick_end, snare_start = [el.bounding_box() for el in (
            first, last, page.get_by_role("button", name="Snare step 1", exact=True)
        )]
        assert kick_start["height"] >= 24
        assert abs(kick_start["y"] - kick_end["y"]) < 1 and kick_end["x"] > kick_start["x"]
        assert abs(kick_start["x"] - snare_start["x"]) < 1 and snare_start["y"] > kick_start["y"]
        page.emulate_media(reduced_motion="no-preference")
        page.locator("#clearBtn").click()
        first.tap() if mobile else first.click()
        expect(first).to_have_attribute("aria-pressed", "true")
        # A hit at the end of the bar maps to the same time in the finer grids.
        last.tap() if mobile else last.click()
        expect(last).to_have_attribute("aria-pressed", "true")
        grid.select_option("32")
        expect(page.locator("#seq .seq-count")).to_have_count(32)
        mapped_step = 33 - 32 // default_steps
        expect(page.get_by_role("button", name=f"Kick step {mapped_step}", exact=True)).to_have_attribute("aria-pressed", "true")
        late = page.get_by_role("button", name="Kick step 32", exact=True)
        if mobile:
            assert late.bounding_box()["width"] >= 24
        if scroller.evaluate("(el) => el.scrollWidth > el.clientWidth + 1"):
            expect(page.locator("#seqRight")).to_be_visible()
            scroller.evaluate("(el) => el.scrollLeft = el.scrollWidth")
        late.tap() if mobile else late.click()
        expect(late).to_have_attribute("aria-pressed", "true")
        grid.select_option("16")
        expect(page.locator("#seq .seq-count")).to_have_count(16)
        snapped = page.get_by_role("button", name="Kick step 16", exact=True)
        expect(snapped).to_have_attribute("aria-description", "Contains hits on a finer grid")
        if mobile:
            assert scroller.evaluate("(el) => el.scrollWidth <= el.clientWidth + 1"), (width, height)
            expect(page.locator("#seqRight")).to_be_hidden()
            # Hit the last step without Playwright scrolling it into view.
            cell = snapped.bounding_box()
            assert cell["x"] + cell["width"] <= width + 1, (width, cell)
            page.touchscreen.tap(cell["x"] + cell["width"] / 2, cell["y"] + cell["height"] / 2)
            expect(snapped).to_have_attribute("aria-pressed", "true")
            page.touchscreen.tap(cell["x"] + cell["width"] / 2, cell["y"] + cell["height"] / 2)
            expect(snapped).to_have_attribute("aria-pressed", "false")
        grid.select_option(str(default_steps))
        expect(first).to_have_attribute("aria-pressed", "true")
        expect(last).to_have_attribute("aria-pressed", "true")
        grid.select_option("16")
        page.locator("#meter").select_option("6/8")
        expect(page.locator("#seq .seq-count")).to_have_count(12)
        expect(page.locator("#seq .seq-count.beat")).to_have_count(6)
        expect(page.locator("#seq .seq-count.group")).to_have_count(2)
        expect(first).to_have_attribute("aria-pressed", "true")
        page.locator("#meter").select_option("4/4")
        grid.select_option("32")
        expect(late).to_have_attribute("aria-pressed", "true")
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
        if not page.locator("#seqFollow").is_visible():
            page.locator("#meter").select_option("7/4")
        page.locator("#seqFollow").click()
        expect(page.locator("#seqFollow")).to_have_attribute("aria-pressed", "true")
        page.evaluate("""() => {
            const step = document.querySelector("#beatCatStep");
            const screen = document.querySelector("#beatScreen");
            const shown = [];
            window.firstBeatPoses = shown;
            const observer = new MutationObserver(() => {
                shown.push([step.textContent, screen.dataset.pose]);
                if (shown.length === 2) observer.disconnect();
            });
            observer.observe(step, { childList: true });
        }""")
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("■ stop", timeout=20000)
        expect(page.locator("#seq .step.play").first).to_be_attached(timeout=10000)
        page.wait_for_function("firstBeatPoses.length === 2")
        assert page.evaluate("firstBeatPoses") == [["01", "b"], ["02", "a"]]
        grid.select_option("16")
        expect(page.locator("#playBtn")).to_have_text("■ stop")
        page.locator("#meter").select_option("7/8")
        expect(page.locator("#seq .seq-count")).to_have_count(14)
        expect(page.locator("#rackPosition")).to_contain_text("/ 14")
        page.locator("#playBtn").click()
        expect(page.locator("#playBtn")).to_have_text("▶ play")
        expect(page.locator("#seq .step.play")).to_have_count(0)
        page.locator("#meter").select_option("4/4")
        grid.select_option(str(default_steps))
        print(f"PASS {width}×{height} rack fit, 1/8–1/32 edits, meter and playback")
        assert not errors, errors
        scroller.evaluate("(el) => el.scrollLeft = 0")
        page.close()
    page = browser.new_page(viewport={"width": 1280, "height": 900}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(f"{url}/#play")
    pads = page.locator("#pads")
    pads.scroll_into_view_if_needed()
    expect(pads.locator(".pad")).to_have_count(16)
    assert pads.bounding_box()["y"] > page.locator(".pad-editor").bounding_box()["y"]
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
    page.keyboard.press("Enter")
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
    expect(page.locator("#seq .row-name")).to_have_count(10)
    selector = page.locator("#kitSelect")
    expect(selector.locator("option")).to_have_count(11)
    for name in ("Studio Rock", "Tape Room", "Dry Break", "Live House"):
        with page.expect_response(lambda response: response.url.endswith("-kit/ride.mp3") and response.ok):
            selector.select_option(name)
        expect(page.locator("#kitStatus")).to_have_text("")
        expect(page.locator("#padDuration")).to_contain_text(" ms")
    print("PASS mouse paint/erase, undo, keyboard, selected pad controls, lanes and four synthesized kits")

    assert not errors, errors
    # Fresh context so both recorded kits are observed cold, even when the
    # preceding keyboard tests have already played the default kit.
    page.close()
    page = browser.new_page(viewport={"width": 1280, "height": 900}, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(f"{url}/#play")
    selector = page.locator("#kitSelect")
    selector.select_option("Boom")
    clap = page.get_by_role("button", name="Clap step 1", exact=True)
    clap.press("Enter")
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
    page.close()

    page = browser.new_page(viewport={"width": 390, "height": 844}, is_mobile=True, has_touch=True)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(f"{url}/#play")
    page.evaluate("""() => {
        window.drumGains = [];
        const create = AudioContext.prototype.createBufferSource;
        AudioContext.prototype.createBufferSource = function() {
            const node = create.call(this);
            const connect = node.connect.bind(node);
            node.connect = target => {
                if (target instanceof GainNode) window.drumGains.push(target.gain.value);
                return connect(target);
            };
            return node;
        };
    }""")
    selectors = page.locator("#kitSelect")
    kits = selectors.locator("option").evaluate_all("options => options.map(o => o.value)")
    assert len(kits) == 11
    editor = page.locator("#padEditorToggle")
    expect(page.locator("#padEditor")).to_be_hidden()
    failed_sample = "**/punch-kit/ride.mp3"
    page.route(failed_sample, lambda route: route.abort())
    selectors.select_option("Punch")
    expect(page.locator("#kitStatus")).to_contain_text("play to retry")
    expect(page.locator("#kitStatus")).to_be_visible()
    expect(page.locator("#padEditor")).to_be_hidden()
    page.unroute(failed_sample)
    page.locator("#playBtn").tap()
    expect(page.locator("#playBtn")).to_have_text("■ stop")
    expect(page.locator("#kitStatus")).to_have_text("")
    page.locator("#playBtn").tap()
    editor.tap()
    expect(editor).to_have_attribute("aria-expanded", "true")
    expect(page.locator("#padEditor")).to_be_visible()
    kick_pad = page.get_by_role("button", name="Kick pad", exact=True)
    level = page.locator("#padLevel")
    # Match the visible pad's physical position to the shipped sample.
    pad_order = ("conga", "crash", "shaker", "ride", "pedal-hat", "high-tom", "open-hat", "cowbell",
                 "snare-b", "low-tom", "closed-hat", "mid-tom", "kick", "rim", "snare", "clap")
    for kit in kits:
        defaults = page.evaluate("kit => drumKitLevels[kit.toLowerCase().replaceAll(' ', '-')]", kit)
        selectors.select_option(kit)
        expect(page.locator("#kitStatus")).to_have_text("")
        gains = page.locator("#pads .pad").evaluate_all("""pads => {
            window.drumGains.length = 0;
            pads.forEach(pad => pad.click());
            return window.drumGains.slice();
        }""")
        assert [round(gain * 100) for gain in gains] == [defaults[voice] for voice in pad_order], (kit, gains)
        expect(page.locator("#padLevelOut")).to_have_text(f"{defaults['clap']}%")
    edited_kit = kits[-1]
    kick_pad.tap()
    level.press("Home")
    expect(page.locator("#padLevelOut")).to_have_text("0%")
    selectors.select_option("Big Rusty Drums")
    expect(level).not_to_have_value("0")
    selectors.select_option(edited_kit)
    expect(level).to_have_value("0")
    page.locator("#padResetLevel").tap()
    expect(level).to_have_value(str(defaults["kick"]))
    page.locator("#clearBtn").tap()
    page.locator("#padEven").tap()
    expect(page.locator("#padEven")).to_have_attribute("aria-pressed", "true")
    expect(page.get_by_role("button", name="Kick step 2", exact=True)).to_have_attribute("aria-pressed", "true")
    page.locator("#padEven").tap()
    expect(page.get_by_role("button", name="Kick step 2", exact=True)).to_have_attribute("aria-pressed", "false")
    page.get_by_role("button", name="Crash pad", exact=True).tap()
    lane_toggle = page.locator("#seqLanes")
    crash_step = page.get_by_role("button", name="Crash step 1", exact=True)
    expect(crash_step).to_have_count(0)
    page.locator("#padOdd").tap()
    expect(page.locator("#padOdd")).to_have_attribute("aria-pressed", "true")
    lane_toggle.tap()
    expect(crash_step).to_have_attribute("aria-pressed", "true")
    lane_toggle.tap()
    page.locator("#padOdd").tap()
    expect(page.locator("#padOdd")).to_have_attribute("aria-pressed", "false")
    lane_toggle.tap()
    expect(crash_step).to_have_attribute("aria-pressed", "false")
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
    assert not errors, errors
    print("PASS all 176 audition gains, kit changes, and touch pad actions")
    page.close()

    # The two videos, instrument previews and drum sequencer share one audio lane.
    page = browser.new_page(viewport={"width": 390, "height": 844}, is_mobile=True, has_touch=True, reduced_motion="reduce")
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    media = []
    page.on("request", lambda request: media.append(request.url) if request.url.endswith(".mp4") else None)
    if url.startswith("http://127.0.0.1:"):  # DevSkim: ignore DS162092 - local test server
        # The CI server (python -m http.server) ignores byte ranges. Serve the
        # requested bytes of the actual MP4 like Pages, so Chrome can seek
        # before the entire recording has buffered. Never intercept live tests.
        def serve_range(route):
            response = route.fetch()
            requested = route.request.headers.get("range", "")
            if response.status != 200 or not requested.startswith("bytes="):
                route.fulfill(response=response)
                return
            body = response.body()
            first, last = requested[6:].split("-")
            start = int(first)
            end = min(int(last or len(body) - 1), len(body) - 1)
            route.fulfill(status=206, body=body[start:end + 1], content_type="video/mp4",
                          headers={"Accept-Ranges": "bytes", "Content-Range": f"bytes {start}-{end}/{len(body)}"})

        page.route("**/media/afterburn-session.mp4", serve_range)
    page.goto(f"{url}/")
    expect(page.locator("main > :first-child video")).to_have_attribute("src", "media/afterburn-film.mp4")
    expect(page.locator(".play + #listen video")).to_have_attribute("src", "media/afterburn-session.mp4")
    expect(page.locator("body")).not_to_contain_text("Ember Night")
    assert not media, media
    film = page.locator("#heroVideo")
    replay = page.locator("#sessionVideo")
    piano = page.locator('.card[data-src$="/pno-1.mp3"] .play')
    sequencer = page.locator("#playBtn")
    expect(film).to_be_in_viewport(ratio=0.99)
    page.locator(".menu").tap()
    expect(page.locator("#primary")).to_be_visible()
    sizes = page.locator("#primary a:visible").evaluate_all("links => links.map(a => { const r = a.getBoundingClientRect(); return [r.width, r.height]; })")
    assert all(min(size) >= 43.9 for size in sizes), sizes  # every one is big enough to tap
    page.keyboard.press("Escape")
    expect(page.locator("#primary")).to_be_hidden()
    page.screenshot(path=str(out / "afterburn-film.png"))
    page.locator(".film .watch").tap()
    expect(film).to_have_js_property("muted", False)
    page.wait_for_function("heroVideo.currentTime > 0.1 && !heroVideo.paused")
    assert not any("session.mp4" in path for path in media)
    page.locator(".menu").tap()
    page.locator('nav a[href="#listen"]').tap()
    expect(page.locator("#primary")).to_be_hidden()
    page.screenshot(path=str(out / "afterburn-session.png"))
    # Jump directly into the unloaded recording, then seek through the chapters.
    for bar in [21, 25, 27, 33, 1, 9]:
        cue = page.locator(f'[data-bar="{bar}"]')
        cue.tap()
        page.wait_for_function("""start => !sessionVideo.paused && !sessionVideo.seeking &&
            sessionVideo.currentTime > start + 0.05 && sessionVideo.currentTime < start + 2.5""",
            arg=(bar - 1) * 240 / 176)
        expect(cue).to_have_attribute("aria-current", "time")
        expect(film).to_have_js_property("paused", True)
    film.evaluate("video => video.play()")
    # Hold the real kit decodes so a new video can take over mid-audition.
    page.evaluate("""() => {
        const decode = AudioContext.prototype.decodeAudioData;
        let gate;
        window.holdDecodes = () => {
            window.decoding = false;
            gate = new Promise(resolve => window.resumeDecode = resolve);
        };
        holdDecodes();
        AudioContext.prototype.decodeAudioData = async function (...args) {
            window.decoding = true;
            await gate;
            return decode.apply(this, args);
        };
        window.drumCalls = [];
        for (const name of ["start", "stop"]) {
            const original = AudioBufferSourceNode.prototype[name];
            AudioBufferSourceNode.prototype[name] = function (...args) {
                drumCalls.push(name);
                return original.apply(this, args);
            };
        }
    }""")
    crash = page.get_by_role("button", name="Crash pad", exact=True)
    crash.tap()
    page.wait_for_function("!!window.decoding")
    expect(film).to_have_js_property("paused", True)
    replay.evaluate("video => video.play()")
    page.evaluate("resumeDecode()")
    expect(page.locator("#kitStatus")).to_have_text("", timeout=20000)
    assert page.evaluate("drumCalls") == [], "late drum hit over the session"
    crash.tap()
    expect(replay).to_have_js_property("paused", True)
    film.evaluate("video => video.play()")
    assert page.evaluate("drumCalls") == ["start", "stop"], "audition continued over the film"
    page.locator("#clearBtn").tap()
    page.get_by_role("button", name="Kick step 1", exact=True).tap()
    expect(film).to_have_js_property("paused", True)
    replay.evaluate("video => video.play()")
    kits = page.locator("#kitSelect")
    page.evaluate("holdDecodes(); drumCalls.length = 0")
    kits.select_option("Punch")
    page.wait_for_function("!!window.decoding")
    expect(replay).to_have_js_property("paused", True)
    film.evaluate("video => video.play()")
    page.evaluate("resumeDecode()")
    expect(page.locator("#kitStatus")).to_have_text("", timeout=20000)
    assert page.evaluate("drumCalls") == [], "late kit change over the film"
    kits.select_option("Boom")
    expect(film).to_have_js_property("paused", True)
    page.wait_for_function("drumCalls.includes('start')")
    replay.evaluate("video => video.play()")
    print("PASS queued and cached kit changes, pad and step auditions with Afterburn")
    # All cards compare the same eight bars, each rendered with its own sound.
    cards = page.locator(".card")
    expect(cards).to_have_count(7)
    failed_preview = "**/instruments/june-6.mp3"
    page.route(failed_preview, lambda route: route.abort(), times=1)
    june = page.locator('.card[data-src$="/june-6.mp3"]')
    june.locator(".play").tap()
    expect(june.get_by_role("status")).to_contain_text("retry")
    expect(june.locator(".play")).to_have_attribute("aria-label", "Play JUNE-6")
    for name in ("PNO-1", "EPN-1", "SYN-1", "FM-1", "JUNE-6", "LDR-3", "Tines 73"):
        slug = name.lower().replace(" ", "-")
        card = page.locator(f'.card[data-src="media/instruments/{slug}.mp3"]')
        key = card.locator(".play")
        expect(key).to_have_attribute("aria-label", f"Play {name}")
        key.tap()
        expect(key).to_have_attribute("aria-label", f"Pause {name}")
        expect(page.locator(".card.playing")).to_have_count(1)
        page.wait_for_function('parseFloat(document.querySelector(".card.playing .bar i")?.style.width) > 0')
        expect(card.get_by_role("status")).to_be_empty()
        assert "#studio" not in page.url
    key.press("Enter")
    expect(page.locator(".card.playing")).to_have_count(0)
    replay.evaluate("video => video.play()")
    piano.tap()
    expect(replay).to_have_js_property("paused", True)
    expect(piano).to_have_attribute("aria-label", "Pause PNO-1")
    sequencer.tap()
    expect(piano).to_have_attribute("aria-label", "Play PNO-1")
    expect(sequencer).to_have_text("■ stop", timeout=20000)
    kits.select_option("Punch")
    expect(sequencer).to_have_text("■ stop")
    replay.evaluate("video => video.play()")
    expect(sequencer).to_have_text("▶ play")
    expect(replay).to_have_js_property("paused", False)
    film.evaluate("video => video.play()")
    expect(replay).to_have_js_property("paused", True)
    sequencer.tap()
    expect(film).to_have_js_property("paused", True)
    sequencer.tap()
    with page.expect_download() as downloaded:
        page.locator(".project [download]").first.tap()
    assert downloaded.value.suggested_filename == "afterburn.zip"
    assert downloaded.value.failure() is None
    assert not errors, errors
    print("PASS Afterburn film, session, six chapter cues, playback exclusion and project download")
    page.close()
    page = browser.new_page(java_script_enabled=False)
    page.goto(f"{url}/")
    expect(page.locator("video[controls]")).to_have_count(2)
    expect(page.locator(".watch:visible, .song-cues button:visible")).to_have_count(0)
    print("PASS native controls without JavaScript and no inactive chapter buttons")
    browser.close()
