# SPDX-License-Identifier: GPL-3.0-or-later
"""Browser acceptance for the website's instruments.

Plays all 62 presets through window.rustyStudioInstruments and compares them
with the Rust engine, then checks loading, sharing, failures and cancelling.
Serve site/ at RUSTY_SITE_URL and set CHROME_BIN, as for the other site tests.
"""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[1]
url = os.environ["RUSTY_SITE_URL"]
reference = json.loads((root / "scripts/fixtures/site-instruments-reference.json").read_text())
INSTRUMENTS = [instrument["id"] for instrument in reference["catalog"]]

# One context per case, as every preset must start from nothing.
COMPARE = """async ([reference, instrument]) => {
    const api = window.rustyStudioInstruments, results = [];
    const strikes = reference.phrase.filter(([, , velocity]) => velocity).map(([, note, velocity]) => ({ note, velocity }));
    for (const [name, want] of Object.entries(reference.cases)) {
        const [, id, preset, rest] = name.match(/^(\\w+)\\/(\\d+) ?(.*)$/);
        const turn = rest.match(/^(\\w+) (0\\.\\d+)$/);
        if (id !== instrument) continue;
        const rate = Number(rest.match(/^at (\\d+)$/)?.[1] ?? reference.rate);
        const context = new OfflineAudioContext(2, Math.round(reference.seconds * rate), rate);
        const out = context.createGain();
        out.connect(context.destination);
        const voice = await api.create(context, out, id, preset);
        await voice.prepare(strikes);
        for (const [time, note, velocity] of reference.phrase) velocity ? voice.noteOn(note, velocity, time) : voice.noteOff(note, time);
        if (turn) {
            const { min, max } = api.catalog.find((entry) => entry.id === id).controls.find((entry) => entry.id === turn[1]);
            voice.setParam(turn[1], min + Number(turn[2]) * (max - min), reference.turn / rate);
        }
        await voice.prepare();  // an offline context doesn't wait for messages
        const audio = await context.startRendering();
        const sides = [audio.getChannelData(0), audio.getChannelData(1)];
        results.push([name, want.reduce((most, x, i) => Math.max(most, Math.abs(x - sides[i % 2][(i >> 1) * reference.step])), 0), Math.max(...sides[0].map(Math.abs))]);
    }
    return results;
}"""

# Live use: one running context, several voices of one Tines, two loads at once.
LIVE = """async () => {
    const api = window.rustyStudioInstruments, context = new AudioContext();
    await context.resume();
    const mix = context.createGain(), meter = context.createAnalyser();
    mix.connect(meter);
    meter.connect(context.destination);
    const wait = (seconds) => new Promise((done) => setTimeout(done, seconds * 1000));
    const level = () => { const now = new Float32Array(2048); meter.getFloatTimeDomainData(now); return Math.max(...now.map(Math.abs)); };
    const progress = [], late = [];
    const voices = await Promise.all([0, 1, 2, 3].map((i) => api.create(context, mix, "tines", ["0", "1", "3", "4"][i],
        i ? {} : { onProgress: (loaded, total) => progress.push([loaded, total]) })));
    const quiet = level();
    const now = context.currentTime;
    voices.forEach((voice, i) => { voice.noteOn(48 + i * 5, 100, now + 0.1); voice.noteOn(72, 100, now + 1.2); });
    await wait(0.6);
    const playing = level();
    voices.forEach((voice) => voice.silence());
    await wait(0.9);
    const silenced = level();
    // A preset change, then a note: the new sound from the first note.
    voices[0].setPreset("4");
    voices[0].noteOn(60, 110);
    voices[0].dispose();
    voices[0].dispose();
    voices[0].noteOn(60, 110);
    await wait(0.3);
    const disposed = level();
    const june = await api.create(context, mix, "june");
    june.noteOn(60, 100);
    await wait(0.5);
    const first = level();
    let bad = null;
    try { june.setParam("bogus", 1); } catch (error) { bad = error.name; }
    [...voices, june].forEach((voice) => voice.dispose());
    await wait(0.2);
    const end = level();
    await context.close();
    return { quiet, playing, silenced, disposed, first, bad, end, progress, preset: june.preset, state: context.state };
}"""

RETIRE = """async () => {
    const addModule = AudioWorklet.prototype.addModule;
    AudioWorklet.prototype.addModule = async function (url) {
        let source = await (await fetch(url)).text();
        source = source.replace('case "open":', 'case "open": this.failRender = data.preset === 1;');
        source = source.replace('engine.rusty_render(id, length);',
            'if (this.failRender) throw new WebAssembly.RuntimeError("test processor fault"); engine.rusty_render(id, length);');
        const script = URL.createObjectURL(new Blob([source], { type: "text/javascript" }));
        try { await addModule.call(this, script); } finally { URL.revokeObjectURL(script); }
    };
    const api = window.rustyStudioInstruments, context = new AudioContext();
    const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
    const waitFor = async (condition) => {
        const deadline = performance.now() + 2000;
        while (!condition() && performance.now() < deadline) await wait(10);
    };
    const watch = (voice) => {
        const messages = [];
        voice.line.node.port.addEventListener("message", ({ data }) => messages.push(data.type));
        return messages;
    };
    try {
        await context.resume();
        const output = context.createAnalyser(), mix = context.createGain();
        output.connect(context.destination);
        mix.connect(context.destination);
        const active = await api.create(context, mix, "june", "4");
        const closing = watch(active);
        active.noteOn(48, 100);
        await active.prepare();
        await wait(100);
        active.dispose();
        await waitFor(() => closing.includes("closed"));

        const errors = [];
        const faulty = await api.create(context, mix, "june", "1", { onError: (error) => errors.push(error.code) });
        const fault = watch(faulty);
        const healthy = await api.create(context, output, "june");
        faulty.noteOn(55, 100);
        healthy.noteOn(60, 100);
        await waitFor(() => fault.includes("closed"));
        const wave = new Float32Array(output.fftSize);
        output.getFloatTimeDomainData(wave);
        healthy.dispose();
        return { closing, fault, errors, peak: Math.max(...wave.map(Math.abs)) };
    } finally { await context.close(); }
}"""

FAIL = """async () => {
    const api = window.rustyStudioInstruments, context = new OfflineAudioContext(2, 48000, 48000);
    const tryIt = async (id) => { try { (await api.create(context, context.destination, id)).dispose(); return "ok"; } catch (error) { return error.code ?? String(error); } };
    return [await tryIt(window.trying), await tryIt(window.trying)];
}"""


FAIL_WORKLET_ONCE = """() => {
    const add = AudioWorklet.prototype.addModule;
    AudioWorklet.prototype.addModule = function () { AudioWorklet.prototype.addModule = add; return Promise.reject(new DOMException("no", "AbortError")); };
}"""


def open_page(browser):
    page = browser.new_page()
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(url + "/media/studio/LICENSE-mda.txt")
    page.add_script_tag(url=url + "/studio-instruments.js")
    return page, errors


def with_browser(job):
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.environ["CHROME_BIN"], args=["--no-sandbox", "--autoplay-policy=no-user-gesture-required"])
        try:
            return job(browser)
        finally:
            browser.close()


def compare(instrument):
    def job(browser):
        page, errors = open_page(browser)
        results = page.evaluate(COMPARE, [reference, instrument])
        assert not errors, errors
        return results
    return with_browser(job)


def live(browser):
    page, errors = open_page(browser)
    asked = []
    page.on("request", lambda request: asked.append(urlsplit(request.url).path))
    page.wait_for_timeout(200)
    assert not asked, f"loaded before create: {asked}"
    got = page.evaluate(LIVE)
    assert not errors, errors
    assert got["quiet"] == 0 and got["silenced"] < 1e-6 and got["disposed"] < 1e-6 and got["end"] < 1e-6, got
    assert got["playing"] > 0.02 and got["first"] > 0.005, got
    assert got["bad"] == "RangeError" and got["preset"] == "3", got
    assert got["progress"][-1][0] == got["progress"][-1][1] > 4_000_000, got["progress"][-1:]
    assert len(asked) == len(set(asked)), "a file was loaded twice"
    tines = [path for path in asked if "/tines/" in path]
    assert 15 <= len(tines) < 40, f"{len(tines)} recordings for a few notes"
    print(f"PASS four Tines voices share {len(tines)} of 65 recordings, and stop, change and leave cleanly")


def retire(browser):
    page, errors = open_page(browser)
    got = page.evaluate(RETIRE)
    assert got["closing"] == ["done", "drained", "closed"], got
    assert got["fault"] == ["faulted", "closed"] and got["errors"] == ["engine"], got
    assert got["peak"] > 0.005 and not errors, (got, errors)
    print("PASS live fade and processor fault both acknowledge cleanup after rendering goes quiet")


def failures(browser):
    for pattern, code, instrument in [
        ("**/instruments.wasm*", "network", "june"),
        (None, "worklet", "june"),
        ("**/piano.i16*", "network", "piano"),
        ("**/tines/a_059-b3_2.flac*", "decode", "tines"),
    ]:
        page, errors = open_page(browser)
        page.evaluate("(id) => { window.trying = id; }", instrument)
        times = []

        def answer(route):
            times.append(1)
            if len(times) > 1:
                route.continue_()
            elif code == "decode":
                route.fulfill(status=200, body="not a recording")
            else:
                route.abort()

        if pattern:
            page.route(pattern, answer)
        else:  # Playwright doesn't see a worklet's own request.
            page.evaluate(FAIL_WORKLET_ONCE)
        got = page.evaluate(FAIL)
        assert got == [code, "ok"], f"{pattern}: {got}"
        assert not errors, errors
    print("PASS a file that fails says so, and trying again works")


with ThreadPoolExecutor(4) as pool:
    checks = [pool.submit(with_browser, job) for job in (live, retire, failures)]
    compared = [pool.submit(compare, instrument) for instrument in INSTRUMENTS]
    for check in checks:
        check.result()
    results = [case for job in compared for case in job.result()]
assert len(results) == len(reference["cases"])
for name, gap, peak in results:
    # Tiny rounding differences can move a SYN-1 pulse to an adjacent sample.
    limit = 5e-3 if name == "syn/6" else 2e-4
    assert gap < limit and peak > 1e-3, f"{name}: {gap} from the engine, peak {peak}"
furthest = max(results, key=lambda result: result[1])
print(f"PASS {len(results)} phrases in Chrome match the engine. The furthest sample is {furthest[1]:.1e} off, in {furthest[0]}")
