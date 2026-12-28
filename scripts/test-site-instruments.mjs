// SPDX-License-Identifier: GPL-3.0-or-later
// The website's instruments must sound like the app's. This plays all 62
// presets through site/studio-instruments-worklet.js and the built WebAssembly
// and compares them with what the Rust engine made of the same notes
// (crates/daw-engine/tests/site_instruments_reference.rs). Then it checks the
// worklet's timing. scripts/test-site-instruments.py does the same in a browser.
// Run: node scripts/test-site-instruments.mjs [folder of every native sample]
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const site = new URL("../site/", import.meta.url);
const read = (path) => readFileSync(new URL(path, site));
const reference = JSON.parse(readFileSync(new URL("fixtures/site-instruments-reference.json", import.meta.url)));
const BLOCK = 128;

// ---------------------------------------------------------------- the page
const window = {};
const sentByPage = [], pendingPieces = [], timers = new Map();
let timerId = 0;
class PageNode {
  port = { postMessage: (data) => {
    sentByPage.push(data);
    if (data.type === "sample") pendingPieces.push([this, data]);
    else if (data.request !== undefined) queueMicrotask(() => this.receive({ type: "done", request: data.request }));
  } };
  receive(data) { this.port.onmessage({ data }); }
  connect() { this.connected = true; }
  disconnect() { this.connected = false; }
}
vm.runInNewContext(read("studio-instruments.js").toString(), {
  window, document: { baseURI: site.href }, URL, WeakMap, WebAssembly, AudioWorkletNode: PageNode,
  fetch: async (url) => ({ ok: true, arrayBuffer: async () => new ArrayBuffer(url.pathname.endsWith("piano.i16") ? 150000 : 0) }),
  setTimeout: (callback, delay) => { timers.set(++timerId, { callback, delay }); return timerId; },
  clearTimeout: (id) => timers.delete(id),
});
const api = window.rustyStudioInstruments;
const plain = (value) => JSON.parse(JSON.stringify(value));
assert.deepEqual(plain(api.catalog), reference.catalog, "run scripts/build-site-instruments.py");
assert.equal(api.catalog.flatMap(({ presets }) => presets).length, 62);
const bells = api.catalog.flatMap(({ id, presets }) => presets.filter(({ label }) => label === "Glass Bell").map((preset) => `${id}/${preset.id}`));
assert.deepEqual(plain(bells), ["june/6", "ladder/17"]);
assert.equal(api.format("ladder", "cutoff", 50), "632 Hz");
assert.equal(api.format("june", "drift", 2), "2.0 ct");
assert.equal(api.paramDefault("june", "3", "drift"), 2);
assert.equal(api.paramDefault("june", "2", "width"), undefined, "Rubber Bass has no chorus to widen");
for (const { id, presets, controls } of api.catalog) {
  for (const preset of presets) {
    for (const [control, value] of Object.entries(preset.values)) assert.ok(api.format(id, control, value), `${id} ${control} ${value}`);
  }
  for (const { min, max, step, readouts } of controls) assert.equal(readouts.length, Math.round((max - min) / step) + 1);
}
for (const call of [() => api.create({}, {}, "organ"), () => api.create({}, {}, "june", "99")]) await assert.rejects(call, { name: "RangeError" });
const context = { audioWorklet: { addModule: async () => {} } };
const pageVoice = await api.create(context, {}, "june");
await pageVoice.prepare([{ note: 60.75, velocity: 62.75 }, { note: 128, velocity: -1 }]);
assert.deepEqual(plain(sentByPage.at(-1).notes), [[61, 63], [127, 1]], "prepare uses the same key and velocity as noteOn");
pageVoice.dispose();
assert.equal(sentByPage.at(-1).type, "close");
assert.ok(pageVoice.line.node.connected, "the node stays connected to finish the fade");
pageVoice.line.node.receive({ type: "drained" });
assert.equal(sentByPage.at(-1).type, "free");
pageVoice.line.node.receive({ type: "closed" });
assert.ok(!pageVoice.line.node.connected && !timers.size, "control acknowledgement disconnects and cancels the timeout");
const stalledVoice = await api.create(context, {}, "june");
stalledVoice.dispose();
assert.equal(sentByPage.at(-1).type, "close");
const timeout = timers.get(stalledVoice.timer);
assert.equal(timeout.delay, 500);
timeout.callback();
assert.equal(sentByPage.at(-1).type, "free");
assert.ok(!stalledVoice.line.node.connected && !timers.size, "disposing still frees and disconnects without an acknowledgement");

const nextTask = () => new Promise(setImmediate);
async function acknowledgePiece(offset, type = "done") {
  await nextTask();
  assert.equal(pendingPieces.length, 1, "only one sample piece can be in flight");
  const [node, data] = pendingPieces.shift();
  assert.equal(data.offset, offset);
  assert.equal(data.bytes.byteLength, Math.min(65536, 150000 - offset));
  node.receive({ type, request: data.request, message: "test upload failure" });
}
const failedUpload = assert.rejects(api.preload(context, "piano"), { code: "engine" });
await acknowledgePiece(0);
await acknowledgePiece(65536, "failed");
await failedUpload;
const retriedUpload = api.preload(context, "piano");
for (const offset of [0, 65536, 131072]) await acknowledgePiece(offset);
await retriedUpload;
console.log("PASS the page acknowledges one bounded sample piece at a time and retries after a failed piece");

const { assets } = vm.runInNewContext(`(() => { ${read("studio-instruments.js").toString().split("/* generated */")[1].split("/* end generated */")[0]} return { assets }; })()`);

// ------------------------------------------------------------- the worklet
let Processor;
globalThis.AudioWorkletProcessor = class {
  constructor() {
    this.said = [];
    this.port = { postMessage: (message) => { this.said.push(message); this.heard?.(message); } };
  }
};
globalThis.registerProcessor = (_, processor) => { Processor = processor; };
globalThis.sampleRate = reference.rate;
globalThis.currentFrame = 0;
await import(new URL("studio-instruments-worklet.js", site));

const loader = new Processor();
const engine = read(assets.engine.path);
const recordingBytes = assets.recordings.reduce((size, asset) => size + (asset.frames ? asset.frames * 4 : asset.bytes), 0);
const instantiate = WebAssembly.instantiate;
let inProcess = false;
const freed = [];
WebAssembly.instantiate = async (...args) => {
  const { instance } = await instantiate(...args);
  return { instance: { exports: { ...instance.exports, rusty_free: (id) => {
    freed.push({ id, inProcess });
    instance.exports.rusty_free(id);
  } } } };
};
await new Promise((resolve, reject) => {
  loader.heard = (message) => message.type === "done" ? resolve() : reject(new Error(message.message));
  loader.port.onmessage({ data: { type: "engine", bytes: engine, recordingBytes, correlations: [...assets.tinesCorrelations] } });
});
WebAssembly.instantiate = instantiate;

const oversized = new Processor();
oversized.port.onmessage({ data: { type: "sample", slots: [0], total: 65537, offset: 0, bytes: new Uint8Array(65537), request: 1 } });
assert.equal(oversized.said.at(-1)?.type, "failed", "a sample control message must have a bounded copy");

function hand(asset, bytes, receiver = loader) {
  const size = 1 << 16;
  for (let offset = 0; offset < bytes.length; offset += size) {
    const piece = Uint8Array.from(bytes.subarray(offset, offset + size));
    receiver.port.onmessage({ data: { type: "sample", slots: [...asset.slots], total: bytes.length, offset, bytes: piece, request: offset } });
    assert.deepEqual(receiver.said.at(-1), { type: "done", request: offset }, `${asset.path} piece ${offset} was refused`);
  }
}
// Node can't decode FLAC. Without a decoder here, the browser test covers Tines.
const decoders = [["flac", "-s", "-d", "-c", "--force-raw-format", "--endian=little", "--sign=signed", "-"], ["ffmpeg", "-v", "error", "-i", "-", "-f", "s16le", "-"]];
const decoder = decoders.find(([name]) => !spawnSync(name, ["-version"]).error);
for (const asset of assets.recordings) {
  if (!asset.frames) hand(asset, read(asset.path));
  else if (decoder) {
    const { stdout } = spawnSync(decoder[0], decoder.slice(1), { input: read(asset.path), maxBuffer: 1 << 26 });
    assert.equal(stdout.length, asset.frames * 4, asset.path);
    hand(asset, stdout);
  }
}
if (!decoder) console.log("SKIP Tines here: no flac or ffmpeg. The browser test plays it.");

/** Plays messages, given as [seconds, message], for a while. Each may carry `sent`, when the page sends it. */
function play({ instrument, preset, rate = reference.rate, seconds, messages, block = BLOCK, keep }) {
  globalThis.sampleRate = rate;
  globalThis.currentFrame = 0;
  const voice = new Processor();
  const send = (data) => voice.port.onmessage({ data });
  const { kind } = api.catalog.find(({ id }) => id === instrument);
  send({ type: "open", kind, preset: Number(preset), request: 1 });
  assert.equal(voice.said.at(-1).type, "done");
  const frames = Math.round(seconds * rate), left = new Float32Array(frames), right = new Float32Array(frames);
  const waiting = [...messages].sort((a, b) => (a[1].sent ?? 0) - (b[1].sent ?? 0));
  for (let at = 0; at < frames; at += block) {
    globalThis.currentFrame = at;
    while (waiting.length && (waiting[0][1].sent ?? 0) * rate <= at) {
      const [time, message] = waiting.shift();
      send({ ...message, time });
    }
    const length = Math.min(block, frames - at);
    const output = [new Float32Array(block), new Float32Array(block)];
    voice.process([], [output]);
    left.set(output[0].subarray(0, length), at);
    right.set(output[1].subarray(0, length), at);
  }
  assert.ok(!voice.said.some(({ type }) => type === "failed"), JSON.stringify(voice.said.at(-1)));
  if (!keep) send({ type: "free" });
  return { left, right, voice, send };
}
const on = (note, velocity, sent) => ({ type: "on", note, velocity, sent });
const off = (note, sent) => ({ type: "off", note, sent });
const phrase = reference.phrase.map(([time, note, velocity]) => [time, velocity ? on(note, velocity) : off(note)]);
const native = (instrument, control, value) => {
  const { min, max } = api.catalog.find(({ id }) => id === instrument).controls.find(({ id }) => id === control);
  return (value - min) / (max - min);
};
const param = (instrument, control) => api.catalog.find(({ id }) => id === instrument).controls.find(({ id }) => id === control).param;

// ------------------------------------------- the same sound as the engine
const everySample = process.argv[2];
let worst = { gap: 0 }, played = 0;
for (const [name, want] of Object.entries(reference.cases)) {
  const [, instrument, preset, rest] = name.match(/^(\w+)\/(\d+) ?(.*)$/);
  if (instrument === "tines" && !decoder) continue;
  const rate = Number(rest.match(/^at (\d+)$/)?.[1] ?? reference.rate);
  const messages = [...phrase];
  const turn = rest.match(/^(\w+) (0\.\d+)$/);
  if (turn) messages.push([reference.turn / rate, { type: "param", param: param(instrument, turn[1]), value: Number(turn[2]) }]);
  const { left, right } = play({ instrument, preset, rate, seconds: reference.seconds, messages });
  let gap = 0, signal = 0, error = 0;
  want.forEach((expected, i) => {
    const got = (i % 2 ? right : left)[(i >> 1) * reference.step];
    gap = Math.max(gap, Math.abs(got - expected));
    signal += expected * expected;
  });
  if (everySample) {
    const all = readFileSync(`${everySample}/${name.replace("/", "-")}.f32`);
    const samples = new Float32Array(all.buffer, all.byteOffset, all.length / 4);
    let power = 0, most = 0;
    for (let i = 0; i < samples.length; i++) {
      const off = samples[i] - (i % 2 ? right : left)[i >> 1];
      power += samples[i] ** 2;
      error += off * off;
      most = Math.max(most, Math.abs(off));
    }
    console.log(name.padEnd(32), `error ${(10 * Math.log10(error / power)).toFixed(1).padStart(7)} dB, largest ${most.toExponential(1)}`);
  }
  // SYN-1 places each pulse on a whole sample, so rounding in the last digit can move one.
  assert.ok(gap < (name === "syn/6" ? 5e-3 : 1e-4), `${name}: ${gap} from the engine`);
  assert.ok(signal > 0, `${name} is silent`);
  if (gap > worst.gap) worst = { name, gap };
  played += 1;
}
console.log(`PASS ${played} phrases match the engine. The furthest sample is ${worst.gap.toExponential(1)} off, in ${worst.name}`);

// ------------------------------------------------------------------ timing
const rate = reference.rate;
const loudest = (samples, from = 0, to = Infinity) => samples.subarray(Math.round(from * rate), Math.min(samples.length, Math.round(to * rate))).reduce((most, x) => Math.max(most, Math.abs(x)), 0);
const gap = (a, b) => a.reduce((most, x, i) => Math.max(most, Math.abs(x - b[i])), 0);
const june = (seconds, ...messages) => play({ instrument: "june", preset: "1", seconds, messages }).left;

// A note starts on its own frame, wherever that falls in a block.
const early = june(0.5, [1000 / rate, on(60, 100)]), late = june(0.5, [1037 / rate, on(60, 100)]);
assert.equal(loudest(early, 0, 1000 / rate), 0);
assert.ok(loudest(early, 1000 / rate, 1100 / rate) > 0);
assert.equal(gap(early.subarray(1000, 20000), late.subarray(1037, 20037)), 0);

// A repeated key is let go before it is struck again, whichever message came first.
const struck = [[0, on(60, 100)], [0.5, on(60, 100)], [0.5, off(60)], [1, off(60)]];
const repeated = june(4, ...struck);
assert.ok(loudest(repeated, 0.8, 0.95) > 0.02);
assert.ok(loudest(repeated, 3.9) < loudest(repeated, 0.8, 0.95) / 50);
// Two hands on one key: it sounds until the last lets go.
const both = june(6, [0, on(60, 100)], [0.1, on(60, 100)], [0.3, off(60)], [2, off(60)]);
assert.ok(loudest(both, 1.8, 2) > 0.02);
assert.ok(loudest(both, 5.9) < 1e-3);
// A note without a length does not hang, and an extra note-off does nothing.
assert.ok(loudest(june(3, [0.1, on(60, 100)], [0.1, off(60)], [0.2, off(60)]), 2.9) < 1e-3);

// All notes off: the queue from then on is empty, earlier notes stay, later calls count.
const song = [[0, on(48, 100)], [0.4, off(48)], [0.6, on(60, 100)], [0.8, off(60)], [1, on(72, 100)], [9, off(72)]];
const stopped = june(4, ...song, [0.5, { type: "release", sent: 0.2 }]);
assert.equal(gap(stopped, june(4, ...song.slice(0, 2))), 0);
const relaunched = june(4, ...song, [0.5, { type: "release", sent: 0.2 }], [0.5, on(64, 90, 0.2)]);
assert.equal(gap(relaunched, june(4, ...song.slice(0, 2), [0.5, on(64, 90)])), 0);
const held = june(4, [0, on(48, 100)], [9, off(48)], [0.5, { type: "release" }]);
assert.equal(gap(held, june(4, [0, on(48, 100)], [0.5, off(48)])), 0);
const restart = [[0.06, { type: "release", sent: 0.03 }], [0.16, on(60, 110, 0.08)]];
const withoutOldLaunch = june(0.5, [0, on(48, 100)], ...restart);
const withOldLaunch = june(0.5, [0, on(48, 100)], [0.23, { type: "release" }], ...restart);
assert.equal(gap(withOldLaunch, withoutOldLaunch), 0, "a stopped launch must not release restarted notes");
// Silence: a short fade, then nothing. The next note is clean.
const cut = june(1, [0, on(48, 100)], [0.3, on(50, 100)], [0.25, { type: "cut" }], [0.5, on(60, 100, 0.4)]);
assert.ok(loudest(cut, 0.24, 0.25) > 0.01);
assert.equal(loudest(cut, 0.2551, 0.5), 0);
assert.equal(gap(cut.subarray(0.5 * rate), june(0.5, [0, on(60, 100)])), 0);
const step = (samples, from, to) => loudest(samples.map((x, i) => x - (samples[i - 1] ?? 0)), from, to);
assert.ok(step(cut, 0.25, 0.256) < 1.5 * step(cut, 0.2, 0.25), "the fade clicks");
// Cancel only empties the queue.
assert.equal(gap(june(1, [0, on(48, 100)], [0.5, on(60, 100)], [0.6, { type: "param", param: 18, value: 1 }], [0.4, { type: "cancel" }]), june(1, [0, on(48, 100)])), 0);

// A note that starts with a preset change or a knob turn already has it.
for (const { id, presets } of api.catalog) {
  if (id === "tines" && !decoder) continue;
  const [from, to] = [presets[0].id, presets.at(-1).id];
  const messages = [[0.01, on(60, 80)], [0.5, off(60)]];
  const fresh = play({ instrument: id, preset: to, seconds: 1, messages });
  const changed = play({ instrument: id, preset: from, seconds: 1, messages: [...messages, [0.01, { type: "preset", preset: Number(to) }]] });
  assert.equal(gap(fresh.left, changed.left), 0, `${id} kept part of its old preset`);
}
console.log("PASS notes, cancels, cuts and changes happen on their frame");

const closing = play({ instrument: "june", preset: "1", seconds: 0.1, messages: [[0, on(60, 100)]], keep: true });
const closingId = closing.voice.device;
const output = [new Float32Array(BLOCK), new Float32Array(BLOCK)];
const render = (voice) => {
  inProcess = true;
  try { return voice.process([], [output]); }
  finally { inProcess = false; }
};
closing.send({ type: "close" });
const beforeClose = freed.length;
for (let i = 0; i < 4; i++) {
  globalThis.currentFrame += BLOCK;
  render(closing.voice);
}
assert.equal(freed.length, beforeClose, "fade completion must not free a device in process()");
assert.equal(closing.voice.said.at(-1).type, "drained");
assert.equal(loudest(output[0]) + loudest(output[1]), 0, "a drained device stays silent while awaiting control cleanup");
closing.send({ type: "free" });
assert.deepEqual(freed.slice(beforeClose), [{ id: closingId, inProcess: false }]);
assert.equal(closing.voice.said.at(-1).type, "closed");

const faulty = play({ instrument: "june", preset: "1", seconds: 0.1, messages: [], keep: true });
const faultyId = faulty.voice.device;
const beforeFault = freed.length;
faulty.voice.render = () => { throw new WebAssembly.RuntimeError("test processor fault"); };
assert.doesNotThrow(() => render(faulty.voice));
assert.equal(faulty.voice.said.at(-1).type, "faulted");
assert.equal(freed.length, beforeFault, "render errors must defer device cleanup to the control handler");
assert.equal(loudest(output[0]) + loudest(output[1]), 0, "a failed device stays silent until cleanup");
// A new voice can open after the failure while the old control message is in flight.
const healthy = play({ instrument: "june", preset: "1", seconds: 0.2, messages: [[0, on(60, 100)]], keep: true });
assert.notEqual(healthy.voice.device, faultyId, "the failed voice's slot is reserved until free");
assert.ok(loudest(healthy.left) > 0.02, "another voice can start during a processor failure");
faulty.send({ type: "free" });
assert.deepEqual(freed.slice(beforeFault), [{ id: faultyId, inProcess: false }]);
render(healthy.voice);
assert.ok(loudest(output[0]) > 1e-3, "the old control message must preserve the new voice");
const reused = play({ instrument: "june", preset: "1", seconds: 0.1, messages: [[0, on(67, 100)]], keep: true });
assert.equal(reused.voice.device, faultyId, "the old slot can be reused after control cleanup");
faulty.send({ type: "free" });
render(reused.voice);
assert.ok(loudest(output[0]) > 1e-3, "a repeated free must preserve the reused slot");
healthy.send({ type: "free" });
reused.send({ type: "free" });
console.log("PASS fade and error retire only the affected device through control messages");

// -------------------------------------------- every preset ends, every knob works
let longest = { seconds: 0 };
for (const { id, presets, controls } of api.catalog) {
  if (id === "tines" && !decoder) continue;
  for (const preset of presets) {
    const name = `${id} ${preset.label}`;
    // Low and high: key tracking does nothing around A4.
    const notes = [[0, on(28, 100)], [0.2, on(64, 100)], [0.4, on(100, 100)]];
    const { voice, send } = play({ instrument: id, preset: preset.id, seconds: 1, messages: [...notes, [0.8, { type: "release" }]], keep: true });
    const output = [new Float32Array(BLOCK), new Float32Array(BLOCK)];
    let seconds = 1, peak = 1;
    while (peak > 0 && seconds < 90) {
      peak = 0;
      for (const end = seconds + 0.5; seconds < end; seconds += BLOCK / rate) {
        globalThis.currentFrame += BLOCK;
        voice.process([], [output]);
        peak = Math.max(peak, loudest(output[0]), loudest(output[1]));
      }
    }
    send({ type: "free" });
    assert.ok(seconds < 90, `${name} never ends`);
    if (seconds > longest.seconds) longest = { name, seconds };

    for (const { id: control, param: index } of controls) {
      const [low, high] = [0, 1].map((value) => play({
        instrument: id, preset: preset.id, seconds: 1,
        messages: [[0, { type: "param", param: index, value }], ...notes, [0.8, { type: "release" }]],
      }));
      let change = 0, power = 0;
      for (const side of ["left", "right"]) low[side].forEach((x, i) => { change += (x - high[side][i]) ** 2; power += Math.max(x * x, high[side][i] ** 2); });
      const db = 10 * Math.log10(change / power);
      if (control in preset.values) assert.ok(db > -35, `${name}: ${control} does nothing (${db} dB)`);
      else assert.ok(db < -90, `${name}: ${control} is left out but works (${db} dB)`);
    }
  }
}
console.log(`PASS every preset ends after its last note (${longest.name} takes ${longest.seconds.toFixed(0)} s) and every knob shown is heard`);

// ------------------------------------------------- Tines, recordings missing
if (decoder) {
  const messages = [[0, on(60, 40)], [0.4, on(30, 100)], [0.4, off(60)], [0.8, off(30)]];
  const strike = () => play({ instrument: "tines", preset: "0", seconds: 1.2, messages, keep: true });
  const complete = strike();
  complete.send({ type: "free" });
  // A second copy of the worklet has its own engine, as a second audio context does.
  await import(new URL("studio-instruments-worklet.js?second", site));
  const second = new Processor();
  await new Promise((resolve) => {
    second.heard = resolve;
    second.port.onmessage({ data: { type: "engine", bytes: engine, recordingBytes, correlations: [...assets.tinesCorrelations] } });
  });
  const send = (asset) => {
    const { stdout } = spawnSync(decoder[0], decoder.slice(1), { input: read(asset.path), maxBuffer: 1 << 26 });
    hand(asset, stdout, second);
  };
  const files = assets.recordings.filter(({ instrument }) => instrument === "tines");
  files.filter(({ first }) => first).forEach(send);
  const preview = play({ instrument: "tines", preset: "0", seconds: 0.01, messages: [], keep: true });
  preview.send({ type: "probe", notes: [[60, 40], [30, 100]] });
  const requested = (result) => result.voice.said.filter(({ type }) => type === "wanted").flatMap(({ slots }) => slots);
  assert.deepEqual(requested(preview), [6, 21, 30], "prepare must request the same sample layers as playback");
  preview.send({ type: "free" });
  const near = strike();
  assert.ok(loudest(near.left, 0, 0.4) > 0.001 && loudest(near.left, 0.4, 0.8) > 0.01, "every key sounds with the first recordings");
  assert.deepEqual(requested(near), [], "render must not post sample requests");
  near.send({ type: "collect" });
  const wanted = requested(near);
  assert.deepEqual(wanted, [6, 21, 30]);
  near.send({ type: "free" });
  files.filter(({ first, slots }) => !first && slots.some((slot) => wanted.includes(slot))).forEach(send);
  const exact = strike();
  exact.send({ type: "collect" });
  assert.deepEqual(requested(exact), []);
  assert.equal(gap(exact.left, complete.left) + gap(exact.right, complete.right), 0);
  exact.send({ type: "free" });
  console.log("PASS Tines plays every key at once and asks for the recordings it lacks");
}
