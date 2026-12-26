# SPDX-License-Identifier: GPL-3.0-or-later
"""Browser acceptance for the effect pictures on the home page and in the manual, and for local links."""
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit
import os
from playwright.sync_api import sync_playwright, expect

site = Path(__file__).resolve().parents[1] / "site"
out = Path(os.environ.get("RUSTY_SITE_SCREENSHOTS", "/tmp/rusty-site-checks"))
url = os.environ.get("RUSTY_SITE_URL", "http://127.0.0.1:8765")  # DevSkim: ignore DS162092 - local test server
out.mkdir(exist_ok=True)
NAMES = ["eq3", "comp", "limiter", "bitcrush", "utility", "chorus"]
# Pictures that do not load, have no size of their own, or are drawn out of shape. A missing size moves the text.
MISSHAPEN = """async () => {
    const pictures = [...document.images];
    pictures.forEach(i => i.loading = 'eager');
    await Promise.all(pictures.map(i => i.decode().catch(() => {})));
    return pictures.filter(i => {
        const want = i.naturalWidth / i.naturalHeight, off = got => Math.abs(got - want) > 0.02 * want;
        return !i.naturalWidth || !i.getAttribute('width') || !i.getAttribute('height')  // broken: zero wide
            || off(i.getAttribute('width') / i.getAttribute('height'))
            || Math.abs(i.clientHeight - i.clientWidth / want) > 1.5;  // whole pixels, so a thin strip rounds
    }).map(i => i.getAttribute('src'));
}"""
# Records what the page tells the audio strip.
LISTEN = """(() => {
    const send = MessagePort.prototype.postMessage;
    window.posted = [];
    MessagePort.prototype.postMessage = function (data, ...rest) { window.posted.push(data); return send.call(this, data, ...rest); };
})()"""


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids, self.links = set(), []
        self.feed(path.read_text())

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if attrs.get("id"):
            assert attrs["id"] not in self.ids, f"duplicate id {attrs['id']}"
            self.ids.add(attrs["id"])
        self.links += [attrs[name] for name in ("href", "src", "poster", "data-src") if attrs.get(name)]
        self.links += [part.split()[0] for part in attrs.get("srcset", "").split(",") if part.strip()]
        if attrs.get("property") == "og:image" or attrs.get("name") == "twitter:image":
            prefix = "https://thegoldiestgoldy.github.io/Rusty/"
            assert attrs["content"].startswith(prefix), attrs["content"]
            self.links.append(attrs["content"].removeprefix(prefix))


pages = {path: Page(path) for path in (site / "index.html", site / "manual/index.html")}
built_later = {site / "manual/rusty-architecture-explainer.pdf"}  # made by pages.yml
count = 0
for path, parsed in pages.items():
    for link in parsed.links:
        parts = urlsplit(link)
        if parts.scheme or parts.netloc:
            continue
        target = (path.parent / unquote(parts.path)).resolve() if parts.path else path
        target = target / "index.html" if target.is_dir() else target
        assert target.is_file() or target in built_later, f"{path.name}: {link} does not exist"
        if parts.fragment and target in pages:
            assert parts.fragment in pages[target].ids, f"{path.name}: {link} has no such section"
        count += 1
print(f"PASS {count} local links, pictures and sections exist")

with sync_playwright() as pw:
    browser = pw.chromium.launch(
        executable_path=os.environ["CHROME_BIN"],
        args=["--no-sandbox", "--autoplay-policy=no-user-gesture-required"],
    )
    for width, height in [(1280, 900), (390, 844), (320, 568)]:
        mobile = width < 900
        # Reduced motion stops the blinking, so pixels change only when a knob turns.
        page = browser.new_page(viewport={"width": width, "height": height}, has_touch=mobile, is_mobile=mobile, reduced_motion="reduce")
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        for path in ("/", "/manual/"):
            page.goto(url + path)
            expect(page.locator("[data-fx] canvas")).to_have_count(6)
            page.wait_for_timeout(300)
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1"), f"{path} overflows at {width}"
            turned = 0
            for name in NAMES:
                box = page.locator(f'[data-fx="{name}"]')
                canvas = box.locator("canvas")
                for dial in box.get_by_role("slider").all():
                    label, before = dial.get_attribute("aria-label"), dial.get_attribute("aria-valuetext")
                    assert dial.get_attribute("aria-orientation") == "vertical", label
                    picture = canvas.evaluate("el => el.toDataURL()")
                    dial.focus()
                    page.keyboard.press("Home")
                    if dial.get_attribute("aria-valuetext") == before:
                        page.keyboard.press("End")
                    assert dial.get_attribute("aria-valuetext") != before, f"{label} did not turn"
                    page.wait_for_function("([el, old]) => el.toDataURL() !== old", arg=[canvas.element_handle(), picture], timeout=2000)
                    turned += 1
                    page.keyboard.press("Enter")
                over = box.evaluate("el => [...el.querySelectorAll('*')].filter(x => x.getBoundingClientRect().right > el.getBoundingClientRect().right + 1).length")
                assert over == 0, f"{path} {name} spills out of its box at {width}"
            assert turned == 26, turned
            assert page.evaluate(MISSHAPEN) == [], f"{path} at {width}"
            expect(page.locator(".fx-scope")).to_be_hidden()  # a still scope would be a false flat line
        assert not errors, errors
        page.close()
        print(f"PASS {width}×{height} every knob moves its picture on both pages, without overflow")

    page = browser.new_page(viewport={"width": 1280, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.add_init_script(LISTEN)
    page.goto(url + "/#effects")
    source = lambda name: page.locator(f'[data-source="{name}"]')
    mood = lambda name: page.locator(f'[data-mood="{name}"]')
    power = page.locator('[data-fx="limiter"] .fx-on')
    threshold = page.get_by_role("slider", name="COMP threshold")
    on = lambda key: expect(key).to_have_attribute("aria-pressed", "true")
    off = lambda key: expect(key).to_have_attribute("aria-pressed", "false")
    dial = lambda name: page.get_by_role("slider", name=name)

    def press(slider, key, want):
        slider.focus()
        page.keyboard.press(key)
        expect(slider).to_have_attribute("aria-valuetext", want)

    on(mood("warm"))
    mood("arcade").click()
    on(mood("arcade"))
    page.wait_for_timeout(700)
    # A synced chorus has no rate of its own, so the knob is greyed and stays put.
    expect(dial("CHORUS rate")).to_have_attribute("aria-disabled", "true")
    press(dial("CHORUS rate"), "End", "2.00 Hz")
    mood("warm").click()
    page.wait_for_timeout(700)
    expect(dial("CHORUS rate")).to_have_attribute("aria-disabled", "false")
    # Bass mono jumps from off to 50 Hz, and the arrow keys must cross that gap both ways.
    for key, want in (("Home", "OFF"), ("ArrowUp", "50 Hz"), ("ArrowDown", "OFF")):
        press(dial("UTILITY bass mono"), key, want)
    press(dial("UTILITY gain"), "Home", "-INF")
    mood("arcade").click()
    page.wait_for_timeout(700)
    threshold.scroll_into_view_if_needed()
    box = threshold.bounding_box()
    before = threshold.get_attribute("aria-valuetext")
    page.mouse.move(box["x"] + 30, box["y"] + 30)
    page.mouse.down()
    page.mouse.move(box["x"] + 30, box["y"] + 90, steps=6)
    page.mouse.up()
    assert threshold.get_attribute("aria-valuetext") != before
    off(mood("arcade"))
    threshold.dblclick()
    expect(threshold).to_have_attribute("aria-valuetext", "-18 dB")
    power.click()
    off(power)
    power.click()
    on(power)
    power.hover()
    expect(power).to_have_css("background-color", "rgb(58, 20, 7)")  # still looks pressed under the pointer
    print("PASS moods, dragging, reset and power")

    # Painted pixels away from the centre line: sound, not the flat line of silence.
    drawn = """() => {
        const c = document.getElementById('fxScope'), w = c.width, h = c.height;
        const d = c.getContext('2d').getImageData(0, 0, w, h).data;
        return d.some((v, i) => i % 4 === 3 && v > 0 && Math.abs(Math.floor(i / 4 / w) - h / 2) > 3);
    }"""
    mood("squash").click()
    # Two keys in quick succession: the second takes over and stays lit.
    page.evaluate("() => { for (const n of ['piano', 'synth']) document.querySelector(`[data-source=${n}]`).click(); }")
    page.wait_for_timeout(1000)
    on(source("synth"))
    expect(page.locator('[data-source][aria-pressed="true"]')).to_have_count(1)
    for name in ("piano", "synth", "song"):
        source(name).click()
        on(source(name))
        expect(page.locator('[data-source][aria-pressed="true"]')).to_have_count(1)
        expect(page.locator("#fxStatus")).to_be_empty()
    page.wait_for_function("() => document.querySelectorAll('[data-fx=comp] .fx-lamps .lit').length > 0", timeout=15000)
    page.wait_for_function(drawn, timeout=15000)
    for meter, bar in (("3/4", 3), ("7/8", 3.5), ("4/4", 4)):
        page.select_option("#meter", meter)
        page.wait_for_function("bar => posted.filter(m => m.bpm).at(-1)?.bar === bar", arg=bar)
    source("beat").click()
    on(source("beat"))
    off(source("song"))
    expect(page.locator("#playBtn")).to_have_text("■ stop")
    on(page.locator("#fxSend"))
    page.locator("#fxSend").click()
    off(source("beat"))
    expect(page.locator("#playBtn")).to_have_text("■ stop")
    page.locator("#fxSend").click()
    on(source("beat"))
    source("piano").click()
    expect(page.locator("#playBtn")).to_have_text("▶ play")
    page.locator('.card[data-src$="/epn-1.mp3"] .play').click()
    off(source("piano"))
    assert not errors, errors
    page.locator("#effects").screenshot(path=out / "effects.png")
    page.close()
    print("PASS four sources, one at a time, with live meters and waveform")

    # A strip that cannot load says so, from either kind of source.
    for name in ("piano", "beat"):
        page = browser.new_page()  # a fresh one, so the other key's message is not still there
        page.add_init_script("AudioWorklet.prototype.addModule = () => Promise.reject(new DOMException('no module', 'AbortError'))")
        page.goto(url + "/#effects")
        expect(page.locator("#fxStatus")).to_be_empty()
        page.locator(f'[data-source="{name}"]').click()
        expect(page.locator("#fxStatus")).to_contain_text("run the sound")
        expect(page.locator('[data-source][aria-pressed="true"]')).to_have_count(0)
        page.close()
    print("PASS a sound strip that cannot load says so")

    page = browser.new_page(java_script_enabled=False)
    for path in ("/", "/manual/"):
        page.goto(url + path)
        expect(page.locator('noscript img[src$="faces.gif"], img[src$="faces.gif"]').first).to_be_visible()
    expect(page.locator(".fx-controls:visible")).to_have_count(0)
    print("PASS pictures without JavaScript")
    browser.close()
