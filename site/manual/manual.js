// Manual behaviour: Rusty-style knobs and the chapter rail.
// Knob geometry matches the desktop app: 270 degree sweep, ticks, a ring in the control colour (set in manual.css).
(() => {
  const SVG = "http://www.w3.org/2000/svg";
  const START = -225 * Math.PI / 180;
  const SWEEP = 270 * Math.PI / 180;

  function makeKnob(host, spec) {
    const size = 76, c = size / 2, r = 29;
    const at = (a, rad) => [c + Math.cos(a) * rad, c + Math.sin(a) * rad];
    const arc = (from, to) => {
      const [x1, y1] = at(from, r), [x2, y2] = at(to, r);
      const large = Math.abs(to - from) > Math.PI ? 1 : 0;
      const sweep = to >= from ? 1 : 0;
      return `M${x1.toFixed(2)} ${y1.toFixed(2)}A${r} ${r} 0 ${large} ${sweep} ${x2.toFixed(2)} ${y2.toFixed(2)}`;
    };
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", `0 0 ${size} ${size}`);
    const part = (tag, attrs) => {
      const n = document.createElementNS(SVG, tag);
      for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
      svg.appendChild(n);
      return n;
    };
    for (let i = 0; i <= 10; i++) {
      const a = START + SWEEP * i / 10;
      const [x1, y1] = at(a, r + 6), [x2, y2] = at(a, r + 2.5);
      part("line", { x1, y1, x2, y2, class: "knob-tick" });
    }
    part("path", { d: arc(START, START + SWEEP), class: "knob-track" });
    const fill = part("path", { class: "knob-fill" });
    part("circle", { cx: c, cy: c, r: r - 11, class: "knob-body" });
    const pointer = part("line", { class: "knob-pointer" });
    host.appendChild(svg);

    let value = spec.start;
    const origin = spec.bipolar ? 0.5 : 0;
    const paint = () => {
      const a = START + SWEEP * value;
      const from = START + SWEEP * origin;
      fill.setAttribute("d", Math.abs(a - from) > 0.002 ? arc(from, a) : "");
      const [x1, y1] = at(a, 8), [x2, y2] = at(a, r - 12);
      pointer.setAttribute("x1", x1); pointer.setAttribute("y1", y1);
      pointer.setAttribute("x2", x2); pointer.setAttribute("y2", y2);
      const text = spec.show(value);
      spec.out.textContent = text;
      host.setAttribute("aria-valuenow", value.toFixed(3));
      host.setAttribute("aria-valuetext", text);
    };
    const set = (v) => { value = Math.min(1, Math.max(0, v)); paint(); };
    host.tabIndex = 0;
    host.setAttribute("role", "slider");
    host.setAttribute("aria-label", spec.name);
    host.setAttribute("aria-valuemin", "0");
    host.setAttribute("aria-valuemax", "1");
    let drag = null;
    host.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      drag = { y: e.clientY, v: value };
      host.setPointerCapture(e.pointerId);
      host.focus({ preventScroll: true });
      e.preventDefault();
    });
    host.addEventListener("pointermove", (e) => {
      if (drag) set(drag.v + (drag.y - e.clientY) * (e.shiftKey ? 0.0012 : 0.006));
    });
    const end = () => { drag = null; };
    host.addEventListener("pointerup", end);
    host.addEventListener("pointercancel", end);
    host.addEventListener("dblclick", () => set(spec.start));
    host.addEventListener("keydown", (e) => {
      const step = e.shiftKey ? 0.005 : 0.05;
      const keys = { ArrowUp: step, ArrowRight: step, ArrowDown: -step, ArrowLeft: -step };
      if (e.key in keys) set(value + keys[e.key]);
      else if (e.key === "Home") set(0);
      else if (e.key === "End") set(1);
      else if (e.key === "Enter") set(spec.start);
      else return;
      e.preventDefault();
    });
    paint();
  }

  const lab = [
    { name: "level", start: 0.75, show: (v) => `${(v * 100).toFixed(0)} %` },
    { name: "tune", start: 0.5, bipolar: true, show: (v) => { const s = Math.round((v - 0.5) * 48); return `${s > 0 ? "+" : ""}${s} st`; } },
    { name: "decay", start: 0.4, show: (v) => `${Math.round(20 + v * v * 1980)} ms` },
    { name: "pan", start: 0.5, bipolar: true, show: (v) => { const p = Math.round((v - 0.5) * 200); return p === 0 ? "centre" : `${Math.abs(p)} ${p < 0 ? "left" : "right"}`; } },
  ];
  document.querySelectorAll("[data-knob]").forEach((host) => {
    const spec = lab[Number(host.dataset.knob)];
    makeKnob(host, { ...spec, out: host.closest(".lab-cell").querySelector("output") });
  });

  // chapter rail: which chapter is under the reading line
  const links = [...document.querySelectorAll(".rail li a")];
  const chaps = links.map((a) => document.querySelector(a.getAttribute("href"))).filter(Boolean);
  const where = document.getElementById("where");
  const pad = (n) => String(n).padStart(2, "0");
  function spy() {
    const line = window.innerHeight * 0.3;
    let at = 0;
    chaps.forEach((c, i) => { if (c.getBoundingClientRect().top <= line) at = i; });
    links.forEach((a, i) => {
      a.classList.toggle("here", i === at);
      a.classList.toggle("done", i < at);
      if (i === at) a.setAttribute("aria-current", "location"); else a.removeAttribute("aria-current");
    });
    if (where) where.textContent = pad(at + 1);
    const here = links[at];
    const rail = here && here.closest("ol");
    if (rail && rail.scrollWidth > rail.clientWidth) {
      rail.scrollLeft = here.offsetLeft - rail.clientWidth / 2 + here.clientWidth / 2;
    }
  }
  let queued = false;
  addEventListener("scroll", () => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => { queued = false; spy(); });
  }, { passive: true });
  addEventListener("resize", spy);
  spy();
})();
