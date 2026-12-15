(() => {
  // Hero sound toggle
  const v = document.getElementById("heroVideo");
  const t = document.getElementById("soundToggle");
  let current = null;
  function setSound(on) {
    if (!v || !t) return;
    v.muted = !on;
    t.textContent = on ? "SOUND ON" : "SOUND OFF";
    t.setAttribute("aria-pressed", String(on));
  }
  function playPreview(media) {
    document.dispatchEvent(new Event("rusty-preview-start"));
    if (media !== v) setSound(false);
    if (current && current !== media && current !== v) current.pause();
    current = media;
    media.play().catch(() => {
      if (media === v) setSound(false);
    });
  }
  document.addEventListener("rusty-sequencer-start", () => {
    setSound(false);
    if (current && current !== v) current.pause();
  });
  if (v && t) {
    t.addEventListener("click", () => {
      if (!v.muted) { setSound(false); return; }
      v.currentTime = 0;
      setSound(true);
      playPreview(v);
    });
  }
  // Instrument previews and the full arrangement share one transport.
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
    const name = card.querySelector(".code").textContent;
    function showPlaying(playing) {
      card.classList.toggle("playing", playing);
      btn.textContent = playing ? "Ⅱ" : "▶";
      btn.classList.toggle("on", playing);
      btn.setAttribute("aria-label", (playing ? "Pause " : "Play ") + name);
    }
    showPlaying(false);
    audio.addEventListener("play", () => showPlaying(true));
    audio.addEventListener("pause", () => showPlaying(false));
    audio.addEventListener("error", () => showPlaying(false));
    btn.addEventListener("click", () => {
      if (audio.paused) playPreview(audio);
      else audio.pause();
    });
    card.querySelectorAll("[data-bar]").forEach((cue) => {
      cue.addEventListener("click", () => {
        audio.currentTime = (Number(cue.dataset.bar) - 1) * 4 * 60 / 112;
        playPreview(audio);
      });
    });
  });
  // Donation links are filled in from one place.
  const DONATE = { primary: null }; // e.g. "https://github.com/sponsors/TheGoldiestGoldy"
  document.querySelectorAll("[data-donate]").forEach((a) => {
    const url = DONATE[a.dataset.donate];
    if (url) a.href = url; else a.href = "https://github.com/TheGoldiestGoldy/Rusty#free-for-life";
  });
})();
