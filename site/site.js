(() => {
  const menu = document.querySelector(".menu");
  const nav = document.getElementById("primary");
  menu.hidden = false;
  function setMenu(open) {
    menu.setAttribute("aria-expanded", String(open));
  }
  menu.addEventListener("click", () => setMenu(menu.getAttribute("aria-expanded") !== "true"));
  nav.addEventListener("click", () => setMenu(false));
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && menu.getAttribute("aria-expanded") === "true") {
      setMenu(false);
      menu.focus();
    }
  });

  // Native controls, chapter buttons, instrument previews and the sequencer
  // all go through the same playback events, including keyboard starts.
  const players = [];
  function pauseOthers(active) {
    for (const player of players) {
      if (player !== active && !player.paused) player.pause();
    }
  }
  function register(media, button) {
    players.push(media);
    media.addEventListener("play", () => {
      if (media.paused) return;
      // A late preview must not cancel a recording that has since started.
      if (button?.disabled) { media.pause(); return; }
      pauseOthers(media);
      document.dispatchEvent(new Event("rusty-preview-start"));
    });
  }
  document.addEventListener("rusty-sequencer-start", () => pauseOthers());
  // Keep the native controls as the no-script fallback. With scripting, the
  // poster is a large play target until the first play or chapter selection.
  document.querySelectorAll(".watch").forEach(watch => {
    const video = document.getElementById(watch.getAttribute("aria-controls"));
    register(video);
    function reveal() {
      watch.hidden = true;
      video.controls = true;
    }
    video.controls = false;
    watch.hidden = false;
    watch.addEventListener("click", () => {
      reveal();
      video.focus({preventScroll: true});
      video.play().catch(reveal);
    });
    video.addEventListener("play", reveal);
    video.addEventListener("error", reveal);
  });

  const session = document.getElementById("sessionVideo");
  const cues = document.querySelector(".song-cues");
  const chapters = [...cues.querySelectorAll("button")];
  const seconds = chapters.map(cue => (Number(cue.dataset.bar) - 1) * 4 * 60 / 176);
  function markChapter() {
    const index = seconds.findLastIndex(time => session.currentTime >= time);
    chapters.forEach((cue, i) => {
      if (i === index && !session.ended && session.currentTime > 0) cue.setAttribute("aria-current", "time");
      else cue.removeAttribute("aria-current");
    });
  }
  for (const event of ["timeupdate", "seeked", "ended"]) session.addEventListener(event, markChapter);
  chapters.forEach((cue, i) => {
    cue.addEventListener("click", () => {
      session.currentTime = seconds[i];
      session.play().catch(() => session.focus());
      session.scrollIntoView({block: "nearest"});
    });
  });
  cues.hidden = false;
  document.querySelectorAll(".card[data-src]").forEach((card) => {
    const btn = card.querySelector(".play");
    const bar = document.createElement("div");
    bar.className = "bar";
    bar.innerHTML = "<i></i>";
    card.appendChild(bar);
    const audio = new Audio();
    register(audio, btn);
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
    audio.addEventListener("play", () => showPlaying(!audio.paused));
    audio.addEventListener("pause", () => showPlaying(false));
    const feedback = document.createElement("p");
    feedback.setAttribute("role", "status");
    card.append(feedback);
    function failed() {
      showPlaying(false);
      fill.style.width = "0";
      feedback.textContent = "preview unavailable. press play to retry.";
    }
    audio.addEventListener("error", failed);
    btn.addEventListener("click", () => {
      if (!audio.paused) { audio.pause(); return; }
      feedback.textContent = "";
      if (audio.error) audio.load();
      audio.play().catch(error => {
        if (error.name !== "AbortError" && audio.paused) failed();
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
