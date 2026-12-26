# Rusty media refresh · 26 December 2026

Codex · branch `codex/afterburn-current` · Implemented in preview.

## 1. What I implemented

| Area | Files | Result |
| --- | --- | --- |
| Film and replay | `site/media/afterburn-{film,session}.{mp4,jpg,vtt}`, `site/index.html` | Recut, replaced both posters and added captions. The wording ties the eight tracks and absence of paid plug-ins to this song. |
| Tour and press pictures | `site/tour.js`, `site/media/`, `README.md`, `docs/SCREENSHOTS.md` | Current pictures of the sequencer, instruments, mixer and six effects. |
| Manual | `site/manual/`, `scripts/print-manual.py`, `scripts/tests/test_illustrations.py` | Fourteen web chapters and a dark, searchable PDF with linked contents. |
| Engineering guide | `docs/explainer/`, `docs/ARCHITECTURE_EXPLAINER.md`, `site/manual/rusty-architecture-explainer.pdf` | New pictures, screen tour and supplement. The historical engineering measurements retain their date. |

## 2. Current state and real screenshots

Loaded a disposable copy of the bundled project in compiled Rusty on an isolated X11 display, at 2× scale. Inspected Arrangement, Session, Mixer, the piano roll, the drum sequencer and Channel. The main views use `1c2f1ed`. The updated device headers use `bcc1507`. The extra texture example adds Bitcrush and Chorus to a copy of Reese. It leaves the original song intact.

![Afterburn drum sequencer](../../site/manual/img/steps-detail3.jpg)

![Afterburn master inserts](../../site/manual/img/beatfx2.jpg)

## 3. Verification

| Check | Result at author handoff |
| --- | --- |
| Release build, launch, `cargo fmt --all -- --check` and locked workspace Clippy with warnings denied | Passed. The capture executable identified itself as bcc150761d7d. |
| `python3 -m unittest discover -s scripts/tests` | 90 passed with Poppler available. The old site failed the shared-picture and manual-download checks. A contrast test reproduced an invisible link on page 15 of the first draft. It passes with the corrected print style. |
| Source layout, license compliance, notices and JavaScript syntax | Passed. |
| `scripts/test-site-mobile.py` and browser inspection | Playback, six chapter cues, project download, no-JS controls and drum interaction passed. Checked internal links, twelve tour images and 16 film and 12 replay caption cues. |
| Video | Each MP4 has 1,800 frames at 30 fps. FFmpeg stream copy hashes match the existing Afterburn audio. The closing code decoded to the listening section at 55.5 and 58.8 seconds. |
| PDF | Rendered the chapters and guide, inspected the screen tour and contact sheets. Checked dark backgrounds on all 15 portrait and 51 landscape pages, plus working image references and no local file links. |
| Full Rust workspace and release allocation tests | The isolated workspace runner passed 3,387 tests. One editor timing case passed on the runner’s serial retry. The release guard is tracked in the assignment handoff and CI. |

## 4. Known issues and limitations

Physical phone, hardware, acoustic output and listening were not tested. App capture used a private null sink. The historic December 3 PDF, old promotional recordings of Ember Night and dated evidence remain archived. The live site has not been published by this change.

## 5. Next priorities

Check the owner’s preferred version on a physical phone and listen through the transitions at 19, 27 and 34 seconds. Keep the separate publication hold. Reconcile overlapping website work with #376 before combining changes.

## 6. Git state and deliverables

The base is `bcc150761d7d5ef9794f99d287b16011efc3679f`. The PR records the exact commits. The [studio manual](../../site/manual/rusty-manual.pdf) and [technical guide](../../site/manual/rusty-architecture-explainer.pdf) are distinct downloads. The 4K master and editing sources remain local. Checked staged additions for home paths and credential markers and inspected the screenshots for private data.

## 7. Next-agent handoff

Read [the capture and print notes](../explainer/README.md) before updating pictures. Run the print script with Playwright, rerun the illustration checks with Poppler, inspect the PDF and commit it with the web source. Pages copies the guide images before rebuilding the landscape PDF. Keep matching files byte-identical. Preserve both caption links and the original downloadable song when integrating changes to the players.
