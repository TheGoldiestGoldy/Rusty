# SPDX-License-Identifier: GPL-3.0-or-later
"""Browser checks for the studio using real drums and a test-only pitched voice."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from ipaddress import IPv4Address
import os
from pathlib import Path
from socket import INADDR_LOOPBACK
from threading import Thread
from urllib.parse import urlunsplit

from playwright.sync_api import expect, sync_playwright


class SiteHandler(SimpleHTTPRequestHandler):
    def log_message(self, _format, *_args):
        pass


# This exercises the integration contract only. Native instrument sound,
# metadata, load sizes and preset fidelity have separate verification.
INSTRUMENT_FIXTURE = """
(() => {
    const catalog = Array.from(Object.entries({
        ladder: "LDR-3", june: "JUNE-6", tines: "Tines 73", piano: "PNO-1",
        epiano: "EPN-1", syn: "SYN-1", fm: "FM-1"
    }), ([id, label]) => ({
        id, label, presets: [{ id: "fixture", label: "Fixture", values: { tone: 0.3 } }],
        controls: [{ id: "tone", label: "Tone", min: 0, max: 1, step: 0.01, help: "Shapes the tone." }],
    }));
    window.voiceEvents = [];
    window.rustyStudioInstruments = {
        catalog,
        format(_instrument, _control, value) { return Math.round(100 * value) + "%"; },
        async create(context, destination, id) {
            const active = new Map();
            const hush = (time) => {
                for (const nodes of active.values()) for (const node of nodes) node.stop(time);
                active.clear();
            };
            return {
                noteOn(pitch, velocity, time) {
                    const gain = context.createGain();
                    gain.gain.value = velocity / 2540;
                    const node = context.createOscillator();
                    node.frequency.value = 440 * 2 ** ((pitch - 69) / 12);
                    node.connect(gain).connect(destination);
                    node.start(time);
                    if (!active.has(pitch)) active.set(pitch, new Set());
                    active.get(pitch).add(node);
                    node.onended = () => {
                        active.get(pitch)?.delete(node);
                        node.disconnect();
                        gain.disconnect();
                    };
                    voiceEvents.push({ type: "on", id, pitch, velocity, time, context: context.testId });
                },
                noteOff(pitch, time) {
                    for (const node of active.get(pitch) ?? []) node.stop(time);
                    voiceEvents.push({ type: "off", id, pitch, time });
                },
                allNotesOff: hush,
                setPreset() {},
                setParam(id, value, time) { voiceEvents.push({ type: "param", id, value, time }); },
                dispose() { hush(context.currentTime); },
            };
        },
    };
})();
"""

CAPTURE = """
(() => {
    window.audioCapture = { contexts: 0, strips: [], modules: [], samples: [] };
    const Audio = window.AudioContext;
    window.AudioContext = class extends Audio {
        constructor(...args) {
            super(...args);
            this.testId = ++audioCapture.contexts;
            const addModule = this.audioWorklet.addModule.bind(this.audioWorklet);
            this.audioWorklet.addModule = (url) => {
                audioCapture.modules.push(String(url));
                return addModule(url);
            };
        }
    };
    const Worklet = window.AudioWorkletNode;
    window.AudioWorkletNode = class extends Worklet {
        constructor(context, name, options) {
            super(context, name, options);
            const strip = { name, context: context.testId, options, messages: [] };
            audioCapture.strips.push(strip);
            const send = this.port.postMessage.bind(this.port);
            this.port.postMessage = (data) => {
                strip.messages.push(structuredClone(data));
                send(data);
            };
        }
    };
    const start = AudioBufferSourceNode.prototype.start;
    AudioBufferSourceNode.prototype.start = function (time) {
        audioCapture.samples.push(time);
        start.call(this, time);
    };
})();
"""


def section(page, track, name):
    return page.locator(f'.studio-cell[data-track="{track}"][data-section="{name}"]')


def set_timing(page, meter, bpm):
    page.locator("#bpm").evaluate("""(el, value) => {
        el.value = value;
        el.dispatchEvent(new Event('input', { bubbles: true }));
    }""", str(bpm))
    page.locator("#meter").select_option(meter)


def browser_page(browser, address, width=1280, height=900, instruments=True):
    page = browser.new_page(viewport={"width": width, "height": height},
                            is_mobile=width < 700, has_touch=width < 700, reduced_motion="reduce")
    page.add_init_script(CAPTURE)
    if instruments:
        page.route("**/studio-instruments.js*", lambda route:
                   route.fulfill(content_type="text/javascript", body=INSTRUMENT_FIXTURE))
    else:
        page.route("**/studio-instruments.js*", lambda route: route.abort())
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(address + "#studio")
    expect(page.locator(".studio-cell")).to_have_count(16)
    return page, errors


def desktop(browser, address):
    page, errors = browser_page(browser, address)
    expect(page.locator("#studioPlay")).to_be_visible()
    assert page.evaluate("audioCapture.contexts") == 0
    intro = section(page, "drums", "intro")
    intro.click()
    expect(intro).to_have_attribute("aria-pressed", "true")
    expect(page.locator("#grooveName")).to_have_text("studio pop")
    bar4 = page.get_by_role("button", name="Edit bar 4", exact=True)
    bar4.click()
    expect(bar4).to_have_attribute("aria-description", "linked bar")
    page.locator("#studioClear").click()
    expect(bar4).to_have_attribute("aria-description", "independent bar")
    expect(page.locator("#seq .step.on")).to_have_count(0)
    page.locator("#studioUndo").click()
    expect(bar4).to_have_attribute("aria-description", "linked bar")
    expect(page.locator("#grooveName")).to_have_text("studio pop")
    section(page, "drums", "groove").click()
    expect(page.locator("#seq .step.on")).to_have_count(0)
    page.get_by_role("button", name="Kick step 1", exact=True).click()
    expect(section(page, "drums", "groove")).to_have_attribute("aria-description", "1 hit")
    intro.click()
    expect(page.locator("#grooveName")).to_have_text("studio pop")

    groove = page.locator('.studio-section-key[data-section="groove"]')
    hook = page.locator('.studio-section-key[data-section="hook"]')
    set_timing(page, "2/4", 180)
    page.locator("#studioPlay").click()
    expect(page.locator("#studioPosition")).to_contain_text("playing intro")
    section(page, "chords", "outro").click()
    expect(section(page, "chords", "outro")).to_have_attribute("aria-pressed", "true")
    expect(page.locator("#studioPosition")).to_contain_text("playing intro")
    page.evaluate("""() => {
        document.querySelector('.studio-section-key[data-section="groove"]').click();
        document.querySelector('.studio-section-key[data-section="hook"]').click();
    }""")
    expect(page.locator("#studioCue")).to_contain_text("hook queued")
    expect(page.locator("#studioPosition")).to_contain_text("playing hook")
    expect(groove).not_to_have_attribute("aria-current", "true")
    expect(hook).to_have_attribute("aria-current", "true")
    page.locator("#studioPlay").click()
    expect(page.locator("#studioCue")).to_have_text("")
    assert page.evaluate("audioCapture.contexts") == 1
    assert page.evaluate("audioCapture.samples.length") > 0
    assert not errors, errors
    page.close()


def edit_playing_clip(browser, address):
    page, errors = browser_page(browser, address)
    set_timing(page, "2/4", 180)
    page.locator('.studio-section-key[data-section="intro"]').click()
    expect(page.locator("#studioPosition")).to_contain_text("playing intro")
    clip = section(page, "chords", "intro")
    clip.click()
    expect(clip).to_have_attribute("aria-description", "empty clip")
    page.locator('#studioRoll [data-pitch="60"][data-step="1"]').click()
    expect(clip).to_have_attribute("aria-description", "1 note")
    page.wait_for_function(
        'voiceEvents.some(({ type, pitch, context }) => type === "on" && pitch === 60 && context === 1)',
    )
    expect(page.locator("#studioPosition")).to_contain_text("playing intro")
    assert not errors, errors
    page.close()


def instrument_readout(browser, address):
    page, errors = browser_page(browser, address)
    section(page, "bass", "intro").click()
    tone = page.get_by_role("slider", name="Tone")
    expect(tone).to_be_visible()
    expect(tone).to_have_attribute("aria-description", "Shapes the tone.")
    expect(page.locator("#studioParams output")).to_have_text("30%")
    tone.press("End")
    expect(page.locator("#studioParams output")).to_have_text("100%")
    expect(tone).to_have_attribute("aria-valuetext", "100%")
    assert not errors, errors
    page.close()


def nearby_notes(browser, address):
    page, errors = browser_page(browser, address)
    target = section(page, "bass", "intro")
    target.click()
    expect(page.locator("#studioPreset")).to_have_value("fixture")
    first = page.locator('#studioRoll [data-pitch="60"][data-step="1"]')
    second = page.locator('#studioRoll [data-pitch="60"][data-step="2"]')
    first.click()
    second.click()
    start = page.locator("#studioNoteStart")
    start.fill("0.1")
    start.blur()
    expect(target).to_have_attribute("aria-description", "2 notes")
    expect(first.locator(".studio-note-mark")).to_have_count(2)
    first.click()
    expect(start).to_have_value("0")
    first.click()
    expect(start).to_have_value("0.1")
    first.press("Delete")
    expect(target).to_have_attribute("aria-description", "1 note")
    first.click()
    expect(start).to_have_value("0")
    assert not errors, errors
    page.close()


def shorter_meter_preserves_timing(browser, address):
    page, errors = browser_page(browser, address)
    target = section(page, "bass", "intro")
    target.click()
    expect(page.locator("#studioPreset")).to_have_value("fixture")
    page.locator('#studioRoll [data-pitch="60"][data-step="1"]').click()
    start = page.locator("#studioNoteStart")
    start.fill("3.5")
    start.blur()
    page.locator("#meter").select_option("2/4")
    expect(start).to_have_value("3.5")
    velocity = page.locator("#studioNoteVelocity")
    velocity.fill("81")
    velocity.blur()
    expect(start).to_have_value("3.5")
    expect(page.locator("#studioRoll")).to_have_attribute("aria-description", "1 note outside this octave or meter")
    page.locator("#meter").select_option("4/4")
    expect(start).to_have_value("3.5")
    expect(velocity).to_have_value("81")
    assert not errors, errors
    page.close()


def notes_harmony(browser, address):
    page, errors = browser_page(browser, address)
    target = section(page, "chords", "intro")
    target.click()
    roll = page.locator("#studioRoll")
    root = page.locator("#studioScaleRoot")
    mode = page.locator("#studioScaleMode")
    grid = page.locator("#studioNoteGrid")
    editor_chord = page.locator("#studioChordBank").get_by_role("button", name="C", exact=True)
    first = roll.locator('[data-pitch="60"][data-step="1"]')
    second = roll.locator('[data-pitch="60"][data-step="2"]')
    expect(grid).to_have_value("sixteenth", timeout=1000)
    expect(first).to_have_attribute("aria-label", "C4 step 1, scale root")
    expect(roll.locator('.studio-pitch[data-scale="root"]')).to_have_count(2)
    expect(roll.locator('.studio-pitch[data-scale="member"]')).to_have_count(6)
    expect(root.locator("option")).to_have_count(12)
    expect(mode.locator("option")).to_have_count(13)
    page.locator("#seqResolution").evaluate("""el => {
        el.value = '32'; el.dispatchEvent(new Event('change', { bubbles: true }));
    }""")
    expect(roll.locator('button[data-pitch="60"]')).to_have_count(16)
    grid.select_option("4")
    page.locator("#studioNotes").evaluate("el => el.scrollIntoView({ block: 'center' })")
    editor_chord.drag_to(second)
    expect(target).to_have_attribute("aria-description", "3 notes")
    for pitch in (60, 64, 67):
        expect(roll.locator(f'[data-pitch="{pitch}"][data-step="2"] .studio-note-mark')).to_have_count(1)
    editor_chord.drag_to(second)
    expect(target).to_have_attribute("aria-description", "3 notes")
    page.locator("#studioUndo").click()
    expect(target).to_have_attribute("aria-description", "empty clip")
    expect(page.locator("#studioUndo")).to_be_disabled()
    page.locator("#studioLink").click()
    editor_chord.press("Enter")
    expect(roll.locator(".chord-preview")).to_have_count(3)
    page.keyboard.press("ArrowRight")
    expect(roll.locator('[data-step="2"].chord-preview')).to_have_count(3)
    page.keyboard.press("Enter")
    expect(target).to_have_attribute("aria-description", "12 notes")
    page.get_by_role("button", name="Edit bar 4", exact=True).click()
    expect(roll.locator(".studio-note-mark")).to_have_count(3)
    page.locator("#studioUnlink").click()
    editor_chord.press("Enter")
    first.press("Enter")
    expect(roll.locator(".studio-note-mark")).to_have_count(6)
    page.get_by_role("button", name="Edit bar 1", exact=True).click()
    expect(roll.locator(".studio-note-mark")).to_have_count(3)
    outside = roll.locator('[data-pitch="61"][data-step="1"]')
    outside.click()
    start = page.locator("#studioNoteStart")
    length = page.locator("#studioNoteLength")
    start.fill("0.19")
    start.blur()
    length.fill("0.6")
    length.blur()
    root.select_option("1")
    mode.select_option("MelodicMinor")
    expect(outside).to_have_attribute("aria-label", "C♯4 step 1, scale root")
    mode.select_option("off")
    expect(page.locator("#studioChordBank")).to_be_hidden()
    grid.select_option("1")
    expect(start).to_have_value("0.19")
    expect(length).to_have_value("0.6")
    page.locator("#meter").select_option("6/8")
    expect(start).to_have_value("0.38")
    expect(length).to_have_value("1.2")
    page.locator("#studioSnap").click()
    expect(start).to_have_value("0")
    expect(length).to_have_value("1.2")
    assert not errors, errors
    page.close()


def full_bar_chord(browser, address, meter):
    page, errors = browser_page(browser, address)
    set_timing(page, meter, 240)
    target = section(page, "chords", "groove")
    target.click()
    page.locator("#studioNoteGrid").select_option("1")
    chord = page.locator("#studioChordBank").get_by_role("button", name="C", exact=True)
    chord.click()
    page.locator('#studioRoll [data-pitch="60"][data-step="1"]').click()
    expect(page.locator("#studioNoteLength")).to_have_value(meter.split("/")[0])
    page.locator('.studio-section-key[data-section="groove"]').click()
    page.wait_for_function("voiceEvents.filter(({ type }) => type === 'off').length >= 3")
    sustain = 1 if meter == "4/4" else 0.75
    page.wait_for_timeout(int(1000 * sustain + 60))
    events = page.evaluate("voiceEvents.filter(({type}) => type === 'on' || type === 'off')")
    assert [event["pitch"] for event in events if event["type"] == "on"] == [60, 64, 67], events
    for pitch in (60, 64, 67):
        on, off = [event for event in events if event["pitch"] == pitch]
        assert abs(off["time"] - on["time"] - sustain) < 1e-8, (on, off)
    page.locator("#studioPlay").click()
    assert not errors, errors
    page.close()


def touch_chord(browser, address, width):
    page, errors = browser_page(browser, address, width, 844)
    target = section(page, "keys", "intro")
    target.tap()
    page.locator('[data-studio-view="notes"]').tap()
    page.locator("#studioScaleMode").select_option("Blues")
    page.locator("#studioSevenths").tap()
    chord = page.locator("#studioChordBank").get_by_role("button", name="Cm7", exact=True)
    chord.tap()
    expect(chord).to_have_attribute("aria-pressed", "true")
    roll = page.locator("#studioRoll")
    expect(roll.locator(".chord-preview")).to_have_count(4)
    last = roll.locator('[data-pitch="67"][data-step="16"]')
    last.scroll_into_view_if_needed()
    last.tap()
    expect(target).to_have_attribute("aria-description", "4 notes")
    expect(chord).to_have_attribute("aria-pressed", "false")
    expect(roll.locator('[data-step="16"] .studio-note-mark')).to_have_count(4)
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
    page.locator("#studioNoteOctaveUp").tap()
    expect(roll.locator('[data-pitch="72"][data-step="1"]')).to_have_attribute("aria-label", "C5 step 1, scale root")
    page.locator("#studioUndo").tap()
    expect(target).to_have_attribute("aria-description", "empty clip")
    assert not errors, errors
    page.close()


def cold_key_tap(browser, address):
    page, errors = browser_page(browser, address)
    section(page, "bass", "intro").click()
    expect(page.locator("#studioPreset")).to_have_value("fixture")
    page.evaluate("""() => {
        const api = window.rustyStudioInstruments;
        const create = api.create;
        api.create = async (...args) => {
            await new Promise(resolve => setTimeout(resolve, 200));
            return create(...args);
        };
    }""")
    page.locator("#studioKeys").focus()
    page.keyboard.press("A")
    page.wait_for_function(
        'voiceEvents.some(event => event.type === "off" && event.pitch === 60)', timeout=3000,
    )
    events = page.evaluate("voiceEvents.filter(event => event.pitch === 60)")
    assert [event["type"] for event in events] == ["on", "off"], events
    assert events[1]["time"] > events[0]["time"], events
    assert not errors, errors
    page.close()


def record(browser, address, meter):
    page, errors = browser_page(browser, address)
    target = section(page, "chords", "hook")
    section(page, "drums", "hook").click()
    page.get_by_role("button", name="Kick step 1", exact=True).click()
    page.locator("#studioLink").click()
    page.locator("#studioApply").click()
    target.click()
    expect(page.locator("#studioPreset")).to_have_value("fixture")
    expect(page.locator("#studioParams input")).to_have_value("0.3")
    set_timing(page, meter, 240)
    page.locator("#studioRecord").click()
    expect(page.locator("#studioTake")).to_contain_text("recording ·")
    expect(page.locator(".card .play:disabled")).to_have_count(7)
    chord = page.locator("#studioChordBank").get_by_role("button", name="Dm", exact=True)
    expect(chord).to_be_disabled()
    expect(page.locator('#studioRoll [data-pitch="60"][data-step="1"]')).to_be_disabled()
    page.locator("#studioKeys").scroll_into_view_if_needed()
    page.locator("#studioKeys").focus()
    for key in ("A", "D", "G"):
        page.keyboard.down(key)
    page.wait_for_timeout(160)
    for key in ("A", "D", "G"):
        page.keyboard.up(key)
    expect(page.locator("#studioTake")).to_have_text("take · export to chords / hook")
    expect(page.locator(".card .play:enabled")).to_have_count(7)
    expect(chord).to_be_enabled()
    expect(target).to_have_attribute("aria-description", "empty clip")
    first = page.locator('#studioRoll [data-pitch="62"][data-step="1"]')
    chord.click()
    first.click()
    expect(first.locator(".studio-note-mark")).to_have_count(1)
    expect(target).to_have_attribute("aria-description", "empty clip")
    page.locator("#studioUndo").click()
    expect(first.locator(".studio-note-mark")).to_have_count(0)
    page.locator("#studioExport").click()
    expect(target).to_have_attribute("aria-description", "3 notes")
    expect(page.locator("#studioExport")).to_be_disabled()
    shown = 0
    for bar in range(1, 5):
        page.get_by_role("button", name=f"Edit bar {bar}", exact=True).click()
        shown += page.locator("#studioRoll .studio-note-mark").count()
    assert shown == 3, "all captured notes should reopen in the bar where they were played"

    audio = page.evaluate("({ ...audioCapture, voices: voiceEvents })")
    assert audio["contexts"] == 1, audio
    assert len(audio["strips"]) == 4, audio["strips"]
    assert len(audio["modules"]) == 1, audio["modules"]
    assert {event["pitch"] for event in audio["voices"] if event["type"] == "on"} == {60, 64, 67}
    assert len(audio["samples"]) >= 4
    page.locator('#studioRoll [data-pitch="72"][data-step="1"]').click()
    expect(target).to_have_attribute("aria-description", "4 notes")
    page.locator("#studioUndo").click()
    expect(target).to_have_attribute("aria-description", "3 notes")
    expect(page.locator("#studioExport")).to_be_disabled()
    page.locator("#studioUndo").click()
    expect(target).to_have_attribute("aria-description", "empty clip")
    expect(page.locator("#studioAudition")).to_be_enabled()
    expect(page.locator("#studioExport")).to_be_enabled()
    target.click()
    page.locator("#studioRecord").click()
    expect(page.locator("#studioQuestion")).to_contain_text("discard the current take")
    page.locator('#studioRoll [data-pitch="72"][data-step="2"]').click()
    expect(page.locator("#studioConfirm")).to_be_hidden()
    page.locator("#studioUndo").click()
    page.locator("#studioExport").click()
    expect(target).to_have_attribute("aria-description", "3 notes")
    expect(page.locator("#studioExport")).to_be_disabled()

    page.locator('[data-studio-view="fx"]').click()
    page.locator('#studioFxTracks [data-track="bass"]').click()
    page.locator('#studioFxEditor [data-effect="bitcrush"]').click()
    page.locator("#studioFxEditor").get_by_role("button", name="BITCRUSH power on or off").click()
    page.locator("#studioFxEditor").get_by_role("slider", name="BITCRUSH bits").press("Home")
    page.locator('#studioFxTracks [data-track="keys"]').click()
    page.locator('#studioFxEditor [data-effect="bitcrush"]').click()
    expect(page.locator("#studioFxEditor").get_by_role("button", name="BITCRUSH power on or off")).to_have_attribute("aria-pressed", "false")
    page.locator('#studioFxTracks [data-track="bass"]').click()
    expect(page.locator("#studioFxEditor").get_by_role("button", name="BITCRUSH power on or off")).to_have_attribute("aria-pressed", "true")
    expect(page.locator("#studioFxEditor").get_by_role("slider", name="BITCRUSH bits")).to_have_attribute("aria-valuenow", "1")
    updates = page.evaluate("""audioCapture.strips.map(s => s.messages.filter(
        m => m.id === "bitcrush" && m.on && m.values.bits === 1).length)""")
    assert updates == [0, 1, 0, 0], updates
    assert not errors, errors
    page.close()


def handover(browser, address):
    page, errors = browser_page(browser, address)
    set_timing(page, "2/4", 180)
    page.locator("#clearBtn").click()
    page.get_by_role("button", name="Kick step 1", exact=True).click()
    page.locator("#playBtn").click()
    expect(page.locator("#playBtn")).to_have_text("■ stop")
    page.wait_for_function("audioCapture.samples.length >= 3")
    section(page, "chords", "hook").click()
    expect(page.locator("#studioPreset")).to_have_value("fixture")
    before = page.evaluate("audioCapture.samples.length")
    page.locator("#studioRecord").click()
    expect(page.locator("#studioTake")).to_contain_text("recording ·")
    page.wait_for_function("count => audioCapture.samples.length >= count + 2", arg=before)
    samples = page.evaluate("audioCapture.samples.slice(1)")
    period = 2 * 60 / 180
    assert all(abs(b - a - period) < 0.015 for a, b in zip(samples, samples[1:])), samples
    page.locator("#studioPlay").click()
    assert not errors, errors
    page.close()


def cancel_queued_audition(browser, address):
    page, errors = browser_page(browser, address)
    set_timing(page, "2/4", 180)
    hook = section(page, "chords", "hook")
    outro = section(page, "chords", "outro")
    for cell in (outro, hook):
        cell.click()
        expect(page.locator("#studioRecord")).to_be_enabled()
        page.locator('#studioRoll [data-pitch="64"][data-step="1"]').click()
    expect(page.locator("#studioRecord")).to_be_enabled()
    page.locator("#studioRecord").click()
    expect(page.locator("#studioTake")).to_contain_text("recording ·")
    page.locator("#studioKeys").focus()
    page.keyboard.press("A")
    expect(page.locator("#studioAudition")).to_be_enabled()
    page.locator("#studioPlay").click()
    set_timing(page, "2/4", 80)
    intro = page.locator('.studio-section-key[data-section="intro"]')
    intro.click()
    expect(intro).to_have_attribute("aria-current", "true")
    audition = page.locator("#studioAudition")
    cue = page.locator("#studioCue")
    for stop in (audition, page.locator("#studioCancelCue")):
        audition.click()
        expect(cue).to_contain_text("hook queued")
        expect(audition).to_have_text("stop audition")
        stop.click()
        expect(cue).to_have_text("")
        expect(audition).to_have_text("audition take")
    page.wait_for_timeout(1600)
    expect(intro).to_have_attribute("aria-current", "true")
    page.locator("#studioPlay").click()
    outro.click()
    page.locator("#studioExport").click()
    expect(page.locator("#studioQuestion")).to_contain_text("replace chords / hook")
    page.locator("#studioRetarget").click()
    expect(page.locator("#studioConfirm")).to_be_hidden()
    expect(hook).to_have_attribute("aria-description", "1 note")
    page.locator("#studioExport").click()
    expect(page.locator("#studioQuestion")).to_contain_text("replace chords / outro")
    page.locator("#studioDiscard").click()
    expect(page.locator("#studioConfirm")).to_be_hidden()
    expect(outro).to_have_attribute("aria-description", "1 note")
    assert not errors, errors
    page.close()


def record_with_running_drums(browser, address):
    page, errors = browser_page(browser, address)
    drum_clip = section(page, "drums", "intro")
    drum_clip.click()
    page.locator("#studioClear").click()
    page.get_by_role("button", name="Kick step 1", exact=True).click()
    page.locator("#studioLink").click()
    page.locator("#studioApply").click()
    set_timing(page, "2/4", 180)
    page.locator('.studio-section-key[data-section="intro"]').click()
    expect(page.locator("#studioPosition")).to_contain_text("playing intro")
    section(page, "chords", "hook").click()
    expect(page.locator("#studioPreset")).to_have_value("fixture")
    before = page.evaluate("audioCapture.samples.length")
    page.locator("#studioRecord").click()
    expect(page.locator("#studioPosition")).to_contain_text("playing hook")
    expect(page.locator("#studioTake")).to_contain_text("recording ·")
    page.locator("#studioKeys").focus()
    page.keyboard.press("A")
    expect(page.locator("#studioTake")).to_have_text("take · export to chords / hook")
    samples = page.evaluate("start => audioCapture.samples.slice(start)", before)
    assert len(samples) >= 4, samples
    period = 2 * 60 / 180
    assert all(abs(b - a - period) < 0.015 for a, b in zip(samples, samples[1:])), samples
    expect(section(page, "drums", "hook")).to_have_attribute("aria-description", "empty clip")
    page.wait_for_timeout(800)
    assert page.evaluate("audioCapture.samples.length") == before + len(samples)
    page.locator("#studioAudition").click()
    page.wait_for_function("count => audioCapture.samples.length >= count + 2", arg=before + len(samples))
    expect(section(page, "drums", "hook")).to_have_attribute("aria-description", "empty clip")
    page.locator("#studioPlay").click()
    assert not errors, errors
    page.close()


def count_in_and_stalled_recording(browser, address):
    page, errors = browser_page(browser, address)
    set_timing(page, "2/4", 120)
    target = section(page, "keys", "groove")
    target.click()
    expect(page.locator("#studioRecord")).to_be_enabled()
    page.evaluate("""async () => {
        const { BarClock } = await import(new URL('studio-model.js', document.baseURI));
        const advance = BarClock.prototype.advance;
        BarClock.prototype.advance = function(now, emit) {
            if (window.stallTransport) this.until = now - 17 * this.map.bar;
            return advance.call(this, now, emit);
        };
        const drums = window.rustyDrums;
        const studioPlaying = drums.studioPlaying;
        window.rackActivity = [];
        drums.studioPlaying = (on) => {
            rackActivity.push(on);
            studioPlaying(on);
        };
    }""")
    page.locator("#studioRecord").click()
    expect(page.locator("#studioTake")).to_contain_text("count-in")
    page.wait_for_function("audioCapture.samples.length === 2", timeout=2500)
    expect(page.locator("#studioTake")).to_contain_text("recording ·")
    page.locator("#studioKeys").focus()
    page.keyboard.press("A")
    page.wait_for_function("voiceEvents.some(({ type }) => type === 'off')")
    page.evaluate("window.stallTransport = true")
    expect(page.locator("#studioPosition")).to_have_text("stopped")
    expect(page.locator("#studioExport")).to_be_enabled()
    page.locator("#studioExport").click()
    expect(target).to_have_attribute("aria-description", "1 note")

    page.evaluate("window.stallTransport = false")
    section(page, "bass", "intro").click()
    page.locator("#studioRecord").click()
    expect(page.locator("#studioTake")).to_contain_text("count-in")
    page.evaluate("window.stallTransport = true")
    expect(page.locator("#studioPosition")).to_have_text("stopped")
    assert page.evaluate("rackActivity") == [True, False, True, False]
    assert not errors, errors
    page.close()


def link_confirmation_during_recording(browser, address, stall):
    page, errors = browser_page(browser, address)
    set_timing(page, "2/4", 180)
    target = section(page, "bass", "hook")
    target.click()
    expect(page.locator("#studioRecord")).to_be_enabled()
    page.locator('#studioRoll [data-pitch="64"][data-step="1"]').click()
    if stall:
        page.evaluate("""async () => {
            const { BarClock } = await import(new URL('studio-model.js', document.baseURI));
            const advance = BarClock.prototype.advance;
            BarClock.prototype.advance = function(now, emit) {
                if (window.stallTransport) this.until = now - 17 * this.map.bar;
                return advance.call(this, now, emit);
            };
        }""")
    page.locator("#studioRecord").click()
    expect(page.locator("#studioPosition")).to_contain_text("playing hook · bar 2")
    page.locator("#studioKeys").focus()
    page.keyboard.press("A")
    page.locator("#studioLink").click()
    expect(page.locator("#studioQuestion")).to_contain_text("share bar 1")
    if stall:
        page.evaluate("window.stallTransport = true")
    expect(page.locator("#studioExport")).to_be_enabled()
    expect(page.locator("#studioConfirm")).to_be_hidden()
    expect(target).to_have_attribute("aria-description", "1 note")
    page.get_by_role("button", name="Edit bar 2", exact=True).click()
    expect(page.locator('#studioRoll [data-pitch="60"] .studio-note-mark')).to_have_count(1)
    assert not errors, errors
    page.close()


def mobile(browser, address):
    page, errors = browser_page(browser, address, 390, 844, instruments=False)
    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1")
    expect(page.locator(".studio-section-key")).to_have_count(4)
    section(page, "keys", "intro").tap()
    expect(page.locator("#studioStatus")).to_contain_text("can’t load instruments")
    expect(page.locator("#studioRecord")).to_be_disabled()
    page.locator('[data-studio-view="notes"]').tap()
    expect(page.locator("#studioRoll")).to_be_visible()
    expect(page.locator("#studioKeys")).to_be_hidden()
    page.locator("#studioPlay").tap()
    expect(page.locator("#studioPosition")).to_contain_text("playing intro")
    assert page.evaluate("audioCapture.samples.length") > 0
    page.locator("#studioPlay").tap()
    expect(page.locator("#studioPosition")).to_have_text("stopped")
    page.locator(".studio-standalone").tap()
    expect(page.locator("#play")).to_be_visible()
    expect(page.locator("#seq .row-name")).to_have_count(8)
    assert not errors, errors
    page.close()


def main():
    site = Path(__file__).resolve().parents[1] / "site"
    handler = partial(SiteHandler, directory=site)
    with ThreadingHTTPServer((str(IPv4Address(INADDR_LOOPBACK)), 0), handler) as server:
        thread = Thread(target=server.serve_forever)
        thread.start()
        host, port = server.server_address
        address = urlunsplit(("http", f"{host}:{port}", "/", "", ""))
        try:
            with sync_playwright() as playwright:
                browser = playwright.chromium.launch(executable_path=os.environ["CHROME_BIN"])
                desktop(browser, address)
                print("PASS desktop clip editing, linked drum bars, kit audio and last-requested launch")
                edit_playing_clip(browser, address)
                print("PASS first note added to an empty track sounds during playback")
                instrument_readout(browser, address)
                print("PASS native control readout and accessible description")
                nearby_notes(browser, address)
                print("PASS every note in a shared pitch and grid cell can be selected and removed")
                shorter_meter_preserves_timing(browser, address)
                print("PASS other note edits preserve timing hidden by a shorter meter")
                notes_harmony(browser, address)
                print("PASS scale guides, independent note grid, chord drag, keyboard preview, links and Undo")
                for meter in ("4/4", "6/8"):
                    full_bar_chord(browser, address, meter)
                print("PASS one sustained voice event per tone and bar at 4/4 and 6/8")
                for width in (320, 390):
                    touch_chord(browser, address, width)
                print("PASS touch chord placement and grid scrolling at 320 and 390 CSS px")
                cold_key_tap(browser, address)
                print("PASS a short first key tap plays when its instrument finishes loading")
                for meter in ("4/4", "6/8"):
                    record(browser, address, meter)
                    print(f"PASS {meter} record/export/undo with the test-only voice, live drums and isolated FX")
                handover(browser, address)
                print("PASS standalone drum clock handover into a recording")
                cancel_queued_audition(browser, address)
                print("PASS both audition cancel controls preserve the playing section")
                record_with_running_drums(browser, address)
                print("PASS the playing beat continues through a take into a section with empty drums")
                count_in_and_stalled_recording(browser, address)
                print("PASS an audible count-in and preservation of a take after a transport stall")
                for stall in (False, True):
                    link_confirmation_during_recording(browser, address, stall)
                print("PASS pending link confirmations close when a take becomes editable")
                mobile(browser, address)
                print("PASS mobile four-column arrangement, instrument failure and playable drums")
                browser.close()
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
