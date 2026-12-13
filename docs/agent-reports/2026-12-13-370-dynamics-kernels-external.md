# Rusty Agent Report: 2026-12-13 / Agent 370 dynamics kernels (external contribution)

> **370 status (owner, 13 Dec 21:23 Kyiv): DSP complete, Rusty integration pending. Open** until independent review and the owner's listening pass are complete. Saved-settings changes for all five devices are owner-approved; integration starts when the coordinator confirms the lane and base SHA. Queue package: `2026-12-13-370-integration-queue.md`.
> **Status at delivery:** Partial by design. The five native DSP kernels are IMPLEMENTED (kernel only) and TESTED in isolation. Nothing is integrated, REVIEWED, MERGED, INSTALLED or OWNER-ACCEPTED. Shared integration is held by the ownership fence in the 370 handover.
> **Workspace:** fresh public clone in an Anthropic cloud Linux sandbox, not the owner's machine.
> **Agent and date:** external contributor's Claude (Opus) session, 13 December 2026, 18:36–19:05 UTC.

## 1. What I implemented

All new files. No existing file in the repository was modified (`git diff --stat c355e82..HEAD` lists only additions).

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Slice 0 contract | `docs/agent-reports/2026-12-13-370-dsp-contract.md` | Detectors, curves, LR4 topology, latency rule, parameter table, integration map, owner decisions | Frozen; 3 amendments recorded in its section 8 |
| Shared primitives | `crates/daw-engine/src/effects/dynamics370/common.rs`, `mod.rs` | COMP-identical one-pole and knee, KEY-identical hold/fall, `f64` RBJ sections, LR4, ramp | Kernel, tested |
| 1 GATE | `.../dynamics370/gate.rs` | Threshold, range (−80 = mute), attack, hold, release ≥ 25 ms, hysteresis, mix, 0–5 ms fixed lookahead, self or external key level, meter, allocation-free state copy | Kernel, tested |
| 2 TRANSIENT | `.../dynamics370/transient.rs` | Split topology: `w·x` and `(1−w)·x` always sum to `x`; attack and sustain ±100 % = ±12 dB | Kernel, tested |
| 3 GLUE | `.../dynamics370/glue.rs` | VCA-style, ratios 2/4/10, range, makeup, parallel mix, tanh soft clip, meter, optional key | Kernel, tested |
| 4 MULTIBAND | `.../dynamics370/multiband.rs` | Three LR4 bands with phase-matched low band, per-band above/below compress/expand, gain, solo crossfade, output | Kernel, tested |
| 5 DE-ESS | `.../dynamics370/deess.rs` | LR4 split 2–12 kHz, 4:1 detector on the high band, range, listen | Kernel, tested |
| Test helpers | `.../dynamics370/test_support.rs` | Sine, seeded noise, Hann-window tone meter, glide | Test only |
| Isolated harness | `scripts/dynamics370/run-kernel-checks.sh`, `rt_guard.rs`, `bench.rs`, `characterise.rs` | fmt, Clippy ×5, debug and release tests, counting-allocator guard, CPU table, measured values | Working |

The kernel directory is **not** declared from `effects.rs`, so Cargo does not build it and the workspace is byte-for-byte unchanged in behaviour. The harness compiles the exact files with `rustc`/`clippy-driver` and fails if any `.rs` file in the directory is not declared in `mod.rs`.

Kernels take plain per-sample control values. The engine's `AutomatedLinear` ramps keep owning manual glides and automation after integration; an external key arrives as the level `KeyPath::condition` already produces, so there is one KEY convention and no second router. No dependency, crate, imported code or asset was added.

## 2. Current state and real screenshots

No UI was touched, so there are no screenshots. Evidence is the log of `scripts/dynamics370/run-kernel-checks.sh` at the tested head (`target/dynamics370/kernel-checks.log` by default; this run's copy is delivered alongside the patch as `kernel-checks-ec5a064.log`).

## 3. Verification

Environment: Linux 6.18.44 x86_64, Intel Xeon @ 2.10 GHz, 2 vCPU shared cloud VM; `rustc 1.97.0 (2d8144b78 2026-07-07)`, `rustfmt 1.9.0-stable`, `clippy 0.1.97`, matching CI's pin. Disk 60 GB free before and after; build output 204 MB outside the checkout.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Kernel format | `rustfmt --edition 2024 --check` on `mod.rs` (follows all modules) and the three harness files | Passed |
| Kernel Clippy | `clippy-driver --edition 2024 -D warnings` as library, with tests, and on `rt_guard.rs`, `bench.rs`, `characterise.rs` | Passed (5 runs) |
| Kernel tests, debug + overflow checks | `rustc --edition 2024 --test -C debug-assertions=on -C overflow-checks=on .../dynamics370/mod.rs` | 47 passed, 0 failed, 0 ignored |
| Kernel tests, release | same, `-C opt-level=3` | 47 passed, 0 failed, 0 ignored |
| Kernel allocation guard | `scripts/dynamics370/rt_guard.rs`, release, filter `rt::` | 6 passed (5 devices × 4 rates, 1 s each, controls moving every 64 frames, meters, `reset`, GATE state copy; plus a self-test proving the counter fails on an allocation) |
| Source headers | `python3 scripts/check-license-compliance.py` | Passed |
| Script fixtures | `python3 -m unittest discover -s scripts/tests` | 25 passed |
| Whitespace | `git diff --check c355e82..HEAD` | Passed |
| Workspace fmt / Clippy / tests / release `rt_no_alloc` / cargo-deny | CI commands in the handover | **NOT RUN.** No workspace file changed, so they would test the base. They become mandatory at integration. |
| Guard tests in brief (`effect_parameter_ids_keep_the_existing_stable_mapping`, etc.) | brief's list | **NOT RUN**: integration rows |
| GitHub Actions on exact head | — | **NOT RUN**: no PR could be opened (section 6) |
| App launch / UI | — | Not tested (no UI change) |
| Audio output / listening | — | Not tested. No listening claim of any kind. |

### Acceptance matrix (kernel scope)

Rates are 44.1, 48, 88.2 and 96 kHz (every rate `driver.rs` accepts) unless stated. Values from `characterise` in the log.

| Row | Expected | Measured | State | Test |
| --- | --- | --- | --- | --- |
| GATE release click | max adjacent-sample step ≤ 0.001 (−60 dBFS) on a 0 dBFS DC carrier, key 1 kHz −6 dBFS off, and gate reaches the floor | release 25 ms: 0.000907 (−60.9 dBFS) at 44.1k, 0.000833 at 48k, 0.000453 at 88.2k, 0.000417 at 96k; release 150 ms: ≤ 0.000151; final gain 0 in all 8 cases; instant close measured > 0.5 (test discriminates) | PASS (kernel) | `gate_key_release_no_step_above_minus_60_db` |
| GATE hysteresis / hold | stays in state between `T−H` and `T`; open for exactly the hold frames; re-trigger inside hold | as expected at all rates | PASS (kernel) | `hysteresis_keeps_...`, `hold_keeps_...` |
| GATE keyed | opens/closes on key bursts, not input; open/closed energy ratio > 100 (20 dB) | > 100; self-keyed pad stays open | PASS (kernel, key level supplied directly) | `keyed_gate_opens_and_closes_with_the_key_not_the_input` |
| GATE impulse / mix 0 | impulse at `round(ms·fs/1000)` frames for 0/1/2.5/5 ms and mix 0/0.5/1; mix 0 = delayed dry bit-exact | exact frame; bit-exact | PASS (kernel) | `lookahead_delays_...`, `mix_zero_is_...` |
| TRANSIENT neutral | 0/0 returns input bit-exact | bit-exact on hits + noise, all rates | PASS (kernel) | `neutral_controls_return_the_input_bit_exact` |
| TRANSIENT attack | onset (0–5 ms) up > 6 dB, steady tail moves < 0.5 dB | +100 %: onset +11.99 dB, tail +0.03 dB; −100 %: onset −11.89 dB, tail −0.01 dB | PASS (kernel) | `attack_boost_raises_...` |
| TRANSIENT sustain | +50 % moves tail +6 dB, onset < 3 dB | tail +5.99 dB, onset +0.02 dB | PASS (kernel) | `sustain_changes_...` |
| TRANSIENT stereo / silence / bad values | one linked gain; silence stays 0; bounded ≤ 4·x | as expected | PASS (kernel) | three tests |
| GLUE static curve | DC level matches knee curve within 0.001 dB for 2/4/10 and 4 levels; hand points exact | exact; 100 Hz sine: 6.990/10.484/12.581 dB vs static 6.990/10.485/12.581 | PASS (kernel) | `static_curve_...`, `steady_level_...`, `steady_sine_...` |
| GLUE ballistics | 63.2 % after attack, 36.8 % after release, ±0.01 | within ±0.01 at all rates | PASS (kernel) | `attack_and_release_follow_their_time_constants` |
| GLUE mix / clip / stereo | mix 0 bit-exact dry; 0.5 = average; clip continuous, monotonic, ≤ 1; image fixed | as expected | PASS (kernel) | four tests |
| MULTIBAND reconstruction | unity within ±0.1 dB over 94 frequencies incl. ±1/2 octave around both crossovers, three crossover pairs | worst 0.056 dB (44.1k, 40/400 Hz); this is window error of the RMS measurement, see next row | PASS (kernel) | `multiband_reconstructs_within_point_one_db` |
| MULTIBAND phase-aware recombination | output equals the analytic all-pass cascade `AP(f1)·AP(f2)` sample by sample, and is **not** a dry null | max error < 1e-4 at 5 frequencies × 4 rates; dry difference > 0.01 | PASS (kernel) | `unity_output_is_the_allpass_cascade_not_a_sample_null` |
| MULTIBAND isolation / solo / curves | solo passes its band within 0.5 dB, others < −30 dB; mid compression leaves low/high within 0.2 dB; 6 hand curve points | as expected | PASS (kernel) | three tests |
| MULTIBAND moves | crossover glides and solo changes: max step < 1.5 × the sine's own max slope | as expected at all rates | PASS (kernel) | `crossover_and_solo_moves_do_not_click` |
| DE-ESS selectivity | 300 Hz retained within 0.1 dB; 7 kHz reduced per LR4 oracle within 0.3 dB | 300 Hz −0.000 dB; reduction 17.1–17.2 dB (static 18); 7 kHz −13.2 to −13.8 dB | PASS (kernel) | `reduces_the_sibilant_band_and_retains_the_low_band` |
| DE-ESS listen / range / endpoints | listen = HP4 band only (300 Hz < −60 dB); range follows oracle; 2/12 kHz clamps; sweep smooth | listen 300 Hz at −102 to −103 dBFS | PASS (kernel) | three tests |
| All: reset, instances, NaN/inf, extremes | reset = fresh bit-exact; no bleed; recovers next sample; finite | as expected | PASS (kernel) | per-device tests |
| All: nonuniform blocks and tails | identical frames for block sizes 1/64/128/333/512 cycling vs one stream | identical | PASS (kernel) | `nonuniform_blocks_and_tails_...` |
| Kernel allocation | 0 allocations on the processing thread | 0 | PASS (kernel only; not host callback proof) | `rt_guard.rs` |
| `dynamics_latency_aligned_on_bypass_and_export` | real graph + export fixtures | — | PENDING (integration) | not written |
| Product `rt_no_alloc` per effect | moving parameters, graph playback | — | PENDING (integration) | not written |
| Saved state round-trip, old fixtures, automation, undo, presets, racks | approved saved shape | — | BLOCKED on owner saved-shape decision | — |
| UI faces, key/listen, band display | design skill spec cards, screenshots | — | PENDING (integration) | — |
| Owner listening (keyed pad, drum group) | Johnny | — | PENDING (owner) | — |

### CPU per instance (release, this VM)

10 s of programme material × 3 repetitions, every control moving at block edges, wall time per block. CPU time in a tight loop, not real-time deadline evidence; the VM is shared, so maxima include host preemption. No acceptance threshold is claimed.

| Device | Rate | Block | Median ns/block | p99 ns/block | Max ns/block | Median ns/frame | Median share of block budget |
| --- | --- | --- | --- | --- | --- | --- | --- |
| GATE (5 ms lookahead) | 48 000 | 128 | 1 480 | 2 529 | 320 194 | 11.6 | 0.056 % |
| TRANSIENT | 48 000 | 128 | 2 027 | 3 151 | 205 818 | 15.8 | 0.076 % |
| GLUE (clip on) | 48 000 | 128 | 2 783 | 5 692 | 60 617 | 21.7 | 0.104 % |
| MULTIBAND (moving crossovers) | 48 000 | 128 | 18 212 | 31 111 | 854 125 | 142.3 | 0.683 % |
| DE-ESS (moving frequency) | 48 000 | 128 | 7 365 | 16 576 | 82 692 | 57.5 | 0.276 % |
| GATE | 96 000 | 512 | 5 422 | 9 301 | 68 138 | 10.6 | 0.102 % |
| TRANSIENT | 96 000 | 512 | 7 933 | 17 276 | 127 620 | 15.5 | 0.149 % |
| GLUE | 96 000 | 512 | 10 540 | 21 608 | 35 238 | 20.6 | 0.198 % |
| MULTIBAND | 96 000 | 512 | 72 704 | 97 208 | 640 604 | 142.0 | 1.363 % |
| DE-ESS | 96 000 | 512 | 29 175 | 43 703 | 414 809 | 57.0 | 0.547 % |

The full 20-row table (48/96 kHz × 128/512) is in the log.

## 4. Known issues and limitations

- **Kernel only.** No device can be inserted, heard, saved, automated or seen in Rusty yet.
- GATE release floor is 25 ms; a faster one-pole release cannot meet the −60 dBFS criterion at 44.1 kHz. Owner decision (contract 7.2).
- GATE lookahead is structural: changing it needs a rack prepare (rebuild), like LIMITER. Bypass removes the unit and changes PDC, as LIMITER does today.
- MULTIBAND and DE-ESS at neutral are all-pass, not sample nulls (magnitude flat, phase shifted). Dry null is only by removing the unit.
- DE-ESS: with a 4 kHz split, a 7 kHz sibilant is reduced about 4 dB less than the band reduction because the LR4 low band still carries some 7 kHz (oracle-checked). Inherent to split-band de-essing.
- TRANSIENT "split mode" interpretation and DE-ESS fixed 4:1/0.5/60 ms are proposals (contract 7.3, 7.4).
- MULTIBAND upward compression can raise a quiet band's noise by up to +24 dB plus band gain; bounded, documented.
- `effect_params` reuse of existing slots with per-kind ranges and 23 new slots for MULTIBAND are proposals only; no IDs allocated.
- Self-review only. The handover requires independent review; none has happened.

## 5. What remains: next priorities

- **P0 (owner):** decide the saved shape (five kinds + `dynamics` payload, contract 5.1) and the 370 integration lane.
- **P0 (integration agent, after clearance):** refresh `upstream/main`, re-run `scripts/dynamics370/run-kernel-checks.sh`, then land contract section 5 steps 1–6 in order. Acceptance: workspace CI gates green on the exact head; new `rt_no_alloc` guards for all five units with moving parameters; `dynamics_latency_aligned_on_bypass_and_export` measures GATE impulse positions on live and offline render with lookahead 0/5 ms, bypass and mix 0.
- **P1:** UI faces per the design skill (MULTIBAND needs pages); key/listen state shown truthfully; real app screenshots.
- **P2:** owner listening: GATE keyed from kick on a pad, TRANSIENT on a drum group.

## 6. Git state and deliverables

- Base: `c355e82ce14a8a4e624191b00f0dd89acfac9541`, tree `caa78040e82f351a60e22202995b41361a9e4ef2`. `361a427527ef905764b81bfa0a84129727bc397f` (270) and `c355e82` are ancestors. `upstream/main` had not moved at pickup.
- Tested head: `ec5a064374a1b374008068d041c091f1915b6361`, tree `7dc82838119aac44835d4a4b86e559df7b04d4e2`. The commit adding this report changes only this file.
- Branch: `contrib/370-dynamics` in the sandbox clone. Committed: yes, 9 commits (slice 0, amendments, slices 1–5, harness, state copy) plus this report.
- **Pushed: no. PR: none.** This session had no linked GitHub account, the environment's GitHub token was invalid, and no fork exists for the contributor here. Per handover section 6 the fallback is a patch series: `Rusty-370.patch` (`git format-patch --stdout c355e82..HEAD`). Apply with `git am Rusty-370.patch` on `c355e82` or newer.
- Untouched shared paths: `effects.rs`, `graph.rs`, `graph_pdc.rs`, native registry, `daw-core` params/model/migrate/preset, project fixtures, `rt_no_alloc.rs`, all of `daw-ui`. Overlap with #141 and #165: none (no shared file touched).
- Secret/privacy checks: no tokens, credentials, personal paths or private data in commits; commit identity is a generic contributor name.
- Writer exit status: harness `run-kernel-checks.sh` exit 0 on the tested head.

## 7. Next-agent handoff

Read the contract first, then `mod.rs`. Reproduce from a clean checkout of this branch with `scripts/dynamics370/run-kernel-checks.sh` (about 45 s on 2 vCPU; `--no-bench` skips the CPU table). Do not change kernel tolerances to make integration green; if an engine type forces a change, amend the contract first. The integration map is contract section 5; `Compressor::coefficient` and the KEY hold constants are duplicated in `common.rs` by design so the kernels stay dependency-free, and should be deduplicated when `effects.rs` is opened. No `AGENTS.md` or `README.md` update was made because integration is held; the coordinator records this in the ledger.
