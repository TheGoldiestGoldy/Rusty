# Rusty Agent Report: 2026-12-18 / UX18-01 audio follow-up

> **Status:** Implemented / Partial. Output ranking and the opt-in generated L/R stop test are implemented and qualified. Physical AIR playback, listening, and end-to-end latency remain owner gates.
> **Workspace:** `/home/johnny/.codex/worktrees/ux18-01-audio/Rustie`
> **Agent and date:** OpenCode GPT-6.2 Sol, 2026-12-18 Lisbon

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Output discovery | `crates/daw-engine/src/driver_devices.rs`, `crates/daw-engine/src/driver.rs` | Rank unpinned outputs per backend as default, recognizable analog, other, digital/headphone, then virtual; explicit device IDs remain exact and are never reordered or replaced. | Working |
| Low-level stereo diagnostic | `crates/daw-engine/src/bin/daw-audio-probe.rs` | Add opt-in `--lr-test`: left-only 440 Hz for the first half, right-only for the second half, callback-channel peak reporting, and explicit stop. | Working |
| Documentation | `docs/AUDIO_ENGINE.md` | Document the L/R probe and distinguish generated channel separation from physical speaker routing. | Working |

No schema, dependency, license, callback, global audio-service, native PipeWire, hardware, or user-data change was made.

## 2. Current state and real screenshots

No UI was changed, so no screenshot was produced. Settings-focused tests passed against the existing panels. The X11 GUI smoke stayed alive until its intentional 8-second timeout using `evidence/01/gui-smoke-candidate-x11/`; the initial Wayland/Xvfb attempt failed before startup with `NoCompositor` and is retained separately.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `/home/johnny/Desktop/Rustie-launch-plan/rusty-cargo +1.97.0 fmt --all -- --check` | Passed |
| Rust tests | `RUST_MIN_STACK=16777216 xvfb-run -a ... rusty-cargo +1.97.0 test --workspace --locked --jobs 2` | **1,834 passed / 0 failed / 52 ignored** |
| Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked --jobs 2 -- -D warnings` | Passed |
| Release allocation | `rusty-cargo +1.97.0 test -p daw-engine --release --locked --jobs 2 --test rt_no_alloc` | **78 passed / 0 failed / 1 ignored** |
| Scripts | `python3 -m unittest discover -s scripts/tests -v` | **25 OK** |
| License/notices/diff | contract §3 checks | Passed |
| Focused ranking | engine output-ranking test | 1/1 passed |
| Focused L/R signal | `daw-audio-probe` unit test | 1/1 passed |
| Settings/health | `daw-ui h03_`, `daw-ui audio_health_tests` | **14/14**, **25/25** |
| Private ALSA | `--lr-test` at 44.1/48 kHz on `alsa-null.conf` | L/R peaks about 0.300; stop completed |
| Private Pulse/reference | isolated Pulse null sink plus `paplay` on the same sink | `paplay` 2.003 s; fixed requested Pulse: 4 callbacks/1024 frames in 2 s, L≈0.300/R=0 and probe failed; server-managed diagnostic: both channels, 261,072 frames / 5.92 s nominal |
| GUI smoke | Xvfb, `WINIT_UNIX_BACKEND=x11`, private HOME/runtime and unavailable private Pulse/JACK | Process alive until timeout 124; no startup error |

The private Pulse result is a reproducible fixed-period stall/latency limitation of the current Pulse/CPAL path in this environment. The server-managed mode avoids the channel-progress failure at the cost of materially larger nominal buffering. No silent policy change was made.

## 4. Known issues and limitations

- No AIR 192|6 was opened. Physical L/R separation, clicks, audible onset, listening, and round-trip latency are unverified.
- Standalone JACK and native PipeWire were not opened or unparked.
- The L/R probe proves generated engine channel separation and callback observation, not speaker routing.
- The ranking is deterministic capability-based discovery order; it does not claim historical hardware success for an endpoint that has not been opened.
- GUI pointer/keyboard Play/Stop cycles were not replayed.

## 5. What remains: next priorities

1. Owner runs the installed smoke procedure on clean merged `main`, then repeats AIR output and listening checks with the exact selected route and requested/effective settings.
2. Decide Pulse fixed-period policy only from the AIR/reference comparison; do not promote the private null-sink result to a physical diagnosis.
3. Keep standalone JACK and native PipeWire evidence separate from Pulse/ALSA.

## 6. Git state and deliverables

- Branch: `launch/ux18-01-audio`; source commit `1316c43f201f458afb50a7c74147879c45736065`, tree `19035bec210988fe6c30933e223e97cec2e2ee4b`.
- The follow-up report and verified-state note are docs-only changes to be committed on top before review; no merge or install.
- Changed source files: `crates/daw-engine/src/bin/daw-audio-probe.rs`, `crates/daw-engine/src/driver.rs`, `crates/daw-engine/src/driver_devices.rs`, `docs/AUDIO_ENGINE.md`.
- Evidence: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/owner-sequence-2026-12-18/evidence/01/`.
- No private recordings, credentials, personal media or machine logs were added to Git.

## 7. Next-agent handoff

Read `owner-sequence-2026-12-18/01-audio.md`, `evidence/01/ROUTES.md`, this report, and the final gate logs. Review the exact pushed PR head after the docs-only follow-up commit. The installed smoke command is:

```bash
cd /home/johnny/.codex/worktrees/ux18-01-audio/Rustie
PLAN=/home/johnny/Desktop/Rustie-launch-plan
UX18=/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/owner-sequence-2026-12-18
python3 "$PLAN/storage-guard.py" --check
HOME=/tmp/rusty-ux18-smoke-home XDG_RUNTIME_DIR=/tmp/rusty-ux18-smoke-runtime \
  WINIT_UNIX_BACKEND=x11 WAYLAND_DISPLAY= \
  ALSA_CONFIG_PATH="$UX18/evidence/01/alsa-null.conf" \
  PULSE_SERVER=unix:/tmp/ux18-no-pulse/native \
  JACK_DEFAULT_SERVER=ux18-no-live-test \
  timeout --signal=INT --kill-after=3s 8s \
  xvfb-run -a -e "$UX18/evidence/01/installed-smoke.xvfb.log" \
  "$HOME/.local/opt/rusty/current/rusty" --session
```

For the owner’s private digital L/R check after install, use the installed binary with the same private ALSA environment:

```bash
ALSA_CONFIG_PATH="$UX18/evidence/01/alsa-null.conf" \
PULSE_SERVER=unix:/tmp/ux18-no-pulse/native \
JACK_DEFAULT_SERVER=ux18-no-live-test \
"$HOME/.local/opt/rusty/current/rusty" --lr-test 44100 alsa
```

