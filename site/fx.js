// SPDX-License-Identifier: GPL-3.0-or-later
// Rusty's effect pictures on the web. The drawings are ports of
// crates/daw-ui/src/studio_effect_stages.rs and paint_fx_stage in
// studio_effect_faces.rs: same shapes, same numbers, same colours. The sound is
// fx-worklet.js, a port of the same six devices.
//
// Every <div data-fx="eq3"> becomes one device. A page with #fxRack also gets
// the keys that send real sound through all six.
(() => {
  const here = document.currentScript.src;
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const TAU = Math.PI * 2;
  const clamp = (x, low, high) => Math.min(high, Math.max(low, x));
  const VOID = "#000", LINE = "#28282b", LINE2 = "#424247", ASH = "#aaa6a0";
  const INK = ["#4c7dff", "#ffb01f", "#eeebe4", "#ff5a1f"]; // knob order: cobalt, amber, bone, ember

  // ------------------------------------------------------------- drawing kit

  /** Coordinates run from the middle of the stage, like Stage::at in the app. */
  class Stage {
    constructor(ctx, width, height, shut) { Object.assign(this, { ctx, width, height, shut }); }
    path(points, ink, weight = 2) {
      const { ctx } = this;
      ctx.strokeStyle = ink;
      ctx.lineWidth = weight;
      ctx.beginPath();
      points.forEach(([x, y], i) => (i ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
      ctx.stroke();
    }
    line(x1, y1, x2, y2, ink, weight) { this.path([[x1, y1], [x2, y2]], ink, weight); }
    block(x, y, w, h, ink) { this.ctx.fillStyle = ink; this.ctx.fillRect(x - w / 2, y - h / 2, w, h); }
    ball(x, y, r, ink) { this.ctx.fillStyle = ink; this.ctx.beginPath(); this.ctx.arc(x, y, r, 0, TAU); this.ctx.fill(); }
    eyes(x, y) {
      for (const dx of [-5, 5]) {
        if (this.shut) this.block(x + dx, y, 5, 1.2, VOID);
        else this.ball(x + dx, y, 2, VOID);
      }
    }
  }

  const PICTURES = {
    eq3(s, p, [blue, amber, bone]) {
      s.line(-s.width / 2, 0, s.width / 2, 0, LINE2, 1);
      [[p.low, blue], [p.mid, amber], [p.high, bone]].forEach(([db, ink], slot) => {
        const x = (slot - 1) * 84, y = -clamp(db, -24, 24) * 1.25;
        for (const dx of [-23, 23]) s.line(x + dx, -44, x + dx, 44, LINE2);
        for (let tick = -3; tick <= 3; tick++) s.line(x - 30, tick * 10, x - 27, tick * 10, LINE2);
        s.line(x, -46, x, y - 12, ink);
        s.ball(x, -46, 3, ink);
        s.block(x, y, 34, 24, ink);
        s.eyes(x, y);
        s.line(x - 18, y + 16, x + 18, y + 16, ink);
      });
    },
    comp(s, p, [blue, amber, bone, ember]) {
      const jaw = -24 - clamp(p.threshold, -60, 0) * 0.72;
      const coils = 3 + Math.round(clamp(p.ratio, 1, 20) / 2);
      const step = (jaw + 38) / coils;
      for (const x of [-56, 56]) s.line(x, -44, x, 42, LINE2);
      s.block(0, -44, 92, 6, LINE2);
      const spring = [[-16, -41]];
      for (let i = 0; i < coils; i++) spring.push([16, -41 + step * (i + 0.5)], [-16, -41 + step * (i + 1)]);
      s.path(spring, amber);
      s.block(0, jaw, 96, 8, blue);
      s.block(0, (jaw + 46) / 2, 56, 34 - jaw, bone);
      s.eyes(0, (jaw + 46) / 2);
      s.line(-66, 42, 66, 42, LINE2);
      for (const [x, t, ink] of [[-82, p.attack / 200, bone], [82, p.release / 2000, ember]]) {
        s.line(x, -36, x, 36, LINE2);
        const dx = Math.sign(x) * 8;
        for (let i = -4; i <= 4; i++) s.line(x + dx, i * 9, x + 1.6 * dx, i * 9, LINE2);
        s.ball(x, 36 - Math.sqrt(clamp(t, 0, 1)) * 72, 5, ink);
      }
    },
    limiter(s, p, [blue, amber, bone]) {
      const bar = -36 - clamp(p.ceiling, -12, 0) * 2.5;
      const ball = 26 - clamp(p.gain, 0, 24) * 0.65;
      for (const x of [-104, 104]) {
        s.line(x, -44, x, 44, LINE2);
        for (let y = -4; y <= 4; y++) s.line(x, y * 9, x * 1.08, y * 9, LINE2);
        s.ball(x, bar, 5, amber);
      }
      s.line(-116, 44, 116, 44, LINE2);
      s.line(-104, bar, 104, bar, amber);
      s.ball(-44, ball, 14, blue);
      s.eyes(-42, ball - 2);
      for (const x of [-50, -38]) s.line(x, ball + 12, x, 41, blue);
      const end = 4 + 88 * Math.sqrt(clamp(p.release / 1000, 0, 1));
      s.line(-20, 34, end, 34, bone);
      s.path([[end - 6, 29], [end, 34], [end - 6, 39]], bone);
    },
    bitcrush(s, p, [blue, amber, bone]) {
      const RADIUS = 32;
      const wave = (x) => -Math.sin(x / 96 * TAU * 1.5) * 20 - 6;
      s.path(Array.from({ length: 49 }, (_, i) => [i * 2 - 140, wave(i * 2)]), LINE2);
      // From 32 steps at 1x to 3 at 50x, one for each bend of the wave.
      const hold = Math.log(clamp(p.hold, 1, 50)) / Math.log(50);
      const tread = 96 / (32 * (3 / 32) ** hold);
      const steps = [];
      for (let x = 0; x < 95.9; x += tread) {
        const y = wave(x + tread / 2);
        steps.push([x + 44, y], [Math.min(x + tread, 96) + 44, y]);
      }
      s.path(steps, amber);
      s.line(-140, 42, 140, 42, LINE2);
      for (const x of [-9, 9]) s.line(x, 20, x, 41, blue);
      const bits = clamp(p.bits, 1, 16), middle = -6;
      if (bits > 15.5) {
        s.ball(0, middle, RADIUS, blue);
        s.eyes(0, middle - 6);
      } else {
        const cells = 1 + Math.round(bits), cell = 2 * RADIUS / cells;
        const place = (i) => (i + 0.5) * cell - RADIUS;
        for (let row = 0; row < cells; row++) {
          let count = 0;
          for (let i = 0; i < cells; i++) if (Math.hypot(place(i), place(row)) <= RADIUS) count += 1;
          s.block(0, middle + place(row), count * cell, cell + 0.6, blue);
        }
        // Seams show how big the blocks are while they are big.
        if (cell > 8) {
          for (let seam = 1; seam < cells; seam++) {
            const along = seam * cell - RADIUS;
            s.line(along, middle - RADIUS, along, middle + RADIUS, VOID);
            s.line(-RADIUS, middle + along, RADIUS, middle + along, VOID);
          }
        }
        s.block(0, middle - 6, 36, 18, blue);
        const eye = clamp(cell / 2, 4, 10);
        for (const dx of [-9, 9]) s.block(dx, middle - 6, eye, s.shut ? 1.5 : eye, VOID);
      }
      const end = 50 + 86 * clamp(p.wet, 0, 1);
      s.line(44, 33, end, 33, bone);
      s.path([[end - 5, 29], [end, 33], [end - 5, 37]], bone);
    },
    utility(s, p, [blue, amber, bone, ember]) {
      if (p.dc) s.line(-130, 46, 130, 46, LINE2);
      else for (let dash = -6; dash <= 6; dash++) s.line(dash * 20 - 6, 46, dash * 20 + 6, 46, LINE2);
      const bass = clamp(p.bass / 500, 0, 1), foot = 28 + 92 * bass;
      if (bass > 0) s.block(0, 40, foot, 9, ember);
      else { s.ctx.strokeStyle = LINE2; s.ctx.lineWidth = 1; s.ctx.strokeRect(-foot / 2 + 0.5, 36, foot - 1, 8); }
      const gain = (clamp(p.gain, -60, 24) + 60) / 84;
      const plank = 14 - 26 * gain;
      const height = (x) => plank + x * 0.1 * clamp(p.pan, -1, 1);
      s.block(0, (plank + 35) / 2, 8, 35 - plank, blue);
      s.line(-116, height(-116), 116, height(116), amber);
      for (const x of [-116, 116]) s.ball(x, height(x), 3, amber);
      const apart = 16 + 38 * (p.mono ? 0 : clamp(p.width, 0, 2));
      const left = p.swap ? apart : -apart;
      [[left, p.phase === 1 || p.phase === 3], [-left, p.phase === 2 || p.phase === 3]].forEach(([x, inverted], twin) => {
        const up = inverted ? -1 : 1, y = height(x) - up * 13;
        if (twin === 0) s.block(x, y, 24, 24, bone);
        else s.ball(x, y, 12, bone);
        s.eyes(x, y - up * 3);
      });
      s.ball(0, plank, 5, blue);
    },
    chorus(s, p, [blue, amber, bone, ember]) {
      const GROUND = 34, half = s.width / 2 - 24;
      let cycles;
      if (p.sync > 0) {
        // One unit is a quarter note for note values and a bar for bar values.
        const bars = p.sync >= 5;
        for (let i = 0; i < 4; i++) s.line(half * (i / 2 - 1), 38, half * (i / 2 - 1), bars ? 54 : 42, LINE2);
        cycles = 4 / [0, 0.25, 0.5, 1, 2, 1, 2, 4][p.sync];
      } else {
        cycles = 1 + 15 * Math.log(clamp(p.rate, 0.05, 20) / 0.05) / Math.log(400);
      }
      const feedback = clamp(p.feedback / 0.75, -1, 1);
      const swing = (2 + 5 * Math.abs(feedback)) * (feedback < 0 ? -1 : 1);
      s.path(Array.from({ length: 241 }, (_, i) => {
        const t = i / 240;
        return [(t * 2 - 1) * half, 46 - Math.sin(t * cycles * TAU) * swing];
      }), blue);
      s.line(-half, GROUND, half, GROUND, LINE2);
      const lamp = half * (0.66 + 0.34 * clamp(p.spread, 0, 1)), glow = 4 + 9 * clamp(p.mix, 0, 1);
      for (const x of [-lamp, lamp]) {
        s.line(x, GROUND, x, -20, LINE2);
        s.ball(x, -24, glow, ember);
      }
      const voices = Math.round(clamp(p.voices, 2, 4));
      const step = 3 + 19 * clamp((p.delay - 2) / 28, 0, 1);
      for (let voice = 0; voice < voices; voice++) {
        const x = (voice - (voices - 1) / 2) * 84;
        const y = -20 - Math.sin(voice / voices * TAU + 0.8) * 15 * clamp(p.depth, 0, 1);
        s.block(x, GROUND - step / 2, 34, step, bone);
        s.line(x, y, x, GROUND - step, amber);
        s.ball(x, y, 14, amber);
        s.eyes(x, y - 4);
        s.ball(x, y + 5, 3, VOID);
        if (p.ensemble) {
          for (const dx of [-5, 5]) s.ball(x + dx, y + 17, 4, bone);
          s.block(x, y + 17, 6, 3, bone);
        }
      }
    },
  };

  // ----------------------------------------------------------------- devices

  const signed = (v, digits = 1) => (v > 0 ? "+" : "") + v.toFixed(digits);
  const db = (v) => signed(v) + " dB";
  const percent = (v) => Math.round(v * 100) + "%";
  const SYNC = ["FREE", "1/16", "1/8", "1/4", "1/2", "1 BAR", "2 BARS", "4 BARS"];
  const knob = (id, label, ink, min, max, rest, show, extra) => ({ id, label, ink, min, max, rest, show, ...extra });

  // Ranges, resting values and readouts are the app's.
  const DEVICES = {
    eq3: { name: "EQ3", width: 312, about: "three lifts, one for each band. up is louder.", knobs: [
      knob("low", "low", 0, -24, 24, 0, db), knob("mid", "mid", 1, -24, 24, 0, db), knob("high", "high", 2, -24, 24, 0, db)] },
    comp: { name: "COMP", width: 312, meter: true, about: "a press on a spring. drop the threshold and it squashes harder.", knobs: [
      knob("threshold", "threshold", 0, -60, 0, -18, (v) => v.toFixed(0) + " dB"),
      knob("ratio", "ratio", 1, 1, 20, 4, (v) => v.toFixed(1) + ":1"),
      knob("attack", "attack", 2, 0.1, 200, 10, (v) => v.toFixed(1) + " ms"),
      knob("release", "release", 3, 5, 2000, 120, (v) => v.toFixed(0) + " ms")] },
    limiter: { name: "LIMITER", width: 312, meter: true, about: "gain lifts it. the bar is the ceiling, and nothing gets past.", knobs: [
      knob("gain", "gain", 0, 0, 24, 0, db), knob("ceiling", "ceiling", 1, -12, 0, -0.3, db),
      knob("release", "release", 2, 10, 1000, 100, (v) => v.toFixed(0) + " ms")] },
    bitcrush: { name: "BITCRUSH", width: 312, about: "fewer bits build it from bigger blocks.", knobs: [
      knob("bits", "bits", 0, 1, 16, 8, (v) => v.toFixed(1)), knob("hold", "hold", 1, 1, 50, 1, (v) => v.toFixed(1) + "x"),
      knob("wet", "wet", 2, 0, 1, 1, percent)] },
    utility: { name: "UTILITY", width: 372, about: "left and right on a seesaw. pan tips it, width moves them apart.", knobs: [
      knob("gain", "gain", 0, -60, 24, 0, (v) => (v <= -59.5 ? "-INF" : db(v))),
      knob("pan", "pan", 1, -1, 1, 0, (v) => (Math.abs(v) < 0.005 ? "C" : (v < 0 ? "L" : "R") + Math.round(Math.abs(v) * 100))),
      knob("width", "width", 2, 0, 2, 1, percent),
      knob("bass", "bass mono", 3, 0, 500, 0, (v) => (v < 50 ? "OFF" : v.toFixed(0) + " Hz"), { snap: (v) => (v < 25 ? 0 : Math.max(50, v)), gap: [0, 50] })],
      keys: [["mono", "MONO"], ["swap", "SWAP L/R"], ["dc", "DC FILTER"]],
      choice: ["phase", ["NORMAL", "INVERT L", "INVERT R", "INVERT L+R"]] },
    chorus: { name: "CHORUS", width: 572, least: 440, about: "one singer for each voice. depth spreads them out, ensemble hands out the bow ties.", knobs: [
      knob("sync", "sync", 0, 0, 7, 0, (v) => SYNC[v], { whole: true }),
      knob("rate", "rate", 0, 0.05, 20, 0.45, (v) => v.toFixed(2) + " Hz", { log: true, off: (values) => values.sync > 0 }),
      knob("depth", "depth", 1, 0, 1, 0.35, percent), knob("delay", "delay", 2, 2, 30, 15, (v) => v.toFixed(1) + " ms"),
      knob("spread", "spread", 3, 0, 1, 0.7, percent),
      knob("feedback", "feedback", 0, -0.75, 0.75, 0.1, (v) => signed(v * 100, 0) + "%"),
      knob("voices", "voices", 1, 2, 4, 2, (v) => String(v), { whole: true }),
      knob("ensemble", "ensemble", 2, 0, 1, 0, (v) => (v ? "ON" : "OFF"), { whole: true }),
      knob("mix", "mix", 3, 0, 1, 0.4, percent)] },
  };
  const ORDER = Object.keys(DEVICES);
  const toUnit = (k, v) => (k.log ? Math.log(v / k.min) / Math.log(k.max / k.min) : (v - k.min) / (k.max - k.min));
  const fromUnit = (k, u) => {
    u = clamp(u, 0, 1);
    let v = k.log ? k.min * (k.max / k.min) ** u : k.min + (k.max - k.min) * u;
    if (k.whole) v = Math.round(v);
    return k.snap ? k.snap(v) : v;
  };

  const el = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };
  /** Same geometry as the app's knob: 270 degrees, ticks, a ring in the control's colour. */
  function makeDial(k, read, write) {
    const START = -225 * Math.PI / 180, SWEEP = 270 * Math.PI / 180;
    const at = (u, r) => { const a = START + SWEEP * u; return [30 + Math.cos(a) * r, 30 + Math.sin(a) * r]; };
    const arc = (from, to, r) => {
      const [x1, y1] = at(from, r), [x2, y2] = at(to, r);
      return `M${x1.toFixed(2)} ${y1.toFixed(2)}A${r} ${r} 0 ${to - from > 180 / 270 ? 1 : 0} 1 ${x2.toFixed(2)} ${y2.toFixed(2)}`;
    };
    const cell = el("div", "dial-cell");
    cell.style.setProperty("--ink", INK[k.ink]);
    cell.append(el("span", "dial-name", k.label));
    const dial = el("div", "dial");
    const ticks = Array.from({ length: 11 }, (_, i) => {
      const [x1, y1] = at(i / 10, 28), [x2, y2] = at(i / 10, 25.5);
      return `<line class="dial-tick" x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}"/>`;
    }).join("");
    // Numbers only, so the markup holds nothing from outside this file.
    dial.innerHTML = `<svg viewBox="0 0 60 60" aria-hidden="true">${ticks}<path class="dial-track" d="${arc(0, 1, 21)}"/>` +
      `<path class="dial-fill"/><circle class="dial-body" cx="30" cy="30" r="15"/><line class="dial-hand"/></svg>`;
    const fill = dial.querySelector(".dial-fill"), hand = dial.querySelector(".dial-hand");
    const out = el("output", "dial-value");
    cell.append(dial, out);
    dial.tabIndex = 0;
    for (const [name, value] of [["role", "slider"], ["aria-orientation", "vertical"], ["aria-valuemin", k.min], ["aria-valuemax", k.max]]) dial.setAttribute(name, value);

    const turn = (u) => write(fromUnit(k, u));
    const unused = () => dial.getAttribute("aria-disabled") === "true";
    let drag = null;
    dial.addEventListener("pointerdown", (event) => {
      if (event.button !== 0 || unused()) return;
      drag = { x: event.clientX, y: event.clientY, u: toUnit(k, read()) };
      dial.setPointerCapture(event.pointerId);
      dial.focus({ preventScroll: true });
      event.preventDefault();
    });
    dial.addEventListener("pointermove", (event) => {
      if (!drag) return;
      const scale = event.shiftKey ? 0.0012 : 0.006;
      drag.u = clamp(drag.u + (drag.y - event.clientY + event.clientX - drag.x) * scale, 0, 1);
      drag.x = event.clientX;
      drag.y = event.clientY;
      turn(drag.u);
    });
    for (const name of ["pointerup", "pointercancel", "lostpointercapture"]) dial.addEventListener(name, () => { drag = null; });
    dial.addEventListener("dblclick", () => { if (!unused()) write(k.rest); });
    dial.addEventListener("keydown", (event) => {
      if (unused()) return;
      const small = k.whole ? 1 / (k.max - k.min) : event.shiftKey ? 0.005 : 0.04;
      const u = toUnit(k, read());
      const to = { ArrowUp: u + small, ArrowRight: u + small, ArrowDown: u - small, ArrowLeft: u - small, PageUp: u + 0.2, PageDown: u - 0.2, Home: 0, End: 1 }[event.key];
      if (to !== undefined) {
        const before = read();
        turn(to);
        // A knob that skips a range (bass mono: off, then 50 Hz) must not stick at its edge.
        if (k.gap && read() === before) {
          if (to > u && before === k.gap[0]) write(k.gap[1]);
          if (to < u && before === k.gap[1]) write(k.gap[0]);
        }
      } else if (event.key === "Enter") write(k.rest);
      else return;
      event.preventDefault();
    });
    const paint = (off) => {
      cell.classList.toggle("unused", off);
      dial.setAttribute("aria-disabled", String(off));
      const value = read(), u = clamp(toUnit(k, value), 0, 1), text = k.show(value);
      fill.setAttribute("d", u > 0.002 ? arc(0, u, 21) : "");
      const [x1, y1] = at(u, 6), [x2, y2] = at(u, 13);
      for (const [name, v] of Object.entries({ x1, y1, x2, y2 })) hand.setAttribute(name, v);
      out.textContent = text;
      dial.setAttribute("aria-valuenow", Number(value.toFixed(3)));
      dial.setAttribute("aria-valuetext", text);
    };
    return { cell, dial, paint };
  }

  const listeners = new Set(); // called with (id, device) after every change
  let touched = performance.now();

  function makeDevice(host, id = host.dataset.fx, notify = null) {
    const spec = DEVICES[id];
    const values = Object.fromEntries(spec.knobs.map((k) => [k.id, k.rest]));
    for (const [key] of spec.keys || []) values[key] = false;
    if (spec.choice) values[spec.choice[0]] = 0;
    const device = { id, spec, values, on: true, shut: false, visible: false };

    host.replaceChildren();
    host.classList.add("fx");
    host.setAttribute("role", "group");
    host.setAttribute("aria-label", spec.name);
    const head = el("header", "fx-head");
    const power = el("button", "key fx-on", "on");
    power.type = "button";
    power.setAttribute("aria-label", `${spec.name} power on or off`);
    power.addEventListener("click", () => { device.on = !device.on; device.changed(); });
    head.append(el("span", "fx-slot", String(ORDER.indexOf(id) + 1).padStart(2, "0")), el("span", "fx-name", spec.name), power);
    const canvas = el("canvas", "fx-stage");
    canvas.setAttribute("aria-hidden", "true");
    const ctx = canvas.getContext("2d");
    const dials = el("div", "dials");
    const knobs = spec.knobs.map((k) => {
      const dial = makeDial(k, () => values[k.id], (v) => { device.busy = null; values[k.id] = v; device.changed(); });
      dial.dial.setAttribute("aria-label", `${spec.name} ${k.label}`);
      dials.append(dial.cell);
      return dial;
    });
    const keys = [];
    const addKey = (parent, label, active, press) => {
      const button = el("button", "key small", label);
      button.type = "button";
      button.addEventListener("click", () => { press(); device.changed(); });
      keys.push([button, active]);
      parent.append(button);
    };
    const panel = el("div", "fx-panel");
    panel.append(dials);
    host.append(head, canvas, panel);
    if (spec.keys) {
      const side = el("div", "fx-keys"), row = el("div", "fx-keys");
      for (const [key, label] of spec.keys) addKey(side, label, () => values[key], () => { values[key] = !values[key]; });
      const [key, labels] = spec.choice;
      labels.forEach((label, i) => addKey(row, label, () => values[key] === i, () => { values[key] = i; }));
      row.setAttribute("role", "group");
      row.setAttribute("aria-label", `${spec.name} ${key}`);
      panel.append(side);
      host.append(row);
    }
    let meter = null;
    if (spec.meter && document.getElementById("fxRack")) {
      meter = el("div", "fx-meter");
      meter.append(el("span", "", "reduction"), el("div", "fx-lamps"), el("output", "", "0.0 dB"));
      meter.children[1].append(...Array.from({ length: 16 }, () => el("i")));
      host.append(meter);
    }
    host.append(el("p", "fx-about", spec.about));

    device.draw = () => {
      const box = canvas.getBoundingClientRect();
      if (!box.width) return;
      const ratio = Math.min(3, devicePixelRatio || 1);
      const w = Math.round(box.width * ratio), h = Math.round(box.height * ratio);
      if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }
      // The app draws at 1x on a stage 112 units tall and scales the whole box.
      const scale = h / 112, width = w / scale;
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.fillStyle = VOID;
      ctx.fillRect(0, 0, w, h);
      ctx.setTransform(scale, 0, 0, scale, w / 2, h / 2);
      const stage = new Stage(ctx, width, 112, device.shut);
      ctx.fillStyle = LINE;
      const columns = Math.trunc((width / 2 - 16) / 18);
      for (let x = -columns; x <= columns; x++) for (let y = -2; y <= 2; y++) stage.ball(x * 18, y * 18, 0.8, LINE);
      // On a narrow stage the picture shrinks to fit; the app's box is never this narrow.
      const fit = Math.min(1, width / (spec.least || spec.width - 24));
      ctx.scale(fit, fit);
      stage.width = width / fit;
      PICTURES[id](stage, values, device.on ? INK : [ASH, ASH, ASH, ASH]);
    };
    device.paint = () => {
      host.classList.toggle("off", !device.on);
      power.textContent = device.on ? "on" : "off";
      power.setAttribute("aria-pressed", String(device.on));
      knobs.forEach((dial, i) => dial.paint(!!spec.knobs[i].off?.(values)));
      for (const [button, active] of keys) button.setAttribute("aria-pressed", String(!!active()));
      device.draw();
    };
    device.changed = () => {
      touched = performance.now();
      device.paint();
      if (notify) notify(id, device);
      else for (const listen of listeners) listen(id, device);
    };
    device.reduction = (amount) => {
      if (!meter) return;
      const lit = Math.min(16, Math.round(amount / 1.5));
      [...meter.children[1].children].forEach((lamp, i) => lamp.classList.toggle("lit", i < lit));
      meter.children[2].textContent = (amount > 0.05 ? "-" : "") + amount.toFixed(1) + " dB";
    };
    /** Travel to a set of values, so the picture changes shape on the way. */
    device.go = (target, ms = 520) => {
      const from = { ...values }, begin = performance.now(), run = {};
      device.busy = run;
      for (const key of Object.keys(target)) if (!spec.knobs.some((k) => k.id === key && !k.whole)) values[key] = target[key];
      const frame = (now) => {
        if (device.busy !== run) return;
        const t = calm.matches ? 1 : clamp((now - begin) / ms, 0, 1), eased = 1 - (1 - t) ** 3;
        for (const k of spec.knobs) {
          if (k.whole || !(k.id in target)) continue;
          values[k.id] = t === 1 ? target[k.id] : fromUnit(k, toUnit(k, from[k.id]) + (toUnit(k, target[k.id]) - toUnit(k, from[k.id])) * eased);
        }
        device.changed();
        if (t < 1) requestAnimationFrame(frame);
        else device.busy = null;
      };
      requestAnimationFrame(frame);
    };
    new ResizeObserver(device.draw).observe(canvas);
    new IntersectionObserver(([entry]) => { device.visible = entry.isIntersecting; }).observe(canvas);
    device.paint();
    return device;
  }

  const devices = Object.fromEntries([...document.querySelectorAll("[data-fx]")].map((host) => [host.dataset.fx, makeDevice(host)]));

  // The one idle detail, and the one thing here that the app does not do: they
  // blink. It stops after a minute without a touch and with reduced motion.
  (function blink() {
    setTimeout(() => {
      const awake = Object.values(devices).filter((device) => device.visible && device.on);
      if (awake.length && !calm.matches && !document.hidden && performance.now() - touched < 60000) {
        const device = awake[Math.floor(Math.random() * awake.length)];
        device.shut = true;
        device.draw();
        setTimeout(() => { device.shut = false; device.draw(); }, 110);
      }
      blink();
    }, 700 + Math.random() * 1400);
  })();

  // ------------------------------------------------------------------ the rack

  const MOODS = {
    warm: { eq3: { low: 5, mid: -3, high: 4 }, comp: { threshold: -20, ratio: 3, attack: 18, release: 240 },
      limiter: { gain: 5, ceiling: -1.5, release: 160 }, bitcrush: { bits: 12, hold: 1, wet: 0.2 },
      utility: { gain: 3, pan: 0, width: 1.35, bass: 140, mono: false, swap: false, dc: true, phase: 0 },
      chorus: { sync: 0, rate: 0.45, depth: 0.45, delay: 14, spread: 0.7, feedback: 0.1, voices: 3, ensemble: 1, mix: 0.25 } },
    clean: { eq3: { low: 0, mid: 0, high: 0 }, comp: { threshold: 0, ratio: 1, attack: 10, release: 120 },
      limiter: { gain: 0, ceiling: -0.3, release: 100 }, bitcrush: { bits: 16, hold: 1, wet: 0 },
      utility: { gain: 0, pan: 0, width: 1, bass: 0, mono: false, swap: false, dc: false, phase: 0 },
      chorus: { sync: 0, rate: 0.45, depth: 0, delay: 2, spread: 0, feedback: 0, voices: 2, ensemble: 0, mix: 0 } },
    telephone: { eq3: { low: -24, mid: 11, high: -22 }, comp: { threshold: -28, ratio: 6, attack: 2, release: 90 },
      limiter: { gain: 14, ceiling: -5, release: 60 }, bitcrush: { bits: 7, hold: 5, wet: 0.7 },
      utility: { gain: 2, pan: 0, width: 0, bass: 0, mono: true, swap: false, dc: true, phase: 0 },
      chorus: { sync: 0, rate: 0.2, depth: 0, delay: 2, spread: 0, feedback: 0, voices: 2, ensemble: 0, mix: 0 } },
    arcade: { eq3: { low: 6, mid: 2, high: 8 }, comp: { threshold: -22, ratio: 5, attack: 4, release: 110 },
      limiter: { gain: 8, ceiling: -3, release: 80 }, bitcrush: { bits: 3, hold: 11, wet: 1 },
      utility: { gain: 1, pan: 0, width: 1.6, bass: 0, mono: false, swap: true, dc: false, phase: 0 },
      chorus: { sync: 1, rate: 2, depth: 0.2, delay: 6, spread: 1, feedback: 0.3, voices: 2, ensemble: 0, mix: 0.2 } },
    squash: { eq3: { low: 9, mid: -4, high: 6 }, comp: { threshold: -38, ratio: 14, attack: 0.6, release: 320 },
      limiter: { gain: 22, ceiling: -4, release: 420 }, bitcrush: { bits: 9, hold: 1, wet: 0.25 },
      utility: { gain: 5, pan: 0, width: 1.2, bass: 220, mono: false, swap: false, dc: true, phase: 0 },
      chorus: { sync: 0, rate: 0.3, depth: 0.2, delay: 8, spread: 0.4, feedback: 0, voices: 2, ensemble: 0, mix: 0.1 } },
    choir: { eq3: { low: 2, mid: 0, high: 7 }, comp: { threshold: -16, ratio: 2.5, attack: 40, release: 600 },
      limiter: { gain: 6, ceiling: -1, release: 300 }, bitcrush: { bits: 16, hold: 1, wet: 0 },
      utility: { gain: 2, pan: 0, width: 2, bass: 160, mono: false, swap: false, dc: true, phase: 0 },
      chorus: { sync: 0, rate: 0.85, depth: 0.95, delay: 24, spread: 1, feedback: 0.35, voices: 4, ensemble: 1, mix: 0.62 } },
    seasick: { eq3: { low: -6, mid: 7, high: -5 }, comp: { threshold: -26, ratio: 5, attack: 60, release: 900 },
      limiter: { gain: 7, ceiling: -2, release: 700 }, bitcrush: { bits: 6, hold: 3, wet: 0.35 },
      utility: { gain: 8, pan: 0.45, width: 1.9, bass: 0, mono: false, swap: false, dc: false, phase: 2 },
      chorus: { sync: 0, rate: 3.4, depth: 1, delay: 30, spread: 1, feedback: 0.6, voices: 4, ensemble: 1, mix: 0.8 } },
  };
  function mood(name, ms) {
    ORDER.forEach((id) => { if (devices[id]) { devices[id].on = true; devices[id].go(MOODS[name][id], ms); } });
  }

  const modules = new WeakMap();
  function loadWorklet(context) {
    if (!context.audioWorklet) return Promise.reject(new Error("AudioWorklet unavailable"));
    if (!modules.has(context)) {
      const job = context.audioWorklet.addModule(new URL("fx-worklet.js?v=studio-1", here)).catch((error) => {
        modules.delete(context);
        throw error;
      });
      modules.set(context, job);
    }
    return modules.get(context);
  }
  window.rustySiteFx = { order: ORDER, moods: MOODS, makeDevice, loadWorklet };

  const rack = document.getElementById("fxRack");
  if (!rack) return;
  for (const id of ORDER) Object.assign(devices[id].values, MOODS.warm[id]);
  for (const id of ORDER) devices[id].paint();

  const moodKeys = [...rack.querySelectorAll("[data-mood]")];
  const markMood = (name) => moodKeys.forEach((key) => key.setAttribute("aria-pressed", String(key.dataset.mood === name)));
  moodKeys.forEach((key) => key.addEventListener("click", () => { mood(key.dataset.mood); markMood(key.dataset.mood); }));
  listeners.add((id, device) => { if (!device.busy) markMood(null); });
  markMood("warm");

  const status = document.getElementById("fxStatus");
  const sendKey = document.getElementById("fxSend");
  const sourceKeys = [...rack.querySelectorAll("[data-source]")];
  const drums = window.rustyDrums;
  const media = new Map();
  let strip = null, building = null, context = null, input = null, analyser = null;
  let live = null; // the source key that is on
  let own = false; // true while this file announces its own start

  const post = (id, device) => strip?.port.postMessage({ id, values: device.values, on: device.on });
  listeners.add(post);

  /** The strip sits in the drum sequencer's audio context, after its output. */
  function build() {
    building ||= (async () => {
      const bus = await drums.audio();
      context = bus.context;
      await loadWorklet(context);
      strip = new AudioWorkletNode(context, "rusty-strip", { outputChannelCount: [2] });
      strip.port.onmessage = ({ data }) => { devices.comp.reduction(data.comp); devices.limiter.reduction(data.limiter); };
      input = context.createGain();
      analyser = context.createAnalyser();
      analyser.fftSize = 2048;
      // Not part of Rusty: a last limiter for the visitor's ears.
      const guard = context.createDynamicsCompressor();
      for (const [name, value] of Object.entries({ threshold: -5, knee: 0, ratio: 20, attack: 0.002, release: 0.1 })) guard[name].value = value;
      const level = context.createGain();
      level.gain.value = 0.8;
      input.connect(strip).connect(guard).connect(level).connect(context.destination);
      level.connect(analyser);
      for (const id of ORDER) post(id, devices[id]);
      tempo();
    })().catch((error) => { building = null; throw error; });
    return building;
  }
  async function send(on) {
    if (on) { await build(); drums.route(input); } else drums.route(null);
    sendKey.setAttribute("aria-pressed", String(on));
  }
  const say = (text) => { status.textContent = text; };
  const sorry = () => say("this browser can’t run the sound. the pictures still work.");

  function mark(name) {
    live = name;
    sourceKeys.forEach((key) => key.setAttribute("aria-pressed", String(key.dataset.source === name)));
    if (name) { say(""); requestScope(); }
  }
  function hush() {
    for (const { audio } of media.values()) if (!audio.paused) audio.pause();
    if (live && live !== "beat") mark(null);
  }
  async function playMedia(key) {
    const name = key.dataset.source;
    await build();
    if (!media.has(name)) {
      const audio = new Audio(key.dataset.src);
      audio.loop = true;
      context.createMediaElementSource(audio).connect(input);
      media.set(name, { audio });
    }
    own = true; // stop every other sound on the page, but not this one
    document.dispatchEvent(new Event("rusty-sequencer-start"));
    document.dispatchEvent(new Event("rusty-preview-start"));
    own = false;
    hush();
    mark(name);
    await media.get(name).audio.play();
  }
  sourceKeys.forEach((key) => key.addEventListener("click", async () => {
    const name = key.dataset.source;
    try {
      if (live === name) {
        if (name === "beat") drums.stop(); else hush();
      } else if (name === "beat") {
        await send(true);
        drums.play();
      } else {
        await playMedia(key);
      }
    } catch (error) {
      // A later key took over before this one began, so the mark is the later key's now.
      // Without a strip nothing can have begun: the browser failed to load it.
      if (error.name === "AbortError" && strip) return;
      mark(null);
      sorry();
    }
  }));
  for (const name of ["rusty-sequencer-start", "rusty-preview-start"]) document.addEventListener(name, () => { if (!own) hush(); });
  document.addEventListener("rusty-transport", () => {
    if (drums.playing()) { if (sendKey.getAttribute("aria-pressed") === "true") mark("beat"); }
    else if (live === "beat") mark(null);
  });
  document.addEventListener("visibilitychange", () => { if (document.hidden) hush(); });
  sendKey.addEventListener("click", async () => {
    try {
      const on = sendKey.getAttribute("aria-pressed") !== "true";
      await send(on);
      if (drums.playing()) mark(on ? "beat" : null);
    } catch { sorry(); }
  });
  // A synced chorus counts its bars with the drum machine's tempo and meter.
  const tempo = () => strip?.port.postMessage({ bpm: drums.bpm(), bar: drums.bar() });
  document.getElementById("bpm").addEventListener("input", tempo);
  document.getElementById("meter").addEventListener("change", tempo);

  // What leaves the strip, drawn from the samples you hear.
  const scope = document.getElementById("fxScope"), ink = scope.getContext("2d");
  const wave = new Float32Array(2048);
  let scopeFrame = 0;
  const requestScope = () => { scopeFrame ||= requestAnimationFrame(drawScope); };
  function drawScope() {
    scopeFrame = 0;
    const ratio = devicePixelRatio || 1, w = Math.round(scope.clientWidth * ratio), h = Math.round(scope.clientHeight * ratio);
    if (scope.width !== w || scope.height !== h) { scope.width = w; scope.height = h; }
    ink.clearRect(0, 0, w, h);
    const moving = !!analyser && !calm.matches;
    if (moving) analyser.getFloatTimeDomainData(wave); else wave.fill(0);
    let peak = 0;
    ink.strokeStyle = INK[3];
    ink.lineWidth = 2 * ratio;
    ink.lineJoin = "round";
    ink.beginPath();
    const points = Math.min(700, Math.max(2, Math.round(w / ratio / 2)));
    for (let i = 0; i < points; i++) {
      const v = wave[Math.floor(i * (wave.length - 1) / (points - 1))];
      peak = Math.max(peak, Math.abs(v));
      const x = i / (points - 1) * w, y = h / 2 - clamp(v * 1.3, -1, 1) * (h / 2 - 3 * ratio);
      if (i) ink.lineTo(x, y); else ink.moveTo(x, y);
    }
    ink.stroke();
    if (moving && (live || peak > 0.0005)) requestScope();
  }
  new ResizeObserver(requestScope).observe(scope);
  rack.classList.add("ready");
})();
