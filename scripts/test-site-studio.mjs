// SPDX-License-Identifier: GPL-3.0-or-later
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { BarClock, LoopTake, makeClip, linkBars, unlinkBar, detachBar, timing, swingTick } from "../site/studio-model.js";
import { SCALE_MODES, chordPlacement, chordVoicing, noteGrid, noteInScale, scaleChords } from "../site/studio-note-model.js";

const clip = makeClip(() => ({ notes: [] }));
const sourceBar = clip.bars[2];
sourceBar.notes.push({ pitch: 60, start: 0.3, duration: 1.2, velocity: 83 });
linkBars(clip, 2);
for (const bar of clip.bars) assert.strictEqual(bar, sourceBar);
const previous = structuredClone(clip);
unlinkBar(clip, 3);
clip.bars[3].notes[0].pitch = 65;
assert.equal(clip.bars[0].notes[0].pitch, 60);
assert.equal(clip.bars[2].notes[0].pitch, 60);
detachBar(clip, 1, { notes: [] });
assert.equal(clip.bars[0].notes.length, 1);
assert.deepEqual(clip.bars[1].notes, []);
assert.strictEqual(previous.bars[0], previous.bars[3]);

const common = timing(80, "4/4", 63);
const compound = timing(80, "6/8", 63);
assert.equal(common.bar, 3);
assert.equal(compound.bar, 2.25);
assert.equal(timing(80, "7/4", 63).ticks, 56);
assert.equal(compound.accent, 12);
assert.equal(swingTick(6, common), 0.61125);
assert.equal(swingTick(8, common), 0.75);

const clock = new BarClock();
clock.start(1, common);
const windows = [];
const emit = (window) => windows.push(window);
clock.advance(1.02, emit);
assert.deepEqual(windows.map(({ section, bar }) => [section, bar]), [[0, 0]]);
assert.equal(clock.cue(1).serial, 1);
assert.equal(clock.cue(2).serial, 1);
clock.advance(3.88, emit);
assert.equal(windows.at(-1).section, 0);
clock.advance(3.96, emit);
assert.deepEqual([windows.at(-1).section, windows.at(-1).bar], [2, 0]);
assert.equal(clock.cue(3).serial, 2, "committed downbeat must be left intact");
assert.equal(clock.cancelCue(), true);
clock.advance(7.02, emit);
assert.deepEqual([windows.at(-1).section, windows.at(-1).bar], [2, 1]);
clock.stop();
assert.equal(clock.cue(1), null);
assert.equal(clock.advance(9, emit), false);

clock.start(0, compound);
let played = [];
for (let t = 0; t <= 36.2; t += 0.025) {
  clock.advance(t, ({ section, bar, start, from, to }) => {
    if (from === start) played.push([section, bar, start]);
    assert.ok(to > from);
  });
}
assert.equal(played.length, 16);
assert.deepEqual(played.at(-1), [3, 3, 33.75]);
assert.equal(clock.running, false);

for (const map of [common, compound]) {
  const take = new LoopTake("chords/hook", 2, 0, map);
  assert.equal(take.end - take.start, map.bar * 4);
  take.on("too-early", 58, 80, 1.9);
  take.on("keyboard", 60, 85, 2.217);
  take.on("pointer", 60, 105, 2.43);
  take.off("pointer", 2.54);
  take.off("keyboard", 2.9);
  take.on("end", 64, 111, take.end - 0.022);
  take.finish();
  assert.equal(take.clip.bars[0].notes.length, 2);
  assert.equal(take.clip.bars[0].notes[0].velocity, 105);
  assert.ok(take.clip.bars[0].notes.some(({ start }) => start % 1 !== 0), "capture preserves timing");
  assert.equal(take.clip.bars[3].notes.length, 1);
  assert.ok(Math.abs((take.clip.bars[3].notes[0].start + take.clip.bars[3].notes[0].duration) - map.ticks) < 1e-10);
  assert.notStrictEqual(take.clip.bars[0], take.clip.bars[1]);
}
const rust = readFileSync(new URL("../crates/daw-core/src/scales.rs", import.meta.url), "utf8");
const rustModes = Array.from(rust.matchAll(/Self::(\w+) => &\[([\d, ]+)\]/g),
  ([, mode, offsets]) => [mode, offsets.split(", ").map(Number)]);
assert.equal(rustModes.length, 12);
assert.deepEqual(Object.keys(SCALE_MODES), rustModes.map(([mode]) => mode));
for (let root = 0; root < 12; root++) {
  for (const [mode, offsets] of rustModes) {
    assert.deepEqual(SCALE_MODES[mode].offsets, offsets);
    for (let note = 0; note < 128; note++) {
      assert.equal(noteInScale(note, root, mode), offsets.includes((note + 12 - root) % 12));
    }
    assert.equal(noteInScale(-1, root, mode), false);
    assert.equal(noteInScale(128, root, mode), false);
    const triads = scaleChords(root, mode, false);
    const sevenths = scaleChords(root, mode, true);
    assert.ok(triads.length >= 2);
    if (offsets.length === 7) {
      assert.equal(triads.length, 7);
      assert.equal(sevenths.length, 7);
    }
    for (const chord of [...triads, ...sevenths]) {
      assert.equal(chord.intervals[0], 0);
      assert.equal(new Set(chord.intervals).size, chord.intervals.length);
      assert.ok(chord.intervals.every((interval) => noteInScale(chord.root + interval, root, mode)));
      for (const first of [12, 60, 108]) {
        const voiced = chordVoicing(chord, first);
        assert.ok(voiced.every((pitch) => pitch >= first && pitch <= first + 12 && pitch <= 127));
        assert.deepEqual(new Set(voiced.map((pitch) => pitch % 12)),
          new Set(chord.intervals.map((interval) => (chord.root + interval) % 12)));
      }
    }
    assert.ok(sevenths.every(({ intervals }) => intervals.length === 4 && intervals.at(-1) >= 9));
  }
}
assert.deepEqual(scaleChords(0, "Major", false).map(({ label }) => label),
  ["C", "Dm", "Em", "F", "G", "Am", "Bdim"]);
assert.deepEqual(scaleChords(0, "HarmonicMinor", true).map(({ label }) => label),
  ["Cm(maj7)", "Dm7♭5", "E♭aug(maj7)", "Fm7", "G7", "A♭maj7", "Bdim7"]);
assert.ok(scaleChords(0, "MajorPentatonic", false).some(({ label }) => label === "Dsus2"));
assert.deepEqual(scaleChords(0, "MajorPentatonic", true).map(({ label }) => label), ["D7sus4", "Am7"]);
assert.ok(scaleChords(0, "Blues", true).some(({ label }) => label === "Cm7"));
assert.equal(noteInScale(60, 0, "off"), false);

for (const map of [common, compound, timing(79, "7/8", 75)]) {
  const defaultGrid = noteGrid(map, "sixteenth");
  assert.equal(defaultGrid.length - 1, map.ticks / 2);
  assert.equal(defaultGrid[1], swingTick(2, { ...map, tick: 1 }));
  for (const division of [1, 2, 4, 8, 16]) {
    const grid = noteGrid(map, division);
    assert.equal(grid.length - 1, division);
    assert.equal(grid[0], 0);
    assert.equal(grid.at(-1), map.ticks);
    assert.ok(grid.slice(1).every((boundary, index) => boundary > grid[index]));
  }
}
const harmony = makeClip(() => ({ notes: [] }));
harmony.bars[0].notes.push({ pitch: 60, start: common.ticks - 1, duration: 2, velocity: 80 });
harmony.bars[1].notes.push({ pitch: 64, start: 5.1, duration: 2, velocity: 80 });
assert.deepEqual(chordPlacement(harmony, 1, common, 0, common.ticks, [60, 64, 67, -1, 128, 67]),
  [{ pitch: 67, start: 0, duration: common.ticks, velocity: 100 }]);
assert.deepEqual(chordPlacement(harmony, 1, common, 4, 5, [60, 64]).map(({ pitch }) => pitch), [60, 64]);
assert.deepEqual(chordPlacement(harmony, 1, common, common.ticks, common.ticks + 1, [60]), []);
harmony.bars[3] = harmony.bars[1];
harmony.bars[2].notes.push({ pitch: 67, start: common.ticks - 1, duration: 2, velocity: 80 });
assert.deepEqual(chordPlacement(harmony, 1, common, 0, common.ticks, [60, 64, 67, 72]).map(({ pitch }) => pitch), [72]);
// A six-beat note entered in the last bar of 7/4 carries two beats into
// the next loop when the meter changes to 4/4. An exact boundary is safe.
const wrapped = makeClip(() => ({ notes: [] }));
wrapped.bars[3].notes.push({ pitch: 60, start: 0, duration: 6 * common.beat, velocity: 80 },
  { pitch: 64, start: 0, duration: common.ticks, velocity: 80 });
assert.deepEqual(chordPlacement(wrapped, 0, common, 0, common.ticks, [60, 64, 67]).map(n => n.pitch), [64, 67]);
assert.deepEqual(chordPlacement(wrapped, 0, common, 2 * common.beat, common.ticks, [60]).map(n => n.pitch), [60]);
wrapped.bars[1] = wrapped.bars[0];
assert.deepEqual(chordPlacement(wrapped, 1, common, 0, common.ticks, [60]), []);
console.log("PASS bar-local links, transport, unsnapped capture, 144 scales, in-key chords, swung note grids and safe chord placement");
