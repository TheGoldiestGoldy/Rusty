# Rusty media refresh · 26 December 2026

Codex · branch `codex/afterburn-current` · Website and manual update.

## 1. What I implemented

| Area | Files | Result |
| --- | --- | --- |
| Film and replay | `site/media/afterburn-{film,session}.{mp4,jpg,vtt}`, `site/index.html` | Recut the film, replaced both posters and added captions. Kept the original session mix. The wording ties the eight tracks and absence of paid plug-ins to this song. |
| Tour and press pictures | `site/index.html`, `site/media/`, `README.md`, `docs/SCREENSHOTS.md` | Current pictures of the sequencer, instruments, mixer and six effects. |
| Manual | `site/manual/`, `scripts/print-manual.py`, `scripts/tests/test_illustrations.py` | Fourteen web chapters and a dark, searchable PDF with linked contents. |
| Engineering guide | `docs/explainer/`, `docs/ARCHITECTURE_EXPLAINER.md`, `site/manual/rusty-architecture-explainer.pdf` | New pictures, screen tour and supplement. The historical engineering measurements retain their date. |

## 2. Current state and real screenshots

Loaded a disposable copy of the bundled project in compiled Rusty on an isolated X11 display, at 2× scale. Inspected Arrangement, Session, Mixer, the piano roll, the drum sequencer and Channel. The main views use `1c2f1ed`. The updated device headers use `bcc1507`. The extra texture example adds Bitcrush and Chorus to a copy of Reese. It leaves the original song intact.

For the film, printed the piano and the backing separately from Rusty. At 27.27 seconds the grand takes the lead, with the original compressor and EQ followed by a stereo hall. A 44 ms gap before the reflections keeps the attack clear. The backing returns to its original balance at the breakbeat. The 60-second cut preserves the caption sequence and shows the entire piano keyboard.

The Arrangement take shows a four-bar Grand clip moving into the break. There is one effects shot at 38 seconds. The image follows the pan and threshold controls on the first two master inserts, UTILITY and COMP. The launch of Scene 09 and the mixer response come from the same Session recording. The pointer and all control changes were captured in Rusty. These actions demonstrate the workflow on a copy. Both film exports retain the approved piano mix.

![Afterburn drum sequencer](../../site/manual/img/steps-detail3.jpg)

![Afterburn master inserts](../../site/manual/img/beatfx2.jpg)

## 3. Verification

| Check | Result at author handoff |
| --- | --- |
| Release build, launch, `cargo fmt --all -- --check` and locked workspace Clippy with warnings denied | Passed. The capture executable identified itself as bcc150761d7d. |
| `python3 -m unittest discover -s scripts/tests` | 91 passed with Poppler available. The old site failed the shared-picture and manual-download checks. An early print hid the final download link. The test checks its contrast on page 17. Page 4 links to the interactive knob lab. The automation caption identifies the edited copy. |
| Source layout, license compliance, notices and JavaScript syntax | Passed. |
| `scripts/test-site-mobile.py` and browser inspection | Playback, six chapter cues, project download, no-JS controls and drum interaction passed. Checked 140 local references, six interactive effects on both pages, 16 film and 12 replay caption cues. |
| Video | Each MP4 has 1,800 frames at 30 fps. The session AAC matches the downloadable audio. The 4K and 1080p cuts use the new film mix at −11.7 LUFS integrated and −1.5 dB true peak. Both decoded with no black or duplicate frames. The closing code decoded to the listening section at 55.5 and 58.8 seconds. |
| PDF | Rendered the chapters and guide, inspected the screen tour and contact sheets. Checked dark backgrounds on all 17 portrait and 51 landscape pages, plus working image references and no local file links. |
| Full Rust workspace and release allocation tests | The isolated workspace passed 3,395 tests. The release guard discovered 100 tests. 99 passed and the opt-in timing probe was ignored. This change contains no Rust edits. |

## 4. Known issues and limitations

Reviewed the rendered piano transition against the earlier cut. Physical phone, hardware and speaker playback were not tested. App capture used a private null sink. The historic December 3 PDF, old promotional recordings of Ember Night and dated evidence remain archived.

## 5. Next priorities

Verify the public film and PDFs after the Pages deployment. Check the piano break and the return of the drums on a phone and studio monitors.

## 6. Git state and deliverables

The integrated base is `cb9eea96dfe39868711c2d71585f85d18d448880`. The interactive redesign from #376 is preserved. The PR records the exact commits. The [studio manual](../../site/manual/rusty-manual.pdf) and [technical guide](../../site/manual/rusty-architecture-explainer.pdf) are distinct downloads. The 4K master and editing sources remain local. Checked staged additions for home paths and credential markers and inspected the screenshots for private data.

## 7. Next-agent handoff

Read [the capture and print notes](../explainer/README.md) before updating pictures. Run the print script with Playwright, rerun the illustration checks with Poppler, inspect the PDF and commit it with the web source. Pages copies the guide images before rebuilding the landscape PDF. Keep matching files byte-identical. Preserve both caption links and the original downloadable song when integrating changes to the players.
