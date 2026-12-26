// SPDX-License-Identifier: GPL-3.0-or-later
// The website's effects must sound like the app's. This renders one signal
// through site/fx-worklet.js and compares it with what the Rust engine made of
// the same signal (crates/daw-engine/examples/site_fx_reference.rs).
// Run: node scripts/test-site-fx.mjs
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import "../site/fx-worklet.js";

const reference = JSON.parse(await readFile(new URL("fixtures/site-fx-reference.json", import.meta.url)));
const { rate, frames, step, cases } = reference;

function input(frame) {
  const t = frame / rate, burst = Math.exp(-(t % 0.125) * 18);
  const tone = (hz) => Math.sin(2 * Math.PI * hz * t);
  return [(0.7 * tone(110) + 0.2 * tone(3100)) * burst, (0.5 * tone(165) + 0.3 * tone(1900)) * burst];
}

const chorus = { sync: 0, rate: 1.7, depth: 0.8, delay: 12, spread: 0.9, feedback: 0.4, voices: 3, ensemble: 1, mix: 0.6 };
const SETTINGS = {
  eq3: { low: 6, mid: -5, high: 9 },
  comp: { threshold: -30, ratio: 6, attack: 5, release: 90 },
  limiter: { gain: 12, ceiling: -4, release: 80 },
  bitcrush: { bits: 5, hold: 3.5, wet: 0.8 },
  utility: { gain: -3, pan: 0.3, width: 1.6, bass: 140, mono: false, swap: true, dc: true, phase: 2 },
  chorus,
};
const RUNS = Object.fromEntries(Object.entries(SETTINGS).map(([id, values]) => [id, { [id]: values }]));
RUNS["chorus synced"] = { chorus: { ...chorus, sync: 3 } };
RUNS.all = SETTINGS;
assert.deepEqual(Object.keys(RUNS).sort(), Object.keys(cases).sort());

const off = Object.fromEntries(Object.keys(SETTINGS).map((id) => [id, SETTINGS[id]]));
for (const [name, devices] of Object.entries(RUNS)) {
  const strip = new globalThis.RustyStrip(rate);
  strip.tempo(112);
  for (const id of Object.keys(off)) strip.set(id, devices[id] || off[id], id in devices, 0);
  const expected = cases[name];
  let worst = 0, at = 0, signal = 0, error = 0;
  for (let frame = 0; frame < frames; frame++) {
    const io = input(frame);
    strip.process(io);
    if (frame % step) continue;
    for (let side = 0; side < 2; side++) {
      const want = expected[(frame / step) * 2 + side], gap = Math.abs(io[side] - want);
      signal += want * want;
      error += gap * gap;
      if (gap > worst) { worst = gap; at = frame; }
    }
  }
  const below = 10 * Math.log10(error / signal);
  assert.ok(signal > 0.1, `${name}: the reference is silent`);
  assert.ok(below < -60, `${name}: differs from the engine by ${below.toFixed(1)} dB (worst ${worst.toFixed(5)} at frame ${at})`);
  console.log(`PASS ${name}: ${below.toFixed(0)} dB below the signal, worst sample ${worst.toExponential(1)}`);
}

// Rough settings and bad input must not break the strip.
const strip = new globalThis.RustyStrip(rate);
for (let frame = 0; frame < rate; frame++) {
  if (frame % 480 === 0) for (const [id, values] of Object.entries(SETTINGS)) {
    strip.set(id, Object.fromEntries(Object.entries(values).map(([key, v]) => [key, typeof v === "number" ? v * (frame % 960 ? 100 : -100) : !v])), frame % 1440 !== 0);
  }
  const io = frame === 9000 ? [NaN, Infinity] : input(frame);
  strip.process(io);
  assert.ok(Number.isFinite(io[0]) && Number.isFinite(io[1]) && Math.abs(io[0]) < 64, `frame ${frame}: ${io}`);
}
console.log("PASS extreme settings, fast changes and bad samples stay finite");

// Neither one bad sample nor those settings may leave the strip silent.
function peakAfter(strip, spoil) {
  for (const [id, values] of Object.entries(SETTINGS)) strip.set(id, values, true, 0);
  let peak = 0;
  for (let frame = 0; frame < rate; frame++) {
    const io = frame === spoil ? [NaN, -Infinity] : input(frame);
    strip.process(io);
    if (frame >= rate / 2) peak = Math.max(peak, Math.abs(io[0]), Math.abs(io[1]));
  }
  return peak;
}
assert.ok(peakAfter(new globalThis.RustyStrip(rate), 9000) > 0.05, "one bad sample silenced the strip");
assert.ok(peakAfter(strip, -1) > 0.05, "the strip stayed silent after rough settings");
console.log("PASS the strip keeps sounding after a bad sample and after rough settings");
