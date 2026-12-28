// SPDX-License-Identifier: GPL-3.0-or-later
import assert from "node:assert/strict";
import { BarClock, LoopTake, makeClip, linkBars, unlinkBar, detachBar, timing, swingTick } from "../site/studio-model.js";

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
console.log("PASS bar-local links, safe launch boundaries, linear playback and unsnapped four-bar capture");
