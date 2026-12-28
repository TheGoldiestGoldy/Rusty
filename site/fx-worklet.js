// SPDX-License-Identifier: GPL-3.0-or-later
// EQ3, COMP, LIMITER, BITCRUSH, UTILITY and CHORUS for the browser. Each class
// is a port of the device with the same name in crates/daw-engine/src/effects.rs
// or beat_effects.rs. scripts/test-site-fx.mjs compares them with samples
// rendered by the Rust engine.

const TAU = Math.PI * 2;
const HALF_PI = Math.PI / 2;
const GLIDE_S = 0.02;
const COEFF_INTERVAL = 32;
const dbAmp = (db) => 10 ** (db / 20);
const clamp = (x, low, high) => Math.min(high, Math.max(low, x));
const onePole = (hz, rate) => 1 - Math.exp(-TAU * hz / rate);

/** A value that travels to its target in a straight line. */
class Glide {
  constructor(value) { this.now = value; this.to = value; this.step = 0; this.left = 0; }
  set(value, frames) {
    if (value === this.to) return;
    this.to = value;
    this.left = frames;
    if (frames > 0) this.step = (value - this.now) / frames;
    else this.now = value;
  }
  next() {
    if (this.left > 0) {
      this.left -= 1;
      this.now = this.left === 0 ? this.to : this.now + this.step;
    }
    return this.now;
  }
}

class Eq3 {
  constructor(rate) {
    this.low = [0, 0];
    this.high = [0, 0];
    this.aLow = clamp(onePole(230, rate), 0, 1);
    this.aHigh = clamp(onePole(3200, rate), 0, 1);
    this.gains = [new Glide(1), new Glide(1), new Glide(1)];
  }
  set(p, frames) {
    [p.low, p.mid, p.high].forEach((db, i) => this.gains[i].set(dbAmp(clamp(db, -24, 24)), frames));
  }
  process(io) {
    const a = this.gains[0].next(), b = this.gains[1].next(), c = this.gains[2].next();
    for (let ch = 0; ch < 2; ch++) {
      const v = io[ch];
      this.low[ch] += this.aLow * (v - this.low[ch]);
      this.high[ch] += this.aHigh * (v - this.high[ch]);
      const low = this.low[ch], high = v - this.high[ch];
      io[ch] = low * a + (v - low - high) * b + high * c;
    }
  }
}

/** Gain reduction in positive dB, with a 6 dB soft knee. */
function reductionDb(input, threshold, ratio) {
  const knee = 6, slope = 1 - 1 / Math.max(1, ratio), over = input - threshold;
  if (over <= -knee / 2) return 0;
  if (over >= knee / 2) return over * slope;
  const x = over + knee / 2;
  return slope * x * x / (2 * knee);
}

class Compressor {
  constructor(rate) {
    this.rate = rate;
    this.threshold = new Glide(-18);
    this.ratio = new Glide(4);
    this.attack = new Glide(10);
    this.release = new Glide(120);
    this.reduction = 0;
    this.peak = 0;
  }
  set(p, frames) {
    this.threshold.set(clamp(p.threshold, -60, 0), frames);
    this.ratio.set(clamp(p.ratio, 1, 20), frames);
    this.attack.set(clamp(p.attack, 0.1, 200), frames);
    this.release.set(clamp(p.release, 5, 2000), frames);
  }
  process(io) {
    const level = Math.max(Math.abs(io[0]), Math.abs(io[1]));
    const input = level > 1e-6 ? 20 * Math.log10(level) : -120;
    const attack = this.attack.next(), release = this.release.next();
    const target = reductionDb(input, this.threshold.next(), this.ratio.next());
    const ms = target > this.reduction ? attack : release;
    this.reduction = target + (this.reduction - target) * Math.exp(-1 / (ms * 0.001 * this.rate));
    if (this.reduction < 1e-6) this.reduction = 0;
    this.peak = Math.max(this.peak, this.reduction);
    const gain = dbAmp(-this.reduction);
    io[0] *= gain;
    io[1] *= gain;
  }
}

/** Brickwall limiter with 1.5 ms of lookahead. It reports that latency in the app. */
class Limiter {
  constructor(rate) {
    this.rate = rate;
    this.window = Math.max(1, Math.round(0.0015 * rate)) + 1;
    const n = this.window;
    this.delay = [new Float64Array(n), new Float64Array(n)];
    this.pos = 0;
    this.minFrames = new Float64Array(n);
    this.minGains = new Float64Array(n);
    this.head = 0;
    this.count = 0;
    this.average = new Float64Array(n).fill(1);
    this.averagePos = 0;
    this.sum = n;
    this.held = 1;
    this.frame = 0;
    this.gain = new Glide(1);
    this.ceiling = new Glide(dbAmp(-0.3));
    this.release = 100;
    this.peak = 0;
    this.on = true;
  }
  set(p, frames) {
    this.gain.set(dbAmp(clamp(p.gain, 0, 24)), frames);
    this.ceiling.set(dbAmp(clamp(p.ceiling, -12, 0)), frames);
    this.release = clamp(p.release, 10, 1000);
  }
  minimum(gain) {
    const n = this.window;
    while (this.count > 0 && this.minGains[(this.head + this.count - 1) % n] >= gain) this.count -= 1;
    if (this.count > 0 && this.minFrames[this.head] + n <= this.frame) {
      this.head = (this.head + 1) % n;
      this.count -= 1;
    }
    const slot = (this.head + this.count) % n;
    this.minFrames[slot] = this.frame;
    this.minGains[slot] = gain;
    this.count += 1;
    return this.minGains[this.head];
  }
  process(io) {
    const n = this.window, drive = this.gain.next(), ceiling = this.ceiling.next();
    const left = io[0] * drive, right = io[1] * drive;
    const peak = Math.max(Math.abs(left), Math.abs(right));
    const low = this.minimum(peak > ceiling ? ceiling / peak : 1);
    this.frame += 1;
    this.held = low < this.held ? low : low + (this.held - low) * Math.exp(-1 / (this.release * 0.001 * this.rate));
    this.sum += this.held - this.average[this.averagePos];
    this.average[this.averagePos] = this.held;
    this.averagePos = (this.averagePos + 1) % n;
    const gain = clamp(this.sum / n, 0, 1);
    this.peak = Math.max(this.peak, -20 * Math.log10(Math.max(gain, 1e-6)));
    this.delay[0][this.pos] = left;
    this.delay[1][this.pos] = right;
    this.pos = (this.pos + 1) % n;
    io[0] = clamp(this.delay[0][this.pos] * gain, -ceiling, ceiling);
    io[1] = clamp(this.delay[1][this.pos] * gain, -ceiling, ceiling);
  }
}

class Bitcrusher {
  constructor() {
    this.bits = new Glide(8);
    this.wet = new Glide(1);
    this.hold = 1;
    this.counter = Infinity;
    this.held = [0, 0];
  }
  set(p, frames) {
    this.bits.set(clamp(p.bits, 1, 16), frames);
    this.hold = clamp(p.hold, 1, 50);
    this.wet.set(clamp(p.wet, 0, 1), frames);
  }
  process(io) {
    this.counter += 1;
    if (this.counter >= this.hold) {
      this.counter -= this.hold;
      if (!(this.counter < this.hold)) this.counter = 0;
      this.held[0] = io[0];
      this.held[1] = io[1];
    }
    const levels = 2 ** (this.bits.next() - 1), wet = this.wet.next();
    for (let ch = 0; ch < 2; ch++) {
      const x = this.held[ch] * levels;
      // Rust rounds halves away from zero.
      const crushed = Math.sign(x) * Math.floor(Math.abs(x) + 0.5) / levels;
      io[ch] += (crushed - io[ch]) * wet;
    }
  }
}

class Utility {
  constructor(rate) {
    this.rate = rate;
    this.gain = new Glide(1);
    this.pan = new Glide(0);
    this.width = new Glide(1);
    this.bass = new Glide(0);
    this.dcLow = [0, 0];
    this.dcA = onePole(10, rate);
    this.bassHigh = [0, 0, 0, 0];
    this.bassA = 0;
    this.countdown = 0;
    this.mono = this.swap = this.dc = false;
    this.phase = 0;
  }
  set(p, frames) {
    this.gain.set(p.gain <= -59.5 ? 0 : dbAmp(clamp(p.gain, -60, 24)), frames);
    this.pan.set(clamp(p.pan, -1, 1), frames);
    this.width.set(clamp(p.width, 0, 2), frames);
    this.bass.set(p.bass <= 1 ? 0 : clamp(p.bass, 50, 500), frames);
    this.mono = !!p.mono;
    this.swap = !!p.swap;
    this.dc = !!p.dc;
    this.phase = clamp(Math.round(p.phase), 0, 3);
  }
  process(io) {
    let left = io[0], right = io[1];
    if (this.dc) {
      this.dcLow[0] += this.dcA * (left - this.dcLow[0]);
      left -= this.dcLow[0];
      this.dcLow[1] += this.dcA * (right - this.dcLow[1]);
      right -= this.dcLow[1];
    }
    const mid = (left + right) * 0.5;
    let side = (left - right) * 0.5;
    const hz = this.bass.next();
    if (hz > 1) {
      if (this.countdown === 0) {
        this.bassA = onePole(hz, this.rate);
        this.countdown = COEFF_INTERVAL;
      }
      this.countdown -= 1;
      for (let i = 0; i < 4; i++) {
        this.bassHigh[i] += this.bassA * (side - this.bassHigh[i]);
        side -= this.bassHigh[i];
      }
    }
    const width = this.width.next();
    side = this.mono ? 0 : side * width;
    left = mid + side;
    right = mid - side;
    if (this.phase === 1 || this.phase === 3) left = -left;
    if (this.phase === 2 || this.phase === 3) right = -right;
    if (this.swap) [left, right] = [right, left];
    const gain = this.gain.next(), pan = this.pan.next();
    if (pan > 0) left *= 1 - pan;
    else if (pan < 0) right *= 1 + pan;
    io[0] = left * gain;
    io[1] = right * gain;
  }
}

// One turn of the LFO, for FREE, 1/16 ... 1/2 in quarter notes, then 1, 2 and 4 bars.
const SYNC_LENGTHS = [0, 0.25, 0.5, 1, 2, 1, 2, 4];

class Chorus {
  constructor(rate) {
    this.rate = rate;
    let length = 1;
    while (length < Math.ceil(0.042 * rate) + 3) length *= 2;
    this.mask = length - 1;
    this.lines = [new Float64Array(length), new Float64Array(length)];
    this.write = 0;
    this.phase = 0;
    this.sync = 0;
    this.bpm = 120;
    this.bar = 4; // quarter notes in a bar
    this.hz = new Glide(0.45);
    this.depth = new Glide(0.35);
    this.delay = new Glide(15);
    this.spread = new Glide(0.7);
    this.feedback = new Glide(0.1);
    this.voices = new Glide(2);
    this.ensemble = new Glide(0);
    this.mix = new Glide(0.4);
  }
  set(p, frames) {
    this.sync = clamp(Math.round(p.sync), 0, 7);
    this.hz.set(clamp(p.rate, 0.05, 20), frames);
    this.depth.set(clamp(p.depth, 0, 1), frames);
    this.delay.set(clamp(p.delay, 2, 30), frames);
    this.spread.set(clamp(p.spread, 0, 1), frames);
    this.feedback.set(clamp(p.feedback, -0.75, 0.75), frames);
    this.voices.set(clamp(p.voices, 2, 4), frames);
    this.ensemble.set(p.ensemble ? 1 : 0, frames);
    this.mix.set(clamp(p.mix, 0, 1), frames);
  }
  read(line, frames) {
    const whole = Math.floor(frames);
    const a = (this.write - whole) & this.mask, b = (a - 1) & this.mask;
    return line[a] + (line[b] - line[a]) * (frames - whole);
  }
  process(io) {
    const hz = this.hz.next(), depth = this.depth.next(), delay = this.delay.next();
    const spread = this.spread.next(), feedback = this.feedback.next(), voices = this.voices.next();
    const ensemble = this.ensemble.next(), mix = this.mix.next();
    const quarters = SYNC_LENGTHS[this.sync] * (this.sync >= 5 ? this.bar : 1);
    const turn = TAU * this.phase;
    // The free LFO adds up in single precision in the app, so it does here too.
    const next = quarters ? this.phase + this.bpm / 60 / quarters / this.rate : Math.fround(this.phase + Math.fround(hz / this.rate));
    this.phase = next % 1;
    const center = delay * 0.001 * this.rate, span = 0.4 * center * depth;
    let left = 0, right = 0;
    for (let voice = 0; voice < 4; voice++) {
      const weight = clamp(voices - voice, 0, 1);
      if (weight === 0) break;
      const a = turn + voice * HALF_PI, b = a + spread * HALF_PI;
      const lfoA = Math.sin(a) * (1 - 0.2 * ensemble) + Math.sin(2 * a + voice) * 0.2 * ensemble;
      const lfoB = Math.sin(b) * (1 - 0.2 * ensemble) + Math.sin(2 * b + voice) * 0.2 * ensemble;
      left += this.read(this.lines[0], Math.max(1, center + span * lfoA)) * weight;
      right += this.read(this.lines[1], Math.max(1, center + span * lfoB)) * weight;
    }
    left /= voices;
    right /= voices;
    this.lines[0][this.write] = io[0] + left * feedback;
    this.lines[1][this.write] = io[1] + right * feedback;
    this.write = (this.write + 1) & this.mask;
    io[0] = io[0] * (1 - mix) + left * mix;
    io[1] = io[1] * (1 - mix) + right * mix;
  }
}

// A persistent dry delay keeps parallel tracks and bypass transitions on the
// limiter's 1.5 ms boundary. It uses exactly the limiter's rounded frame count.
class StereoDelay {
  constructor(frames) {
    this.left = new Float64Array(frames);
    this.right = new Float64Array(frames);
    this.frames = frames;
    this.pos = 0;
  }
  process(io) {
    const { left, right, pos } = this;
    const x = io[0], y = io[1];
    io[0] = left[pos];
    io[1] = right[pos];
    left[pos] = x;
    right[pos] = y;
    this.pos = (pos + 1) % this.frames;
  }
}

const DEVICES = { eq3: Eq3, comp: Compressor, limiter: Limiter, bitcrush: Bitcrusher, utility: Utility, chorus: Chorus };

/** The six devices in series. A switched-off device crossfades to its input. */
class Strip {
  constructor(rate, aligned = false) {
    this.glide = Math.round(GLIDE_S * rate);
    this.slots = Object.entries(DEVICES).map(([id, Device]) => ({
      id, device: new Device(rate), on: new Glide(aligned ? 0 : 1), active: !aligned,
    }));
    this.io = [0, 0];
    const frames = this.slots[2].device.window - 1;
    this.limiterDry = aligned ? new StereoDelay(frames) : null;
    this.trackDry = aligned ? new StereoDelay(frames) : null;
    this.dry = [0, 0];
    this.bypassed = new Glide(0);
  }
  bypass(on, frames = this.glide) { this.bypassed.set(on ? 1 : 0, frames); }
  set(id, values, on, frames = this.glide) {
    const slot = this.slots.find((s) => s.id === id);
    slot.device.set(values, frames);
    slot.on.set(on ? 1 : 0, frames);
  }
  tempo(bpm, bar = 4) { Object.assign(this.slots.find((s) => s.id === "chorus").device, { bpm, bar }); }
  process(io) {
    // A bad sample from outside must not reach a delay line or a filter: it
    // would stay there, and the strip would be silent from then on.
    if (!Number.isFinite(io[0])) io[0] = 0;
    if (!Number.isFinite(io[1])) io[1] = 0;
    const dry = this.dry;
    let trackLeft = 0, trackRight = 0;
    if (this.trackDry) {
      dry[0] = io[0];
      dry[1] = io[1];
      this.trackDry.process(dry);
      trackLeft = dry[0];
      trackRight = dry[1];
    }
    for (const slot of this.slots) {
      const { id, device, on } = slot;
      const amount = on.next();
      let left = io[0], right = io[1];
      if (id === "limiter" && this.limiterDry) {
        dry[0] = left;
        dry[1] = right;
        this.limiterDry.process(dry);
        left = dry[0];
        right = dry[1];
        device.process(io);
      } else if (amount > 0) {
        device.process(io);
      } else if (slot.active && id === "chorus") {
        device.lines[0].fill(0);
        device.lines[1].fill(0);
      }
      slot.active = amount > 0;
      if (amount < 1) {
        io[0] = left + (io[0] - left) * amount;
        io[1] = right + (io[1] - right) * amount;
      }
    }
    const bypass = this.bypassed.next();
    if (bypass > 0) {
      io[0] += (trackLeft - io[0]) * bypass;
      io[1] += (trackRight - io[1]) * bypass;
    }
    if (!Number.isFinite(io[0])) io[0] = 0;
    if (!Number.isFinite(io[1])) io[1] = 0;
  }
  /** Deepest gain reduction since the last call, in dB. */
  reductions() {
    const read = (id) => {
      const { device, on } = this.slots.find((s) => s.id === id);
      const peak = on.to ? device.peak : 0;
      device.peak = 0;
      return peak;
    };
    return { comp: read("comp"), limiter: read("limiter") };
  }
}

if (typeof registerProcessor === "function") {
  registerProcessor("rusty-strip", class extends AudioWorkletProcessor {
    constructor(options) {
      super();
      this.strip = new Strip(sampleRate, !!options?.processorOptions?.aligned);
      this.blocks = 0;
      this.port.onmessage = ({ data }) => {
        if (data.bpm) this.strip.tempo(data.bpm, data.bar);
        const frames = data.immediate ? 0 : undefined;
        if (data.id) this.strip.set(data.id, data.values, data.on, frames);
        if (typeof data.bypass === "boolean") this.strip.bypass(data.bypass, frames);
      };
    }
    process([input], [output]) {
      const inLeft = input[0], inRight = input[1] || input[0];
      const io = this.strip.io;
      for (let i = 0; i < output[0].length; i++) {
        io[0] = inLeft ? inLeft[i] : 0;
        io[1] = inRight ? inRight[i] : 0;
        this.strip.process(io);
        output[0][i] = io[0];
        output[1][i] = io[1];
      }
      if (++this.blocks % 12 === 0) this.port.postMessage(this.strip.reductions());
      return true;
    }
  });
}

globalThis.RustyStrip = Strip;
