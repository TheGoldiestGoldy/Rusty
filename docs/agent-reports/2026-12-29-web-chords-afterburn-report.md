# Browser studio • scales, chords and Afterburn

29 December 2026 · Rusty website · Codex and Sol 6.2 High

## 1. What changed

The Notes editor uses the 12 modes in `crates/daw-core/src/scales.rs` with all 12 roots. It marks the tonic and other scale tones. The guide starts in C major and can be turned off. The bank offers triads and sevenths in seven-note scales and compatible shapes in pentatonic and blues scales. Drag onto a step, tap a chord and a step, or choose a chord with Enter and position it with the arrow keys. The tones fit in the visible octave. A single Undo removes the additions together. Overlapping pitches are skipped, including across linked bars and the loop boundary after a meter change.

The note grid has its own sixteenth-note default and 1, 2, 4, 8 or 16 divisions per bar. Changing the grid preserves notes. Snap moves starts explicitly. Whole-bar placement gives each new tone a single onset and a full bar of sustain.

Every instrument card now plays the same opening eight bars of the bundled [Afterburn project](../../site/media/afterburn.zip). The two Grand clips contain 50 notes at 176 BPM, 960 ticks per quarter. We passed their original pitch, velocity, start and duration through the shipped Rust WebAssembly processor at 48 kHz with the website recordings. The previews include the release, a final 700 ms fade and constant gain per file. They are stereo MP3s at 160 kb/s. The four familiar URLs still work, including the piano and synth sources in the effects demonstration.

| Instrument | Preset | Integrated LUFS | True peak dBTP |
| --- | --- | ---: | ---: |
| PNO-1 | Dark Piano | -18.45 | -4.22 |
| EPN-1 | Mellow | -18.44 | -6.14 |
| SYN-1 | 5th Sweep Pad | -18.58 | -7.12 |
| FM-1 | Soft Chimes | -18.44 | -6.87 |
| JUNE-6 | Velvet Dusk | -18.44 | -7.60 |
| LDR-3 | Vintage Keys | -18.45 | -7.59 |
| Tines 73 | 1977 Original | -18.44 | -6.76 |

## 2. Browser evidence

Chrome for Testing 157. Local captures under the private QA directory `qa-web-chords-afterburn-20261229/` include `notes-{320,390,1280}.png` and `cards-{320,390,1280}.png`. The Notes captures show F natural minor, with a full-bar Fm at 320 pixels. The instrument cards start from their own play buttons and retain their studio links.

## 3. Verification

- `node scripts/test-site-studio.mjs` checked 144 root and mode pairs against Rust, the chord pitches, swing, clip links and overlapping notes.
- `python scripts/test-site-studio-browser.py` exercised chord drag, tap and keyboard entry, linked bars, recording and Undo. The timing test observed one onset per tone in 4/4 and 6/8 using a fixture voice.
- `python scripts/test-site-mobile.py` covered the rack, card playback, retry, transport handover, film and project download. The separate card pass covered 320, 390 and 1280 pixels.
- `python scripts/test-site-effects.py`, both Node effects checks, and the instrument checks in Node and Chrome passed. The native reference comparison covered 125 phrases. FFmpeg loudnorm measured the encoded previews above.
- Source layout, content licensing and 101 Python tooling tests passed. No native code changed. The full native build, Clippy, workspace and allocation tests were left to hosted CI.

## 4. Limits

No physical phone or headphone listening pass. Comparisons use pre-rendered factory presets. Changing a studio preset does not change the card. The editor keeps session data in the page as before.

## 5. Remaining verification

Confirm the reviewed revision, hosted checks and deployment. After deployment, verify the live studio and preview files. Leave listening acceptance to the owner.

## 6. Git state

Prepared on `codex/web-chords-afterburn` from `1d378ffcbd47af45f09147e24aa848301cba5941`. Integrated main at `379b88ad55f3fd378479360e465604a8d05a8427` on 30 December. The PR records the reviewed revision and checks. The change covers the website, manual, preview media, source inventory, tests, changelog and this report. Source projects and private screenshots stay out of the patch.

## 7. Handoff

Open Notes on Chords / Intro, select F natural minor and 1 / bar. Place Fm and play Intro. Check for one attack, a sustained bar, and silence in the next empty bar. Undo, then compare the seven card previews at the same device volume. Check tap placement and horizontal scroll on a physical phone.
