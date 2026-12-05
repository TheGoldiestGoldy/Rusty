# Rusty native PipeWire app checkpoint

5 December 2026, Lisbon. Local branch `launch/25-pipewire-app`. Tested source
`136f5df8587f0cfb0dbf3b88b600c837f5d5adf1`, built over upstream
`57cd45a5f55f02d588188090e821712a66f21b40`.

## 1. What changed

- `daw-ui/native-pipewire` offers **PIPEWIRE (new)** after a background server
  check. The app remembers the choice and reports the active fallback and its
  reason. The desktop default is PulseAudio.
- `AudioDriver` moves the native filter, core and loop to one owning thread.
  The native attempt proves its stereo route with a silent graph, with a
  650 ms startup budget. The user's graph then goes to the working driver.
  Native startup failure hands it to the existing CPAL driver.
- Native playback uses one stereo sink and can run without capture. Native
  track monitoring and recording read the same stereo input. Recording
  places the first accepted sample on the renderer's clock, honors count-in
  and punch, and saves the contiguous portion when capture drops out.
- The independent source review rejected the earlier recording path for
  appending PCM across gaps and independently sampling the transport cursor.
  The corrected reader checks continuity and obtains block position from the
  capture callback. The reviewer approved the exact integration commit and
  checked preservation of the upstream CPAL count-in and punch implementation.

## 2. Current state and screenshots

The feature-enabled release binary and matching plug-in worker are in
`target/desktop/release/`. The binary reports `Rusty v0.1.0-dev (136f5df8587f)`.

Private Xvfb captures are in `target/pipewire-app-evidence/`.

- `native-settings.png` shows the opt-in driver and running stream.
- `native-stereo-take.png` and `native-punch-stereo-take.png` show finalized takes.
- `fallback-settings.png` and `feature-off-settings.png` show the saved choice's
  fallback on the feature-enabled and feature-off builds.

## 3. Verification

| Check | Result |
| --- | --- |
| `cargo +1.97.0 test --workspace --locked --offline` under Xvfb | 874 passed, 19 ignored |
| Same workspace command with `--features daw-ui/native-pipewire` | 879 passed, 21 ignored |
| `cargo +1.97.0 clippy --workspace --all-targets --release --locked --offline -- -D warnings`, with and without the app feature | Both passed |
| `cargo +1.97.0 test -p daw-engine --release --locked --offline --features native-pipewire,rt-guard --test rt_no_alloc` | 47 passed |
| Same release Cargo command with `--test pipewire_duplex -- --ignored --test-threads=1 --nocapture` | Both private fixtures passed |
| `cargo +1.97.0 fmt --all -- --check`, notices check and `git diff origin/main --check` | Passed |

The guarded app-driver fixture observed stereo playback, distinct stereo capture
and monitoring, a graph swap, take interruption on input loss and a fixed-quantum
playback restart without a capture source. It verified nonzero PCM at a private
PulseAudio monitor both with the native socket absent and when a connected
server rejected filter export. The guarded engine fixture retained its 50-cycle
teardown and same-filter recovery checks.

The desktop opened a test project through the saved PipeWire setting and
recorded 52,736 frames at 48 kHz. Every frame matched the private source's
left and right levels. A separate count-in and automatic punch-out recorded
exactly 24,000 matching frames, with placement at project frame zero. The
feature-enabled and feature-off desktop builds both opened a private PulseAudio
sink from the saved unavailable choice. An earlier parallel Xvfb launch
collided with another private display. The standard take and fallback passed
on dedicated displays.

## 4. Limits and hardware acceptance

This stage supports one stereo pair. Set `RUSTY_PIPEWIRE_OUTPUT` or
`RUSTY_PIPEWIRE_INPUT` to an exact PipeWire node name to pin an endpoint.
A native recording track uses Auto or a stored input matching the explicit
endpoint. Physical I/O and listening, native XRUN telemetry, device recovery
and multichannel routing remain separate checks.

## 5. Try the candidate

1. Launch `target/desktop/release/daw-ui`.
2. Open Settings > AUDIO and choose **PIPEWIRE (new)**.
3. Play a project and confirm the status line shows PipeWire.
4. Choose an audio track with Auto input, arm it and record a short take.
5. Stop the take and use Restart Audio to reopen the route.

## 6. Git and file state

The local implementation consists of 19 changed files relative to upstream
`57cd45a`. The app and engine source, guarded fixture and audio documentation
are committed locally. GitHub publication, merge into GitHub main and
installation remain pending. The build, screenshots and logs are ignored
local artifacts. Desktop tests used synthetic audio and private preferences.

## 7. Handoff

Use the verified source and local evidence above for owner device trials.
For C2, carry forward endpoint selection, the distinction between route
availability and input buffers, and the explicit fallback reason. The
device-recovery and XRUN paths still need their own private and physical
acceptance. D2 owns multichannel routing.
