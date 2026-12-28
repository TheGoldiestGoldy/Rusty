# Rusty agent report · 28 December 2026 · Browser studio

**Status** Browser studio integration implemented. The native browser instrument implementation is a separate dependency.

**Workspace** Website under `site/` on `codex/web-studio`.

**Agent and date** Codex, 28 December 2026 UTC.

## 1. What I implemented

| Area | Source | Change |
| --- | --- | --- |
| Arrangement | `site/studio.js`, `site/studio-model.js` | Four tracks and four sections, linear playback and downbeat launches, editable bar references, independent clip selection and scoped Undo |
| Recording | `site/studio.js`, `site/studio-notes.js`, `site/studio-voices.js` | Touch and typing keys, four-bar note capture, editable temporary take, audition and transfer into a named arrangement cell |
| Drums | `site/drums.js`, `site/style.css` | One rack, sample bank and context for both views, standalone-to-arrangement handover, 80 BPM, 63% swing, sixteen typing and sixteen keypad shortcuts |
| Effects | `site/studio-mix.js`, `site/fx.js`, `site/fx-worklet.js` | Four independent strips, a shared output guard, stable parallel latency, selected-track meters and separate standalone effects |

The browser keeps edits for the lifetime of the page. Tempo, meter and swing are held during a take. An export copies editable musical data into the cell, where it uses the destination track's sound and effects. The session starts with the existing Studio Pop drum groove in Intro.

## 2. Current state and real screenshots

Rendered desktop and mobile captures of the arrangement, piano roll, keys, selected track effects and drum rack came from the running site in Chromium. Pitched screenshots from the integration run show the test fixture's preset. Evidence captures are in the private QA bundle.

The arrangement preview represents the events in each clip. The orange transport state follows audio time. Blue marks the edit target. Amber marks a pending launch.

## 3. Verification

| Check | Procedure | Observed result |
| --- | --- | --- |
| Model | `node scripts/test-site-studio.mjs` | Verified shared and detached bars, launch timing, sixteen-bar playback and four-bar capture |
| FX DSP | `node scripts/test-site-fx.mjs` and `node scripts/test-site-fx-routing.mjs` | Native-reference tests passed. Parallel dry, limiter and track bypass all place an impulse at frame 72 at 48 kHz. A disabled chorus releases its old buffer. |
| Studio UI | `python scripts/test-site-studio-browser.py` | Chromium passed drum editing and timed handover, 4/4 and 6/8 recording and export with a test-only voice, port isolation and mobile instrument-load failure |
| Existing site | `python scripts/test-site-mobile.py` and `python scripts/test-site-effects.py` | Rack viewport, kit, groove, film, effects demo and manual knob interactions passed locally |
| Native app | Cargo tests and local installation | Outside this website writer's test run |
| Physical sound | Headphone listening and device tests | Owner acceptance pending |

## 4. Known issues and limitations

The pitched oscillator used in the browser regression test lives in the test script. Production waits for the Rusty instrument catalog and engine. This run cannot establish the shipped seven instruments, matching preset fidelity, note-bank demand, native real-time behavior or physical playback.

## 5. What remains

1. Integrate and verify the native browser instrument module, including the 62 presets, parameter readouts, cold asset loads and recovery.
2. Run the exact combined commit through local checks and independent review, then the authorized PR and hosted checks.
3. Collect the owner's judgments using the website workflow below.

## 6. Git state and deliverables

The website implementation and fixture-based checks are committed locally. The source change that connected the arrangement, recorder and rack is `5906851854172b9fafd2ecd02b292854b5936ccc`. Original site media, previews and download paths remain available. Website captures are stored privately. The report and tracked tests use repository-relative references.

## 7. Next-agent handoff

The instrument contract accepts an AudioContext and track destination for each instrument. The production integration keeps separate handles for live and sequenced notes. Use the site browser suite and the independent native instrument tests on the same candidate.

For owner testing, start Intro and confirm the dry Big Rusty groove feels right at 80 BPM and 63% swing. Choose Chords / Hook, load Velvet Dusk, arm Record and play for four bars when the status reads recording. Audition the take, vary bar four in Notes, and export it. Launch Hook, then enable chorus on Chords and bypass it. Check whether the entrance is in time, the other tracks retain their sound, the take matches the played dynamics, the release sounds clean, and the narrow phone controls are comfortable. Only promote the exact combined candidate after the remaining delivery and acceptance gates.
