# Architecture explainer — Edition 02 source

This directory is the editable source for
[`docs/rusty-architecture-explainer.pdf`](../rusty-architecture-explainer.pdf),
the archived 49-page A4 landscape booklet. The canonical HTML now includes a dated two-page 26 December development supplement (51 pages total). The GitHub Pages build renders the updated PDF, checks its page count and text, and uploads it as an artifact.

| Path | What it is |
|---|---|
| `rusty.html` | The complete booklet: 51 pages, inline SVG diagrams, internal links, print CSS. |
| `img/` | Ten screenshots of the compiled app, recaptured 26 December 2026 at `1c2f1ed` and `bcc1507` (the text is still pinned to `main 5f67737`). |
| `fonts/` | Courier Prime Regular/Bold, Archivo Medium, Archivo Expanded ExtraBold and IBM Plex Mono Regular/Medium, plus their SIL Open Font License files. |
| `README.md` | This file. |

## Baseline

- `main` = `5f677372a706b51cc421e22d9d70f7328bbe54c0` (2 December 2026, PR #58 merged).
- Numbers measured on 3 December 2026: 80,659 physical Rust lines in 140 files
  across four product crates; 668 workspace tests passing, 16 ignored, 0 failing;
  37 release-mode `rt_no_alloc` cases passing.
- Keep the dated engineering measurements separate from the screen tour.

## Print the studio manual

The [studio manual](../../site/manual/rusty-manual.pdf) is a separate dark A4 portrait download. From the repository root, use a Python environment with Playwright and its Chromium browser, or set `CHROME_BIN` to a local Chromium executable. Run `python3 scripts/print-manual.py` after changing the web manual, its pictures or print styles. Check the contents, links and all fourteen chapters. Commit the PDF alongside the source. Pages serves that file directly.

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

On 26 December 2026 we opened a copy of *Afterburn* in Rusty on an isolated X11 display at 2× scale. The project views use `1c2f1ed`. The updated device headers, rack and effects use `bcc1507`. The private audio sink produced no physical listening evidence. Keep shared JPEGs identical in `docs/explainer/img` and `site/manual/img`. Pages copies the former into the latter.

Files and what they show:

- `cover-timeline2.jpg` — Arrangement lanes and playhead (cover crop).
- `arrangement.jpg` — Arrangement with the eight parts of Afterburn.
- `session.jpg` — Session grid and mixer.
- `piano.jpg` — Piano roll, scale controls and velocity lane.
- `channel-tall-detail.jpg` — Grand channel with PNO-1, COMP and EQ3.
- `mixer.jpg` — eight tracks and the master.
- `drumrack2-detail.jpg` — Drum Rack pads and per-pad controls.
- `settings-audio-detail.jpg` — Settings > AUDIO.
- `steps-detail3.jpg` — step sequencer.
- `beatfx2.jpg` — UTILITY, COMP and LIMITER on Master.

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
