// SPDX-License-Identifier: GPL-3.0-or-later
import { swingTick } from "./studio-model.js";

const NAMES = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
const TYPING = [..."AWSEDFTGYHUJK"];
const BLACK = new Set([1, 3, 6, 8, 10]);
const PITCH_FIELDS = ["Pitch", "Start", "Length", "Velocity"];
const clamp = (value, min, max) => Math.min(max, Math.max(min, value));
const ui = (id) => document.getElementById("studio" + id);
const pitchName = (pitch) => NAMES[pitch % 12] + (Math.floor(pitch / 12) - 1);

export class NoteEditor {
  constructor(actions) {
    this.actions = actions;
    this.octave = 4;
    this.keys = ui("Keys");
    this.roll = ui("Roll");
    this.octaveKeys = [ui("OctaveDown"), ui("OctaveUp")];
    this.inputs = Object.fromEntries(PITCH_FIELDS.map((id) => [id, ui("Note" + id)]));
    this.selected = null;
    this.pressing = new Map();
    this.holding = false;
    this.enabled = false;
    this.octaveKeys.forEach((key, index) => key.addEventListener("click", () => {
      this.release();
      this.octave += index ? 1 : -1;
      this.drawKeys();
      this.drawRoll();
    }));
    ui("Hold").addEventListener("click", () => {
      this.holding = !this.holding;
      ui("Hold").setAttribute("aria-pressed", String(this.holding));
      if (!this.holding) {
        for (const [key, state] of this.pressing) if (state.released) this.stop(key);
      }
    });
    for (const input of Object.values(this.inputs)) {
      input.addEventListener("change", () => {
        if (!this.selected || !input.value || !input.validity.valid) {
          this.drawFields();
          return;
        }
        const { Pitch, Start, Length, Velocity } = this.inputs;
        this.actions.before();
        const note = this.selected;
        const value = Number(input.value);
        if (input === Pitch) note.pitch = clamp(Math.round(value), 0, 127);
        if (input === Start) {
          note.start = clamp(value * this.map.beat, 0, this.map.ticks - 0.125);
          note.duration = Math.min(note.duration, this.clipLimit - note.start);
        }
        if (input === Length) note.duration = clamp(value * this.map.beat, 0.125, this.clipLimit - note.start);
        if (input === Velocity) note.velocity = clamp(Math.round(value), 1, 127);
        this.actions.change();
        this.drawRoll();
      });
    }
    ui("NoteDelete").addEventListener("click", () => this.deleteSelected());
    ui("Snap").addEventListener("click", () => {
      if (!this.bar?.notes.length) return;
      this.actions.before();
      const anchors = Array.from({ length: this.map.ticks / this.stride }, (_, i) =>
        swingTick(i * this.stride, this.map) / this.map.tick);
      for (const note of this.bar.notes) {
        if (note.start >= this.map.ticks) continue;
        note.start = anchors.reduce((best, at) =>
          Math.abs(at - note.start) < Math.abs(best - note.start) ? at : best, anchors[0]);
        note.duration = Math.min(note.duration, this.clipLimit - note.start);
      }
      this.actions.change();
      this.drawRoll();
    });
    window.addEventListener("keydown", (event) => {
      if (!this.enabled || event.isComposing || event.defaultPrevented || event.repeat ||
          event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
          event.target.closest?.("input, textarea, select, [contenteditable], audio, video")) return;
      const rect = this.keys.getBoundingClientRect();
      if (!rect.height || rect.bottom <= 0 || rect.top >= innerHeight) return;
      const index = TYPING.indexOf(event.code.replace(/^Key/, ""));
      if (index < 0) return;
      event.preventDefault();
      this.start(event.code, (this.octave + 1) * 12 + index, 100);
    });
    window.addEventListener("keyup", (event) => { if (this.pressing.has(event.code)) this.stop(event.code); });
    window.addEventListener("blur", () => this.release());
    document.addEventListener("visibilitychange", () => { if (document.hidden) this.release(); });
    this.drawKeys();
  }

  setEnabled(on) {
    if (this.enabled === on) return;
    if (!on) this.release();
    this.enabled = on;
    for (const key of this.keys.querySelectorAll("button")) key.disabled = !on;
  }

  start(key, pitch, velocity) {
    if (!this.enabled || (this.pressing.has(key) && !this.pressing.get(key).released)) return;
    if (this.pressing.has(key)) this.end(key);
    this.pressing.set(key, { pitch, released: false });
    this.actions.on(key, pitch, velocity);
    this.drawHeld();
  }

  stop(key) {
    const state = this.pressing.get(key);
    if (!state) return;
    if (this.holding) state.released = true;
    else this.end(key);
    this.drawHeld();
  }

  end(key, cancelled = false) {
    this.pressing.delete(key);
    this.actions.off(key, cancelled);
  }

  release() {
    this.actions.cancel();
    this.holding = false;
    ui("Hold").setAttribute("aria-pressed", "false");
    for (const key of this.pressing.keys()) this.end(key, true);
    this.drawHeld();
  }

  drawHeld() {
    const pitches = new Set([...this.pressing.values()].map(({ pitch }) => pitch));
    for (const key of this.keys.querySelectorAll("button")) {
      key.classList.toggle("held", pitches.has(Number(key.dataset.pitch)));
    }
  }

  drawKeys() {
    this.keys.replaceChildren();
    ui("Octave").textContent = "octave " + this.octave;
    this.octaveKeys[0].disabled = this.octave <= 0;
    this.octaveKeys[1].disabled = this.octave >= 8;
    let whiteIndex = 0;
    for (let i = 0; i <= 12; i++) {
      const pitch = (this.octave + 1) * 12 + i;
      const key = document.createElement("button");
      const black = BLACK.has(i);
      key.type = "button";
      key.className = black ? "studio-black-key" : "studio-white-key";
      key.dataset.pitch = pitch;
      key.style.setProperty("--key", black ? whiteIndex : whiteIndex++);
      key.textContent = pitchName(pitch);
      key.setAttribute("aria-label", pitchName(pitch));
      key.title = pitchName(pitch) + " · " + TYPING[i];
      key.disabled = !this.enabled;
      key.addEventListener("pointerdown", (event) => {
        if (event.button !== 0) return;
        key.setPointerCapture(event.pointerId);
        const velocity = event.pressure > 0 && event.pressure !== 0.5 ?
          clamp(Math.round(event.pressure * 127), 1, 127) : 100;
        this.start("pointer" + event.pointerId, pitch, velocity);
      });
      for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) {
        key.addEventListener(name, (event) => {
          const token = "pointer" + event.pointerId;
          if (name === "pointercancel" && this.pressing.has(token)) { this.end(token, true); this.drawHeld(); }
          else this.stop(token);
        });
      }
      key.addEventListener("click", (event) => {
        if (event.detail !== 0) return;
        const token = "button" + pitch;
        this.start(token, pitch, 100);
        setTimeout(() => this.stop(token), 170);
      });
      this.keys.append(key);
    }
  }

  show(bar, map, barsRemaining, stride) {
    if (this.bar !== bar) this.selected = null;
    this.bar = bar;
    this.map = map;
    this.clipLimit = map.ticks * barsRemaining;
    this.stride = stride;
    this.drawRoll();
  }

  notesAt(pitch, step) {
    const start = step * this.stride;
    return this.bar.notes.filter((note) =>
      note.pitch === pitch && note.start >= start && note.start < start + this.stride);
  }

  place(pitch, step) {
    const existing = this.notesAt(pitch, step);
    if (existing.length) this.selected = existing[(existing.indexOf(this.selected) + 1) % existing.length];
    else {
      this.actions.before();
      this.selected = { pitch, start: step * this.stride, duration: this.stride, velocity: 100 };
      this.bar.notes.push(this.selected);
      this.actions.change();
    }
    this.drawRoll({ pitch, step });
  }

  deleteSelected() {
    if (!this.selected) return;
    this.actions.before();
    const index = this.bar.notes.indexOf(this.selected);
    if (index >= 0) this.bar.notes.splice(index, 1);
    this.selected = null;
    this.actions.change();
    this.drawRoll();
  }

  drawRoll(focus = null) {
    if (!this.bar) return;
    const first = (this.octave + 1) * 12;
    const steps = this.map.ticks / this.stride;
    this.roll.style.setProperty("--note-steps", steps);
    this.roll.replaceChildren();
    const content = document.createDocumentFragment();
    let focusCell;
    for (let offset = 12; offset >= 0; offset--) {
      const pitch = first + offset;
      const label = document.createElement("span");
      label.className = "studio-pitch";
      label.textContent = pitchName(pitch);
      content.append(label);
      for (let step = 0; step < steps; step++) {
        const cell = document.createElement("button");
        const start = this.stride * step;
        const notes = this.notesAt(pitch, step);
        cell.type = "button";
        cell.className = "studio-note-cell";
        cell.dataset.pitch = pitch;
        cell.dataset.step = step + 1;
        cell.setAttribute("aria-label", pitchName(pitch) + " step " + (step + 1));
        cell.setAttribute("aria-pressed", String(notes.length > 0));
        if (notes.length > 1) cell.setAttribute("aria-description", `${notes.length} notes. Activate again to select the next note.`);
        cell.classList.toggle("beat", start % this.map.beat === 0);
        const focused = focus?.pitch === pitch && focus?.step === step;
        cell.tabIndex = focused || (!focus && offset === 0 && step === 0) ? 0 : -1;
        if (focused) focusCell = cell;
        for (const note of notes) {
          const mark = document.createElement("span");
          mark.className = "studio-note-mark" + (this.selected === note ? " selected" : "");
          mark.style.setProperty("--note-left", (note.start - start) * 100 / this.stride + "%");
          mark.style.setProperty("--note-length", Math.min(note.duration, this.map.ticks - note.start) * 100 / this.stride + "%");
          mark.setAttribute("aria-hidden", "true");
          cell.append(mark);
        }
        cell.addEventListener("click", () => this.place(pitch, step));
        cell.addEventListener("keydown", (event) => {
          const move = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [1, 0], ArrowDown: [-1, 0] }[event.key];
          if (event.key === "Delete" && notes.length) {
            event.preventDefault();
            if (!notes.includes(this.selected)) this.selected = notes[0];
            this.deleteSelected();
            this.roll.querySelector(`[data-pitch="${pitch}"][data-step="${step + 1}"]`)?.focus();
          }
          if (!move) return;
          event.preventDefault();
          cell.tabIndex = -1;
          const destination = this.roll.querySelector(`[data-pitch="${clamp(pitch + move[0], first, first + 12)}"][data-step="${clamp(step + 1 + move[1], 1, steps)}"]`);
          destination.tabIndex = 0;
          destination.focus();
        });
        content.append(cell);
      }
    }
    this.roll.append(content);
    focusCell?.focus({ preventScroll: true });
    const outside = this.bar.notes.filter(({ pitch, start }) =>
      pitch < first || pitch > first + 12 || start >= this.map.ticks).length;
    this.roll.setAttribute("aria-description",
      outside ? `${outside} ${outside === 1 ? "note" : "notes"} outside this octave or meter` : "");
    this.drawFields();
    ui("Snap").disabled = !this.bar.notes.length;
  }

  drawFields() {
    const note = this.selected;
    ui("NoteFields").hidden = !note;
    if (!note) return;
    const { Pitch, Start, Length, Velocity } = this.inputs;
    Pitch.value = note.pitch;
    Start.max = (this.map.ticks - 0.125) / this.map.beat;
    Start.value = note.start / this.map.beat;
    Length.max = (this.clipLimit - note.start) / this.map.beat;
    Length.value = note.duration / this.map.beat;
    Velocity.value = note.velocity;
  }
}
