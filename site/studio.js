// SPDX-License-Identifier: GPL-3.0-or-later
import { BARS, SECTIONS, TRACKS, BarClock, LoopTake, timing, makeClip, linkBars, unlinkBar, detachBar, swingTick } from "./studio-model.js";
import { StudioMix } from "./studio-mix.js";
import { StudioVoices, INSTRUMENT_NAMES } from "./studio-voices.js";
import { NoteEditor } from "./studio-notes.js?v=studio-3";

const byId = (id) => document.getElementById(id);
const ui = (id) => byId("studio" + id);
const plain = (tag, text, className = "") => {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = className;
  return node;
};
const button = (text, press, className = "key") => {
  const key = plain("button", text, className);
  key.type = "button";
  key.addEventListener("click", press);
  return key;
};
const address = (track, section) => track + "/" + SECTIONS[section];
const describe = (target) => target.replace("/", " / ");
const emptyNotes = () => ({ notes: [] });
const hasNotes = (clip) => clip.bars.some(({ notes }) => notes.length);
const color = { drums: "--bone", bass: "--amber", chords: "--cobalt", keys: "--ember" };

class Studio {
  constructor(drums) {
    this.drums = drums;
    this.mix = new StudioMix();
    this.voices = new StudioVoices(this.mix, (track, error) => {
      const instrument = this.instrumentLabel(track);
      this.say(error.code === "engine" ? `${instrument} stopped. restart playback or play a key to retry.` :
        `${instrument} couldn’t load a recording. play the note again to retry.`);
    });
    this.clock = new BarClock();
    this.clips = new Map();
    this.history = new Map();
    this.takeHistory = [];
    this.cells = new Map();
    this.down = new Map();
    this.inputEpoch = 0;
    this.scheduledBars = [];
    this.bar = 0;
    this.view = "keys";
    this.token = 0;
    this.readyCatalog = false;
    this.rack = byId("play");
    this.rackHead = this.rack.querySelector(".device-head");
    this.rackParts = [byId("beatScreen"), this.rack.querySelector(".rack-scope"), byId("rackTiming")];
    this.controls = ["bpm", "swing", "meter"].map(byId);
    const header = document.querySelector(".topbar");
    const panel = ui("Panel");
    const studioHead = panel.querySelector(".studio-head");
    const measure = new ResizeObserver(() => {
      panel.style.setProperty("--studio-top", header.offsetHeight + "px");
      panel.style.setProperty("--studio-scroll-top", header.offsetHeight + studioHead.offsetHeight + 8 + "px");
    });
    measure.observe(header);
    measure.observe(studioHead);
    const palette = getComputedStyle(document.documentElement);
    this.ink = Object.fromEntries(TRACKS.map((track) => [track, palette.getPropertyValue(color[track]).trim()]));
    for (const track of TRACKS) {
      for (let section = 0; section < SECTIONS.length; section++) {
        const clip = this.emptyClip(track);
        if (track === "drums" && section === 0) {
          clip.bars[0] = drums.initialBar();
          linkBars(clip, 0);
        }
        this.clips.set(address(track, section), clip);
      }
    }
    this.notes = new NoteEditor({
      before: () => this.remember(),
      change: () => this.notesChanged(),
      on: (key, pitch, velocity) => this.noteOn(key, pitch, velocity),
      off: (key, cancelled) => this.noteOff(key, cancelled),
      cancel: () => { this.inputEpoch++; },
    });
    this.drawArrangement();
    this.installHandlers();
    this.updateTiming();
    this.redrawTransport();
    ui("Panel").hidden = false;
  }

  emptyBar(track) { return track === "drums" ? this.drums.emptyBar() : emptyNotes(); }
  emptyClip(track) { return makeClip(() => this.emptyBar(track)); }
  get target() { return this.selection && address(this.selection.track, this.selection.section); }
  get map() {
    const [bpm, swing, meter] = this.controls.map((control) => control.value);
    return timing(Number(bpm), meter, Number(swing));
  }
  get editingTake() { return this.take?.state === "ready" && !this.take.exported &&
    !this.take.showArrangement && this.target === this.take.target; }
  get editClip() { return this.editingTake ? this.take.clip : this.clips.get(this.target); }
  get locked() { return this.recordPreparing || (this.take && this.take.state !== "ready"); }

  installHandlers() {
    ui("Play").addEventListener("click", () => this.toggle());
    ui("CancelCue").addEventListener("click", () => {
      if (this.preview?.cue === this.clock.queued) this.cancelAudition();
      else this.clock.cancelCue();
      this.redrawTransport();
    });
    ui("Song").addEventListener("click", () => { this.clock.loop = false; this.redrawTransport(); });
    ui("Link").addEventListener("click", () => this.link());
    ui("Unlink").addEventListener("click", () => this.editBars((clip) => unlinkBar(clip, this.bar)));
    ui("Clear").addEventListener("click", () => this.clear());
    ui("Undo").addEventListener("click", () => this.undo());
    ui("Record").addEventListener("click", () => this.record());
    ui("Audition").addEventListener("click", () => this.auditionTake());
    ui("Export").addEventListener("click", () => this.exportTake());
    ui("Retarget").addEventListener("click", () => {
      this.closeQuestion();
      this.cancelAudition();
      this.take.target = this.target;
      this.take.showArrangement = false;
      this.redrawEditor();
      this.redrawTransport();
    });
    ui("Discard").addEventListener("click", () => this.discard());
    ui("Retry").addEventListener("click", () => this.loadCatalog());
    ui("Dismiss").addEventListener("click", () => this.closeQuestion(true));
    ui("Apply").addEventListener("click", () => {
      const action = this.questionAction;
      this.closeQuestion();
      action?.();
    });
    ui("Instrument").addEventListener("change", () => {
      if (this.selection) this.changeSound(this.selection.track, ui("Instrument").value, null);
    });
    ui("Preset").addEventListener("change", () => {
      if (this.selection) this.changeSound(this.selection.track, ui("Instrument").value, ui("Preset").value);
    });
    for (const key of ui("Editor").querySelectorAll("[data-studio-view]")) {
      key.addEventListener("click", () => this.setView(key.dataset.studioView));
    }
    for (const track of TRACKS) {
      const key = button(track, () => { this.fxTrack = track; this.paintFx(); });
      key.dataset.track = track;
      ui("FxTracks").append(key);
    }
    for (const control of this.controls) {
      control.addEventListener(control.id === "meter" ? "change" : "input", () => {
        if (this.clock.running) this.stop("timing updated. press play to restart.");
        this.updateTiming();
        if (this.selection) this.redrawEditor();
      });
    }
    byId("kitSelect").addEventListener("change", () => {
      this.labels.get("drums").textContent = byId("kitSelect").value;
    });
    document.querySelectorAll('a[href="#play"]').forEach((link) =>
      link.addEventListener("click", () => this.showStandalone()));
    window.addEventListener("hashchange", () => {
      if (location.hash === "#play") {
        this.showStandalone();
        this.rack.scrollIntoView();
      }
    });
    document.querySelectorAll("[data-open-instrument]").forEach((link) => {
      link.addEventListener("click", () => {
        const instrument = link.dataset.openInstrument;
        const track = instrument === "ladder" ? "bass" : instrument === "june" ? "chords" : "keys";
        this.select(track, 0);
        if (!this.locked) this.changeSound(track, instrument, null);
        this.setView("keys");
      });
    });
    document.addEventListener("rusty-preview-start", () => this.stop("", true));
    document.addEventListener("rusty-standalone-start", () => this.stop("", true));
    document.addEventListener("visibilitychange", () => {
      if (document.hidden) this.stop("", true);
    });
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && this.questionAction) this.closeQuestion(true);
    });
  }

  drawArrangement() {
    const grid = ui("Grid");
    this.labels = new Map();
    this.sectionKeys = [];
    const corner = plain("div", "track", "studio-column-label");
    grid.append(corner);
    for (let section = 0; section < SECTIONS.length; section++) {
      const name = SECTIONS[section];
      const key = button(name, () => this.launch(section), "studio-section-key");
      key.dataset.section = name;
      const bars = `bars ${section * BARS + 1}–${(section + 1) * BARS}`;
      key.setAttribute("aria-description", "Launch on the next available downbeat");
      key.append(plain("span", bars));
      grid.append(key);
      this.sectionKeys.push(key);
    }
    for (const track of TRACKS) {
      const row = plain("div", "", "studio-row-label");
      row.style.setProperty("--track-ink", "var(" + color[track] + ")");
      const instrument = plain("span", this.instrumentLabel(track));
      row.append(plain("strong", track), instrument);
      this.labels.set(track, instrument);
      grid.append(row);
      for (let section = 0; section < SECTIONS.length; section++) {
        const target = address(track, section);
        const key = button("", () => this.select(track, section), "studio-cell");
        key.dataset.track = track;
        key.dataset.section = SECTIONS[section];
        key.setAttribute("aria-label", `Edit ${describe(target)}`);
        key.setAttribute("aria-pressed", "false");
        const canvas = plain("canvas", "");
        canvas.width = 180;
        canvas.height = 56;
        canvas.setAttribute("aria-hidden", "true");
        const playhead = plain("span", "", "studio-playhead");
        playhead.hidden = true;
        playhead.setAttribute("aria-hidden", "true");
        key.append(canvas, playhead);
        grid.append(key);
        this.cells.set(target, { track, section, key, canvas, playhead, ctx: canvas.getContext("2d") });
        this.paintClip(target);
      }
    }
  }

  instrumentLabel(track) {
    return track === "drums" ? byId("kitSelect").value : INSTRUMENT_NAMES[this.voices.part(track).instrument];
  }

  paintClip(target) {
    const cell = this.cells.get(target);
    if (!cell) return;
    const { track, key, canvas, ctx } = cell;
    const { width, height } = canvas;
    const clip = this.clips.get(target);
    const map = this.map;
    const span = (width - 10) / BARS;
    let count = 0;
    ctx.clearRect(0, 0, width, height);
    ctx.strokeStyle = "#42424a";
    ctx.beginPath();
    for (let i = 1; i < BARS; i++) {
      const x = Math.round(5 + i * span) + 0.5;
      ctx.moveTo(x, 6);
      ctx.lineTo(x, height - 6);
    }
    ctx.stroke();
    ctx.fillStyle = this.ink[track];
    clip.bars.forEach((bar, i) => {
      if (track === "drums") {
        bar.pattern.forEach((row, voice) => {
          row.slice(0, map.ticks).forEach((hit, tick) => {
            if (!hit) return;
            count++;
            const y = voice < 4 ? 42 - voice * 5 : 6 + (voice - 4) * 2.4;
            ctx.fillRect(5 + (i + tick / map.ticks) * span, y, 2, 4);
          });
        });
      } else {
        for (const { pitch, start, duration } of bar.notes) {
          if (start >= map.ticks) continue;
          count++;
          const x = 5 + (i + start / map.ticks) * span;
          const y = height - 8 - Math.min(110, Math.max(12, pitch) - 12) / 110 * (height - 16);
          ctx.fillRect(x, y, Math.max(2, Math.min(width - 5 - x, duration / map.ticks * span)), 4);
        }
      }
    });
    if (count === 0) {
      ctx.fillStyle = "#aaa6a0";
      ctx.fillRect(width / 2 - 5, height / 2, 11, 1);
      ctx.fillRect(width / 2, height / 2 - 5, 1, 11);
    }
    const unit = track === "drums" ? "hit" : "note";
    const label = count ? count + " " + unit + (count === 1 ? "" : "s") : "empty clip";
    if (key.getAttribute("aria-description") !== label) key.setAttribute("aria-description", label);
  }

  select(track, section) {
    this.notes.cancelChord();
    if (track !== this.selection?.track) this.notes.release();
    this.selection = { track, section };
    if (this.take?.target === this.target) this.take.showArrangement = false;
    this.fxTrack = track;
    this.bar = 0;
    this.closeQuestion();
    this.setView(track === "drums" ? "drums" : "keys");
    for (const [id, { key }] of this.cells) key.setAttribute("aria-pressed", String(id === this.target));
  }

  setView(view) {
    if (view !== this.view) {
      this.notes.release();
      this.notes.cancelChord();
    }
    this.view = view;
    this.showRack(view === "drums");
    if (view === "fx") this.paintFx();
    else this.mix.hideEditor();
    this.redrawEditor();
    if (this.selection?.track !== "drums" && this.selection && !this.readyCatalog && !this.catalogPending) {
      this.loadCatalog();
    }
  }

  showRack(visible) {
    this.rack.hidden = !visible;
    byId("studioDrumHelp").hidden = !visible;
    byId("drumFoot").hidden = !visible;
    if (visible) {
      this.rackHead.querySelector(".rack-kit").before(this.rackParts[0]);
      this.rackHead.append(...this.rackParts.slice(1));
    } else {
      this.drums.attach(null);
      ui("ClockSlot").append(...this.rackParts);
    }
  }

  showStandalone() {
    this.stop("", true);
    this.selection = null;
    this.notes.cancelChord();
    this.notes.setEnabled(false);
    this.mix.hideEditor();
    this.drums.attach(null);
    this.showRack(true);
    ui("Editor").hidden = true;
    for (const { key } of this.cells.values()) key.setAttribute("aria-pressed", "false");
  }

  journal() {
    if (this.editingTake) return this.takeHistory;
    if (!this.history.has(this.target)) this.history.set(this.target, []);
    return this.history.get(this.target);
  }

  remember() {
    if (this.questionAction) this.closeQuestion();
    const history = this.journal();
    history.push(structuredClone(this.editClip));
    if (history.length > 32) history.shift();
    ui("Undo").disabled = false;
  }

  editBars(change) {
    const clip = this.editClip;
    if (!clip) return;
    this.remember();
    change(clip);
    this.paintClip(this.target);
    this.redrawEditor();
  }

  link() {
    const clip = this.editClip;
    const index = this.bar;
    if (!clip) return;
    const source = clip.bars[index];
    if (clip.bars.every((bar) => bar === source)) return;
    const different = clip.bars.some((bar) => JSON.stringify(bar) !== JSON.stringify(source));
    const action = () => {
      if (this.editClip === clip && this.bar === index && clip.bars[index] === source) {
        this.editBars((current) => linkBars(current, index));
      }
    };
    if (different) this.confirm(`share bar ${index + 1} across ${describe(this.target)}?`, "link all four", action);
    else action();
  }

  clear() {
    if (!this.selection) return;
    this.editBars((clip) => detachBar(clip, this.bar, this.emptyBar(this.selection.track)));
  }

  undo() {
    if (this.questionAction) this.closeQuestion();
    const previous = this.journal().pop();
    if (!previous) return;
    if (this.editingTake) this.take.clip = previous;
    else {
      this.clips.set(this.target, previous);
      if (this.take?.exported === previous) {
        this.take.exported = null;
        this.take.showArrangement = true;
      }
    }
    this.paintClip(this.target);
    this.redrawEditor();
  }

  confirm(text, label, apply) {
    this.questionFocus = document.activeElement;
    this.questionClip = this.editClip;
    this.questionAction = apply;
    ui("Question").textContent = text;
    ui("Apply").textContent = label;
    ui("Confirm").hidden = false;
    ui("Dismiss").focus();
  }

  closeQuestion(restoreFocus = false) {
    this.questionAction = null;
    this.questionClip = null;
    ui("Confirm").hidden = true;
    if (restoreFocus) this.questionFocus?.focus();
    this.questionFocus = null;
  }

  redrawEditor() {
    if (this.questionAction && this.questionClip !== this.editClip) this.closeQuestion(true);
    const selected = this.selection;
    ui("Editor").hidden = !selected;
    if (!selected) return;
    const { track } = selected;
    const drum = track === "drums";
    const pitched = !drum && this.view !== "fx";
    const clip = this.editClip;
    ui("Target").textContent = (this.editingTake ? "editing take · " : "editing ") + describe(this.target);
    ui("Fx").hidden = this.view !== "fx";
    ui("Pitched").hidden = !pitched;
    ui("Pitched").dataset.view = this.view;
    ui("Editor").querySelector(".studio-bars-head").hidden = this.view === "fx";
    for (const key of ui("Editor").querySelectorAll("[data-studio-view]")) {
      const view = key.dataset.studioView;
      key.hidden = drum ? !["drums", "fx"].includes(view) : view === "drums";
      key.setAttribute("aria-pressed", String(view === this.view));
    }
    if (!ui("Bars").children.length) {
      for (let index = 0; index < BARS; index++) {
        const key = button("", () => { this.bar = index; this.closeQuestion(); this.redrawEditor(); });
        key.setAttribute("aria-label", "Edit bar " + (index + 1));
        ui("Bars").append(key);
      }
    }
    [...ui("Bars").children].forEach((key, index) => {
      const linked = clip.bars.filter((bar) => bar === clip.bars[index]).length > 1;
      key.setAttribute("aria-pressed", String(index === this.bar));
      key.textContent = String(index + 1) + (linked ? " ↔" : "");
      key.setAttribute("aria-description", linked ? "linked bar" : "independent bar");
    });
    ui("Link").disabled = clip.bars.every((bar) => bar === clip.bars[this.bar]);
    ui("Unlink").disabled = clip.bars.filter((bar) => bar === clip.bars[this.bar]).length === 1;
    const journal = this.journal();
    ui("Undo").disabled = !journal.length;
    if (drum && this.view === "drums") {
      this.drums.attach({
        bar: clip.bars[this.bar],
        remember: () => this.remember(),
        change: () => this.paintClip(this.target),
        canUndo: () => !!this.journal().length,
        undo: () => this.undo(),
        clear: () => this.clear(),
        toggle: () => this.toggle(selected.section),
      });
    }
    if (pitched) {
      this.drawSound();
      this.drawNotes();
    }
    this.notes.setEnabled(pitched && this.readyCatalog);
    this.drawTake();
  }

  drawNotes() {
    if (!this.selection || this.selection.track === "drums" || this.view === "fx") return;
    this.notes.show(this.editClip, this.bar, this.map);
  }

  async loadCatalog() {
    if (this.catalogPending) return;
    this.catalogPending = true;
    this.catalogError = false;
    this.drawSound();
    try {
      await this.voices.load();
      this.readyCatalog = true;
      this.say("");
    } catch {
      this.catalogError = true;
      this.say("can’t load instruments. reload instruments to retry.");
    } finally {
      this.catalogPending = false;
      if (this.selection?.track !== "drums") this.redrawEditor();
    }
  }

  drawSound() {
    const track = this.selection?.track;
    if (!track || track === "drums") return;
    const part = this.voices.part(track);
    const instruments = ui("Instrument");
    const presets = ui("Preset");
    const catalog = window.rustyStudioInstruments?.catalog ?? [];
    const instrument = this.voices.spec(track);
    const preset = this.voices.preset(track);
    instruments.replaceChildren(...(catalog.length ? catalog : [{ id: part.instrument, label: this.instrumentLabel(track) }])
      .map(({ id, label }) => new Option(label, id)));
    instruments.value = part.instrument;
    instruments.disabled = !this.readyCatalog || this.locked;
    presets.replaceChildren(...(instrument?.presets ?? [{ label: "sound unavailable", id: "" }])
      .map(({ id, label }) => new Option(label, id)));
    if (preset) presets.value = preset.id;
    presets.disabled = !preset || this.locked;
    ui("Retry").hidden = !this.catalogError;
    const params = [];
    for (const entry of instrument?.controls ?? []) {
      const label = plain("label", entry.label);
      const input = document.createElement("input");
      input.type = "range";
      input.min = entry.min;
      input.max = entry.max;
      input.step = entry.step ?? "any";
      const engine = window.rustyStudioInstruments;
      const initial = part.overrides[entry.id] ?? preset?.values?.[entry.id] ??
        engine.paramDefault?.(part.instrument, preset?.id, entry.id) ?? entry.default ?? entry.value;
      if (!Number.isFinite(initial)) continue;
      input.value = initial;
      input.setAttribute("aria-label", entry.label);
      if (entry.help) input.setAttribute("aria-description", entry.help);
      const out = plain("output", "");
      const show = () => {
        out.value = engine.format?.(part.instrument, entry.id, Number(input.value)) ??
          (input.value + (entry.unit ? " " + entry.unit : ""));
        input.setAttribute("aria-valuetext", out.value);
      };
      show();
      input.addEventListener("input", () => {
        this.voices.params(track, entry.id, Number(input.value), this.context?.currentTime ?? 0);
        show();
      });
      label.append(out, input);
      params.push(label);
    }
    ui("Params").replaceChildren(...params);
  }

  async changeSound(track, instrument, preset) {
    if (this.locked) return;
    this.notes.release();
    this.voices.configure(track, instrument, preset);
    this.labels.get(track).textContent = this.instrumentLabel(track);
    this.drawSound();
    if (this.clock.running && this.trackHasNotes(track)) {
      try { await this.voices.prepare(track, "song", this.context); }
      catch { this.say(`can’t load ${this.instrumentLabel(track)}. the other tracks can play.`); }
    }
  }

  paintFx() {
    for (const key of ui("FxTracks").children) key.setAttribute("aria-pressed", String(key.dataset.track === this.fxTrack));
    this.mix.mount(this.fxTrack, ui("FxEditor"));
  }

  updateTiming() {
    const map = this.map;
    ui("Tempo").textContent = map.bpm + " bpm";
    ui("Swing").textContent = map.swing + "% swing";
    ui("Meter").textContent = map.meter;
    const total = Math.round(BARS * SECTIONS.length * map.bar);
    ui("Length").textContent = `16 bars / ${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
    this.mix.sync(map);
    for (const target of this.cells.keys()) this.paintClip(target);
  }

  say(text) { ui("Status").textContent = text; }

  async audio() {
    const { context } = await this.drums.audio();
    this.context = context;
    const available = await this.mix.connect(context);
    if (!available) this.say("can’t load track effects. sound is dry.");
    return context;
  }

  trackHasNotes(track) {
    return SECTIONS.some((_, section) => hasNotes(this.clips.get(address(track, section))));
  }

  notesChanged() {
    const target = this.target;
    this.paintClip(target);
    if (this.editingTake || !this.context || !(this.starting || this.clock.running)) return;
    const { track } = this.selection;
    if (!hasNotes(this.clips.get(target)) || this.voices.part(track).song) return;
    this.voices.prepare(track, "song", this.context).catch(() => {
      this.say(`can’t load ${this.instrumentLabel(track)}. the other tracks can play.`);
    });
  }

  async start(section = 0, loop = false, capture = null) {
    if (this.starting || this.clock.running) return;
    const token = ++this.token;
    this.starting = true;
    this.say("");
    this.redrawTransport();
    document.dispatchEvent(new Event("rusty-sequencer-start"));
    if (!capture) this.drums.stop();
    try {
      const context = await this.audio();
      const names = TRACKS.slice(1).filter((track) => this.trackHasNotes(track) || track === capture?.track);
      const [kitReady, ...patches] = await Promise.all([
        this.drums.prepare(),
        ...names.map((track) => this.voices.prepare(track, "song", context).catch(() => null)),
        ...(capture ? [this.voices.prepare(capture.track, "live", context).catch(() => null)] : []),
      ]);
      if (token !== this.token) return;
      if (!kitReady) this.say("can’t load the drum kit. select a kit or press play to retry.");
      if (patches.some((part) => !part)) this.say("some instruments couldn’t load. the remaining tracks can play.");
      if (capture && !patches.at(-1)) {
        this.recordPreparing = false;
        this.redrawEditor();
        return;
      }
      this.mix.mute(false);
      this.drums.studioRoute(this.mix.input("drums"), this.mix.scope);
      byId("fxSend").disabled = true;
      this.drums.studioPlaying(true);
      this.mapAtPlay = this.map;
      this.mix.sync(this.mapAtPlay);
      const inherited = capture ? this.drums.adoptStandalone() : null;
      if (capture && !inherited) this.drums.stop();
      if (inherited) this.setBacking(section, 0, [inherited.bar]);
      const downbeat = context.currentTime + 0.055;
      const countIn = capture && !inherited;
      if (countIn && kitReady) this.drums.studioCountIn(downbeat, this.mapAtPlay);
      const start = inherited?.time ?? (downbeat + (countIn ? this.mapAtPlay.bar : 0));
      this.clock.start(start, this.mapAtPlay, section, loop);
      this.scheduledBars = [];
      this.window = null;
      if (capture) this.beginTake(capture.target, start, 0, section);
      this.timer = setInterval(() => this.tick(), 25);
      this.tick();
      this.frame = requestAnimationFrame(() => this.draw());
    } catch {
      if (token === this.token) this.say("can’t start audio. press play to retry.");
    } finally {
      if (token === this.token) {
        this.starting = false;
        this.recordPreparing = false;
        this.redrawTransport();
        if (capture) {
          this.setTimingLock();
          this.redrawEditor();
        }
      }
    }
  }

  toggle(section) {
    if (this.starting || this.clock.running) this.stop();
    else this.start(section ?? 0, section !== undefined);
  }

  launch(section) {
    if (this.locked) return;
    if (!this.clock.running) { this.start(section, true); return; }
    this.cancelAudition();
    this.clock.cue(section);
    this.redrawTransport();
  }

  tick() {
    const now = this.context.currentTime;
    if (!this.clock.advance(now, (window) => this.schedule(window))) {
      if (this.take && this.take.state !== "ready") {
        this.take.finish(now);
        this.takeHistory = [];
        this.stop(hasNotes(this.take.clip) ? "timing interrupted. the captured notes are ready to export." :
          "timing interrupted. no notes were captured.");
        this.redrawEditor();
      } else {
        this.stop();
      }
      return;
    }
    if (this.take && this.take.state !== "ready" && now >= this.take.end) {
      this.take.finish();
      this.takeHistory = [];
      this.recordPreparing = false;
      this.setTimingLock();
      this.redrawEditor();
      if (!hasNotes(this.take.clip)) this.say("take was empty. the clip is unchanged.");
    }
  }

  schedule(window) {
    const { serial, start, from, to, section, bar, launch } = window;
    const map = this.mapAtPlay;
    if (this.window?.serial !== serial) {
      this.scheduledBars.push(window);
      if (launch) this.voices.hush(Math.max(start, from), "song");
      const bars = new Map();
      const preview = this.preview;
      const previewing = preview && section === preview.section &&
        serial >= preview.serial && serial < (preview.end ?? Infinity);
      for (const track of TRACKS) {
        const target = address(track, section);
        const clip = previewing && preview.target === target ? preview.clip : this.clips.get(target);
        const auditionDrums = previewing && preview.drums ? preview.drums[(serial - preview.serial) % preview.drums.length] : null;
        const backing = track === "drums" ? auditionDrums ?? this.backingBar(section, serial) : null;
        bars.set(track, structuredClone(backing ?? clip.bars[bar]));
      }
      this.window = { serial, bars };
    }
    this.drums.studioWindow(this.window.bars.get("drums"), start, from, to, map);
    for (const track of TRACKS.slice(1)) {
      const voice = this.voices.part(track).song;
      if (!voice) continue;
      for (const { pitch, start: position, duration, velocity } of this.window.bars.get(track).notes) {
        const time = start + position * map.tick;
        if (position < map.ticks && time >= from && time < to) {
          voice.noteOn(pitch, velocity, time);
          voice.noteOff(pitch, time + duration * map.tick);
        }
      }
    }
  }

  draw() {
    const now = this.context.currentTime;
    while (this.scheduledBars.length && this.scheduledBars[0].start <= now) {
      this.audible = this.scheduledBars.shift();
      this.redrawTransport();
    }
    if (this.audible) {
      const { section, start, bar } = this.audible;
      const elapsed = Math.min(this.mapAtPlay.bar, now - start);
      const position = (5 + (bar + elapsed / this.mapAtPlay.bar) * 170 / BARS) * 100 / 180 + "%";
      for (const track of TRACKS) this.cells.get(address(track, section)).playhead.style.left = position;
      let tick = Math.min(this.mapAtPlay.ticks - 1, Math.floor(elapsed / this.mapAtPlay.tick));
      while (tick > 0 && swingTick(tick, this.mapAtPlay) > elapsed) tick--;
      const match = this.selection ? this.selection.track === "drums" &&
        this.selection.section === section && this.bar === bar : false;
      this.drums.editorIsPlaying(tick, match);
    }
    if (this.take && this.take.state !== "ready") {
      if (now >= this.take.start && this.take.state === "count-in") {
        this.take.state = "capturing";
        this.drawTake();
      }
      const second = Math.ceil(Math.max(0, (now < this.take.start ? this.take.start : this.take.end) - now));
      if (this.second !== second) {
        this.second = second;
        this.drawTake();
      }
    }
    this.frame = requestAnimationFrame(() => this.draw());
  }

  stop(message = "", exclusive = false) {
    const active = this.timer !== undefined || this.clock.running || this.starting ||
      this.audible || this.down.size || this.recordPreparing;
    ++this.token;
    clearInterval(this.timer);
    this.timer = undefined;
    cancelAnimationFrame(this.frame);
    this.starting = false;
    this.recordPreparing = false;
    this.clock.stop();
    this.drums.cancelHandover();
    this.notes.release();
    if (this.context) this.voices.hush(this.context.currentTime);
    if (active) {
      this.drums.studioPlaying(false);
      if (exclusive) this.drums.hush();
    }
    byId("fxSend").disabled = false;
    this.drums.studioRoute(null, null);
    if (exclusive) this.mix.mute(true);
    this.audible = null;
    this.preview = null;
    this.backing = null;
    ui("Audition").textContent = "audition take";
    this.scheduledBars = [];
    if (this.take && this.take.state !== "ready") this.take = null;
    this.setTimingLock();
    if (message) this.say(message);
    this.redrawTransport();
    this.drawTake();
  }

  redrawTransport() {
    const on = this.clock.running;
    ui("Play").textContent = on || this.starting ? "■ stop" : "▶ play";
    ui("Play").setAttribute("aria-label", on || this.starting ? "Stop arrangement" : "Play arrangement");
    ui("Position").textContent = this.audible ?
      `playing ${SECTIONS[this.audible.section]} · bar ${this.audible.bar + 1}` :
      this.starting ? "loading audio" : on ? "waiting for downbeat" : "stopped";
    const committed = this.scheduledBars.find((slot) => slot.launch);
    const pending = this.clock.queued || committed;
    ui("Cue").textContent = pending ?
      `${SECTIONS[pending.section]} queued · downbeat ${pending.serial + 1}` : "";
    ui("Audition").textContent = this.preview && this.preview.end === undefined ? "stop audition" : "audition take";
    ui("CancelCue").hidden = !this.clock.queued || !!this.locked;
    ui("Song").hidden = !on || !this.clock.loop || !!this.locked;
    for (const [index, key] of this.sectionKeys.entries()) {
      if (index === this.audible?.section) key.setAttribute("aria-current", "true");
      else key.removeAttribute("aria-current");
      key.classList.toggle("queued", pending?.section === index);
      key.disabled = !!this.locked;
    }
    for (const { section, key, playhead } of this.cells.values()) {
      const current = this.audible?.section === section;
      key.classList.toggle("playing", current);
      playhead.hidden = !current;
      key.classList.toggle("queued", pending?.section === section);
    }
  }

  drawTake() {
    const take = this.take;
    const ready = take?.state === "ready";
    ui("Record").textContent = this.locked ? "cancel record" : "record";
    ui("Record").disabled = !this.readyCatalog || !this.target || this.selection.track === "drums";
    ui("Audition").disabled = !ready || !hasNotes(take.clip) || take.exported;
    ui("Export").disabled = !ready || !hasNotes(take.clip) || take.exported;
    ui("Discard").disabled = !ready;
    ui("Retarget").hidden = !ready || take.exported || this.target === take.target ||
      !this.selection || this.selection.track === "drums";
    let text = this.recordPreparing ? "loading the recording sound" : "";
    if (take) {
      const destination = describe(take.target);
      if (take.state === "count-in") text = `count-in · ${destination} · ${this.second ?? "…"} s`;
      if (take.state === "capturing") text = `recording · ${destination} · ${this.second ?? "…"} s left`;
      if (ready) text = take.exported ? "exported to " + destination : "take · export to " + destination;
    }
    if (ui("Take").textContent !== text) ui("Take").textContent = text;
  }

  setTimingLock() {
    const locked = Boolean(this.locked);
    for (const control of this.controls) control.disabled = locked;
    for (const play of document.querySelectorAll(".card .play")) play.disabled = locked;
    this.notes.setEditable(!locked);
    this.redrawTransport();
    this.drawSound();
    this.drawTake();
  }

  beginTake(target, start, serial, section) {
    this.take = new LoopTake(target, start, serial, this.mapAtPlay);
    if (this.backing?.section === section && this.backing.serial === serial) this.take.drums = this.backing.bars;
    this.second = null;
    this.setTimingLock();
  }

  emptyDrumClip(section) {
    const destination = this.clips.get(address("drums", section));
    return destination.bars.every(({ pattern }) => !pattern.some((row) => row.some(Boolean)));
  }

  setBacking(section, serial, bars) {
    this.backing = this.emptyDrumClip(section) ? { section, serial, bars: structuredClone(bars) } : null;
  }

  backingBar(section, serial) {
    if (section !== this.backing?.section || !this.backing) return null;
    const offset = serial - this.backing.serial;
    return offset >= 0 && offset < BARS ? this.backing.bars[offset % this.backing.bars.length] : null;
  }

  async record() {
    if (this.locked) {
      this.stop("recording canceled. the clip is unchanged.");
      return;
    }
    if (!this.target || !this.readyCatalog || this.selection.track === "drums" || this.starting) return;
    if (this.take && !this.take.exported && hasNotes(this.take.clip)) {
      const previous = this.take;
      this.confirm("discard the current take and record again?", "record again", () => {
        if (this.take !== previous) return;
        this.take = null;
        this.record();
      });
      return;
    }
    const { track, section } = this.selection;
    const target = this.target;
    this.recordPreparing = true;
    this.setTimingLock();
    if (!this.clock.running) {
      await this.start(section, true, { track, target });
      return;
    }
    const token = this.token;
    try {
      const voice = await this.voices.prepare(track, "live", this.context);
      if (token !== this.token) return;
      if (!voice) throw new Error("Recording sound unavailable");
      this.cancelAudition();
      const current = this.clock.current;
      const next = this.clock.cue(section);
      if (next) {
        if (current && current.section !== section) {
          const { bars } = this.clips.get(address("drums", current.section));
          this.setBacking(section, next.serial, Array.from({ length: BARS },
            (_, index) => bars[(current.bar + 1 + index) % BARS]));
        }
        this.beginTake(target, next.start, next.serial, section);
      }
      else this.say("press record again from a stopped transport.");
    } catch {
      if (token === this.token) this.say("can’t load the recording sound. press record to retry.");
    } finally {
      if (token === this.token) {
        this.recordPreparing = false;
        this.setTimingLock();
      }
    }
  }

  cancelAudition() {
    if (!this.preview || this.preview.end !== undefined) return;
    if (this.preview.cue && this.clock.queued === this.preview.cue) {
      this.clock.cancelCue();
      this.preview = null;
    } else {
      this.preview.end = this.clock.upcoming?.serial ?? 0;
    }
  }

  async auditionTake() {
    const take = this.take;
    const token = this.token;
    const target = take.target;
    const [track, name] = target.split("/");
    const section = SECTIONS.indexOf(name);
    if (this.preview && this.preview.end === undefined) {
      this.cancelAudition();
      this.redrawTransport();
      return;
    }
    try {
      const context = await this.audio();
      if (!await this.voices.prepare(track, "song", context) || this.take !== take ||
          take.target !== target || take.exported || token !== this.token) return;
      const preview = { target, section, clip: structuredClone(take.clip),
        drums: this.emptyDrumClip(section) ? take.drums : null };
      if (this.clock.running) {
        const next = this.clock.cue(section);
        if (!next) return;
        this.preview = { ...preview, serial: next.serial, cue: next };
      } else {
        this.preview = { ...preview, serial: 0 };
        await this.start(section, true);
      }
      this.redrawTransport();
    } catch {
      if (this.take === take && take.target === target && token === this.token) {
        this.say("can’t audition this sound. press audition to retry.");
      }
    }
  }

  exportTake() {
    const take = this.take;
    if (!take || take.state !== "ready" || take.exported || !hasNotes(take.clip)) return;
    const target = take.target;
    const previous = this.clips.get(target);
    const write = () => {
      if (this.take !== take || take.target !== target || this.clips.get(target) !== previous ||
          take.exported || !hasNotes(take.clip)) return;
      if (!this.history.has(target)) this.history.set(target, []);
      const journal = this.history.get(target);
      take.exported = structuredClone(previous);
      journal.push(take.exported);
      if (journal.length > 32) journal.shift();
      this.clips.set(target, structuredClone(take.clip));
      if (this.preview?.target === target) this.cancelAudition();
      this.paintClip(target);
      const [track] = target.split("/");
      if (this.clock.running) this.voices.prepare(track, "song", this.context).catch(() => {
        this.say("loop exported. its sound couldn’t load.");
      });
      this.redrawEditor();
      this.redrawTransport();
      this.say("loop exported to " + describe(target) + ".");
    };
    if (hasNotes(previous)) this.confirm(`replace ${describe(target)} with this take?`, "replace loop", write);
    else write();
  }

  discard() {
    this.closeQuestion();
    this.cancelAudition();
    this.take = null;
    this.takeHistory = [];
    this.redrawEditor();
    this.redrawTransport();
  }

  async noteOn(key, pitch, velocity) {
    const track = this.selection?.track;
    if (!track || track === "drums") return;
    const epoch = this.inputEpoch;
    const take = this.take;
    const press = { track, pitch, voice: null };
    const current = () => this.inputEpoch === epoch && (this.down.get(key) === press || press.tapped);
    this.down.set(key, press);
    document.dispatchEvent(new Event("rusty-sequencer-start"));
    try {
      const context = this.context?.state === "running" && this.mix.context ? this.context : await this.audio();
      if (!current()) return;
      this.mix.mute(false);
      const voice = await this.voices.prepare(track, "live", context);
      if (!voice || !current()) return;
      const duplicate = [...this.down.values()].some((other) =>
        other !== press && other.voice === voice && other.pitch === pitch);
      press.voice = voice;
      const time = context.currentTime;
      if (!duplicate) voice.noteOn(pitch, velocity, time);
      const capture = this.take === take && take?.target.startsWith(track + "/") ? take : null;
      capture?.on(key, pitch, velocity, time);
      if (press.tapped) {
        const end = time + 0.075;
        if (!duplicate) voice.noteOff(pitch, end);
        capture?.off(key, end);
      }
    } catch {
      if (current()) {
        if (this.down.get(key) === press) this.down.delete(key);
        this.say(`can’t load ${this.instrumentLabel(track)}. play a note to retry.`);
      }
    }
  }

  noteOff(key, cancelled) {
    const press = this.down.get(key);
    if (!press) return;
    this.down.delete(key);
    if (!press.voice) {
      press.tapped = !cancelled;
      return;
    }
    const time = this.context.currentTime;
    const stillHeld = [...this.down.values()].some((other) =>
      other.voice === press.voice && other.pitch === press.pitch);
    if (!stillHeld) press.voice.noteOff(press.pitch, time);
    this.take?.off(key, time);
  }
}

if (ui("Panel") && window.rustyDrums && window.rustySiteFx) new Studio(window.rustyDrums);
