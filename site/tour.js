// Tour stations use the same desktop captures as the illustrated manual.
(() => {
  const STATIONS = [
    ["DASHBOARD", "media/closeup-dashboard.png", "The dashboard",
      "The dot-matrix RUSTY. wordmark, transport keys, segmented LCD readouts for position, time, tempo and meter, and a live output scope with a peak meter. The readout on the right describes whatever your cursor is over, so the interface explains itself."],
    ["ARRANGEMENT", "media/arrangement.png", "Arrangement",
      "Clips sit on a dot grid with a coloured header band. Ember marks what is live: the playhead, the selection, the lit keys. Clips take a colour per track: ember, amber, cobalt and bone. The grid goes from 4 bars down to 1/32, or off."],
    ["AUTOMATION", "media/closeup-automation.png", "Track automation",
      "In this copy of Afterburn, two lanes shape the drum part. Drag the upper points to change volume and the lower ones to move the beat across the stereo field."],
    ["PIANO ROLL", "media/closeup-pianoroll.png", "Piano roll",
      "A light-chassis keyboard, bone-white notes, scale highlighting and fold-to-key. Underneath, a velocity editor you can draw, ramp, randomize or compress, plus lanes for pitch bend, mod wheel, sustain and any CC."],
    ["DRUM RACK", "media/closeup-drumrack.png", "Drum rack",
      "Select a pad to see its sample. Set its tuning, decay, gain and pan, or drag in a recording of your own."],
    ["SEQUENCER", "manual/img/steps-detail3.jpg", "Drum sequencer",
      "Open Breakbeat at bar 25 of Afterburn. Follow the orange steps into the blue bar. Drag a velocity bar below the grid to change how hard that hit lands. You can switch kits without losing the rhythm."],
    ["INSTRUMENTS", "media/closeup-syn1.png", "Built-in instruments",
      "SYN-1, FM-1, EPN-1 and PNO-1 open as panels in the device area: a dot-matrix preset display, paged knobs with cobalt, amber and ember rings, and a keyboard strip you can play with the mouse."],
    ["EFFECTS", "media/closeup-effects.png", "Effects chain",
      "On Afterburn’s piano track, COMP smooths the peaks before EQ3 trims the low end. Follow the colours from the knobs to the spring and the three bands."],
    ["MASTER", "manual/img/beatfx2.jpg", "Master inserts",
      "All eight parts of Afterburn meet here. UTILITY keeps the bass centred, COMP brings the peaks closer together and LIMITER sets the ceiling."],
    ["TEXTURE", "manual/img/bitcrush-chorus.jpg", "Bitcrush and chorus",
      "Try a variation on a copy of the bass. Listen for the grain as you turn down the bit depth, then bring in a second voice with CHORUS."],
    ["MIXER", "media/mixer.png", "Mixer",
      "Hardware-style faders with segmented meters beside them, a pan knob on every strip, groups, mute and solo, all reading live peaks from the engine."],
    ["SESSION", "media/session.png", "Session grid",
      "Clip slots and scenes for jamming. Launches quantize to the bar, and the arrangement keeps its own clips."],
  ];
  const keys = document.querySelector(".tour-keys");
  if (!keys) return;
  const img = document.getElementById("tourImg");
  const title = document.getElementById("tourTitle");
  const text = document.getElementById("tourText");
  const buttons = STATIONS.map(([label, src, heading, body], i) => {
    const b = document.createElement("button");
    b.className = "key";
    b.setAttribute("role", "tab");
    b.innerHTML = `<span>${label}</span><span class="n">${String(i + 1).padStart(2, "0")}</span>`;
    b.addEventListener("click", () => show(i));
    keys.appendChild(b);
    // warm the cache
    const pre = new Image(); pre.src = src;
    return b;
  });
  function show(i) {
    const [, src, heading, body] = STATIONS[i];
    img.src = src;
    img.alt = heading + ", captured from the running app";
    title.textContent = heading;
    text.textContent = body;
    buttons.forEach((b, j) => { b.classList.toggle("on", i === j); b.setAttribute("aria-selected", i === j); });
  }
  show(0);
})();
