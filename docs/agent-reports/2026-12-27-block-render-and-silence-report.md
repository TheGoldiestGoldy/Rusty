# Rustie Agent Report: 27 December 2026 / Do less work per audio callback

> **Status:** Implemented, reviewed, verified and played on the owner's sound card. Nobody has listened to it yet.
> **Workspace:** `Rusty-wt/block-render`
> **Agent and date:** omp coding assistant, 27 and 28 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Audio blocks | `crates/daw-engine/src/graph/{block,block_source}.rs`, `native/`, `sampler.rs`, `multisample.rs` | Batch source samples without moving note, clip, loop and modulator boundaries. Idle samplers advance clocks without scanning voice arrays. | Locally verified |
| Effect racks and silence | `crates/daw-engine/src/effects/block.rs`, `effects.rs`, `graph/block.rs`, `params.rs` | Batch native inserts in their original sample order. Skip routes with no contribution or delay history, and resting EQ8/unkeyed COMP on exact silence. Preserve observed sidechains, automation, and audible tails. | Locally verified |
| MIDI and swaps | `crates/daw-engine/src/{session,midi_fx,engine,graph}.rs`, `graph/instrument_rack.rs` | Split instrument spans at events. Native live edits lend sources and crossfade in blocks, including changed physical output pairs. | Locally verified |
| Analysis and tiny tails | `crates/daw-engine/src/{engine,loudness,effects}.rs` | Accumulate live meters over spans; clear tiny silent state in the K-weighting, UTILITY high-pass filters and reverb combs. No change to floating-point control registers. | Locally verified |

## 2. Current state and observed performance

### Final version, 28 December

**The songs I compared sound the same as on `main`, bit for bit.** The baseline is `main` at `0896e555`, built from commit `db9f9c2f`, which has exactly the same files. This branch was built at `5729be59`. `main` has since gained only the damaged-audio fix, which is in both by now.

- 463 small songs through the app's own song builder: every factory sound of the seven synths, the samplers and the drum rack, each instrument with moving controls, all 24 effects with random and moving controls, all MIDI effects, and 40 mixed songs with groups, sends and sidechains. Each was exported, and played live in callbacks of uneven size. No sample differed. One of the songs is silent.
- 20 seconds of the 16-track, 128-track and Session scenes below. No sample differed.
- Not in this comparison: SoundFonts, external plug-ins, warped clips and live edits. The next comparison covers part of them.

**It needs less processor time on the owner's sound card.** AIR 192|6 through PulseAudio, 44.1 kHz, buffer 256, seven render threads as in the app, 40 seconds a run. The two versions took turns on a quiet computer. The last 17 runs also recorded that no compiler or test ran beside them; the first 16 did not, but their load was low. Processor figures are medians, and 100% is one core.

| Scene | Runs each | `main` | This branch | Change | Gaps on `main` | Gaps here |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 16 tracks with drums, clips, EQ, compressors, sends and reverbs | 3 | 47% | 33% | -28% | 0, 0, 0 | 0, 0, 0 |
| The same with 128 tracks | 3 | 198% | 127% | -36% | 0, 0, 0 | 0, 0, 0 |
| 128 Session tracks, relaunched again and again | 3 | 142% | 82% | -42% | 0, 0, 0 | 0, 0, 0 |
| The same while the song is edited 10 times a second and notes are played | 3 | 40% | 24% | -39% | 0, 0, 0 | 0, 0, 0 |

With one render thread, as on a computer that does not grant realtime priority:

| Scene | Runs each | `main` | This branch | Change | Gaps on `main` | Gaps here |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 16 tracks with drums, clips, EQ, compressors, sends and reverbs | 1 | 18% | 14% | -21% | 0 | 0 |
| The same with 128 tracks | 2 | 83% | 74% | -10% | 668, 214 | 144, 173 |
| 128 Session tracks, relaunched again and again | 1 and 2 | 71% | 54% | -24% | 138 | 0, 0 |

128 tracks are still too much for one core, but clearly less far off: about 87% of the audio arrived in time instead of 67 to 78%.

Runs during which other programs compiled are left out of these tables. They went the same way:

- Seven render threads: this branch never had a gap. `main` had 4 in one run of the 128-track scene.
- One render thread, Session scene: `main` had 3 to 597 gaps in nine such runs, this branch 0, 2 and 27 in three.
- One render thread, 128-track scene: `main` had 526 and 461, this branch 301, 124 and 379.

A further comparison is in the pull request: what the engine puts out in every test of the engine's and the app's own suites, against `main`.

### Earlier measurements, 27 December

No GUI changes. One offline graph run per revision, `cargo +1.97.0 run --release --locked -p daw-engine --example render_bench`, same synthetic arrangements and 10 s of rendered audio per row. Baseline `fd313e7093` predates the incorporated `b3bee19` main update; candidate code `e294a839b4`. These are wall times, not hardware callback times.

| Scenario | Baseline | Candidate |
| --- | ---: | ---: |
| 80 clips, no effects | 1112 ms | 171 ms |
| 126-node mix | 3423 ms | 1869 ms |
| 48 tracks with 4,080 clips, EQ8 and COMP per track | 2264 ms | 1287 ms |
| 32 idle MULTI-SAMPLER tracks | 2106 ms | 81 ms |
| 32 idle SAMPLER tracks | 839 ms | 127 ms |
| 80 silent tracks with EQ8, COMP, sends at zero and return reverbs | 3589 ms | 314 ms |

The [hosted baseline comparison](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/52186084409/job/161374629201) at `e01475c3bd` also measured 3521 → 286 ms for the 80-track silent mix and 2366 → 1366 ms for the 4,080-clip mix. This is a separate offline throughput measurement, not an audio-device deadline check.

`cargo +1.97.0 run --release --locked -p daw-engine --example stress -- beat session churn --seconds 2 --threads 0,3`: three candidate trials. At 48 kHz/128 frames, no timed callback exceeded 2.667 ms for beat, churn, or Session with three render workers. The single-thread Session scene (128 tracks relaunched at once) missed 2, 1 and 0 deadlines. The churned vs untouched comparison reported 674 differing blocks and five step events, unchanged from `49662cec23` before block fading; this harness does not certify click-free live editing.

Investigated the Session tail with CPU-pinned, alternating runs. Six 2 s comparisons versus `421b4004eb` (before the meter change) gave a median p50 of 50.2% vs 50.25% of the deadline, median p99 of 61.2% vs 64.8%, and 1 vs 3 wall-clock misses over 4,500 callbacks each. A temporary probe then separated wall time from current-thread CPU time for the same scene: four 3 s trials per revision, rotating order, pinned to CPU 15. Baseline `fd313e7093` had 2–38 wall misses per trial (75 total), pre-meter `421b4004eb` had 18–33 (102), and final `e294a839b4` had 1–45 (55). CPU-time misses were 70, 89 and 51 respectively. Single-thread timing varied considerably on this host. These runs do not establish either a repeatable callback-tail regression or a guaranteed deadline improvement; the offline throughput gain is a separate measurement.

## 3. Verification

- **Final code `b69ee8e8`,** this branch with `main` at `4a9d9aff` merged: workspace Clippy with `-D warnings` clean; `daw-engine` with `test-gates` 1,075 passed; `daw-ui`, `daw-core`, `daw-plugin-host` and `rusty-test-clap` 2,779 passed and 1 failed in the full run; release `rt_no_alloc` 100 passed. The failed one, `knob_values_round_trip_through_the_real_worker_and_plugin_changes_come_back`, passed when the script repeated it alone. It needs a separate plug-in process to answer in time. The description of pull request #421 gives its failure rate on `main` and here. Layout, licence, notice, script and format checks passed. All in a private home folder; the real profile did not change.
- **Review comments:** MULTI-SAMPLER now takes its idle path right after All Sound Off, and its test plays a note after the silence. Both were open automated findings.
- **Swap fades:** the test now also plays a clip lane that is lent to the old graph and one whose crossfade is edited.
- **The comparison with `main`** used throwaway code that is not kept. Both programs were built after touching their crate roots, because worktrees share one build folder and Cargo can otherwise take another worktree's crates as its own.

### Earlier checks, 27 December

- At `e294a839b4`, isolated `daw-engine` tests: 63 focused library cases (master meters, quiet filters, hardware output, live swaps, rack), 39 integration cases (block parity, fades, parallel rendering, ramps, monitor, modulation), and all 99 release `rt_no_alloc` cases passed. Tests kept the user's profile unchanged.
- The first hosted engine run failed `a_panic_on_the_audio_thread_waits_for_the_workers`: the fixture counted `Instrument::render` calls but asserted the number of frames. A two-frame render now makes one call. The fixture counts the rendered slice length after its simulated stall; the assertion still requires both frames to have finished before the guarded callback returns.
- After LDR-3 landed on `main`, the hosted merge build failed because Ladder did not implement the block wrapper's `NativeDevice` trait. Ladder now uses the default span implementation: its existing per-sample parameter polling, arpeggiator and metering are unchanged. `iso-test "$PWD" -p daw-engine --features test-gates --test block_render --test ladder --test panic_guard`: **16 passed**, including a two-Ladder graph with uneven note edges. `iso-test "$PWD" -p daw-engine --release --test rt_no_alloc -- native`: **10 passed**. Profile unchanged; scoped Clippy, formatting, source layout and licensing passed.
- Matching one-frame and block output: clips, native inserts and instruments, Session notes, strum/rack events, delays, first retrigger after silence, and a live swap with a lent oscillator, different auxiliary pairs and a monitor command during the fade. Tests span uneven callback sizes and worker rendering.
- Before each quiet-tail fix, the focused test left filter state nonzero. The reverb delay returned `1.3e-44` and UTILITY returned approximately `±7e-45` after silence. After the fixes they settle to zero, and the next tested UTILITY transient matches a fresh filter.
- Scoped Clippy with `-D warnings`, `cargo fmt --all -- --check`, `scripts/check-source-layout.py`, and `scripts/check-license-compliance.py` passed. Builds used the controlled Cargo target. Storage was 66.23 GB before the final test run, 68.91 GB after it and 67.24 GB after the final probes, below the 70 GB cap.

## 4. Known issues and limitations

- Fades involving a live plug-in or stopped transport keep the frame path. Active arpeggiators, MIDI-FX ramps, performance replay and routed drum-pad extraction retain their sample-by-sample ordering. Tails and delay lines must still run when they can affect output.
- Not tested: listening, other sound cards, external plug-ins in the measurements, SoundFonts in the comparison with `main`, and hours of playback.
- RTKit startup and thread-wide denormal modes are separate concerns. This change does not lower process resource limits or set FTZ/DAZ for Rust code; it only settles the named native DSP states on both the callback and render workers.

## 5. What remains: next priorities

- The owner listens to it in the installed app: playback, live edits, Session launches and recording with monitoring.
- Long sessions with external plug-ins on the owner's sound card.

## 6. Git state and deliverables

- Branch `claude/block-render`, pull request #421. The code is `b69ee8e8` with `main` at `4a9d9aff` merged; later commits change only documents.
- The sound card programs were built from `5729be59`. The engine code is the same; the merge only added the damaged-audio fix.
- `CHANGELOG.md` and `docs/AUDIO_ENGINE.md` describe the change. Only generated sounds were used; no user project or setting is included.

## 7. Next-agent handoff

Keep graph render-loop borrows limited to the disjoint dependency levels; borrowing all of `AudioGraph` during a job aliases mutable DSP state. `run_graph_job` in `engine.rs` is `unsafe` and its comment says what a caller must keep. Preserve the frame-parity and release no-allocation tests. Treat deadline tails as measurements with a host, revision and workload, not as a guarantee from offline render rates.
