// SPDX-License-Identifier: GPL-3.0-or-later
// Plays Rusty's native instruments on the audio thread. The sound comes from
// media/studio/instruments.wasm, which is the app's own instrument code
// (crates/daw-web-instruments). This file only keeps time: every note, knob
// turn and preset change happens on its exact sample frame.
// studio-instruments.js sends the messages. See media/studio/README.md.

/** Notes at one moment run in this order, so a repeated note is let go first. */
const RANK = { cut: 0, release: 0, preset: 1, param: 1, off: 2, on: 3 };
const FADE_SECONDS = 0.005;
const MAX_EVENTS = 2048;
const MAX_BLOCK = 1024;
const SAMPLE_PIECE = 1 << 16;
const DRAINED = { type: "drained" };
const FAULTED = { type: "faulted", message: "the audio processor stopped" };
const CLOSED = { type: "closed" };
const compareEvents = (a, b) => a.frame - b.frame || RANK[a.type] - RANK[b.type] || a.order - b.order;

/** One engine and one set of recordings serve every instrument in the page's audio context. */
const shared = { engine: null, samples: null, pcm: null };

function refreshMemoryView() {
  const buffer = shared.engine?.memory.buffer;
  if (buffer && buffer !== shared.samples?.buffer) {
    shared.samples = new Float32Array(buffer);
    shared.pcm = new Uint8Array(buffer);
  }
}

class RustyInstrument extends AudioWorkletProcessor {
  constructor() {
    super();
    this.device = -1;
    this.queue = new Array(MAX_EVENTS);
    this.head = 0;
    this.pending = 0;
    this.count = 0;
    this.fade = 0;
    this.closing = false;
    this.retiring = false;
    this.closed = false;
    this.port.onmessage = ({ data }) => {
      try {
        this.receive(data);
      } catch (error) {
        this.port.postMessage({ type: "failed", request: data.request, message: String(error.message || error) });
        if (error instanceof WebAssembly.RuntimeError && this.device >= 0) this.free();
      } finally {
        refreshMemoryView();
      }
    };
  }

  receive(data) {
    if (this.closed) return;
    if (data.type === "free") {
      this.free();
      return;
    }
    if (this.retiring || this.closing) return;
    if (data.type === "engine") {
      // The browser compiles away from the audio thread.
      WebAssembly.instantiate(data.bytes, {}).then(({ instance }) => {
        const engine = instance.exports;
        if (data.recordingBytes > engine.rusty_recording_capacity()) throw new Error("the recording bank is too large");
        shared.engine = engine;
        refreshMemoryView();
        data.correlations.forEach((value, region) => shared.engine.rusty_correlation(region, value));
        this.port.postMessage({ type: "done", request: data.request });
      }).catch((error) => this.port.postMessage({ type: "failed", request: data.request, message: String(error.message || error) }));
      return;
    }
    const engine = shared.engine;
    switch (data.type) {
      case "sample":
        this.acceptSample(data);
        break;
      case "open":
        this.device = engine.rusty_new(data.kind, data.preset, sampleRate);
        if (this.device < 0) throw new Error("the instrument did not start");
        this.left = engine.rusty_left(this.device) / Float32Array.BYTES_PER_ELEMENT;
        this.right = engine.rusty_right(this.device) / Float32Array.BYTES_PER_ELEMENT;
        break;
      case "probe":
        for (const [note, velocity] of data.notes) engine.rusty_probe(this.device, note, velocity);
        this.askForRecordings();
        break;
      case "collect":
        this.askForRecordings();
        break;
      case "close":
        this.cancel(0, true);
        if (this.device < 0 || engine.rusty_asleep(this.device)) this.free();
        else {
          this.closing = true;
          this.cut();
        }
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
        this.schedule(data);
        return;
    }
    if (data.request !== undefined) this.port.postMessage({ type: "done", request: data.request });
  }

  acceptSample({ total, offset, bytes, slots }) {
    const length = bytes.byteLength;
    if (!Number.isInteger(total) || total > 0x7fff_ffff || !Number.isInteger(offset) || offset < 0 ||
        !length || length > SAMPLE_PIECE || offset + length > total || slots.length < 1 || slots.length > 2) {
      throw new Error("invalid recording piece");
    }
    const engine = shared.engine;
    if (offset === 0) {
      const address = engine.rusty_stage(total);
      if (!address) throw new Error("the recording did not fit");
      this.upload = { address, total, next: 0 };
    }
    const upload = this.upload;
    if (upload?.next !== offset || upload.total !== total) throw new Error("recording pieces arrived out of order");
    shared.pcm.set(bytes, upload.address + offset);
    upload.next += length;
    if (upload.next < total) return;
    this.upload = null;
    const [first, alias] = slots;
    if (!engine.rusty_commit(first)) throw new Error("the recording was not accepted");
    if (alias !== undefined) engine.rusty_share(alias, first);
  }

  askForRecordings() {
    const first = shared.engine.rusty_wanted();
    if (first < 0) return;
    const slots = [first];
    for (let slot = shared.engine.rusty_wanted(); slot >= 0; slot = shared.engine.rusty_wanted()) slots.push(slot);
    this.port.postMessage({ type: "wanted", slots });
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
    if (this.pending === MAX_EVENTS) throw new Error("too many pending instrument events");
    let low = 0, high = this.pending;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (compareEvents(this.eventAt(middle), event) <= 0) low = middle + 1;
      else high = middle;
    }
    for (let index = this.pending; index > low; index--) {
      this.queue[(this.head + index) % MAX_EVENTS] = this.eventAt(index - 1);
    }
    this.queue[(this.head + low) % MAX_EVENTS] = event;
    this.pending++;
  }

  eventAt(index) {
    return this.queue[(this.head + index) % MAX_EVENTS];
  }

  takeEvent() {
    const event = this.queue[this.head];
    this.queue[this.head] = undefined;
    this.head = (this.head + 1) % MAX_EVENTS;
    this.pending--;
    return event;
  }

  /** Forget queued notes and transport changes, and knob turns and presets if asked. */
  cancel(frame, everything) {
    let kept = 0;
    for (let index = 0; index < this.pending; index++) {
      const event = this.eventAt(index);
      if (event.frame < frame || (!everything && (event.type === "param" || event.type === "preset"))) {
        this.queue[(this.head + kept) % MAX_EVENTS] = event;
        kept++;
      }
    }
    for (let index = kept; index < this.pending; index++) this.queue[(this.head + index) % MAX_EVENTS] = undefined;
    this.pending = kept;
  }

  cut() {
    this.fadeLength = Math.max(1, Math.round(FADE_SECONDS * sampleRate));
    this.fade = this.fadeLength;
  }

  retire(message) {
    // Keep this processor silent until the page sends a control message to free it.
    this.retiring = true;
    this.port.postMessage(message);
  }

  free() {
    const id = this.device;
    this.device = -1;
    this.closed = true;
    this.cancel(0, true);
    try {
      if (id >= 0) shared.engine.rusty_free(id);
    } finally {
      this.port.postMessage(CLOSED);
    }
  }

  run(event) {
    const engine = shared.engine, id = this.device;
    switch (event.type) {
      case "on":
        engine.rusty_note_on(id, event.note, event.velocity);
        break;
      case "off":
        if (engine.rusty_note_off(id, event.note)) break;
        // A note as short as its own start: let it begin, then let go.
        for (let index = 0; index < this.pending; index++) {
          const next = this.eventAt(index);
          if (next.frame !== event.frame) break;
          if (next.type === "on" && next.note === event.note && next.order < event.order) {
            event.frame += 1;
            this.insert(event);
            break;
          }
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
    if (this.retiring) {
      output[0].fill(0);
      output[1]?.fill(0);
      return true;
    }
    try {
      this.render(output);
    } catch {
      output[0].fill(0);
      output[1]?.fill(0);
      this.retire(FAULTED);
    }
    return true;
  }

  render(output) {
    const { engine, samples } = shared, id = this.device;
    const left = output[0], right = output[1], frames = left.length;
    let at = 0;
    while (at < frames) {
      // A cut fades out first. Whatever comes next waits those few milliseconds.
      while (!this.fade && this.pending && this.eventAt(0).frame <= currentFrame + at) this.run(this.takeEvent());
      let length = Math.min(frames - at, MAX_BLOCK);
      if (this.fade) length = Math.min(length, this.fade);
      else if (this.pending) length = Math.min(length, this.eventAt(0).frame - currentFrame - at);
      if (engine.rusty_asleep(id)) {
        left.fill(0, at, at + length);
        right?.fill(0, at, at + length);
      } else {
        engine.rusty_render(id, length);
        for (let index = 0; index < length; index++) {
          left[at + index] = samples[this.left + index];
          if (right) right[at + index] = samples[this.right + index];
        }
      }
      if (this.fade) {
        for (let index = 0; index < length; index++) {
          const gain = (this.fade - index) / this.fadeLength;
          left[at + index] *= gain;
          if (right) right[at + index] *= gain;
        }
        this.fade -= length;
        if (!this.fade) {
          if (this.closing) {
            left.fill(0, at + length);
            right?.fill(0, at + length);
            this.retire(DRAINED);
            return;
          }
          engine.rusty_silence(id);
        }
      }
      at += length;
    }
  }
}

registerProcessor("rusty-instrument", RustyInstrument);
