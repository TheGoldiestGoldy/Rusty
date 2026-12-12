(() => {
  const ui = (id) => document.getElementById(id);
  const pads = ui("pads");
  if (!pads) return;

  const KITS = ["Boom", "Punch", "Tight", "Dust", "Steel", "Studio Rock", "Tape Room", "Dry Break", "Live House"];
  const RECORDED_KITS = {
    "Big Rusty Drums": {
      Rim: "Sidestick", Clap: "Rimshot", "Snare B": "Brush Snare",
      Cowbell: "Ride Bell", Conga: "Floor Tom", Shaker: "Stack",
    },
    "Virtuosity Drums": {
      Rim: "Cross-stick", Clap: "Stickshot", "Snare B": "Snare Off", "Mid Tom": "Tom Rim",
      Cowbell: "Ride Bell", Conga: "Flat Ride", Shaker: "Sizzle",
    },
  };
  const VOICES = ["Kick", "Rim", "Snare", "Clap", "Snare B", "Low Tom", "Closed Hat", "Mid Tom",
    "Pedal Hat", "High Tom", "Open Hat", "Cowbell", "Conga", "Crash", "Shaker", "Ride"];
  const PAD_ORDER = [12, 13, 14, 15, 8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3];
  const NUM_KEYS = "789456123";
  const LETTER_KEYS = "qweasdzxc";
  const MAIN_ROWS = [0, 2, 3, 6, 10, 14, 1, 12];
  const ROWS = [...new Set([...MAIN_ROWS, ...VOICES.keys()])];
  const HATS = new Set([6, 8, 10]);
  const MAX_STEPS = 28;
  const slug = (s) => s.toLowerCase().replaceAll(" ", "-");

  const GROOVES = [
    { 0: "x...x.....x.x...", 2: "....x.......x...", 3: "....x.......x..x", 6: "x.x.x.x.x.x.x.x.", 10: "..............x.", 14: "...x.......x...." },
    { 0: "x.......x.x.....", 2: "....x.......x...", 6: "xxxxxxxxxxxxxxxx", 1: "..x....x..x....x", 12: ".......x.....x.." },
    { 0: "x...x...x...x...", 3: "....x.......x...", 6: "..x...x...x...x.", 10: "..x...x...x...x.", 14: "xxxxxxxxxxxxxxxx" },
  ];

  const seq = ui("seq");
  const scroller = ui("seqScroll");
  const meter = ui("meter");
  const bpm = ui("bpm");
  const swing = ui("swing");
  const kitSelect = ui("kitSelect");
  const kitStatus = ui("kitStatus");
  const playBtn = ui("playBtn");
  const follow = ui("seqFollow");
  const lanes = ui("seqLanes");
  const undoBtn = ui("undoBtn");
  const wave = ui("padWave");
  const paint = wave.getContext("2d");
  const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)");
  const colors = getComputedStyle(wave);
  const ink = Object.fromEntries(["ash", "line", "ember", "amber", "bone", "cobalt"]
    .map((name) => [name, colors.getPropertyValue("--" + name).trim()]));
  const controls = [
    { id: "padLevel", key: "level", format: (n) => n + "%" },
    { id: "padPan", key: "pan", format: (n) => n === 0 ? "center" : Math.abs(n) + (n < 0 ? " L" : " R") },
    { id: "padTune", key: "tune", format: (n) => (n > 0 ? "+" : "") + n + " st" },
    { id: "padRepeat", key: "repeat", format: (n) => n + "×" },
  ];
  const settings = VOICES.map(() => ({ level: 100, pan: 0, tune: 0, repeat: 1 }));
  let pattern = VOICES.map(() => Array(MAX_STEPS).fill(false));
  let undo = null;
  let grooveIndex = 0;
  let selected = 0;
  let division = 4;
  let accentDivision = 4;
  let steps = 16;
  let kit = KITS[0];
  let activeKit = null;
  let kitRequest = 0;
  let ctx = null;
  let master = null;
  const buffers = new Map();
  const loading = new Map();
  const envelopes = new WeakMap();
  const voices = new Set();
  const hatHits = new Set();
  const padEls = [];
  let rowEls = [];
  let halfEls = [];
  let countEls = [];
  let stepEls = [];
  let gesture = null;
  let mousePainted = false;
  let step = 0;
  let shown = -1;
  let nextTime = 0;
  let timer = null;
  let playing = false;
  let starting = false;
  let startToken = 0;
  let frame = 0;
  let scan = null;
  const visual = [];

  function audio() {
    if (!ctx) {
      ctx = new (window.AudioContext || window.webkitAudioContext)();
      master = ctx.createGain();
      master.gain.value = 0.65;
      const limiter = ctx.createDynamicsCompressor();
      limiter.threshold.value = -8;
      limiter.ratio.value = 12;
      master.connect(limiter).connect(ctx.destination);
    }
    return ctx.state === "running" ? Promise.resolve() : ctx.resume();
  }

  function loadKit(name) {
    if (buffers.has(name)) return Promise.resolve(buffers.get(name));
    if (loading.has(name)) return loading.get(name);
    const task = Promise.all(VOICES.map(async (voice) => {
      const response = await fetch(`media/kits/${slug(name)}-kit/${slug(voice)}.mp3`);
      if (!response.ok) throw new Error(`Sample unavailable: ${voice}`);
      return ctx.decodeAudioData(await response.arrayBuffer());
    })).then((samples) => {
      buffers.set(name, samples);
      return samples;
    }).finally(() => loading.delete(name));
    loading.set(name, task);
    return task;
  }

  async function prepareKit() {
    const name = kit;
    const token = kitRequest;
    kitStatus.textContent = buffers.has(name) ? "" : `loading ${name.toLowerCase()}…`;
    try {
      await audio();
      await loadKit(name);
      if (token !== kitRequest) return false;
      activeKit = name;
      kitStatus.textContent = "";
      drawWave();
      return true;
    } catch {
      if (token === kitRequest) kitStatus.textContent = "couldn’t load kit. play to retry.";
      return false;
    }
  }

  function drawWave() {
    const width = Math.max(1, Math.round(wave.clientWidth));
    const height = Math.max(1, Math.round(wave.clientHeight));
    const dpr = devicePixelRatio || 1;
    const pixelWidth = Math.round(width * dpr);
    const pixelHeight = Math.round(height * dpr);
    if (wave.width !== pixelWidth || wave.height !== pixelHeight) {
      wave.width = pixelWidth;
      wave.height = pixelHeight;
    }
    paint.setTransform(dpr, 0, 0, dpr, 0, 0);
    paint.clearRect(0, 0, width, height);
    const { level, pan, tune, repeat } = settings[selected];
    const sample = buffers.get(kit)?.[selected];
    const mid = Math.floor(height * 0.46) + 0.5;
    const left = 8;
    const span = Math.max(1, width - left * 2);
    paint.fillStyle = ink.line;
    paint.fillRect(left, mid, span, 1);
    const duration = sample ? sample.duration / 2 ** (tune / 12) : 0;
    const durationLabel = sample ? Math.round(duration * 1000) + " ms" : "";
    if (ui("padDuration").textContent !== durationLabel) ui("padDuration").textContent = durationLabel;
    if (sample) {
      if (!envelopes.has(sample)) {
        const data = sample.getChannelData(0);
        const peaks = Array.from({ length: 192 }, (_, i) => {
          let lo = 0, hi = 0;
          for (let j = Math.floor(i * data.length / 192); j < (i + 1) * data.length / 192; j++) {
            lo = Math.min(lo, data[j]);
            hi = Math.max(hi, data[j]);
          }
          return [lo, hi];
        });
        envelopes.set(sample, peaks);
      }
      const peaks = envelopes.get(sample);
      const waveSpan = span * duration / (sample.duration * 2);
      paint.strokeStyle = ink.cobalt;
      paint.beginPath();
      peaks.forEach(([lo, hi], i) => {
        const x = left + i / (peaks.length - 1) * waveSpan;
        paint.moveTo(x, mid - hi * mid * level / 100);
        paint.lineTo(x, mid - lo * mid * level / 100);
      });
      paint.stroke();
      paint.fillStyle = ink.bone;
      paint.fillRect(left + waveSpan, mid - 3, 1, 7);
      if (scan?.voice === selected && scan.name === kit && !reduceMotion.matches) {
        const phase = (ctx.currentTime - scan.time) / scan.duration;
        if (phase >= 0 && phase < 1) {
          paint.fillStyle = ink.ash;
          paint.fillRect(left + phase * waveSpan, 0, 1, mid * 2);
        }
      }
    }
    // A stereo position marker and one tick for each hit per active step.
    paint.fillStyle = ink.amber;
    paint.fillRect(left + (span - 4) * (pan + 100) / 200, height - 5, 4, 3);
    paint.fillStyle = ink.ember;
    for (let i = 0; i < repeat; i++) paint.fillRect(left + span * i / repeat, height - 14, 3, 4);
  }

  function voiceName(voice) {
    const name = VOICES[voice];
    return RECORDED_KITS[kit]?.[name] ?? name;
  }

  function labelRow(voice) {
    const name = voiceName(voice);
    rowEls[voice].textContent = name.toLowerCase();
    rowEls[voice].setAttribute("aria-label", `Audition ${name}`);
    stepEls[voice].forEach((button, s) => button.setAttribute("aria-label", `${name} step ${s + 1}`));
    halfEls[voice]?.forEach((button, offset) => button.setAttribute("aria-label",
      `${name}: fill half the steps ${offset ? "off" : "on"} the beat`));
  }

  function selectPad(voice) {
    selected = voice;
    ui("padName").textContent = voiceName(voice).toLowerCase();
    padEls.forEach((pad, i) => pad.classList.toggle("sel", i === voice));
    rowEls.forEach((row, i) => row.classList.toggle("sel", i === voice));
    for (const { id, key, format } of controls) {
      ui(id).value = settings[voice][key];
      ui(id + "Out").textContent = format(settings[voice][key]);
    }
    drawWave();
  }

  for (const { id, key, format } of controls) {
    ui(id).addEventListener("input", (event) => {
      settings[selected][key] = Number(event.target.value);
      ui(id + "Out").textContent = format(settings[selected][key]);
      drawWave();
    });
  }
  new ResizeObserver(drawWave).observe(wave);
  reduceMotion.addEventListener("change", drawWave);

  function choke(hit, when) {
    if (when < hit.cutoff) {
      hit.cutoff = when;
      hit.src.stop(when);
    }
  }

  function trigger(voice, time, velocity = 1, sequenced = false) {
    const name = activeKit;
    const sample = buffers.get(name)?.[voice];
    if (!sample) return;
    const { level, pan, tune } = settings[voice];
    const src = ctx.createBufferSource();
    src.buffer = sample;
    src.playbackRate.value = 2 ** (tune / 12);
    const gain = ctx.createGain();
    gain.gain.value = velocity * level / 100;
    const panner = ctx.createStereoPanner();
    panner.pan.value = pan / 100;
    src.connect(gain).connect(panner).connect(master);
    const duration = sample.duration / src.playbackRate.value;
    const hit = { src, time, cutoff: time + duration, sequenced, flash: null };
    src.addEventListener("ended", () => {
      clearTimeout(hit.flash);
      voices.delete(hit);
      hatHits.delete(hit);
      src.disconnect();
      gain.disconnect();
      panner.disconnect();
    }, { once: true });
    voices.add(hit);
    src.start(time);
    if (HATS.has(voice)) {
      for (const previous of hatHits) {
        if (previous.time <= time) choke(previous, time);
        else choke(hit, previous.time);
      }
      hatHits.add(hit);
    }
    hit.flash = setTimeout(() => {
      if (level === 0 || hit.cutoff <= time) return;
      const pad = padEls[voice];
      pad.classList.add("hit");
      clearTimeout(pad.flashTimer);
      pad.flashTimer = setTimeout(() => pad.classList.remove("hit"), 85);
      if (selected === voice && name === kit && !reduceMotion.matches) {
        scan = { voice, name, time, duration, hit };
        requestDraw();
      }
    }, Math.max(0, (time - ctx.currentTime) * 1000));
  }

  function audition(voice) {
    selectPad(voice);
    if (ctx?.state === "running" && activeKit === kit) {
      trigger(voice, ctx.currentTime);
    } else {
      prepareKit().then((ready) => { if (ready) trigger(voice, ctx.currentTime); });
    }
  }

  const shortcuts = new Map();
  PAD_ORDER.forEach((voice, slot) => {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "pad";
    button.setAttribute("aria-label", VOICES[voice] + " pad");
    const keys = document.createElement("span");
    keys.className = "pad-key";
    const column = slot % 4;
    const row = Math.floor(slot / 4);
    if (column < 3 && row > 0) {
      const index = (row - 1) * 3 + column;
      const number = NUM_KEYS[index];
      const letter = LETTER_KEYS[index];
      shortcuts.set("Numpad" + number, voice);
      shortcuts.set("Key" + letter.toUpperCase(), voice);
      keys.textContent = number + " / " + letter.toUpperCase();
      button.setAttribute("aria-keyshortcuts", number + " " + letter.toUpperCase());
    }
    const label = document.createElement("span");
    label.textContent = VOICES[voice].toLowerCase();
    button.append(keys, label);
    button.addEventListener("click", () => audition(voice));
    pads.appendChild(button);
    padEls[voice] = button;
  });
  window.addEventListener("keydown", (event) => {
    if (event.defaultPrevented || event.repeat || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    if (event.target.closest?.("input, textarea, select, [contenteditable]")) return;
    const voice = shortcuts.get(event.code);
    if (voice === undefined) return;
    const rect = pads.getBoundingClientRect();
    if (rect.bottom <= 0 || rect.top >= innerHeight) return;
    event.preventDefault();
    audition(voice);
  });

  for (const name of KITS) kitSelect.add(new Option(name, name));
  const recordedOptions = document.createElement("optgroup");
  recordedOptions.label = "Recorded kits";
  for (const name of Object.keys(RECORDED_KITS)) recordedOptions.appendChild(new Option(name, name));
  kitSelect.appendChild(recordedOptions);
  kitSelect.addEventListener("change", () => {
    kit = kitSelect.value;
    kitRequest++;
    padEls.forEach((pad, voice) => {
      const name = voiceName(voice);
      pad.lastElementChild.textContent = name.toLowerCase();
      pad.setAttribute("aria-label", name + " pad");
    });
    rowEls.forEach((_, voice) => labelRow(voice));
    selectPad(selected);
    prepareKit().then((ready) => { if (ready && !playing && !starting) trigger(selected, ctx.currentTime); });
  });
  kitStatus.textContent = "play a pad to load";
  selectPad(0);

  function rememberPattern() {
    undo = pattern.map((row) => row.slice());
    undoBtn.disabled = false;
  }

  function renderStep(voice, s) {
    const button = stepEls[voice]?.[s];
    if (!button) return;
    button.classList.toggle("on", pattern[voice][s]);
    button.setAttribute("aria-pressed", String(pattern[voice][s]));
  }

  // Half fill: "on" lights steps 1, 3, 5…; "off" lights steps 2, 4, 6…
  function halfFillMatches(voice, offset) {
    return pattern[voice].slice(0, steps).every((on, s) => on === (s % 2 === offset));
  }

  function renderHalfFill(voice) {
    halfEls[voice]?.forEach((button, offset) => button.setAttribute("aria-pressed", String(halfFillMatches(voice, offset))));
  }

  function renderPattern() {
    stepEls.forEach((row, voice) => row.forEach((_, s) => renderStep(voice, s)));
    halfEls.forEach((_, voice) => renderHalfFill(voice));
  }

  function halfFill(voice, offset) {
    rememberPattern();
    const clear = halfFillMatches(voice, offset);
    pattern[voice] = Array.from({ length: MAX_STEPS }, (_, s) => !clear && s % 2 === offset);
    stepEls[voice].forEach((_, s) => renderStep(voice, s));
    renderHalfFill(voice);
    if (!clear && !playing && !starting) audition(voice);
    else selectPad(voice);
  }

  function applyGroove(groove) {
    pattern = VOICES.map((_, voice) => Array.from({ length: MAX_STEPS }, (_, s) => groove[voice]?.[s % 16] === "x"));
    renderPattern();
  }

  function setStep(button, on) {
    const voice = Number(button.dataset.voice);
    const s = Number(button.dataset.step);
    pattern[voice][s] = on;
    renderStep(voice, s);
  }

  function buildGrid() {
    const [beats, denominator] = meter.value.split("/").map(Number);
    division = 16 / denominator;
    const compound = denominator === 8 && beats > 3 && beats % 3 === 0;
    accentDivision = compound ? 3 * division : division;
    steps = beats * division;
    seq.style.setProperty("--steps", steps);
    seq.setAttribute("aria-label", `${meter.value} drum sequencer, ${steps} sixteenth-note steps`);
    ui("stepCount").textContent = `${steps} steps`;
    seq.replaceChildren();
    countEls = [];
    rowEls = [];
    halfEls = [];
    stepEls = [];
    const corner = document.createElement("span");
    corner.className = "seq-corner";
    corner.textContent = "voice / step";
    seq.appendChild(corner);
    for (let s = 0; s < steps; s++) {
      const count = document.createElement("span");
      count.className = "seq-count" + (s % division === 0 ? " beat" : "");
      count.classList.toggle("group", compound && s % accentDivision === 0);
      count.textContent = String(s + 1);
      seq.appendChild(count);
      countEls.push(count);
    }
    const rows = lanes.getAttribute("aria-pressed") === "true" ? ROWS : MAIN_ROWS;
    rows.forEach((voice) => {
      const head = document.createElement("div");
      head.className = "row-head";
      const name = document.createElement("button");
      name.type = "button";
      name.className = "row-name";
      name.classList.toggle("sel", voice === selected);
      name.addEventListener("click", () => audition(voice));
      head.appendChild(name);
      const half = document.createElement("div");
      half.className = "half-fill";
      half.setAttribute("role", "group");
      halfEls[voice] = [["on", "on the beat: steps 1, 3, 5…", 0], ["off", "off the beat: steps 2, 4, 6…", 1]].map(([label, hint, offset]) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "half-key";
        button.textContent = label;
        button.title = `Fill half the steps ${hint} Press again to clear.`;
        button.addEventListener("click", () => halfFill(voice, offset));
        half.appendChild(button);
        return button;
      });
      head.appendChild(half);
      seq.appendChild(head);
      rowEls[voice] = name;
      stepEls[voice] = [];
      for (let s = 0; s < steps; s++) {
        const button = document.createElement("button");
        button.className = "step" + (s % division === 0 ? " beat" : "");
        button.type = "button";
        button.dataset.voice = voice;
        button.dataset.step = s;
        button.addEventListener("click", (event) => {
          // A painted mouse stroke already applied the edit on pointerdown.
          if (event.detail && mousePainted) return;
          rememberPattern();
          const on = !pattern[voice][s];
          setStep(button, on);
          if (on && !playing && !starting) audition(voice);
          else selectPad(voice);
        });
        seq.appendChild(button);
        stepEls[voice].push(button);
      }
      labelRow(voice);
    });
    renderPattern();
  }

  seq.addEventListener("pointerdown", (event) => {
    if (gesture) return;
    mousePainted = false;
    if (event.pointerType !== "mouse" || event.button !== 0) return;
    const button = event.target.closest(".step");
    if (!button) return;
    mousePainted = true;
    event.preventDefault();
    button.focus({ preventScroll: true });
    const voice = Number(button.dataset.voice);
    const on = !pattern[voice][Number(button.dataset.step)];
    rememberPattern();
    gesture = { id: event.pointerId, on, last: button };
    seq.setPointerCapture(event.pointerId);
    setStep(button, on);
    if (on && !playing && !starting) audition(voice);
    else selectPad(voice);
  });

  function paintSteps(event) {
    if (event.pointerId !== gesture?.id) return;
    const cell = document.elementFromPoint(event.clientX, event.clientY)?.closest(".step");
    if (!cell || !seq.contains(cell)) return;
    const previous = gesture.last;
    if (previous.dataset.voice === cell.dataset.voice) {
      const row = stepEls[Number(cell.dataset.voice)];
      const a = Number(previous.dataset.step);
      const b = Number(cell.dataset.step);
      for (let s = Math.min(a, b); s <= Math.max(a, b); s++) setStep(row[s], gesture.on);
    } else {
      setStep(cell, gesture.on);
    }
    gesture.last = cell;
  }

  seq.addEventListener("pointermove", (event) => {
    if (event.buttons & 1) paintSteps(event);
  });
  seq.addEventListener("pointerup", (event) => {
    paintSteps(event);
    if (event.pointerId === gesture?.id) gesture = null;
  });
  for (const type of ["pointercancel", "lostpointercapture"]) {
    seq.addEventListener(type, (event) => { if (event.pointerId === gesture?.id) gesture = null; });
  }

  applyGroove(GROOVES[0]);
  buildGrid();
  ui("clearBtn").addEventListener("click", () => { rememberPattern(); applyGroove({}); });
  ui("presetBtn").addEventListener("click", () => {
    rememberPattern();
    grooveIndex = (grooveIndex + 1) % GROOVES.length;
    applyGroove(GROOVES[grooveIndex]);
  });
  undoBtn.addEventListener("click", () => {
    pattern = undo;
    undo = null;
    undoBtn.disabled = true;
    renderPattern();
  });
  follow.addEventListener("click", () => follow.setAttribute("aria-pressed", String(follow.getAttribute("aria-pressed") !== "true")));
  lanes.addEventListener("click", () => {
    lanes.setAttribute("aria-pressed", String(lanes.getAttribute("aria-pressed") !== "true"));
    const current = shown;
    buildGrid();
    shown = -1;
    if (current >= 0) showStep(current);
  });
  for (const [id, direction] of [["seqLeft", -1], ["seqRight", 1]]) {
    ui(id).addEventListener("click", () => {
      const stepWidth = countEls[1].offsetLeft - countEls[0].offsetLeft;
      scroller.scrollBy({ left: direction * division * stepWidth, behavior: "auto" });
    });
  }
  swing.addEventListener("input", () => { ui("swingOut").textContent = swing.value + "%"; });
  bpm.addEventListener("input", () => { ui("bpmOut").textContent = bpm.value + " bpm"; });

  function schedule() {
    if (nextTime < ctx.currentTime) nextTime = ctx.currentTime + 0.025;
    while (nextTime < ctx.currentTime + 0.1) {
      const length = 60 / Number(bpm.value) / 4;
      const swingOffset = length * (2 * Number(swing.value) / 100 - 1);
      const offset = step % 2 ? swingOffset : 0;
      const time = nextTime + offset;
      const interval = length + (step % 2 ? -swingOffset : swingOffset);
      pattern.forEach((row, voice) => {
        if (!row[step]) return;
        const repeats = settings[voice].repeat;
        for (let i = 0; i < repeats; i++) {
          const velocity = step % accentDivision === 0 ? 1 : 0.82;
          trigger(voice, time + interval * i / repeats, i === 0 ? velocity : velocity * 0.72, true);
        }
      });
      visual.push({ step, time });
      nextTime += length;
      step = (step + 1) % steps;
    }
  }

  function showStep(index) {
    if (shown >= 0) {
      countEls[shown].classList.remove("play");
      stepEls.forEach((row) => row[shown].classList.remove("play"));
    }
    shown = index;
    ui("rackPosition").textContent = index < 0 ? "step —" : `step ${index + 1} / ${steps}`;
    const beatScreen = ui("beatScreen");
    if (beatScreen && index >= 0 && index % division === 0 && !reduceMotion.matches) {
      beatScreen.dataset.pose = beatScreen.dataset.pose === "b" ? "a" : "b";
      ui("beatCatStep").textContent = String(Math.floor(index / division) + 1).padStart(2, "0");
    }
    if (index < 0) return;
    countEls[index].classList.add("play");
    stepEls.forEach((row) => row[index].classList.add("play"));
    if (!gesture && follow.getAttribute("aria-pressed") === "true") {
      const rect = countEls[index].getBoundingClientRect();
      const bounds = scroller.getBoundingClientRect();
      const labelWidth = seq.firstElementChild.getBoundingClientRect().width + 4;
      if (rect.left < bounds.left + labelWidth || rect.right > bounds.right) {
        scroller.scrollLeft += rect.left - bounds.left - labelWidth;
      }
    }
  }

  function requestDraw() {
    if (!frame) frame = requestAnimationFrame(draw);
  }

  function draw() {
    frame = 0;
    let current = null;
    const now = ctx.currentTime;
    while (visual.length && visual[0].time <= now) current = visual.shift().step;
    if (current !== null) showStep(current);
    if (scan) {
      if (now >= scan.hit.cutoff || now - scan.time >= scan.duration || reduceMotion.matches) scan = null;
      drawWave();
    }
    if (playing || scan) requestDraw();
  }

  function resetClock() {
    visual.length = 0;
    showStep(-1);
    for (const hit of voices) {
      if (!hit.sequenced) continue;
      clearTimeout(hit.flash);
      choke(hit, ctx.currentTime);
      hatHits.delete(hit);
    }
    step = 0;
  }

  function beginBar() {
    nextTime = ctx.currentTime + 0.05;
    schedule();
  }

  meter.addEventListener("change", () => {
    // Cancel the lookahead before replacing the columns, then start the new bar.
    resetClock();
    buildGrid();
    scroller.scrollLeft = 0;
    if (playing) beginBar();
  });

  async function start() {
    starting = true;
    const token = ++startToken;
    playBtn.textContent = "■ cancel";
    let requested = kitRequest;
    let ready = await prepareKit();
    while (token === startToken && requested !== kitRequest) {
      requested = kitRequest;
      ready = await prepareKit();
    }
    if (token !== startToken) return;
    starting = false;
    if (!ready) {
      stop();
      return;
    }
    playing = true;
    beginBar();
    timer = setInterval(schedule, 25);
    requestDraw();
    playBtn.textContent = "■ stop";
    playBtn.classList.add("down");
  }

  function stop() {
    ++startToken;
    starting = false;
    playing = false;
    clearInterval(timer);
    resetClock();
    playBtn.textContent = "▶ play";
    playBtn.classList.remove("down");
  }

  playBtn.addEventListener("click", () => (playing || starting ? stop() : start()));
  document.addEventListener("visibilitychange", () => { if (document.hidden && (playing || starting)) stop(); });
})();
