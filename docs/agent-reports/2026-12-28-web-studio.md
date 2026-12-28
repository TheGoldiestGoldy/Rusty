# Rusty agent report · 28 December 2026 · Browser studio

**Status** The website studio and native instrument engine are integrated on the delivery branch.

**Workspace** Website under `site/` on `codex/web-studio-delivery`.

**Agents and date** Codex and Claude, 28 December 2026 UTC.

## 1. What I implemented

| Area | Source | Change |
| --- | --- | --- |
| Arrangement | `site/studio.js`, `site/studio-model.js` | Four tracks and four sections, linear playback and downbeat launches, editable bar references, independent clip selection and scoped Undo |
| Recording | `site/studio.js`, `site/studio-notes.js`, `site/studio-voices.js` | Touch and typing keys, four-bar note capture, editable temporary take, audition and transfer into a named arrangement cell |
| Drums | `site/drums.js`, `site/style.css` | One rack, sample bank and context for both views. The kit menu starts with Big Rusty Drums and Virtuosity Drums in that order. The clock starts at 80 BPM and 63% swing. The rack puts the waveform, controls and pads in that order. Ten wide-desktop lanes and eight compact lanes expand to sixteen. |
| Instruments | `site/studio-instruments.js`, `site/studio-instruments-worklet.js`, `crates/daw-web-instruments` | Rusty's instrument code plays through WebAssembly and one AudioWorklet host per audio context. The catalog offers 38 LDR-3, 8 JUNE-6, 4 Tines 73 and 3 presets each for PNO-1, EPN-1, SYN-1 and FM-1. |
| Effects | `site/studio-mix.js`, `site/fx.js`, `site/fx-worklet.js` | Four independent strips, a shared output guard, stable parallel latency, selected-track meters and separate standalone effects |

The browser keeps edits for the lifetime of the page. Tempo, meter and swing are held during a take. Recording from a stopped studio starts with a one-bar count-in. The drum kit plays the count when it is available. If the kit fails to load, the on-screen count continues and pitched recording is still available. Recording while the kit is running uses its next safe downbeat. Export Loop copies editable note events into the destination cell, where they use the track's instrument and effects. The session starts with the existing Studio Pop drum groove in Intro. The other cells are available for building a track.

## 2. Current state and real screenshots

The private QA bundle has Chromium captures of the arrangement, piano roll, keys, selected track effects and drum rack. The pitch menus in the combined browser pass used the shipped instrument catalog. Desktop places the editor panes side by side. Mobile keeps the four section columns and places editor tools behind tabs.

The arrangement preview represents the events in each clip. The orange transport state follows audio time. Blue marks the edit target. Amber marks a pending launch.

## 3. Verification

| Check | Procedure | Observed result |
| --- | --- | --- |
| Model | `node scripts/test-site-studio.mjs` | Verified shared and detached bars, launch timing, sixteen-bar playback and four-bar capture |
| FX DSP | `node scripts/test-site-fx.mjs` and `node scripts/test-site-fx-routing.mjs` | Native-reference tests passed. The dry path, limiter and track bypass all place an impulse at frame 72 at 48 kHz. The limiter reduces the wet impulse, and bypass keeps the dry amplitude. A disabled chorus releases its old buffer. |
| Studio UI | `python scripts/test-site-studio-browser.py` | Chromium passed drum editing and clock handover, adding the first note to a track during playback, native control readouts, 4/4 and 6/8 recording and export with a test-only voice, and mobile instrument-load failure |
| Shipped instruments | `python scripts/build-site-instruments.py --check`, `node scripts/test-site-instruments.mjs`, and `python scripts/test-site-instruments.py` | Asset inventory and native-reference playback. The standalone instrument pass covered all 62 presets, 125 audio phrases, parameter changes, live and scheduled voices, failed loads and retries, and shared Tines recordings. |
| Existing site | `python scripts/test-site-mobile.py` and `python scripts/test-site-effects.py` | Rack viewport, kit, groove, film, effects demo and manual knob interactions passed locally |
| Native reference and real-time checks | `cargo test -p daw-engine --release --locked --test site_instruments_reference --test rt_no_alloc` | Native reference and allocation checks. Exact delivery revision results are tracked in the review packet. |
| Physical sound | Headphone listening and device tests | Owner acceptance pending |

## 4. Known issues and limitations

The Tines site edition keeps up to eight seconds of each recording, with a fade across the last 2.5 seconds of truncated samples. It loads more velocity layers as they are needed. A first strike of a velocity layer still downloading uses the closest loaded layer. See [the instrument engine and sample credits](../../site/media/studio/README.md).

Reloading the page starts a new session. Export Loop transfers the take into the arrangement in the open page. Physical phone operation and listening acceptance still need the owner.

## 5. What remains

1. Use the exact delivery revision and local results in the review packet for independent review.
2. Follow the authorized PR, hosted checks and Pages deployment. Verify the deployed revision and play through the published workflow.
3. Collect the owner's listening and physical phone feedback using the workflow below.

## 6. Git state and deliverables

The delivery history contains the integrated website, instrument engine, sample credits and regression tests. The browser test suite uses both the production engine and a small contract fixture. Capture and browser procedures live in the tracked scripts. The more detailed acceptance notes use the approved design and are stored with the private QA bundle.

## 7. Next-agent handoff

Serve `site/` on loopback. Set `RUSTY_SITE_URL` to the server's base URL and `CHROME_BIN` to a Chromium executable. Run the scripts in the verification table. Run the site's accessibility test with the axe-core file from the pinned `scripts/site-checks` package. When shared instrument source changes, run `python3 scripts/build-site-instruments.py` using the project's Rust toolchain and build wrapper. Check in its regenerated outputs and rerun the native and browser reference comparisons.

Check the rack on a wide desktop and at 390 px and 320 px. The pad rows read `1234`, `QWER`, `ASDF` and `ZXCV`. Try all sixteen physical keypad keys, then click a pad and try keypad Enter again. Choose `all voices` to reach the remaining lanes. Check the right and bottom edges with the drum editor docked under the arrangement and in its standalone view.

For owner testing, start Intro and confirm the dry Big Rusty groove feels right at 80 BPM and 63% swing. Choose Chords / Hook, load Velvet Dusk, arm Record and play for four bars when the status reads recording. Audition the take, vary bar four in Notes, and export it. Launch Hook, then enable chorus on Chords and bypass it. Check whether the entrance is in time, the other tracks retain their sound, the take matches the played dynamics, the release sounds clean, and the narrow phone controls are comfortable. Only promote the exact combined candidate after the remaining delivery and acceptance gates.
