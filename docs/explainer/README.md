# Architecture explainer — Edition 02 source

This directory is the editable source for
[`docs/rusty-architecture-explainer.pdf`](../rusty-architecture-explainer.pdf),
the archived 49-page A4 landscape booklet. The canonical HTML now includes a dated two-page 26 December development supplement (51 pages total). The GitHub Pages build renders the updated PDF, checks its page count and text, and uploads it as an artifact.

| Path | What it is |
|---|---|
| `rusty.html` | The complete booklet: 51 pages, inline SVG diagrams, internal links, print CSS. |
| `img/` | Ten screenshots of the compiled app, recaptured 13 December 2026 at `be5cb5e` (the text is still pinned to `main 5f67737`). |
| `fonts/` | Courier Prime Regular/Bold, Archivo Medium, Archivo Expanded ExtraBold and IBM Plex Mono Regular/Medium, plus their SIL Open Font License files. |
| `README.md` | This file. |

## Baseline

- `main` = `5f677372a706b51cc421e22d9d70f7328bbe54c0` (2 December 2026, PR #58 merged).
- Numbers measured on 3 December 2026: 80,659 physical Rust lines in 140 files
  across four product crates; 668 workspace tests passing, 16 ignored, 0 failing;
  37 release-mode `rt_no_alloc` cases passing.
- Screenshots are fresh captures of the compiled app at the same commit. No
  Edition 01 screenshot is reused where the interface changed.

## Build

From this directory:

```bash
/opt/brave-bin/brave --headless --no-sandbox --disable-gpu \
  --no-pdf-header-footer \
  --run-all-compositor-stages-before-draw \
  --virtual-time-budget=15000 \
  --print-to-pdf=rusty-architecture-explainer.pdf \
  "file://$PWD/rusty.html"
```

Chromium or Brave both work; Edition 01 was produced by Chromium/Skia. The
booklet is fixed at `@page{size:297mm 210mm;margin:0}`. Fonts load from
`fonts/` with `@font-face`; used faces are embedded in the PDF.

Check the output:

```bash
pdfinfo rusty-architecture-explainer.pdf      # 51 pages, A4 landscape
pdffonts rusty-architecture-explainer.pdf     # verify embedded Courier Prime
pdftoppm -r 80 -png rusty-architecture-explainer.pdf page
```

## Screenshot capture

The ten images were recaptured on 13 December 2026 from the release build at
`be5cb5e` (the final UI retouch) with `scripts/showcase/capture.sh`: a private
X11 display, a disposable home folder, 2× scale and a 1540×940 logical window
(1540×1300 for the Channel view so nothing is clipped), using the generated
*Ember Night* showcase project, which has a Guitar Reverb and a Delay on the
Bells track. The first edition's images, taken at `5f67737`, showed the earlier
design. The captures are visual evidence only: the capture machine used a null
audio sink, so no listening or latency claim is made from them.

Files and what they show:

- `cover-timeline2.jpg` — Arrangement lanes and playhead (cover crop).
- `arrangement.jpg` — Arrangement, loop bracket and the step sequencer open.
- `session.jpg` — Session grid with scene 1 launched, mixer open.
- `piano.jpg` — Piano roll, scale controls and velocity lane.
- `channel-tall-detail.jpg` — CHANNEL view: FM-1, Guitar Reverb, DELAY.
- `mixer.jpg` — six tracks and the master.
- `drumrack2-detail.jpg` — Drum Rack pads and per-pad controls.
- `settings-audio-detail.jpg` — Settings > AUDIO.
- `steps-detail3.jpg` — step sequencer.
- `beatfx2.jpg` — DELAY beat-effect card.

## Font licences

Archivo and IBM Plex Mono are licensed under the SIL Open Font License 1.1.
The licence texts are `fonts/OFL-Archivo.txt` `fonts/OFL-IBMPlexMono.txt` and `fonts/OFL-CourierPrime.txt`.
They are distributed with the fonts and must stay with any copy of this source.

## Before the next full edition

1. Pin the new `main` SHA and re-run the line count and `cargo test --workspace`.
2. Re-run `cargo test -p daw-engine --release --test rt_no_alloc` if the render
   path moved.
3. Refresh the screenshots from the compiled app; do not reuse these if the UI
   changed.
4. Re-check every "OPEN PR" and "PLANNED" chip against the launch plan.
5. Re-render and inspect every page at 80 dpi for clipped text and overflow.
