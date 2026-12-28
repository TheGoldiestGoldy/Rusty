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
  const TYPE_CODES = ["Digit1", "Digit2", "Digit3", "Digit4", ...[..."QWERASDFZXCV"].map((key) => "Key" + key)];
  const KEYPAD_CODES = ["0", "Divide", "Multiply", "Subtract", "7", "8", "9", "Add",
    "4", "5", "6", "Enter", "1", "2", "3", "Decimal"];
  const KEYPAD_LABELS = ["0", "/", "*", "−", "7", "8", "9", "+", "4", "5", "6", "↵", "1", "2", "3", "."];
  const wideRack = matchMedia("(min-width: 960px) and (min-height: 500px) and (pointer: fine)");
  const MAIN_ROWS = [0, 2, 3, 6, 10, 14, 1, 12];
  const WIDE_ROWS = [...MAIN_ROWS, 15, 5];
  const ROWS = [...new Set([...WIDE_ROWS, ...VOICES.keys()])];
  const HATS = new Set([6, 8, 10]);
  // Patterns always use thirty-second-note slots. The grid only chooses
  // which of those slots you can edit at once.
  const MAX_TICKS = 56;
  const slug = (s) => s.toLowerCase().replaceAll(" ", "-");

  const groovePools = new Map(Object.entries(drumGrooves).map(([meter, grooves]) =>
    [meter, { grooves, remaining: [], previous: null }]));

  const rack = ui("play");
  const seq = ui("seq");
  const scroller = ui("seqScroll");
  const meter = ui("meter");
  const bpm = ui("bpm");
  const swing = ui("swing");
  const kitSelect = ui("kitSelect");
  const kitStatus = ui("kitStatus");
  const playBtn = ui("playBtn");
  const grooveName = ui("grooveName");
  const follow = ui("seqFollow");
  const lanes = ui("seqLanes");
  const undoBtn = ui("undoBtn");
  const resolution = ui("seqResolution");
  if (matchMedia("(max-width: 719px), (pointer: coarse)").matches) resolution.value = "8";
  const editorToggle = ui("padEditorToggle");
  const selectedFills = [ui("padOdd"), ui("padEven")];
  const resetLevel = ui("padResetLevel");
  const wave = ui("padWave");
  const paint = wave.getContext("2d");
  const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)");
  const colors = getComputedStyle(wave);
  const ink = Object.fromEntries(["ash", "line", "ember", "amber", "bone", "cobalt"]
    .map((name) => [name, colors.getPropertyValue("--" + name).trim()]));
  const controls = [
    { id: "padLevel", key: "level", format: (n) => n + "%" },
    { id: "padTune", key: "tune", format: (n) => (n > 0 ? "+" : "") + n + " st" },
    { id: "padPan", key: "pan", format: (n) => n === 0 ? "center" : Math.abs(n) + (n < 0 ? " L" : " R") },
    { id: "padRepeat", key: "repeat", format: (n) => n + "×" },
  ];
  const settings = VOICES.map(() => ({ pan: 0, tune: 0, repeat: 1 }));
  const defaults = Object.fromEntries([...KITS, ...Object.keys(RECORDED_KITS)].map((name) =>
    [name, VOICES.map((voice) => drumKitLevels[slug(name)][slug(voice)])]));
  const levels = Object.fromEntries(Object.entries(defaults).map(([name, values]) => [name, values.slice()]));
  ui("padLevel").max = drumLevelMax;
  let pattern = VOICES.map(() => Array(MAX_TICKS).fill(false));
  let undo = null;
  let activeGroove = null;
  let selected = 0;
  let ticksPerBeat = 8;
  let ticksPerBar = 32;
  let accentTicks = 8;
  let stride = 2;
  let steps = 16;
  let kit = Object.keys(RECORDED_KITS)[0];
  let activeKit = null;
  let kitRequest = 0;
  let ctx = null;
  let master = null;
  let analyser = null;
  let output = null; // the last node of the sequencer
  let insert = null; // the standalone effects strip
  let studioInsert = null;
  let studioScope = null;
  let studioPlaying = false;
  let binding = null;
  let standalone = null;
  const buffers = new Map();
  const loading = new Map();
  const envelopes = new WeakMap();
  const voices = new Set();
  const hatHits = new Set();
  const padEls = [];
  let rowEls = [];
  let halfEls = [];
  let volEls = [];
  let countEls = [];
  let stepEls = [];
  let gesture = null;
  let mousePainted = false;
  let tick = 0;
  let shown = -1;
  let studioBeat = -1;
  let nextTime = 0;
  let timer = null;
  let playing = false;
  let starting = false;
  let handover = null;
  let startToken = 0;
  let auditionGeneration = 0;
  let frame = 0;
  let scan = null;
  const visual = [];

  function audio() {
    if (!ctx) {
      ctx = new (window.AudioContext || window.webkitAudioContext)();
      master = ctx.createGain();
      master.gain.value = 0.4;
      // Soften the top end and the transient spikes before the limiter:
      // a high shelf and low-pass take the edge off the hats and snares,
      // a gentle compressor glues the kit, the limiter only catches peaks.
      const shelf = ctx.createBiquadFilter();
      shelf.type = "highshelf";
      shelf.frequency.value = 5500;
      shelf.gain.value = -5;
      const rolloff = ctx.createBiquadFilter();
      rolloff.type = "lowpass";
      rolloff.frequency.value = 13000;
      rolloff.Q.value = 0.5;
      const glue = ctx.createDynamicsCompressor();
      glue.threshold.value = -20;
      glue.knee.value = 14;
      glue.ratio.value = 2.5;
      glue.attack.value = 0.012;
      glue.release.value = 0.2;
      const limiter = ctx.createDynamicsCompressor();
      limiter.threshold.value = -6;
      limiter.knee.value = 0;
      limiter.ratio.value = 20;
      limiter.attack.value = 0.002;
      analyser = ctx.createAnalyser();
      analyser.fftSize = 1024;
      master.connect(shelf).connect(rolloff).connect(glue).connect(limiter);
      limiter.connect(studioInsert || insert || ctx.destination);
      limiter.connect(analyser);
      output = limiter;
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
    kitStatus.textContent = buffers.has(name) ? "" : "loading kit…";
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
    const { pan, tune, repeat } = settings[selected];
    const level = levels[kit][selected];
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
    rowEls[voice].title = name;
    rowEls[voice].setAttribute("aria-label", `Audition ${name}`);
    stepEls[voice].forEach((button, s) => button.setAttribute("aria-label", `${name} step ${s + 1}`));
    volEls[voice]?.setAttribute("aria-label", `${name} volume`);
    volEls[voice]?.paintKnob(levels[kit][voice]);
    halfEls[voice]?.forEach((button, offset) => button.setAttribute("aria-label",
      `${name}: fill ${offset ? "even" : "odd"} steps`));
  }

  function selectPad(voice) {
    selected = voice;
    ui("padName").textContent = voiceName(voice).toLowerCase();
    padEls.forEach((pad, i) => pad.classList.toggle("sel", i === voice));
    rowEls.forEach((row, i) => row.classList.toggle("sel", i === voice));
    for (const { id, key, format } of controls) {
      const value = key === "level" ? levels[kit][voice] : settings[voice][key];
      ui(id).value = value;
      ui(id + "Out").textContent = format(value);
    }
    renderHalfFill(voice);
    drawWave();
  }

  function setLevel(voice, level) {
    levels[kit][voice] = level;
    volEls[voice]?.paintKnob(level);
    if (voice === selected) {
      ui("padLevel").value = level;
      ui("padLevelOut").textContent = controls[0].format(level);
      drawWave();
    }
  }

  for (const { id, key, format } of controls) {
    ui(id).addEventListener("input", (event) => {
      const value = Number(event.target.value);
      if (key === "level") {
        setLevel(selected, value);
        return;
      }
      settings[selected][key] = value;
      ui(id + "Out").textContent = format(settings[selected][key]);
      drawWave();
    });
  }
  selectedFills.forEach((button, offset) => button.addEventListener("click", () => halfFill(selected, offset)));
  resetLevel.addEventListener("click", () => setLevel(selected, defaults[kit][selected]));
  new ResizeObserver(drawWave).observe(wave);
  reduceMotion.addEventListener("change", drawWave);

  // Output scope in the header: same look as Rusty's top-bar scope. The
  // glow is clipped inside the glass so it never bleeds past the border.
  const scopeCanvas = ui("outScope");
  const scopePaint = scopeCanvas?.getContext("2d");
  const scopeData = new Float32Array(1024);
  let scopeFrame = 0;
  function drawScope() {
    scopeFrame = 0;
    if (!scopePaint) return;
    const ratio = window.devicePixelRatio || 1;
    const width = Math.max(1, Math.round(scopeCanvas.clientWidth));
    const height = Math.max(1, Math.round(scopeCanvas.clientHeight));
    if (scopeCanvas.width !== width * ratio || scopeCanvas.height !== height * ratio) {
      scopeCanvas.width = width * ratio;
      scopeCanvas.height = height * ratio;
    }
    scopePaint.setTransform(ratio, 0, 0, ratio, 0, 0);
    scopePaint.clearRect(0, 0, width, height);
    scopePaint.save();
    scopePaint.beginPath();
    scopePaint.rect(2, 2, width - 4, height - 4);
    scopePaint.clip();
    const mid = height / 2;
    scopePaint.strokeStyle = ink.line;
    scopePaint.lineWidth = 1;
    scopePaint.beginPath();
    scopePaint.moveTo(0, mid + 0.5);
    scopePaint.lineTo(width, mid + 0.5);
    scopePaint.stroke();
    let live = false;
    if (analyser && ctx?.state === "running") {
      (studioScope || analyser).getFloatTimeDomainData(scopeData);
      let peak = 0;
      for (const v of scopeData) peak = Math.max(peak, Math.abs(v));
      live = peak > 0.0005;
      const amp = mid - 5;
      const count = Math.min(width, 240);
      scopePaint.beginPath();
      for (let i = 0; i < count; i++) {
        const v = live ? scopeData[Math.floor(i * (scopeData.length - 1) / (count - 1))] : 0;
        const x = 2 + i * (width - 4) / (count - 1);
        const y = mid - Math.max(-1, Math.min(1, v)) * amp;
        i ? scopePaint.lineTo(x, y) : scopePaint.moveTo(x, y);
      }
      for (const [lineWidth, alpha] of [[6, 0.06], [3, 0.18], [1.2, 1]]) {
        scopePaint.strokeStyle = ink.ember;
        scopePaint.globalAlpha = alpha;
        scopePaint.lineWidth = lineWidth;
        scopePaint.stroke();
      }
      scopePaint.globalAlpha = 1;
    }
    scopePaint.fillStyle = "rgba(0,0,0,.35)";
    for (let y = 3; y < height - 2; y += 3) scopePaint.fillRect(2, y, width - 4, 1);
    scopePaint.restore();
    if ((live || studioPlaying) && !reduceMotion.matches) scopeFrame = requestAnimationFrame(drawScope);
    else if (live || voices.size) scopeFrame = setTimeout(() => { scopeFrame = 0; startScope(); }, 120);
  }
  function startScope() {
    if (!scopeFrame) scopeFrame = requestAnimationFrame(drawScope);
  }
  if (scopeCanvas) {
    new ResizeObserver(startScope).observe(scopeCanvas);
    startScope();
  }

  function choke(hit, when) {
    if (when < hit.cutoff) {
      hit.cutoff = when;
      hit.src.stop(when);
    }
  }

  function trigger(voice, time, velocity = 1, sequenced = false, studio = false) {
    const name = activeKit;
    const sample = buffers.get(name)?.[voice];
    if (!sample) return;
    const { pan, tune } = settings[voice];
    const level = levels[name][voice];
    const src = ctx.createBufferSource();
    src.buffer = sample;
    src.playbackRate.value = 2 ** (tune / 12);
    const gain = ctx.createGain();
    gain.gain.value = velocity * level / 100;
    const panner = ctx.createStereoPanner();
    panner.pan.value = pan / 100;
    src.connect(gain).connect(panner).connect(master);
    const duration = sample.duration / src.playbackRate.value;
    const hit = { src, time, cutoff: time + duration, sequenced, studio, flash: null };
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
    startScope();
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
    document.dispatchEvent(new Event("rusty-sequencer-start"));
    selectPad(voice);
    if (ctx?.state === "running" && activeKit === kit) {
      kitStatus.textContent = "";
      trigger(voice, ctx.currentTime);
    } else {
      const generation = auditionGeneration;
      prepareKit().then((ready) => {
        if (ready && generation === auditionGeneration) trigger(voice, ctx.currentTime);
      });
    }
  }

  const shortcuts = new Map();
  PAD_ORDER.forEach((voice, slot) => {
    const name = voiceName(voice);
    const button = document.createElement("button");
    button.type = "button";
    button.className = "pad";
    button.setAttribute("aria-label", name + " pad");
    button.title = name;
    const letter = TYPE_CODES[slot].replace(/^(Digit|Key)/, "");
    const keypad = KEYPAD_CODES[slot];
    shortcuts.set("Numpad" + keypad, voice);
    shortcuts.set(TYPE_CODES[slot], voice);
    const keys = document.createElement("span");
    keys.className = "pad-key";
    keys.setAttribute("aria-hidden", "true");
    keys.textContent = KEYPAD_LABELS[slot] + " / " + letter;
    button.setAttribute("aria-keyshortcuts", [...new Set([letter, keypad === "Enter" ? keypad : KEYPAD_LABELS[slot]])].join(" "));
    const label = document.createElement("span");
    label.textContent = name.toLowerCase();
    button.append(label);
    button.addEventListener("click", () => audition(voice));
    const pad = document.createElement("div");
    pad.className = "pad-slot";
    pad.append(button, keys);
    pads.appendChild(pad);
    padEls[voice] = button;
  });
  window.addEventListener("keydown", (event) => {
    if (event.defaultPrevented || event.isComposing || event.repeat || event.metaKey ||
        event.ctrlKey || event.altKey || event.shiftKey) return;
    if (event.target.closest?.("input, textarea, select, [contenteditable], audio, video")) return;
    if (event.code === "NumpadEnter" && !event.target.closest?.("#pads") &&
        event.target.closest?.("button, a[href]")) return;
    const voice = shortcuts.get(event.code);
    if (voice === undefined) return;
    const rect = pads.getBoundingClientRect();
    if (!rect.height || rect.bottom <= 0 || rect.top >= innerHeight) return;
    event.preventDefault();
    audition(voice);
  });

  const recordedOptions = document.createElement("optgroup");
  recordedOptions.label = "Recorded kits";
  for (const name of Object.keys(RECORDED_KITS)) recordedOptions.appendChild(new Option(name, name));
  kitSelect.appendChild(recordedOptions);
  for (const name of KITS) kitSelect.add(new Option(name, name));
  kitSelect.addEventListener("change", () => {
    kit = kitSelect.value;
    kitRequest++;
    padEls.forEach((pad, voice) => {
      const name = voiceName(voice);
      pad.lastElementChild.textContent = name.toLowerCase();
      pad.title = name;
      pad.setAttribute("aria-label", name + " pad");
    });
    rowEls.forEach((_, voice) => labelRow(voice));
    if (playing || starting || studioPlaying) {
      selectPad(selected);
      prepareKit();
    } else {
      audition(selected);
    }
  });
  kitStatus.textContent = "play a pad to load";
  selectPad(0);

  function rememberPattern() {
    if (binding) binding.remember();
    else undo = { pattern: pattern.map((row) => row.slice()), groove: activeGroove };
    undoBtn.disabled = false;
    activeGroove = null;
    renderGrooveName();
  }

  function renderStep(voice, s) {
    const button = stepEls[voice]?.[s];
    if (!button) return;
    const start = s * stride;
    const on = pattern[voice][start];
    const finerHits = pattern[voice].slice(start + 1, start + stride).some(Boolean);
    button.classList.toggle("on", on);
    button.classList.toggle("substeps", finerHits);
    button.setAttribute("aria-pressed", String(on));
    if (finerHits) {
      button.setAttribute("aria-description", "Contains hits on a finer grid");
      button.title = "Finer hits · choose 1/32 to edit";
    } else {
      button.removeAttribute("aria-description");
      button.removeAttribute("title");
    }
  }

  // Half fill: "on" lights steps 1, 3, 5…; "off" lights steps 2, 4, 6…
  function halfFillMatches(voice, offset) {
    for (let s = 0; s < steps; s++) {
      if (pattern[voice][s * stride] !== (s % 2 === offset)) return false;
    }
    return true;
  }

  function renderHalfFill(voice) {
    for (const offset of [0, 1]) {
      const active = String(halfFillMatches(voice, offset));
      halfEls[voice]?.[offset].setAttribute("aria-pressed", active);
      if (voice === selected) selectedFills[offset].setAttribute("aria-pressed", active);
    }
  }

  function renderPattern() {
    stepEls.forEach((row, voice) => row.forEach((_, s) => renderStep(voice, s)));
    halfEls.forEach((_, voice) => renderHalfFill(voice));
    renderHalfFill(selected);
  }

  function halfFill(voice, offset) {
    rememberPattern();
    const clear = halfFillMatches(voice, offset);
    // Keep hits on a finer grid and hits beyond the current bar.
    for (let s = 0; s < steps; s++) pattern[voice][s * stride] = !clear && s % 2 === offset;
    stepEls[voice]?.forEach((_, s) => renderStep(voice, s));
    renderHalfFill(voice);
    edited();
    if (!clear && !playing && !starting && !studioPlaying) audition(voice);
    else selectPad(voice);
  }

  function renderGrooveName() {
    grooveName.textContent = activeGroove?.meter === meter.value ? activeGroove.groove[0] : "";
  }

  function groovePattern(groove) {
    const hits = groove?.[1] ?? {};
    return VOICES.map((voice) => {
      const row = Array(MAX_TICKS).fill(false);
      for (const step of hits[slug(voice)] ?? []) row[(step - 1) * 2] = true;
      return row;
    });
  }

  function edited() {
    if (!binding) return;
    binding.bar.pattern = pattern;
    binding.bar.groove = activeGroove;
    binding.change();
  }

  function applyGroove(groove) {
    pattern = groovePattern(groove);
    activeGroove = groove ? { groove, meter: meter.value } : null;
    renderGrooveName();
    renderPattern();
    edited();
  }

  function drawGroove() {
    const pool = groovePools.get(meter.value);
    const current = activeGroove?.meter === meter.value ? activeGroove.groove : null;
    // A one-item remainder can already be on the grid after Undo.
    if (!pool.remaining.length || (pool.remaining.length === 1 && pool.remaining[0] === current)) {
      pool.remaining = pool.grooves.slice();
    }
    const choices = pool.remaining.filter((groove) => groove !== current && groove !== pool.previous);
    const groove = choices[Math.floor(Math.random() * choices.length)];
    pool.remaining.splice(pool.remaining.indexOf(groove), 1);
    pool.previous = groove;
    return groove;
  }

  function setStep(button, on) {
    const voice = Number(button.dataset.voice);
    const s = Number(button.dataset.step);
    pattern[voice][s * stride] = on;
    renderStep(voice, s);
    edited();
  }

  // Rusty-style rotary knob: 270 degree sweep, ticks, glowing ember arc.
  // Mouse wheel (shift = finer), vertical drag, arrow keys, double-click or Delete resets.
  const SVG = "http://www.w3.org/2000/svg";
  function makeKnob(voice) {
    const size = 34;
    const c = size / 2;
    const radius = 13;
    const start = -225 * Math.PI / 180;
    const sweep = 270 * Math.PI / 180;
    const at = (angle, r) => [c + Math.cos(angle) * r, c + Math.sin(angle) * r];
    const arc = (from, to) => {
      const [x1, y1] = at(from, radius - 1);
      const [x2, y2] = at(to, radius - 1);
      return `M${x1.toFixed(2)} ${y1.toFixed(2)}A${radius - 1} ${radius - 1} 0 ${to - from > Math.PI ? 1 : 0} 1 ${x2.toFixed(2)} ${y2.toFixed(2)}`;
    };
    const el = document.createElement("div");
    el.className = "knob";
    el.tabIndex = 0;
    el.setAttribute("role", "slider");
    el.setAttribute("aria-valuemin", "0");
    el.setAttribute("aria-valuemax", String(drumLevelMax));
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", `0 0 ${size} ${size}`);
    const part = (tag, attrs) => {
      const node = document.createElementNS(SVG, tag);
      for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
      svg.appendChild(node);
      return node;
    };
    for (let i = 0; i <= 10; i++) {
      const a = start + sweep * i / 10;
      const [x1, y1] = at(a, radius + 2.5);
      const [x2, y2] = at(a, radius + 0.5);
      part("line", { x1, y1, x2, y2, class: "knob-tick" });
    }
    part("path", { d: arc(start, start + sweep), class: "knob-track" });
    const glow = part("path", { class: "knob-glow" });
    const fill = part("path", { class: "knob-fill" });
    part("circle", { cx: c, cy: c, r: radius - 5, class: "knob-body" });
    const pointer = part("line", { class: "knob-pointer" });
    el.appendChild(svg);
    el.paintKnob = (level) => {
      const a = start + sweep * level / drumLevelMax;
      const d = level > 0 ? arc(start, Math.max(a, start + 0.001)) : "";
      glow.setAttribute("d", d);
      fill.setAttribute("d", d);
      const [x1, y1] = at(a, 3);
      const [x2, y2] = at(a, radius - 6);
      pointer.setAttribute("x1", x1);
      pointer.setAttribute("y1", y1);
      pointer.setAttribute("x2", x2);
      pointer.setAttribute("y2", y2);
      el.setAttribute("aria-valuenow", String(level));
      el.setAttribute("aria-valuetext", `${level}%`);
      el.setAttribute("aria-label", `${voiceName(voice)} volume`);
      el.title = `${voiceName(voice)} volume ${level}% · scroll, drag or arrow keys · double-click or Delete resets`;
    };
    const set = (level) => setLevel(voice, Math.max(0, Math.min(drumLevelMax, Math.round(level))));
    el.addEventListener("wheel", (event) => {
      event.preventDefault();
      const direction = event.deltaY < 0 ? 1 : -1;
      set(levels[kit][voice] + direction * (event.shiftKey ? 1 : 2));
    }, { passive: false });
    let drag = null;
    el.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      drag = { y: event.clientY, level: levels[kit][voice] };
      el.setPointerCapture(event.pointerId);
      el.focus({ preventScroll: true });
      event.preventDefault();
    });
    el.addEventListener("pointermove", (event) => {
      if (drag) set(drag.level + (drag.y - event.clientY) * (event.shiftKey ? 0.25 : 0.7));
    });
    const end = () => { drag = null; };
    el.addEventListener("pointerup", end);
    el.addEventListener("pointercancel", end);
    el.addEventListener("dblclick", () => set(defaults[kit][voice]));
    el.addEventListener("keydown", (event) => {
      const step = event.shiftKey ? 1 : 5;
      const keys = { ArrowUp: step, ArrowRight: step, ArrowDown: -step, ArrowLeft: -step, PageUp: 10, PageDown: -10 };
      if (event.key in keys) set(levels[kit][voice] + keys[event.key]);
      else if (event.key === "Home") set(0);
      else if (event.key === "End") set(drumLevelMax);
      else if (event.key === "Delete") set(defaults[kit][voice]);
      else return;
      event.preventDefault();
      event.stopPropagation();
    });
    el.paintKnob(levels[kit][voice]);
    return el;
  }

  function updateScrollControls() {
    const scrollable = scroller.scrollWidth > scroller.clientWidth + 1;
    for (const id of ["seqFollow", "seqLeft", "seqRight"]) ui(id).hidden = !scrollable;
  }

  editorToggle.addEventListener("click", () => {
    const next = editorToggle.getAttribute("aria-expanded") !== "true";
    editorToggle.setAttribute("aria-expanded", String(next));
  });
  new ResizeObserver(updateScrollControls).observe(scroller);

  function buildGrid() {
    const [beats, denominator] = meter.value.split("/").map(Number);
    ticksPerBeat = 32 / denominator;
    ticksPerBar = beats * ticksPerBeat;
    const compound = denominator === 8 && beats > 3 && beats % 3 === 0;
    accentTicks = compound ? 3 * ticksPerBeat : ticksPerBeat;
    stride = 32 / Number(resolution.value);
    steps = ticksPerBar / stride;
    seq.style.setProperty("--steps", steps);
    seq.dataset.resolution = resolution.value;
    seq.setAttribute("aria-label", `${meter.value} drum sequencer, ${steps} steps at 1/${resolution.value}`);
    ui("stepCount").textContent = `${steps} steps`;
    seq.replaceChildren();
    countEls = [];
    rowEls = [];
    halfEls = [];
    volEls = [];
    stepEls = [];
    const corner = document.createElement("span");
    corner.className = "seq-corner";
    corner.textContent = "step";
    seq.appendChild(corner);
    for (let s = 0; s < steps; s++) {
      const count = document.createElement("span");
      count.className = "seq-count" + ((s * stride) % ticksPerBeat === 0 ? " beat" : "");
      count.classList.toggle("group", compound && (s * stride) % accentTicks === 0);
      count.textContent = String(s + 1);
      seq.appendChild(count);
      countEls.push(count);
    }
    const rows = lanes.getAttribute("aria-pressed") === "true" ? ROWS :
      wideRack.matches ? WIDE_ROWS : MAIN_ROWS;
    seq.style.setProperty("--rows", rows.length);
    rows.forEach((voice) => {
      const head = document.createElement("div");
      head.className = "row-head";
      const name = document.createElement("button");
      name.type = "button";
      name.className = "row-name";
      name.classList.toggle("sel", voice === selected);
      name.addEventListener("click", () => audition(voice));
      const top = document.createElement("div");
      top.className = "row-top";
      top.appendChild(name);
      head.appendChild(top);
      const half = document.createElement("div");
      half.className = "half-fill";
      half.setAttribute("role", "group");
      halfEls[voice] = [["odd", "1, 3, 5…", 0], ["even", "2, 4, 6…", 1]].map(([label, hint, offset]) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "half-key";
        button.textContent = label;
        button.title = `Fill ${label} steps (${hint}). Press again to clear.`;
        button.addEventListener("click", () => halfFill(voice, offset));
        half.appendChild(button);
        return button;
      });
      head.appendChild(half);
      const vol = makeKnob(voice);
      volEls[voice] = vol;
      top.appendChild(vol);
      seq.appendChild(head);
      rowEls[voice] = name;
      stepEls[voice] = [];
      for (let s = 0; s < steps; s++) {
        const button = document.createElement("button");
        button.className = "step" + ((s * stride) % ticksPerBeat === 0 ? " beat" : "");
        button.type = "button";
        button.dataset.voice = voice;
        button.dataset.step = s;
        button.addEventListener("click", (event) => {
          // A painted mouse stroke already applied the edit on pointerdown.
          if (event.detail && mousePainted) return;
          rememberPattern();
          const on = !pattern[voice][s * stride];
          setStep(button, on);
          if (on && !playing && !starting && !studioPlaying) audition(voice);
          else selectPad(voice);
        });
        seq.appendChild(button);
        stepEls[voice].push(button);
      }
      labelRow(voice);
    });
    renderPattern();
    updateScrollControls();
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
    const on = !pattern[voice][Number(button.dataset.step) * stride];
    rememberPattern();
    gesture = { id: event.pointerId, on, last: button };
    seq.setPointerCapture(event.pointerId);
    setStep(button, on);
    if (on && !playing && !starting && !studioPlaying) audition(voice);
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

  const initialPool = groovePools.get(meter.value);
  const [initialGroove, ...remaining] = initialPool.grooves;
  initialPool.remaining = remaining;
  initialPool.previous = initialGroove;
  applyGroove(initialGroove);
  buildGrid();
  ui("clearBtn").addEventListener("click", () => {
    if (binding) binding.clear();
    else { rememberPattern(); applyGroove(); }
  });
  ui("presetBtn").addEventListener("click", () => {
    const groove = drawGroove();
    rememberPattern();
    applyGroove(groove);
  });
  undoBtn.addEventListener("click", () => {
    if (binding) { binding.undo(); return; }
    if (!undo) return;
    pattern = undo.pattern;
    activeGroove = undo.groove;
    renderGrooveName();
    undo = null;
    undoBtn.disabled = true;
    renderPattern();
  });
  follow.addEventListener("click", () => follow.setAttribute("aria-pressed", String(follow.getAttribute("aria-pressed") !== "true")));
  function rebuildView() {
    const current = shown;
    buildGrid();
    shown = -1;
    if (current >= 0) showStep(current, false);
  }
  wideRack.addEventListener("change", rebuildView);
  lanes.addEventListener("click", () => {
    lanes.setAttribute("aria-pressed", String(lanes.getAttribute("aria-pressed") !== "true"));
    rebuildView();
  });
  resolution.addEventListener("change", () => {
    // When stopped, start the new view at the beginning of the bar.
    if (!playing) scroller.scrollLeft = 0;
    rebuildView();
  });
  for (const [id, direction] of [["seqLeft", -1], ["seqRight", 1]]) {
    ui(id).addEventListener("click", () => {
      const stepWidth = countEls[1].offsetLeft - countEls[0].offsetLeft;
      scroller.scrollBy({ left: direction * ticksPerBeat / stride * stepWidth, behavior: "auto" });
    });
  }
  swing.addEventListener("input", () => { ui("swingOut").textContent = swing.value + "%"; });
  bpm.addEventListener("input", () => { ui("bpmOut").textContent = bpm.value + " bpm"; });

  function scheduleTick(rows, index, time, length, swingOffset, accent, studio = false) {
    const phase = index % 4;
    const interval = length + (phase < 2 ? swingOffset : -swingOffset);
    rows.forEach((row, voice) => {
      if (!row[index]) return;
      const repeats = settings[voice].repeat;
      const span = index % 2 === 0 ? 2 * interval : interval;
      const velocity = index % accent === 0 ? 1 : 0.82;
      for (let i = 0; i < repeats; i++) {
        trigger(voice, time + span * i / repeats, i === 0 ? velocity : velocity * 0.72, true, studio);
      }
    });
  }

  function schedule() {
    if (nextTime < ctx.currentTime && handover === null) nextTime = ctx.currentTime + 0.025;
    while (nextTime < ctx.currentTime + 0.1 && (handover === null || nextTime < handover - 1e-6)) {
      const length = 60 / Number(bpm.value) / 8;
      // Split the two lengths in each original sixteenth-note swing pair.
      // Moving the editor to a finer or coarser grid keeps the same timing.
      const swingOffset = length * (2 * Number(swing.value) / 100 - 1);
      const phase = tick % 4;
      const time = nextTime + Math.min(phase, 4 - phase) * swingOffset;
      scheduleTick(binding ? standalone.pattern : pattern, tick, time, length, swingOffset, accentTicks);
      visual.push({ tick, time });
      nextTime += length;
      tick = (tick + 1) % ticksPerBar;
    }
  }

  function showStep(current, updateBuddy = true, highlight = true) {
    const index = highlight ? Math.floor(current / stride) : -1;
    const previous = Math.floor(shown / stride);
    const beat = Math.floor(current / ticksPerBeat);
    const changedBeat = beat !== Math.floor(shown / ticksPerBeat);
    shown = highlight ? current : -1;
    if (updateBuddy && beat >= 0 && (highlight ? changedBeat : beat !== studioBeat) && !reduceMotion.matches) {
      studioBeat = beat;
      const beatScreen = ui("beatScreen");
      beatScreen.dataset.pose = beatScreen.dataset.pose === "b" ? "a" : "b";
      ui("beatCatStep").textContent = String(beat + 1).padStart(2, "0");
    }
    if (index === previous) return;
    if (previous >= 0) {
      countEls[previous]?.classList.remove("play");
      stepEls.forEach((row) => row[previous]?.classList.remove("play"));
    }
    ui("rackPosition").textContent = index < 0 ? "step —" : `step ${index + 1} / ${steps}`;
    if (index < 0) return;
    countEls[index].classList.add("play");
    stepEls.forEach((row) => row[index].classList.add("play"));
    if (!gesture && follow.getAttribute("aria-pressed") === "true") {
      const rect = countEls[index].getBoundingClientRect();
      const bounds = scroller.getBoundingClientRect();
      const labelWidth = seq.firstElementChild.getBoundingClientRect().width
        + parseFloat(getComputedStyle(seq).columnGap);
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
    if (handover !== null && now >= handover) {
      handover = null;
      playing = false;
      clearInterval(timer);
      visual.length = 0;
      document.dispatchEvent(new Event("rusty-transport"));
    }
    while (visual.length && visual[0].time <= now) current = visual.shift().tick;
    if (current !== null) showStep(current);
    if (scan) {
      if (now >= scan.hit.cutoff || now - scan.time >= scan.duration || reduceMotion.matches) scan = null;
      drawWave();
    }
    if (playing || scan) requestDraw();
  }

  function resetClock(includeAuditions = false) {
    visual.length = 0;
    showStep(-1);
    for (const hit of voices) {
      if (!hit.sequenced && !includeAuditions) continue;
      clearTimeout(hit.flash);
      choke(hit, ctx.currentTime);
      hatHits.delete(hit);
    }
    tick = 0;
  }

  function beginBar() {
    nextTime = ctx.currentTime + 0.05;
    schedule();
  }

  meter.addEventListener("change", () => {
    // Cancel the lookahead before replacing the columns, then start the new bar.
    resetClock();
    buildGrid();
    renderGrooveName();
    scroller.scrollLeft = 0;
    if (playing) beginBar();
  });

  async function start() {
    document.dispatchEvent(new Event("rusty-standalone-start"));
    document.dispatchEvent(new Event("rusty-sequencer-start"));
    // Drop any preview requested before the pattern took over the kit.
    ++auditionGeneration;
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
    document.dispatchEvent(new Event("rusty-transport"));
  }

  function stop(includeAuditions = false) {
    ++startToken;
    starting = false;
    playing = false;
    handover = null;
    clearInterval(timer);
    resetClock(includeAuditions);
    playBtn.textContent = "▶ play";
    playBtn.classList.remove("down");
    document.dispatchEvent(new Event("rusty-transport"));
  }

  function setRoute(node, studio = false) {
    const before = studioInsert || insert || ctx?.destination;
    if (studio) studioInsert = node;
    else insert = node;
    const after = studioInsert || insert || ctx?.destination;
    if (output && before !== after) {
      output.disconnect(before);
      output.connect(after);
    }
  }

  function attach(next) {
    if (gesture && seq.hasPointerCapture(gesture.id)) seq.releasePointerCapture(gesture.id);
    gesture = null;
    mousePainted = false;
    if (!binding && next) standalone = { pattern, groove: activeGroove, undo };
    if (!binding && !next) return;
    const selectedBar = next?.bar || standalone;
    binding = next;
    pattern = selectedBar.pattern;
    activeGroove = selectedBar.groove;
    if (!next) undo = standalone.undo;
    playBtn.textContent = studioPlaying || playing ? "■ stop" : "▶ play";
    playBtn.classList.toggle("down", studioPlaying || playing);
    undoBtn.disabled = next ? !next.canUndo() : !undo;
    renderGrooveName();
    renderPattern();
  }

  // The standalone demo and studio use the same sample decoder, gain
  // calibration, kit controls, sample scheduler and AudioContext.
  window.rustyDrums = {
    audio: async () => { await audio(); return { context: ctx }; },
    route: (node) => setRoute(node),
    prepare: prepareKit,
    attach,
    adoptStandalone() {
      if (!playing || nextTime < ctx.currentTime) return null;
      const length = 60 / Number(bpm.value) / 8;
      const remaining = tick ? ticksPerBar - tick : 0;
      handover = nextTime + remaining * length;
      return { time: handover, bar: { pattern: structuredClone(binding ? standalone.pattern : pattern) } };
    },
    cancelHandover() {
      if (handover !== null) stop();
    },
    initialBar: () => ({ pattern: groovePattern(initialGroove), groove: { groove: initialGroove, meter: "4/4" } }),
    emptyBar: () => ({ pattern: groovePattern(), groove: null }),
    editorIsPlaying(tick, matches) {
      showStep(tick, true, matches);
    },
    studioRoute(node, scope) {
      studioScope = scope;
      setRoute(node, true);
      if (scope) startScope();
    },
    studioPlaying(value) {
      studioPlaying = value;
      if (binding || !value) {
        const on = value || playing;
        playBtn.textContent = on ? "■ stop" : "▶ play";
        playBtn.classList.toggle("down", on);
      }
      if (!value) {
        for (const hit of voices) {
          if (!hit.studio) continue;
          clearTimeout(hit.flash);
          choke(hit, ctx.currentTime);
          hatHits.delete(hit);
        }
        studioBeat = -1;
        showStep(-1);
      }
    },
    studioCountIn(start, map) {
      for (let tick = 0; tick < map.ticks; tick += map.beat) {
        const first = tick === 0;
        trigger(first ? VOICES.indexOf("Rim") : VOICES.indexOf("Closed Hat"),
          start + tick * map.tick, first ? 0.9 : 0.65, true, true);
      }
    },
    studioWindow(bar, start, from, to, { tick: length, swing, ticks, accent }) {
      if (!bar) return;
      const skew = length * (2 * swing / 100 - 1);
      for (let index = 0; index < ticks; index++) {
        const phase = index % 4;
        const time = start + index * length + Math.min(phase, 4 - phase) * skew;
        if (time >= from && time < to) scheduleTick(bar.pattern, index, time, length, skew, accent, true);
      }
    },
    play: () => { if (!playing && !starting) start(); },
    stop: () => { if (playing || starting) stop(); },
    hush: () => { ++auditionGeneration; if (voices.size) resetClock(true); },
    playing: () => playing || starting,
    bpm: () => Number(bpm.value),
    // Quarter notes in one bar of the chosen meter.
    bar: () => {
      const [beats, unit] = meter.value.split("/").map(Number);
      return beats * 4 / unit;
    },
  };

  document.addEventListener("rusty-preview-start", () => {
    // Invalidate all pending pad hits together, even with the transport idle.
    ++auditionGeneration;
    if (playing || starting || voices.size) stop(true);
  });
  function togglePlayback() {
    if (binding?.toggle) binding.toggle();
    else if (playing || starting) stop();
    else start();
  }

  playBtn.addEventListener("click", togglePlayback);
  window.addEventListener("keydown", (event) => {
    if (event.code !== "Space" && event.key !== " ") return;
    if (event.defaultPrevented || event.isComposing || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    const target = event.target;
    // Range and volume knobs use arrows. Other controls keep their native
    // Space action, and Enter edits steps.
    if (target.closest?.("button:not(.step), a[href], input:not([type=range]), textarea, select, [contenteditable], audio, video")) return;
    if (!rack.contains(target) && (target !== document.body || !rack.matches(":hover"))) return;
    event.preventDefault();
    if (!event.repeat) togglePlayback();
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) return;
    ++auditionGeneration;
    if (playing || starting || voices.size) stop(true);
  });
})();
