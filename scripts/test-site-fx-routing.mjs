// SPDX-License-Identifier: GPL-3.0-or-later
import assert from "node:assert/strict";
import "../site/fx-worklet.js";

const rate = 48000;
const limiter = { gain: 0, ceiling: -10, release: 100 };
const chorus = { sync: 0, rate: 1.7, depth: 0.8, delay: 16, spread: 0.7,
  feedback: 0.4, voices: 3, ensemble: 1, mix: 1 };
const impulse = (strip) => {
  for (let frame = 0; frame < 100; frame++) {
    const io = frame === 0 ? [0.5, 0.5] : [0, 0];
    strip.process(io);
    if (io[0] !== 0) return { frame, peak: io[0] };
  }
};
const dry = new globalThis.RustyStrip(rate, true);
const wet = new globalThis.RustyStrip(rate, true);
wet.set("limiter", limiter, true, 0);
const bypassed = new globalThis.RustyStrip(rate, true);
bypassed.set("limiter", limiter, true, 0);
bypassed.bypass(true, 0);
const [dryHit, wetHit, bypassedHit] = [dry, wet, bypassed].map(impulse);
assert.deepEqual([dryHit.frame, wetHit.frame, bypassedHit.frame], [72, 72, 72]);
assert.equal(bypassedHit.peak, dryHit.peak, "bypass should keep the dry amplitude");
assert.ok(wetHit.peak < dryHit.peak, "the limiter should reduce the wet impulse");

const strip = new globalThis.RustyStrip(rate, true);
strip.set("chorus", chorus, true, 0);
strip.process([0.3, -0.3]);
for (let frame = 0; frame < 128; frame++) strip.process([0, 0]);
strip.set("chorus", chorus, false, 0);
for (let frame = 0; frame < 16000; frame++) strip.process([0, 0]);
strip.set("chorus", chorus, true, 0);
for (let frame = 0; frame < 2048; frame++) {
  const io = [0, 0];
  strip.process(io);
  assert.deepEqual(io, [0, 0], "the old chorus buffer leaked after re-enabling");
}
console.log("PASS sample-aligned limiter, track bypass and chorus history");
