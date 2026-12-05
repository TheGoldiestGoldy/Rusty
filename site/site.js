(() => {
  // Hero sound toggle
  const v = document.getElementById("heroVideo");
  const t = document.getElementById("soundToggle");
  if (v && t) {
    t.addEventListener("click", () => {
      v.muted = !v.muted;
      if (!v.muted) v.play();
      t.textContent = v.muted ? "SOUND OFF" : "SOUND ON";
      t.setAttribute("aria-pressed", String(!v.muted));
    });
  }
  // Instrument previews: one at a time
  let current = null;
  document.querySelectorAll(".card[data-src]").forEach((card) => {
    const btn = card.querySelector(".play");
    const bar = document.createElement("div");
    bar.className = "bar";
    bar.innerHTML = "<i></i>";
    card.appendChild(bar);
    const audio = new Audio();
    audio.preload = "none";
    audio.src = card.dataset.src;
    const fill = bar.firstChild;
    audio.addEventListener("timeupdate", () => {
      fill.style.width = (100 * audio.currentTime / (audio.duration || 1)) + "%";
    });
    const reset = () => { card.classList.remove("playing"); btn.textContent = "▶"; btn.classList.remove("on"); };
    audio.addEventListener("ended", reset);
    audio.addEventListener("pause", reset);
    btn.addEventListener("click", () => {
      if (!audio.paused) { audio.pause(); return; }
      if (current && current !== audio) current.pause();
      current = audio;
      audio.play();
      card.classList.add("playing");
      btn.textContent = "■";
      btn.classList.add("on");
    });
  });
  // Donation links are filled in from one place.
  const DONATE = { primary: null }; // e.g. "https://github.com/sponsors/TheGoldiestGoldy"
  document.querySelectorAll("[data-donate]").forEach((a) => {
    const url = DONATE[a.dataset.donate];
    if (url) a.href = url; else a.href = "https://github.com/TheGoldiestGoldy/Rusty#free-for-life";
  });
})();
