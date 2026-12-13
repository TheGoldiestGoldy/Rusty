# Rustie Agent Report: 2026-12-11 / launch 270 — mixer controls, meters and solo

> **Status:** Implemented and locally verified; independent review and the owner's project-format decision remain. Not merged, not installed, no physical listening.
> **Workspace:** `~/Projects/Rustie-wt/270-mixer-controls`
> **Agent and date:** OpenCode / DeepSeek V4.1 Flash, 11 December 2026 (Europe/Lisbon)

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| UTILITY device | `crates/daw-core/src/utility.rs`, `model.rs`, `params.rs`, `crates/daw-engine/src/effects.rs`, `crates/daw-ui/src/studio_beat_fx.rs`, `studio_devices.rs` | Native insert with gain (-INF..+24 dB), balance, width 0-200 %, mono, bass mono 50-500 Hz, phase L/R/both, L/R swap and a 10 Hz DC filter. Eight stable parameter slots (47-54) for live edits and Arrangement automation; defaults stay out of the file. | Working, unit-tested |
| Strip metering | `crates/daw-engine/src/graph.rs`, `engine.rs`, `crates/daw-ui/src/studio_meters.rs`, `studio_track_management.rs` | Per-node RMS beside the existing peak, peak-hold meter, and an engine-latched clip flag. Mixer strips now draw a peak bar and an RMS bar plus a CLIP key that resets every clip latch through `EngineCommand::ResetClipMeters`. | Working, engine + UI tests |
| Master loudness | `crates/daw-engine/src/loudness.rs`, `engine.rs`, `crates/daw-ui/src/studio_meters.rs`, `studio_track_management.rs` | Realtime EBU R128 momentary (400 ms), short-term (3 s) and gated integrated loudness, plus a 4x windowed-sinc true-peak estimator. Integrated resets on Play from stop; true peak and sample peak latch the master CLIP. All buffers are preallocated and the analysers are boxed to keep the engine value small on the stack. | Working, reference-signal tests |
| Track colour | `crates/daw-core/src/model.rs`, `crates/daw-ui/src/ember_grid.rs`, `studio_views.rs`, `studio_session.rs`, `studio_track_management.rs` | Optional per-track colour from the existing five-colour Ember/Grid timeline palette. Header/mixer right-click menu sets or clears it; clips, the Arrangement lane, the Session column and the mixer strip use it. Defaults preserve the old kind/position palette. | Working, round-trip and UI tests |
| Strip sections and inserts | `crates/daw-ui/src/studio_track_management.rs` | Each strip shows an INSERTS summary (built-in names plus plug-in count), a REC ARM key, and a SECTIONS toggle that collapses INPUT/OUTPUT/SENDS while keeping mute, solo, arm, fader, meters and pan. | Working, mixer header test |
| Solo and taps | `crates/daw-core/src/model.rs` | Existing exclusive/additive solo and solo-safe returns kept. Added a nested-group regression proving a child's send survives track solo and return solo, and that an ancestor mute still wins. | Verified; existing pre/post tap test rerun |

## 2. Current state and real screenshots

No screenshot was produced in this session. The mixer changes are covered by headless egui tests and the engine tests below; a visual retest of the new strip layout, clip LEDs and colour palette is still an owner step. The canonical project-format decision is also open: a project that actually contains a `BuiltinEffectKind::Utility` insert cannot be deserialized by a pre-270 build. `Track.color` and a default-valued `utility` block are ignored as unknown fields by older readers. The variant follows the existing Chorus precedent at schema 9, but it is still a writable-format addition.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | Passed |
| Rust tests | `rusty-cargo +1.97.0 test --workspace --locked` | 1193 passed, 0 failed, 37 ignored (merged tree with main 75d7591) |
| Clippy | `rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Release RT guard | `rusty-cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 56 passed, 0 failed |
| Width/phase/gain | `effects::tests::utility_width_mono_phase_swap_gain_and_bass_mono_are_real` | Width 0 gives 0.25/0.25 from 0.4/0.1; width 200 % gives 0.55/-0.05; phase inversion cancels sample for sample; +6 dB lands at 0.1995 |
| Bass mono / DC | `utility_*` tests | 60 Hz out-of-phase side falls below 0.02; 2 kHz side stays above 0.08; a 0.5 DC offset decays below 1e-3 |
| LUFS | `loudness_tests::live_loudness_matches_the_offline_meter_and_resets_integration` | Live and offline read -20.04 LUFS for a -20 dBFS 1 kHz stereo sine; momentary/short/integrated all within 0.2 LU; integration clears on reset |
| True peak | `live_true_peak_catches_inter_sample_peaks_and_takes_the_block_peak` | fs/4 45-degree sine: true peak above sample peak by more than 0.05 and the block peak resets |
| Engine loudness | `master_loudness_reads_a_reference_tone_and_resets_integration_on_play` | Integrated/momentary/short all near -20.04 LUFS; true peak ≈ 0.1; Play after Stop has no integrated value until a full block |
| Clip latch | `clip_meters_latch_until_the_reset_command` | Node and master flags latch at 0 dBFS and clear only through `ResetClipMeters` |
| Export parity | `export_tests::utility_gain_phase_width_and_dc_match_export_and_playback` | Exported WAV equals live playback sample for sample with gain, width, phase, bass mono and DC filter engaged |
| Solo | `cargo test -p daw-core solo` | 5 passed, including the new nested-group send test and the existing exclusive/return/nested solo cases |
| Pre/post taps | `track_post_mixer_take_matches_pdc_output_and_reopens_at_the_exact_sample` | Passed |
| RT allocation | `rt_no_alloc::beat_effects_pack_sweeps_render_without_allocations` | Passed with UTILITY in the chain and all its parameters moving while the live meters run |

## 4. Known issues and limitations

- The live true peak is a 12-tap-per-phase estimate; the export summary keeps the FFT analyser. They can differ by a few tenths of a dB on synthetic inter-sample peaks.
- Live integrated loudness uses a bounded 0.1 LU histogram; the gated readout can differ from the export figure by a few hundredths of a LU. The live true peak is an estimate; export keeps the FFT analyser.
- Utility bass mono is a 24 dB/oct minimum-phase side high-pass. It adds phase shift above the cutoff; it is not a linear-phase crossover.
- No physical listening or visual owner check was performed. The master LUFS/true-peak figures are measured from rendered samples, not heard.
- The new `BuiltinEffectKind::Utility` is the only pre-270 incompatibility: a project containing one cannot be deserialized by older builds. Optional `Track.color` and `utility` settings are ignored by older readers. Owner decision required before merge under the standing format rule.

## 5. What remains: next priorities

P0 — Owner/architect decision: accept the new `BuiltinEffectKind::Utility` variant for a pre-1.0 build (older readers can ignore the optional colour/utility fields but cannot decode the variant), or require a schema bump/migration. The branch is otherwise ready.
P0 — Independent exact-head review for callback safety, the new DSP and the saved format.
P1 — Visual retest of the mixer strip (peak/RMS bars, clip reset, sections toggle, inserts summary, colour menu) and physical listening of Utility width/phase/bass mono.
P1 — Optional: show master LUFS/true peak in the top bar as well as the mixer master strip.

## 6. Git state and deliverables

- Branch: `launch/270-mixer-controls`; base `591877099c87a28e42af8288d73d532a04fb97db`.
- Committed/pushed state is recorded in the live brief handoff after this report.
- Changed files: 27 modified, 1 new (`crates/daw-core/src/utility.rs`); the review fixes add the project-fixture coverage and docs updates.
- No artifacts or screenshots were produced. Storage was 25.22 GB / 60 GB at the final gate after a 429 MB reproducible-cache reclaim and the shared target dropping back down.

## 7. Next-agent handoff

Read the live brief handoff and this report. Rebase/merge current `origin/main` before any review if it moved. Review `effects.rs` (`Utility`), `graph.rs` (RMS/energy and clip latch), `engine.rs` (`LiveLoudness`/`TruePeak` publication and `ResetClipMeters`), `loudness.rs`, and the model/params additions. The first concrete checks are the exact-head workspace suite, strict Clippy, release `rt_no_alloc`, and the reference-signal tests listed above. Do not merge without the owner format decision and independent review.

## 8. Design check

The `rusty-design` skill was loaded after implementation. The mixer strip and status meters are a dense editor, while the UTILITY card is a device face. The card has four knobs plus three flag keys and four phase keys; that exceeds the four-primary-control rule and follows the existing EQ8/COMP precedent rather than a new page. It is a recorded deviation, not a new metaphor.

- Existing Ember/Grid tokens and painters only: no new colour, gradient, shadow, texture or widget style. Track colour reuses the five existing timeline tokens as content; chrome does not borrow them.
- The peak/RMS bars reuse the existing segment ladder and peak-hold; `EG_REC` is used only for the clip alert, and every lit segment is driven by engine telemetry (node peak/RMS/clip, master LUFS/true peak).
- Labels stay in the mixer's existing uppercase hardware-key grammar instead of half-converting one screen to lowercase. The inserts summary and section toggle are plain controls, with hover help.
- No new motion or idle loop was added. Meters keep the existing decay/peak-hold behaviour and repaint only while they are active.
- The variant/format change and the device-card deviation are recorded above.
- The rubric and five-second test are **not claimed**: no screenshot of the running app and no visual owner pass were produced. A visual retest remains an owner step.



## 9. Independent review round 1 and fixes

A subagent reviewed `68a7d78` with an adversarial checklist. Required findings and their disposition:

- **R1 — O(n) gated integrated loudness on the callback.** Fixed: replaced the block history walk with a preallocated 0.1 LU histogram (760 bins). Each block updates O(1); the gated readout is O(760) per 100 ms hop, independent of session length. The old one-hour block array is gone.
- **R2 — missing -70 LUFS absolute gate.** Fixed: `add_block` rejects sub-gate blocks exactly as the offline meter does; added `live_integrated_applies_the_minus_70_absolute_gate` with a -80 dBFS input.
- **R3 — integrated reset leaked pre-Play hops.** Fixed: a separate four-hop post-reset ring and `hops_since_reset` start pooling only after four full post-Play hops; the partial hop restarts at reset. The engine test now plays a -40 dBFS take after a -20 dBFS take and checks both the empty 100 ms window and the settled -40 LUFS value.
- **R4 — format gate overstated and fixture coverage missing.** Fixed: `full_project()` now exercises `Track.color` and a non-default UTILITY insert; the v10 fixture and key list were regenerated; `PROJECT_FORMAT.md` documents both fields and scopes the pre-270 incompatibility to the Utility enum variant; an explicit additive round-trip test was added. The handoff/PR wording was corrected.
- **R5 — stale LUFS/true peak after driver loss.** Fixed: `refresh_master_loudness` clears to defaults with no driver and requests a repaint when the readout changes.
- **R6 — live meters saw the clamped output.** Fixed: both analysers now read the graph's pre-clamp stereo master samples, matching the export analyser; the clip test asserts a pre-clamp true peak above 1.0.

Also fixed from the optional list: width automation always advances and no longer stalls under mono; gain uses one shared dB-to-amplitude mapping in `daw-core`; saved/bank Utility values are clamped and bass-mono snaps to 50–500 Hz; the section/clip help text now matches the actual reset scope; `reset_clip_meters` reports a failed queue instead of falsely clearing the LEDs; and the device-card design deviation is recorded accurately.


## 10. Independent review round 2

The same reviewer verified all six round-1 fixes and required:

- **N1 — bass-mono had three meanings.** Fixed with one `daw_core::utility::bass_cutoff_from_hz` used by saved data, the UI knob, manual DSP and automation (0 = off, otherwise 50-500 Hz). Added a manual-vs-automation parity test.
- **N2 — main moved to 75d7591 and the PR conflicted.** Merged; only `CHANGELOG.md` conflicted (both entries kept). Re-checked the track-colour and meter paths after the merge; full gates were rerun on the merged tree.
- **N3 — no exact-head CI for 837f245.** This final head is pushed for a fresh `check` run; merge waits for it.
- **N4 — stale records.** This report, the PR body and the live handoff are updated to the merged head and the narrowed format claim.

The reviewer's test-quality notes were also addressed: the state-copy test now charges the DC/bass filters and requires bit-identical continuation, the sub-gate test uses a real -80 dBFS sine, and a varied-program test compares the histogram with the offline gated meter.
