# Rustie Agent Report: 2026-12-26 / website, manual and README

> **Status:** Implemented. Owner listening and look acceptance are not done. Rusty is still a development preview.
> **Workspace:** `~/Projects/Rusty-wt/site-refresh`
> **Agent and date:** Claude Code, 26 December 2026 (UTC)

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Website home page | `site/index.html`, `site/style.css`, `site/fx.css` | New order: film, effect pictures, drum sequencer, sounds, the app, what landed in December, what is open, free. `site/tour.js` was unused and is removed. | Working |
| Effect pictures on the web | `site/fx.js`, `site/fx-worklet.js`, `site/drums.js` | Six live pictures (EQ3, COMP, LIMITER, BITCRUSH, UTILITY, CHORUS) with a JavaScript port of the six processors. Beat, piano, synth or a song can play through them. | Working in Brave |
| Port accuracy | `crates/daw-engine/tests/site_fx_reference.rs`, `scripts/fixtures/site-fx-reference.json`, `scripts/test-site-fx.mjs` | The port is compared with reference audio from the engine. A Rust test fails when the engine no longer matches that file, so the required check catches a change in how an effect behaves at those settings. | Working |
| Website tests | `scripts/test-site-effects.py`, `.github/workflows/site-checks.yml` | Local links, knobs, sources, layout at three widths, and pictures without JavaScript. | Working |
| Manual | `site/manual/index.html`, `site/manual/manual.css`, `site/manual/img/` | New captures, live effect pictures, and Library, Channel, stretch, mastering, plug-in permission, monitoring and Recover Session text. | Working |
| README and docs | `README.md`, `docs/ROADMAP.md`, `docs/ARCHITECTURE_EXPLAINER.md`, `docs/SCREENSHOTS.md`, `docs/explainer/rusty.html`, `CHANGELOG.md` | README rebuilt. PDF supplement pages 49–50 rewritten. | Working |
| Capture helper | `scripts/showcase/env.sh` | The virtual screen keeps its full size, so the pointer can reach the whole window. | Working |

The DAW itself is unchanged. The only Rust change is the new test.

An independent review asked for changes, all made: claims that said more than the app does (every effect, the date range, what stretch works on), a browser test that only passed with loud audio, one bad sample silencing the web effects, the bass mono knob sticking under the arrow keys, the synced chorus rate, the gain readout at its floor, a still scope under reduced motion, and source keys that stayed silent without a message when the sound strip could not load. `main` moved during the work and is merged in, with its removal of devices added to the pages.

The pull request's review bot then found more. Fixed: the source keys losing their mark after two quick clicks, a pressed key looking unpressed under the pointer, a synced chorus counting every bar as 4/4, a 34 px navigation key on phones, manual pictures without a size, tests that did not check the file's header, the right channel or other sample rates, a picture check that passed a picture that did not load, and a menu check that measured only the height of its links. The chorus is now also compared at 44.1 and 96 kHz and over a 3/4 bar.

Two points were answered and not changed. On the web, a synced chorus still does not follow the song position (see the limitations). The capture script keeps its screen mode, which it only sets on the private display it starts itself.

## 2. Current state and real screenshots

Pictures of the app are captures of the running installed build `1c2f1ed0b79f` on a virtual screen:

- `site/media/app/` (arrangement, session, mixer, mastering, piano roll, beats, kits and four instruments)
- `site/manual/img/channel.webp`, `drumrack.webp`, `library.webp`, `topbar.webp`
- `site/media/faces.gif` and `site/media/og-faces.png`

The older pictures in `site/media/` stay, because outside links may use them. The manual still uses `closeup-automation.png`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust test | `rusty-cargo test --locked -p daw-engine --test site_fx_reference` | Passed. It failed on a deliberately changed value first. Writing the file again gave the same bytes. The workspace tests are left to CI. |
| Clippy | `rusty-cargo clippy --locked -p daw-engine --all-targets` | No warning in the new file. The local 1.100 toolchain warns in unchanged `daw-engine` files. CI pins 1.97.0. |
| Effect port | `node scripts/test-site-fx.mjs` | Passed, every difference at -91 dB or lower. The bad-sample case and the 3/4 case failed before their fixes. |
| Website | `scripts/test-site-mobile.py`, `scripts/test-site-effects.py` (Brave) | Passed |
| Scripts | `python3 -m unittest discover -s scripts/tests` | 85 passed |
| Layout and licences | `check-source-layout.py`, `check-license-compliance.py` | Passed |
| Look | Screenshots of the home page at 1440 and 390 px, manual chapters at 1280 and 390 px, PDF pages 49–50 | Looked at; no broken images or console errors seen |
| Release build | `cargo build --release -p daw-ui` | Not run (no app change) |
| Audio output | Effects and drums on the web page | Meters and waveforms move in the test; listening by ear is not tested |
| Regression | Other browsers than Brave | Not tested |

## 4. Known issues and limitations

- The web effects are a port, not the app. The reference test covers the settings in the fixture, not every setting.
- On the web, a synced chorus starts its sweep when the strip starts. The app locks it to the song position.
- The web knobs ignore the mouse wheel, unlike the app's, so the page still scrolls.
- Nobody has listened to the web effects.
- The app pictures were taken before the device boxes got their X (they show a small remove key). The pages say so.
- `scripts/showcase/capture.sh` still has click positions for the older layout.
- `rusty --help` opens the app instead of printing help.
- The website says what is unfinished; Beta 1 is not ready.

## 5. What remains: next priorities

- P1: the owner listens to the six web effects and compares them with the app. Accept if each knob sounds like its app knob.
- P1: check the site in Firefox and on a phone. Accept if pictures move, sound starts after a tap and nothing overflows.
- P2: update `capture.sh` for the current layout, so the older pictures can be retaken or removed.

## 6. Git state and deliverables

- Branch and HEAD: `claude/site-refresh`, with `main` merged in up to `3a61706`.
- Committed and pushed: with this report, in one draft pull request.
- Changed files: the pull request lists them all. Section 1 summarises the changed areas.
- Secret and privacy checks: the diff was searched for home paths, addresses and key patterns before the commit.

## 7. Next-agent handoff

If one of the six processors in `daw-engine` behaves differently at a committed setting, `site_fx_reference` fails. Write the reference again, then make the port match it:

```bash
RUSTY_WRITE_SITE_FX=1 cargo test --locked -p daw-engine --test site_fx_reference
node scripts/test-site-fx.mjs
```

On the owner's computer, run cargo through `rusty-cargo`. Start captures with a temporary home folder, and do not call `rusty --help`.

Merging `site/**` to `main` publishes the website.
