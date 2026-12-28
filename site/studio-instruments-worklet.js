// SPDX-License-Identifier: GPL-3.0-or-later
// Plays Rusty's native instruments on the audio thread. The sound comes from
// media/studio/instruments.wasm, which is the app's own instrument code
// (crates/daw-web-instruments). This file only keeps time: every note, knob
// turn and preset change happens on its exact sample frame.
// studio-instruments.js sends the messages. See media/studio/README.md.

/** Notes at one moment run in this order, so a repeated note is let go first. */
const RANK = { cut: 0, release: 0, preset: 1, param: 1, off: 2, on: 3 };
const FADE_SECONDS = 0.005;

/** One engine and one set of recordings serve every instrument in the page's audio context. */
const shared = { engine: null, broken: null };

function fail(message) {
  shared.broken ??= message;
  return new Error(shared.broken);
}

class RustyInstrument extends AudioWorkletProcessor {
  constructor() {
    super();
    this.device = -1;
    this.kind = -1;
    this.queue = [];
    this.count = 0;
    this.fade = 0;
    this.closing = false;
    this.closed = false;
    this.told = false;
    this.port.onmessage = ({ data }) => {
      try {
        this.receive(data);
      } catch (error) {
        // A trap leaves the engine's memory in an unknown state.
        if (error instanceof WebAssembly.RuntimeError) fail(error.message);
        this.port.postMessage({ type: "failed", request: data.request, message: String(error.message || error) });
      }
    };
  }

  receive(data) {
    if (this.closed) return;
    if (data.type === "engine") {
      // The browser compiles away from the audio thread.
      WebAssembly.instantiate(data.bytes, {}).then(({ instance }) => {
        shared.engine = instance.exports;
        data.correlations.forEach((value, region) => shared.engine.rusty_correlation(region, value));
        this.port.postMessage({ type: "done", request: data.request });
      }).catch((error) => this.port.postMessage({ type: "failed", request: data.request, message: String(error.message || error) }));
      return;
    }
    if (shared.broken) throw fail();
    const engine = shared.engine;
    switch (data.type) {
      case "sample": {
        // A recording arrives in pieces, so copying one never holds up the sound.
        if (data.offset === 0) this.stage = engine.rusty_stage(data.total);
        new Uint8Array(engine.memory.buffer).set(new Uint8Array(data.bytes), this.stage + data.offset);
        if (data.offset + data.bytes.byteLength < data.total) return;
        const [first, ...others] = data.slots;
        if (!engine.rusty_commit(first)) throw new Error("the recording was not accepted");
        for (const slot of others) engine.rusty_share(slot, first);
        break;
      }
      case "open":
        this.kind = data.kind;
        this.device = engine.rusty_new(data.kind, data.preset, sampleRate);
        if (this.device < 0) throw new Error("the instrument did not start");
        break;
      case "probe":
        for (const [note, velocity] of data.notes) engine.rusty_probe(this.device, note, velocity);
        this.askForRecordings();
        break;
      case "close":
        this.cancel(0, true);
        this.queue.length = 0;
        if (this.device < 0 || engine.rusty_asleep(this.device)) this.free();
        else {
          this.closing = true;
          this.cut();
        }
        return;
      case "free":
        this.free();
        return;
      case "release":
      case "cut":
        this.cancel(this.frame(data.time), data.type === "cut");
        this.schedule(data);
        return;
      case "cancel":
        this.cancel(this.frame(data.time), true);
        return;
      default:
        if (data.type === "on" && data.sampled) {
          engine.rusty_probe(this.device, data.note, data.velocity);
          this.askForRecordings();
        }
        this.schedule(data);
        return;
    }
    if (data.request !== undefined) this.port.postMessage({ type: "done", request: data.request });
  }

  askForRecordings() {
    const slots = [];
    for (let slot = shared.engine.rusty_wanted(); slot >= 0; slot = shared.engine.rusty_wanted()) slots.push(slot);
    if (slots.length) this.port.postMessage({ type: "wanted", slots });
  }

  frame(time) {
    return Math.max(currentFrame, Math.round(time * sampleRate));
  }

  schedule(event) {
    event.frame = this.frame(event.time);
    event.order = this.count++;
    this.insert(event);
  }

  insert(event) {
    const later = (a, b) => a.frame - b.frame || RANK[a.type] - RANK[b.type] || a.order - b.order;
    let low = 0, high = this.queue.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (later(this.queue[middle], event) <= 0) low = middle + 1;
      else high = middle;
    }
    this.queue.splice(low, 0, event);
  }

  /** Forget notes from this frame on, and knob turns and presets too if asked. */
  cancel(frame, everything) {
    this.queue = this.queue.filter((event) => event.frame < frame || !(everything || event.type === "on" || event.type === "off"));
  }

  /** Views of the device's outputs. The memory moves when it grows. */
  look(length) {
    const memory = shared.engine.memory.buffer;
    if (this.left?.buffer === memory && this.left.length === length) return;
    this.left = new Float32Array(memory, shared.engine.rusty_left(this.device), length);
    this.right = new Float32Array(memory, shared.engine.rusty_right(this.device), length);
  }

  cut() {
    this.fadeLength = Math.max(1, Math.round(FADE_SECONDS * sampleRate));
    this.fade = this.fadeLength;
  }

  free() {
    if (this.device >= 0) shared.engine.rusty_free(this.device);
    this.device = -1;
    this.closed = true;
    this.queue.length = 0;
    this.port.postMessage({ type: "closed" });
  }

  run(event) {
    const engine = shared.engine, id = this.device;
    switch (event.type) {
      case "on":
        engine.rusty_note_on(id, event.note, event.velocity);
        // A knob may have moved since the note was sent, and with it the recordings it needs.
        if (event.sampled) this.askForRecordings();
        break;
      case "off":
        if (engine.rusty_note_off(id, event.note)) break;
        // A note as short as its own start: let it begin, then let go.
        if (this.queue.some((next) => next.frame === event.frame && next.type === "on" && next.note === event.note && next.order < event.order)) {
          event.frame += 1;
          this.insert(event);
        }
        break;
      case "param":
        engine.rusty_param(id, event.param, event.value);
        break;
      case "preset":
        engine.rusty_preset(id, event.preset);
        break;
      case "release":
        engine.rusty_release_all(id);
        break;
      case "cut":
        if (!engine.rusty_asleep(id)) this.cut();
        break;
    }
  }

  process(_, [output]) {
    if (this.closed) return false;
    if (this.device < 0) return true;
    if (shared.broken) {
      if (!this.told) this.port.postMessage({ type: "failed", message: shared.broken });
      this.told = true;
      return true;
    }
    try {
      this.render(output);
    } catch (error) {
      for (const channel of output) channel.fill(0);
      fail(String(error.message || error));
    }
    return true;
  }

  render(output) {
    const engine = shared.engine, id = this.device, frames = output[0].length;
    let at = 0;
    while (at < frames) {
      // A cut fades out first. Whatever comes next waits those few milliseconds.
      while (!this.fade && this.queue.length && this.queue[0].frame <= currentFrame + at) this.run(this.queue.shift());
      let length = frames - at;
      if (this.fade) length = Math.min(length, this.fade);
      else if (this.queue.length) length = Math.min(length, this.queue[0].frame - currentFrame - at);
      if (engine.rusty_asleep(id)) {
        for (const channel of output) channel.fill(0, at, at + length);
      } else {
        engine.rusty_render(id, length);
        this.look(length);
        output[0].set(this.left, at);
        output[1]?.set(this.right, at);
      }
      if (this.fade) {
        for (const channel of output) {
          for (let i = 0; i < length; i++) channel[at + i] *= (this.fade - i) / this.fadeLength;
        }
        this.fade -= length;
        if (!this.fade) {
          engine.rusty_silence(id);
          if (this.closing) {
            for (const channel of output) channel.fill(0, at + length);
            this.free();
            return;
          }
        }
      }
      at += length;
    }
  }
}

registerProcessor("rusty-instrument", RustyInstrument);
