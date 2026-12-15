# H02 · Restore Play on ALSA and PipeWire JACK

Codex · 14 December 2026 · branch `codex/h02-playback` from `e2a319e6f3ab`. Development evidence below. Exact candidate results belong to the H02 handoff and CI.

## 1. Implementation

In daw-engine, `driver.rs` retains discovery errors and identifies busy or incompatible ALSA outputs. `driver_devices.rs` checks a single physical JACK front pair and revalidates empty ports before an explicit connection. In daw-ui, `studio_boot.rs` honors the requested ALSA rate. `studio_audio_health.rs`, `studio_settings.rs`, `studio_views.rs`, `studio_output.rs` and `studio.rs` report unpatched outputs and fallback, retry the selected backend after a fallback and offer explicit connection actions. No render callback or project format changes.

## 2. Running app

The local hardening pack holds private screenshots under `evidence/H02/`. Compare `rate-red/initial.png` with `rate-fixed/play1.png`, `busy-fixed/initial.png` with `busy-fixed/afterRetry.png`, `int-fixed/offer.png` with `int-fixed/converted.png` and `connect-dev/offer.png` with `connect-dev/connected.png`. No screenshots of personal projects are distributed.

## 3. Development checks

- `cargo test --locked -p daw-ui boot_honors_the_selected_alsa_rate` reproduced 44.1 kHz instead of 48 kHz, then passed. A private 48 kHz PCM at 128 frames received both channels after Retry and on the chosen plughw profile.
- `cargo test --locked -p daw-engine --lib driver::devices::tests` passed three cases. The ignored explicit ALSA loss fixture passed with an isolated named null PCM.
- Private PipeWire JACK at 48 kHz/1024 advanced without peers. After Connect, the independent sink received 95,832 nonzero left and 95,756 nonzero right samples. Standalone JACK2 dummy restored numbered outputs after a server restart.
- Interrupting separate JACK2 playback and input links with looping off finalized 126,464 and 127,488 frames respectively with zero writer drops. Both saved projects passed `--check-project` from their media roots.

## 4. Limits

Physical AIR and built-in playback, timing and listening remain unverified. A separate loop-enabled recording attempt stalled at zero accepted frames on the installed 08ee114d0889 build and a development build. This playback change does not address loop recording. The server name is left unspecified when the graph cannot establish it.

## 5. Remaining checks

Confirm named hardware routes and left/right headphone output in a free hardware window. Recheck desktop audio after any authorized session.

## 6. Git and evidence

Scoped candidate on the branch above. The live H02 brief tracks exact tested revisions, CI, review and delivery independently. Keep raw captures, project copies and private test servers out of Git.

## 7. Handoff

Check the matched revision in the H02 evidence before review. Verify stale pins, no implicit conversion, no takeover of existing links, rollback on second-port failure and take preservation. Keep the 030 historical listening result separate.

## 15 December review repairs

The three settings setters now use the same take check as Restart Audio, including a Session performance waiting for finalization. A regression renders a Session launch, rejects all three changes and publishes the captured clip to Arrangement. The initial focused run changed the selected driver during the take.

An unavailable JACK post-open snapshot leaves the route unknown. While monitoring or showing routes, the existing device worker retries discovery. The UI accepts the snapshot only for the same stream and a single new, complete client relative to the pre-open inventory. A missing original inventory requires Restart Audio. Connecting remains an explicit action. Numbered-port validation and the render callback are unchanged.

The error path retains the requested driver's failure on total discovery failure and on a fallback stream open, admission or start failure. The first isolated run reported only ALSA after JACK failed. The live handoff records the revised candidate, test commands, device-free screenshots and pending physical checks under `evidence/H02-repair-20261215/`.
