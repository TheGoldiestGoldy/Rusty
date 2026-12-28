// SPDX-License-Identifier: GPL-3.0-or-later

export const BARS = 4;
export const SECTIONS = ["intro", "groove", "hook", "outro"];
export const TRACKS = ["drums", "bass", "chords", "keys"];
export const LOOKAHEAD = 0.1;

export const makeClip = (emptyBar) => ({ bars: Array.from({ length: BARS }, emptyBar) });
export const unlinkBar = (clip, index) => { clip.bars[index] = structuredClone(clip.bars[index]); };
export const detachBar = (clip, index, bar) => { clip.bars[index] = bar; };
export const linkBars = (clip, index) => { clip.bars.fill(clip.bars[index]); };

export function timing(bpm, meter, swing) {
  const [beats, denominator] = meter.split("/").map(Number);
  const beat = 32 / denominator;
  const ticks = beats * beat;
  const tick = 60 / bpm / 8;
  const accent = denominator === 8 && beats > 3 && beats % 3 === 0 ? beat * 3 : beat;
  return { bpm, meter, swing, beat, ticks, tick, accent, bar: ticks * tick };
}

export function swingTick(index, { tick, swing }) {
  const phase = index % 4;
  return index * tick + Math.min(phase, 4 - phase) * tick * (2 * swing / 100 - 1);
}

export class BarClock {
  start(time, map, section = 0, loop = false) {
    this.map = map;
    this.running = true;
    this.loop = loop;
    this.queued = null;
    this.current = null;
    this.upcoming = { section, bar: 0, serial: 0, start: time };
    this.end = Infinity;
    this.until = time;
  }

  stop() {
    this.running = false;
    this.upcoming = null;
    this.current = null;
    this.queued = null;
  }

  cue(section) {
    if (!this.upcoming) return null;
    this.queued = { section, serial: this.upcoming.serial, start: this.upcoming.start };
    return this.queued;
  }

  cancelCue() {
    if (!this.queued) return false;
    this.queued = null;
    return true;
  }

  advance(now, emit) {
    if (!this.running) return false;
    // A throttled/suspended page may skip windows. Never play their old events
    // in a burst on resume, and bound the catch-up after a long main-thread stall.
    if (now - this.until > this.map.bar * 16) {
      this.stop();
      return false;
    }
    const horizon = now + LOOKAHEAD;
    while (this.until < horizon) {
      if (!this.current || this.until >= this.current.end) {
        if (this.upcoming.section >= SECTIONS.length && !this.queued) break;
        this.openBar();
      }
      const from = Math.max(now, this.until);
      const to = Math.min(horizon, this.current.end);
      if (from < to) emit({ ...this.current, from, to });
      this.until = to;
    }
    if (now >= this.end) this.stop();
    return this.running;
  }

  openBar() {
    const next = this.upcoming;
    const queued = this.queued;
    if (queued?.serial === next.serial) {
      next.section = queued.section;
      next.bar = 0;
      next.launch = true;
      this.queued = null;
      this.loop = true;
    }
    const end = next.start + this.map.bar;
    this.current = { ...next, end };
    const bar = (next.bar + 1) % BARS;
    const section = !this.loop && bar === 0 ? next.section + 1 : next.section;
    // Leave an upcoming boundary at the end of the song so the visitor can
    // still cue a section during the outro.
    this.upcoming = { section, bar, serial: next.serial + 1, start: end };
    this.end = section >= SECTIONS.length ? end : Infinity;
  }
}

export class LoopTake {
  constructor(target, start, serial, map) {
    this.target = target;
    this.start = start;
    this.end = start + BARS * map.bar;
    this.serial = serial;
    this.map = map;
    this.clip = makeClip(() => ({ notes: [] }));
    this.held = new Map();
    this.state = "count-in";
  }

  on(key, pitch, velocity, time) {
    if (time < this.start || time >= this.end || this.state === "ready") return;
    this.held.set(key, { pitch, velocity, time });
  }

  off(key, time) {
    const hit = this.held.get(key);
    if (!hit) return;
    this.held.delete(key);
    const bar = Math.min(BARS - 1, Math.floor((hit.time - this.start) / this.map.bar));
    const at = this.start + bar * this.map.bar;
    this.clip.bars[bar].notes.push({
      pitch: hit.pitch,
      velocity: hit.velocity,
      start: (hit.time - at) / this.map.tick,
      duration: Math.min(this.end - hit.time, Math.max(time - hit.time, 0.003)) / this.map.tick,
    });
  }

  finish(time = this.end) {
    for (const key of this.held.keys()) this.off(key, Math.min(time, this.end));
    this.state = "ready";
  }
}
