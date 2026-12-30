// SPDX-License-Identifier: GPL-3.0-or-later
import { BARS } from "./studio-model.js";
import { chordPlacement, chordVoicing, noteGrid, noteInScale, PITCH_NAMES, ROOT_NAMES, SCALE_MODES, scaleChords } from "./studio-note-model.js";

const TYPING = [..."AWSEDFTGYHUJK"];
const BLACK = new Set([1, 3, 6, 8, 10]);
const PITCH_FIELDS = ["Pitch", "Start", "Length", "Velocity"];
const clamp = (value, min, max) => Math.min(max, Math.max(min, value));
const ui = (id) => document.getElementById("studio" + id);
const pitchName = (pitch) => PITCH_NAMES[pitch % 12] + (Math.floor(pitch / 12) - 1);

export class NoteEditor {
  constructor(actions) {
    this.actions = actions;
    this.octave = 4;
    this.keys = ui("Keys");
    this.roll = ui("Roll");
    this.octaveKeys = [[ui("OctaveDown"), ui("NoteOctaveDown")], [ui("OctaveUp"), ui("NoteOctaveUp")]];
    this.inputs = Object.fromEntries(PITCH_FIELDS.map((id) => [id, ui("Note" + id)]));
    this.selected = null;
    this.pressing = new Map();
    this.holding = false;
    this.enabled = false;
    this.editable = true;
    this.resolution = ui("NoteGrid");
    this.root = ui("ScaleRoot");
    this.mode = ui("ScaleMode");
    this.bank = ui("ChordBank");
    this.sevenths = ui("Sevenths");
    this.chordStatus = ui("ChordStatus");
    this.root.replaceChildren(...ROOT_NAMES.map((name, pitch) =>
      new Option(name === PITCH_NAMES[pitch] ? name : `${PITCH_NAMES[pitch]}/${name}`, pitch)));
    this.mode.replaceChildren(...Object.entries(SCALE_MODES).map(([id, { label }]) => new Option(label, id)),
      new Option("off", "off"));
    for (const control of [this.root, this.mode]) control.addEventListener("change", () => {
      this.cancelChord();
      this.drawBank();
      this.drawRoll();
    });
    this.resolution.addEventListener("change", () => {
      this.cancelChord();
      if (this.map) this.grid = noteGrid(this.map, this.resolution.value);
      this.drawRoll();
    });
    this.sevenths.addEventListener("click", () => {
      this.cancelChord();
      this.seventh = !this.seventh;
      this.drawBank();
    });
    this.installChordTargets();
    this.octaveKeys.forEach((keys, index) => keys.forEach((key) => key.addEventListener("click", () => {
      this.release();
      this.cancelChord();
      this.octave += index ? 1 : -1;
      this.drawKeys();
      this.drawBank();
      this.drawRoll();
    })));
    ui("Hold").addEventListener("click", () => {
      this.holding = !this.holding;
      ui("Hold").setAttribute("aria-pressed", String(this.holding));
      if (!this.holding) {
        for (const [key, state] of this.pressing) if (state.released) this.stop(key);
      }
    });
    for (const input of Object.values(this.inputs)) {
      input.addEventListener("change", () => {
        if (!this.editable || !this.selected || !input.value || !input.validity.valid) {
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
    ui("Snap").addEventListener("click", () => this.snap());
    window.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && this.chord) {
        const key = this.armedKey;
        this.cancelChord();
        if (this.roll.contains(document.activeElement)) key?.focus();
      }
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
    this.drawBank();
  }

  setEnabled(on) {
    if (this.enabled === on) return;
    if (!on) this.release();
    this.enabled = on;
    for (const key of this.keys.querySelectorAll("button")) key.disabled = !on;
  }

  setEditable(on) {
    if (this.editable === on) return;
    this.editable = on;
    this.cancelChord();
    this.drawBank();
    this.drawRoll();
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
    for (const output of [ui("Octave"), ui("NoteOctave")]) output.textContent = "octave " + this.octave;
    for (const key of this.octaveKeys[0]) key.disabled = this.octave <= 0;
    for (const key of this.octaveKeys[1]) key.disabled = this.octave >= 8;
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

  get first() { return (this.octave + 1) * 12; }
  get steps() { return this.grid.length - 1; }
  get chord() { return this.dragChord ?? this.armedChord; }

  show(clip, index, map) {
    const bar = clip.bars[index];
    if (this.clip !== clip || this.index !== index || this.bar !== bar) {
      this.selected = null;
      this.anchor = null;
      this.cancelChord();
    } else if (this.map.ticks !== map.ticks || this.map.swing !== map.swing) this.cancelChord();
    this.clip = clip;
    this.index = index;
    this.bar = bar;
    this.map = map;
    this.clipLimit = map.ticks * (BARS - index);
    this.grid = noteGrid(map, this.resolution.value);
    this.drawRoll();
  }

  snap() {
    if (!this.editable || !this.bar?.notes.length) return;
    const anchors = this.grid.slice(0, -1);
    const changes = [];
    for (const note of this.bar.notes) {
      if (note.start >= this.map.ticks) continue;
      const start = anchors.reduce((best, at) => at + note.duration <= this.clipLimit &&
        Math.abs(at - note.start) < Math.abs(best - note.start) ? at : best, Infinity);
      if (Number.isFinite(start) && Math.abs(start - note.start) > 1e-8) changes.push([note, start]);
    }
    if (!changes.length) return;
    this.actions.before();
    for (const [note, start] of changes) note.start = start;
    this.actions.change();
    this.drawRoll();
  }

  drawBank() {
    const key = Number(this.root.value);
    const mode = this.mode.value;
    ui("Harmony").hidden = mode === "off";
    ui("ScaleLegend").hidden = mode === "off";
    const sevenths = scaleChords(key, mode, true);
    this.sevenths.disabled = !this.editable || !sevenths.length;
    this.sevenths.title = sevenths.length ? "Show available seventh chords" : "No seventh chords in this scale";
    this.seventh = Boolean(this.seventh && sevenths.length);
    this.sevenths.setAttribute("aria-pressed", String(this.seventh));
    const chords = this.seventh ? sevenths : scaleChords(key, mode, false);
    this.bank.replaceChildren(...chords.map((chord) => {
      const key = document.createElement("button");
      key.type = "button";
      key.className = "key small studio-chord";
      key.textContent = chord.label;
      const pitches = chordVoicing(chord, this.first).map(pitchName).join(" ");
      key.setAttribute("aria-description", `${chord.name}, ${pitches}`);
      key.setAttribute("aria-pressed", "false");
      key.title = `${chord.name} · ${pitches}`;
      key.disabled = !this.editable;
      key.draggable = this.editable;
      key.addEventListener("click", (event) => {
        if (!this.editable) return;
        const alreadyArmed = this.armedChord === chord;
        this.cancelChord();
        if (alreadyArmed) return;
        this.armedChord = chord;
        this.armedKey = key;
        key.setAttribute("aria-pressed", "true");
        this.previewChord(this.anchor?.step ?? 0);
        if (event.detail === 0) this.cellAt(this.anchor?.pitch ?? this.first, this.anchor?.step ?? 0)?.focus();
      });
      key.addEventListener("dragstart", (event) => {
        if (!this.editable) { event.preventDefault(); return; }
        this.cancelChord();
        this.dragChord = chord;
        this.armedKey = key;
        key.setAttribute("aria-pressed", "true");
        event.dataTransfer.effectAllowed = "copy";
        event.dataTransfer.setData("text/plain", chord.label);
      });
      key.addEventListener("dragend", () => { if (this.dragChord === chord) this.cancelChord(); });
      return key;
    }));
  }

  installChordTargets() {
    const cell = (event) => event.target.closest(".studio-note-cell");
    const preview = (event) => {
      const target = cell(event);
      if (target && this.chord && this.editable) this.previewChord(Number(target.dataset.step) - 1);
    };
    for (const event of ["pointerover", "pointerdown", "focusin"]) this.roll.addEventListener(event, preview);
    this.roll.addEventListener("focusout", (event) => {
      if (this.chord && !this.roll.contains(event.relatedTarget)) this.clearChordPreview();
    });
    this.roll.addEventListener("dragover", (event) => {
      if (!this.dragChord || !this.editable || !cell(event)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = "copy";
      preview(event);
    });
    for (const event of ["pointerleave", "dragleave"]) this.roll.addEventListener(event, (event) => {
      if (!this.roll.contains(event.relatedTarget) && this.chord) this.clearChordPreview();
    });
    this.roll.addEventListener("drop", (event) => {
      const target = cell(event);
      if (!this.dragChord || !this.editable || !target) return;
      event.preventDefault();
      this.placeChord(Number(target.dataset.pitch), Number(target.dataset.step) - 1);
    });
  }

  cellAt(pitch, step) {
    return this.roll.querySelector(`.studio-note-cell[data-pitch="${pitch}"][data-step="${step + 1}"]`);
  }

  chordNotes(step) {
    return chordPlacement(this.clip, this.index, this.map, this.grid[step], this.grid[step + 1],
      chordVoicing(this.chord, this.first));
  }

  clearChordPreview() {
    for (const marked of this.roll.querySelectorAll(".chord-preview, .chord-step")) {
      marked.classList.remove("chord-preview", "chord-step");
    }
    this.previewStep = null;
    this.chordStatus.value = "";
  }

  previewChord(step) {
    if (this.previewStep === step || step >= this.steps) return;
    this.clearChordPreview();
    this.previewStep = step;
    const notes = this.chordNotes(step);
    for (const cell of this.roll.querySelectorAll(`[data-step="${step + 1}"]`)) cell.classList.add("chord-step");
    for (const { pitch } of notes) this.cellAt(pitch, step)?.classList.add("chord-preview");
    this.chordStatus.value = `step ${step + 1} · ${notes.map(({ pitch }) => pitchName(pitch)).join(" ") || "tones already overlap"}`;
  }

  cancelChord() {
    this.armedKey?.setAttribute("aria-pressed", "false");
    this.armedKey = null;
    this.armedChord = null;
    this.dragChord = null;
    this.clearChordPreview();
  }

  placeChord(pitch, step) {
    if (!this.editable || !this.chord) return;
    const notes = this.chordNotes(step);
    const { label, intervals } = this.chord;
    this.cancelChord();
    if (notes.length) {
      this.actions.before();
      this.bar.notes.push(...notes);
      this.selected = notes.find((note) => note.pitch === pitch) ?? notes[0];
      this.actions.change();
    }
    this.drawRoll({ pitch, step });
    const skipped = intervals.length - notes.length;
    this.chordStatus.value = notes.length ? `${label} · step ${step + 1}${skipped ? ` · ${skipped} overlapping` : ""}` :
      `${label} · tones already overlap`;
  }

  notesAt(pitch, step) {
    const start = this.grid[step];
    return this.bar.notes.filter((note) =>
      note.pitch === pitch && note.start >= start && note.start < this.grid[step + 1]);
  }

  place(pitch, step) {
    if (!this.editable) return;
    if (this.chord) { this.placeChord(pitch, step); return; }
    const existing = this.notesAt(pitch, step);
    if (existing.length) this.selected = existing[(existing.indexOf(this.selected) + 1) % existing.length];
    else {
      this.actions.before();
      const start = this.grid[step];
      this.selected = { pitch, start, duration: this.grid[step + 1] - start, velocity: 100 };
      this.bar.notes.push(this.selected);
      this.actions.change();
    }
    this.drawRoll({ pitch, step });
  }

  deleteSelected() {
    if (!this.editable || !this.selected) return;
    this.actions.before();
    const index = this.bar.notes.indexOf(this.selected);
    if (index >= 0) this.bar.notes.splice(index, 1);
    this.selected = null;
    this.actions.change();
    this.drawRoll();
  }

  drawRoll(focus = null) {
    if (!this.bar) return;
    const first = this.first;
    const steps = this.steps;
    const spans = this.grid.slice(0, -1).map((start, step) => this.grid[step + 1] - start);
    const smallest = Math.min(...spans);
    const weights = spans.map((span) => span / smallest);
    this.roll.style.setProperty("--note-width", this.map.ticks / smallest);
    this.roll.style.setProperty("--note-columns", weights.map((weight) =>
      `minmax(calc(var(--note-cell-min) * ${weight}), ${weight}fr)`).join(" "));
    const refocus = focus || (this.roll.contains(document.activeElement) ? this.anchor : null);
    const current = focus ?? this.anchor;
    this.anchor = { pitch: clamp(current?.pitch ?? first, first, first + 12), step: clamp(current?.step ?? 0, 0, steps - 1) };
    this.previewStep = null;
    this.roll.replaceChildren();
    const content = document.createDocumentFragment();
    const mode = this.mode.value;
    const root = Number(this.root.value);
    for (let offset = 12; offset >= 0; offset--) {
      const pitch = first + offset;
      const membership = mode === "off" ? "" : pitch % 12 === root ? "root" :
        noteInScale(pitch, root, mode) ? "member" : "outside";
      const guide = { root: "scale root", member: "in scale", outside: "outside scale" }[membership];
      const label = document.createElement("span");
      label.className = "studio-pitch";
      label.dataset.scale = membership;
      label.textContent = pitchName(pitch);
      label.setAttribute("aria-hidden", "true");
      if (membership === "root" || membership === "member") {
        const marker = document.createElement("span");
        marker.textContent = membership === "root" ? "◆" : "•";
        label.append(marker);
      }
      content.append(label);
      for (let step = 0; step < steps; step++) {
        const cell = document.createElement("button");
        const start = this.grid[step];
        const notes = this.notesAt(pitch, step);
        cell.type = "button";
        cell.className = "studio-note-cell";
        cell.dataset.pitch = pitch;
        cell.dataset.step = step + 1;
        cell.dataset.scale = membership;
        cell.disabled = !this.editable;
        cell.setAttribute("aria-label", `${pitchName(pitch)} step ${step + 1}${guide ? `, ${guide}` : ""}`);
        cell.setAttribute("aria-pressed", String(notes.length > 0));
        if (notes.length > 1) cell.setAttribute("aria-description", `${notes.length} notes. Activate again to select the next note.`);
        cell.classList.toggle("beat", start % this.map.beat === 0);
        cell.tabIndex = this.anchor.pitch === pitch && this.anchor.step === step ? 0 : -1;
        cell.addEventListener("focus", () => {
          this.cellAt(this.anchor.pitch, this.anchor.step).tabIndex = -1;
          cell.tabIndex = 0;
          this.anchor = { pitch, step };
        });
        for (const note of notes) {
          const mark = document.createElement("span");
          mark.className = "studio-note-mark" + (this.selected === note ? " selected" : "");
          mark.style.setProperty("--note-left", (note.start - start) * 100 / spans[step] + "%");
          mark.style.setProperty("--note-length", Math.min(note.duration, this.map.ticks - note.start) * 100 / spans[step] + "%");
          mark.setAttribute("aria-hidden", "true");
          cell.append(mark);
        }
        cell.addEventListener("click", () => this.place(pitch, step));
        cell.addEventListener("keydown", (event) => {
          const move = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [1, 0], ArrowDown: [-1, 0] }[event.key];
          if (event.repeat && ["Enter", " ", "Delete"].includes(event.key)) event.preventDefault();
          if (event.key === "Delete" && !event.repeat && (notes.length || this.chord)) {
            event.preventDefault();
            if (this.chord) this.cancelChord();
            else {
              if (!notes.includes(this.selected)) this.selected = notes[0];
              this.deleteSelected();
            }
          }
          if (!move) return;
          event.preventDefault();
          this.cellAt(clamp(pitch + move[0], first, first + 12), clamp(step + move[1], 0, steps - 1)).focus();
        });
        content.append(cell);
      }
    }
    this.roll.append(content);
    if (refocus) this.cellAt(this.anchor.pitch, this.anchor.step).focus({ preventScroll: true });
    if (this.chord) this.previewChord(this.anchor.step);
    const outside = this.bar.notes.filter(({ pitch, start }) =>
      pitch < first || pitch > first + 12 || start >= this.map.ticks).length;
    this.roll.setAttribute("aria-description",
      outside ? `${outside} ${outside === 1 ? "note" : "notes"} outside this octave or meter` : "");
    this.drawFields();
    ui("Snap").disabled = !this.editable || !this.bar.notes.length;
  }

  drawFields() {
    const note = this.selected;
    ui("NoteFields").hidden = !note;
    for (const input of Object.values(this.inputs)) input.disabled = !this.editable;
    ui("NoteDelete").disabled = !this.editable;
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
