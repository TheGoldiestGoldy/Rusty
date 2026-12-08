// Playable DRUM RACK: Rusty's factory voices, rendered by
// `cargo run -p daw-engine --example native_demo -- OUT --one-shots`.
(() => {
  const KITS = ["Boom Kit", "Punch Kit", "Tight Kit", "Dust Kit", "Steel Kit"];
  const VOICES = ["Kick", "Rim", "Snare", "Clap", "Snare B", "Low Tom", "Closed Hat", "Mid Tom",
    "Pedal Hat", "High Tom", "Open Hat", "Cowbell", "Conga", "Crash", "Shaker", "Ride"];
  // Pads laid out bottom-left = Kick, like a hardware 4x4.
  const PAD_ORDER = [12, 13, 14, 15, 8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3];
  const KEYS = ["1", "2", "3", "4", "q", "w", "e", "r", "a", "s", "d", "f", "z", "x", "c", "v"];
  // Rows shown in the step sequencer (voice indices).
  const ROWS = [0, 2, 3, 6, 10, 14, 1, 12];
  const HATS = new Set([6, 8, 10]);
  const slug = (s) => s.toLowerCase().replace(/ /g, "-");

  const GROOVES = [
    { 0: "x...x.....x.x...", 2: "....x.......x...", 3: "....x.......x..x", 6: "x.x.x.x.x.x.x.x.", 10: "..............x.", 14: "...x.......x...." },
    { 0: "x.......x.x.....", 2: "....x.......x...", 6: "xxxxxxxxxxxxxxxx", 1: "..x....x..x....x", 12: ".......x.....x.." },
    { 0: "x...x...x...x...", 3: "....x.......x...", 6: "..x...x...x...x.", 10: "..x...x...x...x.", 14: "xxxxxxxxxxxxxxxx" },
  ];

  const root = document.getElementById("pads");
  if (!root) return;
  const seqEl = document.getElementById("seq");
  const scroller = document.getElementById("seqScroll");
  const countEls = [];
  const followBtn = document.getElementById("seqFollow");
  followBtn.addEventListener("click", () => followBtn.setAttribute("aria-pressed", String(followBtn.getAttribute("aria-pressed") !== "true")));
  for (const [id, direction] of [["seqLeft", -1], ["seqRight", 1]]) {
    document.getElementById(id).addEventListener("click", () => {
      const stepWidth = seqEl.querySelector(".step").getBoundingClientRect().width + 4;
      scroller.scrollBy({ left: direction * 4 * stepWidth, behavior: "auto" });
    });
  }
  const corner = document.createElement("span");
  corner.className = "seq-corner"; corner.textContent = "VOICE / STEP";
  seqEl.appendChild(corner);
  for (let s = 0; s < 16; s++) {
    const n = document.createElement("span");
    n.className = "seq-count" + (s % 4 === 0 ? " beat" : "");
    n.textContent = String(s + 1);
    seqEl.appendChild(n); countEls.push(n);
  }
  const kitKeys = document.getElementById("kitKeys");
  const playBtn = document.getElementById("playBtn");
  const swing = document.getElementById("swing");
  const swingOut = document.getElementById("swingOut");
  const bpm = document.getElementById("bpm");
  const bpmOut = document.getElementById("bpmOut");

  let ctx = null;
  let master = null;
  let kit = KITS[0];
  const buffers = {}; // kit -> [AudioBuffer]
  const loading = {};
  let grooveIndex = 0;
  const pattern = ROWS.map(() => new Array(16).fill(false));

  function audio() {
    if (!ctx) {
      ctx = new (window.AudioContext || window.webkitAudioContext)();
      master = ctx.createGain();
      master.gain.value = 0.8;
      master.connect(ctx.destination);
    }
    if (ctx.state === "suspended") ctx.resume();
    return ctx;
  }

  function loadKit(name) {
    if (buffers[name]) return Promise.resolve(buffers[name]);
    if (loading[name]) return loading[name];
    const c = audio();
    loading[name] = Promise.all(VOICES.map((v) =>
      fetch(`media/kits/${slug(name)}/${slug(v)}.mp3`)
        .then((r) => r.arrayBuffer())
        .then((b) => new Promise((ok, err) => c.decodeAudioData(b, ok, err)))
        .catch(() => null)
    )).then((list) => (buffers[name] = list));
    return loading[name];
  }

  const padEls = [];
  function flash(i) {
    const el = padEls[i];
    if (!el) return;
    el.classList.add("hit");
    clearTimeout(el._t);
    el._t = setTimeout(() => el.classList.remove("hit"), 110);
  }

  // Hats share a choke group, as in Rusty's rack defaults.
  let hatSource = null;
  function trigger(i, when = 0, velocity = 1) {
    const list = buffers[kit];
    if (!list || !list[i]) { loadKit(kit); return; }
    const c = audio();
    const src = c.createBufferSource();
    src.buffer = list[i];
    const g = c.createGain();
    g.gain.value = velocity;
    src.connect(g).connect(master);
    const t = when || c.currentTime;
    if (HATS.has(i)) {
      if (hatSource) { try { hatSource.stop(t); } catch (_) {} }
      hatSource = src;
    }
    src.start(t);
    const delay = Math.max(0, (t - c.currentTime) * 1000);
    setTimeout(() => flash(i), delay);
  }

  // Build pads
  PAD_ORDER.forEach((voice, slot) => {
    const b = document.createElement("button");
    b.className = "pad";
    b.innerHTML = `<span class="led"></span><span>${VOICES[voice].toUpperCase()}<br><span style="color:var(--smoke)">${KEYS[slot].toUpperCase()} · ${36 + voice}</span></span>`;
    b.setAttribute("aria-label", `${VOICES[voice]} pad`);
    const hit = (e) => { e.preventDefault(); audio(); loadKit(kit).then(() => trigger(voice)); };
    b.addEventListener("click", hit);
    root.appendChild(b);
    padEls[voice] = b;
  });

  window.addEventListener("keydown", (e) => {
    if (e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.target && /INPUT|TEXTAREA/.test(e.target.tagName)) return;
    const slot = KEYS.indexOf(e.key.toLowerCase());
    if (slot < 0) return;
    const rect = root.getBoundingClientRect();
    if (rect.bottom < 0 || rect.top > innerHeight) return; // only when visible
    audio();
    loadKit(kit).then(() => trigger(PAD_ORDER[slot]));
  });

  // Kit selector
  KITS.forEach((name, i) => {
    const b = document.createElement("button");
    b.className = "key small" + (i === 0 ? " on" : "");
    b.textContent = name.replace(" Kit", "").toUpperCase();
    b.addEventListener("click", () => {
      kit = name;
      kitKeys.querySelectorAll(".key").forEach((k) => k.classList.toggle("on", k === b));
      audio();
      loadKit(name).then(() => { if (!playing) trigger(0); });
    });
    kitKeys.appendChild(b);
  });

  // Sequencer grid
  const stepEls = ROWS.map(() => []);
  ROWS.forEach((voice, r) => {
    const name = document.createElement("button");
    name.type = "button";
    name.setAttribute("aria-label", `Audition ${VOICES[voice]}`);
    name.className = "row-name";
    name.textContent = VOICES[voice].toUpperCase();
    name.addEventListener("click", () => { audio(); loadKit(kit).then(() => trigger(voice)); });
    seqEl.appendChild(name);
    for (let s = 0; s < 16; s++) {
      const b = document.createElement("button");
      b.className = "step" + (s % 4 === 0 ? " beat" : "");
      b.type = "button";
      b.setAttribute("aria-pressed", "false");
      b.setAttribute("aria-label", `${VOICES[voice]} step ${s + 1}`);
      b.addEventListener("click", () => {
        pattern[r][s] = !pattern[r][s];
        b.classList.toggle("on", pattern[r][s]);
        b.setAttribute("aria-pressed", String(pattern[r][s]));
        if (pattern[r][s] && !playing) { audio(); loadKit(kit).then(() => trigger(voice)); }
      });
      seqEl.appendChild(b);
      stepEls[r][s] = b;
    }
  });

  function applyGroove(g) {
    ROWS.forEach((voice, r) => {
      const line = g[voice] || "................";
      for (let s = 0; s < 16; s++) {
        pattern[r][s] = line[s] === "x";
        stepEls[r][s].classList.toggle("on", pattern[r][s]);
        stepEls[r][s].setAttribute("aria-pressed", String(pattern[r][s]));
      }
    });
  }
  applyGroove(GROOVES[0]);

  document.getElementById("clearBtn").addEventListener("click", () => applyGroove({}));
  document.getElementById("presetBtn").addEventListener("click", () => {
    grooveIndex = (grooveIndex + 1) % GROOVES.length;
    applyGroove(GROOVES[grooveIndex]);
  });
  swing.addEventListener("input", () => (swingOut.textContent = swing.value + "%"));
  bpm.addEventListener("input", () => (bpmOut.textContent = bpm.value));

  // Lookahead scheduler
  let starting = false, startToken = 0;
  let playing = false, step = 0, nextTime = 0, timer = null;
  const visual = [];
  function stepLength() { return 60 / Number(bpm.value) / 4; }
  function schedule() {
    const c = ctx;
    while (nextTime < c.currentTime + 0.12) {
      const pair = stepLength() * 2;
      const sw = Number(swing.value) / 100; // 50 = straight
      const offset = step % 2 === 1 ? pair * sw - stepLength() : 0;
      const t = nextTime + offset;
      ROWS.forEach((voice, r) => {
        if (pattern[r][step]) trigger(voice, t, step % 4 === 0 ? 1 : 0.82);
      });
      visual.push({ step, t });
      nextTime += stepLength();
      step = (step + 1) % 16;
    }
  }
  let lastShown = -1;
  function draw() {
    if (!playing) return;
    while (visual.length && visual[0].t <= ctx.currentTime) {
      const { step: s } = visual.shift();
      if (lastShown >= 0) stepEls.forEach((row) => row[lastShown].classList.remove("play"));
      stepEls.forEach((row) => row[s].classList.add("play"));
      lastShown = s;
      countEls.forEach((el, i) => el.classList.toggle("play", i === s));
      if (followBtn.getAttribute("aria-pressed") === "true") {
        const rect = countEls[s].getBoundingClientRect();
        const viewport = scroller.getBoundingClientRect();
        const labelWidth = corner.getBoundingClientRect().width + 4;
        if (rect.left < viewport.left + labelWidth || rect.right > viewport.right) {
          scroller.scrollLeft += rect.left - viewport.left - labelWidth;
        }
      }
    }
    requestAnimationFrame(draw);
  }
  function start() {
    if (playing || starting) return;
    starting = true;
    const token = ++startToken;
    playBtn.textContent = "■ CANCEL";
    audio();
    loadKit(kit).then(() => {
      if (token !== startToken) return;
      starting = false;
      playing = true;
      step = 0;
      nextTime = ctx.currentTime + 0.06;
      timer = setInterval(schedule, 25);
      schedule();
      requestAnimationFrame(draw);
      playBtn.textContent = "■ STOP";
      playBtn.classList.add("down");
    });
  }
  function stop() {
    ++startToken;
    starting = false;
    playing = false;
    countEls.forEach((el) => el.classList.remove("play"));
    clearInterval(timer);
    visual.length = 0;
    if (lastShown >= 0) stepEls.forEach((row) => row[lastShown].classList.remove("play"));
    lastShown = -1;
    playBtn.textContent = "▶ PLAY";
    playBtn.classList.remove("down");
  }
  playBtn.addEventListener("click", () => (playing || starting ? stop() : start()));
  document.addEventListener("visibilitychange", () => { if (document.hidden && (playing || starting)) stop(); });
})();
