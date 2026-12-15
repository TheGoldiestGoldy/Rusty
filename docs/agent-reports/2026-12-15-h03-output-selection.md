# H03 · Simplify output selection

SubQ Savant 1.4 Free (OpenCode) · 15 December 2026 · branch `codex/h03-outputs` from `1cc5785cb90b`
(origin/main, H02 merged). Presentation-only change: no engine enumeration, schema, dependency or
callback change.

## 1. What I implemented

The ALSA output selector in Settings → AUDIO (and the compact audio controls in the devices panel)
is now grouped instead of one flat list of every PCM:

- **Auto** leads and shows the resolved device. When ALSA's default PCM is the sound server
  (its description says PulseAudio), the default sink's own description is shown, e.g.
  `auto · AIR 192 6 Analog Stereo`; otherwise the default PCM description is shown. The hover
  names the exact PCM (and sink), and a direct ALSA default is never reinterpreted through
  the sound server.
- **Recognizable hardware next**: AIR 192|6 and built-in audio when present, each as one exact PCM
  (analog `hw:` device preferred, lowest device index, headphones never promoted over the main pair).
- **Saved output** stays pinned at the top, with its exact id and `(unavailable)` when it is gone.
  The preference is never rewritten or dropped.
- **All outputs** follows as a labelled section: every other enumerated identity, including
  aliases, virtual and duplicate display names, each row carrying its exact PCM id.
- The opened stream is shown separately: `output <id> · stereo · channels 1+2` (mono/odd widths
  named accurately) plus a `selected` row whenever the saved choice and the opened route differ.
- Hardware pair picker: stereo pairs `out 1+2`, `out 3+4`, … only, mono output routes explicitly
  not offered, and master pair 0 is folded into its default entry once instead of twice.

Files: `crates/daw-ui/src/studio_audio_health.rs` (menu model, UI, tests),
`studio_hardware_output.rs` (pair naming/folding), `studio_settings_search.rs` (searchable
`output` help), `studio_track_management.rs` (master default label).

Unchanged: `driver.rs` device enumeration, H02 fallback/loss behaviour, project format, audio
callback, JACK peer labels.

## 2. Current state / screenshots

Real app captures at both reference widths (settings → AUDIO, ALSA driver, shared private profile):

- `target/validation/h03/1280x800-alsa-output-short.png`
- `target/validation/h03/1920x1080-alsa-output-short.png`

No hardware was opened or reassigned for them. The expanded popup could not be captured under
Xvfb: XTEST pointer clicks are not delivered to the app in this headless session, so it is covered
by the in-process egui interaction test instead (`h03_the_grouped_output_menu_opens_and_selects_the_air_route`).

## 3. Verification

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass |
| workspace tests under Xvfb (`RUST_MIN_STACK=16777216`) | **1729 passed, 0 failed, 47 ignored** (daw-ui 741/0/34, daw-engine 484/0/6) |
| release `rt-guard` engine tests | **484 passed, 0 failed, 6 ignored** |
| `private_alsa_explicit_output_opens_by_id_and_never_uses_the_default_on_loss` | pass (H02 private `rusty-092-alsa.conf`) |
| `private_alsa_five_channels_preserve_channel_identity` | pass (private five-channel fixture; cwd copy of `virtual-095` with standard ALSA definitions included so hint enumeration works here) |
| `pinned_alsa_output_preferences_survive_restart_and_auto_clears_the_pin` | pass |
| `hardware_routes_are_session_only_and_offline_keeps_its_stereo_mix` (095 stereo export) | pass |
| scripts tests | 25 passed |
| license compliance | pass |
| third-party notices check | pass (no dependency change) |
| `git diff --check` | pass |

New `h03_*` tests cover the real AIR/PCH inventory, duplicate display names, absent pin, saved
virtual PCM, device-order swaps, no invented headphone endpoint, channel naming, desired-vs-actual,
JACK identity separation, stereo pair folding, and the popup interaction above. No physical
playback or listening was performed; the AIR stayed in use by the desktop session.

## 4. Known issues and honest limitations

- Headphone endpoints are only shown if the driver enumerates them separately; on this machine
  the AIR exposes one shared stereo pair and no separate headphone PCM, so none is invented.
- Auto's resolution comes from the sound server's default sink when ALSA's default is the
  PulseAudio plugin; on a pure-ALSA machine it shows the default PCM description only.
- Xvfb could not deliver pointer clicks to the app, so expanded-menu and route-selection captures
  are not available; the in-process egui test exercises them instead.
- Hardware listening remains unverified (H02's separate gate).

## 4b. Independent review and repairs

H03R (fresh read-only plan-agent session on the authorized subscription) returned
REQUEST_CHANGES at `52f3ea840493` with two findings, both repaired on this head:

1. Auto did not show the resolved device. It now reads the sound server's default sink
   description on the probe thread (bounded `pactl`, never on the callback or paint path) and
   shows it only when ALSA's default PCM is the PulseAudio plugin.
2. A headphone-only card could be promoted to the short list. `primary_output` no longer falls
   back to headphone-labelled entries for any card; they stay under All outputs, with a
   headphone-only regression.

## 5. What remains and next priorities

1. Owner/hardware acceptance on the AIR: confirm the short list, Auto resolution, replug and a
   missing pin with real sound.
2. Any future separate-headphone device should appear automatically under All outputs.

## 6. Git and files

Branch `codex/h03-outputs`, base `1cc5785cb90b7d3ff12c4dade971572b93b80b84`, reviewed head
`d042a917c413d73972892a5732f32cd38732b121` (tree `c7cbb74d82ff47fbe7bd9eac3fdbb45353f2e0ac`).
Four modified source files plus this report; draft PR #178 in TheGoldiestGoldy/Rusty, all hosted
checks green (check 15m13s, CodeQL, Gitar). Independent H03R recheck: APPROVE bound to that head.
Nothing merged or installed. Evidence: `target/validation/h03/` (untracked build output).
Storage after the required gate builds: 60.17/60 GB; no cleanup performed, the owner-approved
hourly test-cache timer is active (read-only preview: 149,594,112 bytes reclaimable).

## 7. Instructions for the next agent

Keep the grouping presentation-only. Exact ids must stay reachable and the saved pin must never be
silently rewritten. Re-run the four fixtures above after any change to the menu; the width fixture
needs its private ALSA config and `RUSTY_095_ARTIFACTS`.
