# Rusty Agent Report: 2026-12-24 / Queue 15 native Flanger compensation

> **Status:** Review repair: bounded native ring ownership, mixed worker fade guard and performance evidence. Full hosted, review and owner testing remain open.
> **Workspace:** Original exact main `be560cc846775d83415d657f629e38dcde237f13`; review port to `0e70d192db5a7096aae6b022af214f0584bccb67` after #292/#302/#304. Original relevant graph/effects/test parent blobs unchanged; live worker implementation differs and is tested in the integrated mixed regression.
> **Agent and date:** Codex, 2026-12-24 UTC

## 1. What I implemented

Queue 15 is titled “Check 96 kHz compensation transitions”. The full private brief is unavailable. PR #222's dated review repair report explicitly left the native Flanger Through Zero transition when unaffected parallel compensation rises from 0 to 485 frames. The original single-path Flanger history repair is already present; this follows up only the competing audio-route history defect.

| Area | Exact files | Change |
| --- | --- | --- |
| Prepare bounded history | `crates/daw-engine/src/effects.rs`, `crates/daw-engine/src/graph.rs` | Compute mode-invariant min/max arrivals through actual audio route topology with the current Flanger latency removed from each node’s fixed declared latency, and reserve only competing audio-route PCM up to the largest opposing possible arrival minus this route’s minimum. Cap at existing graph delay bound. Zero-delay routes retain samples without extra nominal delay. No dynamic worker tap plan introduced. |
| Transfer history | `crates/daw-engine/src/graph.rs` | For compatible native-only reservations, move the warm ring to the active graph and copy only the retiree’s fixed-tap read horizon (≤256 frames per edge; zero for old zero delay). Incompatible capacity/topology copies the active target tap and a bounded one-reference dormant horizon rather than the whole reserve. Dynamic worker timing remains unchanged; mixed native/worker phase inheritance keeps one bounded Flanger-reference beyond both active taps to cover the structural shift. The 256-frame fade and restart path are unchanged. No callback allocation/free. |
| Numerical regression | `crates/daw-engine/tests/modulation_renders.rs` | Real graph replacement at 48/96 kHz, actual Flanger on the silent affected node, separate positive PCM sibling feeding the same master. Validate both declared route delays and exact per-frame blend against continuously run old/target references. Constant and varying PCM, reverse transition and preceding same-mode swap. No unrelated sounding signal can mask the sibling dropout. |
| Scope and RT guard | `crates/daw-engine/src/graph.rs`, `crates/daw-engine/tests/rt_no_alloc.rs` | Bound mode-invariant history only to competing inputs that can need a delay; no-Flanger, unaffected single-route and never-delayed affected edges stay unreserved. Dedicated `graph/native_compensation_tests.rs` tests ring pointer transfer, exact retired read horizon (partial/cold/warmed, 0/242/485 frames), reset and incompatible bound, plus opt-in timing. RT suite tests actual graph adoption/fades and mixed worker/native fade with no allocation/free. |

## 2. Current state and screenshots

The new scoped tests compare numerical in-memory PCM buffers; no audio file was produced or played by the scoped tests. The full existing suite uses its own disposable test fixtures. No desktop app or physical audio device was opened. No native screenshot or listening claim.

## 3. Verification

| Check | Exact procedure | Observed result |
| --- | --- | --- |
| Test-first | `cargo test --offline --locked -p daw-engine --test modulation_renders flanger_parallel_sibling -- --nocapture --test-threads=1` on current production before fix | 1 passed (reverse both rates), 3 intended failures. 96 kHz enable: fade max error 0.24902344, settled max error 0.25, 229 completely silent frames after fade. 48 kHz enable: fade error 0.23535156, settled error 0, no postfade zeros. Varying PCM after prior same-mode swap also failed at 48 kHz, fade error 0.24562836. |
| Scoped green | Same four tests after fix | 4/0/0; exact per-frame comparison including varying PCM after prior swap at both rates. |
| Bound | `cargo test --offline --locked -p daw-engine --lib flanger_swap_history_is_bounded_to_competing_audio_routes -- --nocapture --test-threads=1` | 1/0/0; at normal 96 kHz only competing edges reserve 485 samples, no worker taps, unrelated edge zero. |
| RT guard | `cargo test --offline --locked -p daw-engine --test rt_no_alloc native_flanger_parallel_compensation_swap -- --nocapture --test-threads=1` | 1/0/0; actual callbacks and retirement, 48/96 kHz, prior swap and both directions, no allocation/free. |
| Full engine, original #305 candidate | `cargo test --offline --locked -p daw-engine -- --test-threads=1` on `be560cc` before ownership review repair | 912 passed, 0 failed, 15 ignored across 31 test binaries/doc-tests; 633/0/10 unit, 89/0/1 full debug RT, existing dynamic worker, offline, hostile-media and modulation integration tests green. |
| Review ownership tests | Release `native_history_`, mode bound, 4 modulation cases on integrated `0e70d19` | 2/0, 1/0, 4/0. Ring ownership pointers, exact old fade horizon, partial PCM, reset, incompatible capacity and fixed mode bounds all green. |
| Mixed review red/green | Strict release `native_flanger_and_dynamic_worker_latency_adoption_never_allocates` on integrated `0e70d19` | Initial ownership candidate red: mixed fade minimum 0.0007324219 vs expected 0.1875. Bounded native-reference copy while inheriting worker timing green: fade/settled minimum 0.18750003, zero missed/no alloc. |
| Duplicate route review red/green | Exact published `e7baa73a` production, duplicate 0.5-gain sibling routes | Both intended tests failed: 96 kHz warm enable fade error 0.13278008 and settled error 0.13378906; 48 kHz cold enable first bad frame 114, fade error 0.12388134. Pair native reserved routes by their source/tap occurrence in stable route order, because gain precedes delay and ownership cannot transfer twice. All six numerical regressions now pass, including unequal 1/3 and 2/3 route gains, unique/duplicate, cold/warm, both rates/directions and prior compatible swap. Duplicate and mixed callback allocation guards pass. New unmatched occurrences have no prior ring of their own. |
| Final integrated release | `cargo test --offline --locked --release -p daw-engine --lib --test modulation_renders --test rt_no_alloc --test live_swap --test live_state --test parallel_render -- --test-threads=1` | 749/0/13 after duplicate repair: 635/0/11 unit, 6 live swap, 4 live state, 12/0/1 modulation, 2 parallel, 90/0/1 RT; mixed worker/native and duplicate guard included. |
| Production, strict lint | `cargo check --offline --locked -p daw-ui --bin daw-ui`, `cargo clippy --offline --locked -p daw-engine --all-targets -- -D warnings` | Both passed on integrated `0e70d19` final candidate. |
| Format, layout, licence | Pinned rustfmt, repo layout/licence checks, `git diff --check` | All passed on integrated `0e70d19` final candidate. |
| Release RT / full hosted / owner | Exact PR workflow and installed listening | Pending. |

## 4. Known issues and limitations

This covers existing enabled native Flanger normal/Through Zero mode changes on compatible competing audio routes with warmed history, and a tested mixed worker/native transition. New topology/capacity does not promise all dormant history; incompatible copy is deliberately bounded, while preserving the target active tap and one-reference near history. Adding an entirely new effect, cold/unseen history, isolated key/sidechain or hardware-output-only compensation, other native devices and untested simultaneous structural edits remain separate. Existing worker timing and the 256-frame fade remain intact. The original private Q15/owner qualification is unavailable; physical playback/listening and installed pair are separate.

### Release timing and memory investigation

The opt-in `q15_native_compensation_adoption_probe` validates project group ancestry, warms actual graph PCM, times direct `adopt_state_from` separately from 128-frame steady rendering, and repeats with dormant reserve removed only as a timing comparator. 96 kHz / 128 frames = 1.333 ms. This is one cloud host, not a hardware deadline guarantee. No timing threshold in CI.

| Topology | Original #305 reserve / direct adoption | Ownership transfer reserve / direct adoption | Steady render (ownership vs dormant-disabled median) |
| --- | --- | --- | --- |
| 16 tracks, 1 serial Flanger + 15 siblings | 62,080 B; same-mode 0.002–0.004 ms after a 0.288 ms outlier, toggle 0.002–0.005 ms | 58,200 B; 0.001–0.004 ms, toggle 0.001–0.003 ms | 0.083 / 0.081 ms |
| 32 tracks, 4 nodes × 2 Flangers + 28 siblings | 900,160 B; same-mode 0.032–0.097 ms, toggle 0.029–0.163 ms | 869,120 B; 0.003–0.006 ms, toggle 0.003–0.009 ms | 0.206 / 0.198 ms |
| High-end 128 tracks, 32 nodes × 8 Flangers + 96 siblings | 96,348,160 B; same-mode 12.02–12.33 ms, toggle 11.06–14.07 ms | 95,354,880 B; same-mode 0.060–0.061 ms after a 5.33 ms first outlier, toggle 0.062–0.137 ms | 2.990 / 3.049 ms |

The high-end graph's steady rendering was already over 1.333 ms without the reserve; this does not establish realtime operation at 128 frames on this artificial topology. The original bulk copy added a real 11–14 ms stall, versus the dormant-disabled comparator’s 0.042–0.078 ms; ownership removes that recurring copy, not all host scheduling outliers. The high-end reserve is still roughly 95 MB per graph (two graph buffers ≈191 MB during swap, other graph storage excluded). The copy for the retiring compatible native route is at most 256 frames/2,048 B; high-end reverse at most ~196 KiB for 96 such routes. Bound is reachable path-relative, not an absolute total for every possible nested/sent graph. Final exact opt-in repeat passed: high-end reserve 95,354,880 B, same-mode 0.042–0.125 ms, toggle 0.043–0.282 ms, steady median 3.088 ms versus 3.059 ms dormant-disabled. Ordinary and dense direct adoption ≤0.007 ms. The earlier 5.33 ms outlier remains disclosed. Separate mixed-worker actual callback probe after repair: normal median 0.118 ms, adoption callback 0.341 ms, zero worker misses, exact 0.1875 sibling level through fade and afterward. After duplicate occurrence repair, opt-in repeat also passed: ordinary ≤0.005 ms, dense ≤0.011 ms adoption; high-end same-mode 0.045–0.204 ms, toggle 0.047–0.129 ms, same 95,354,880 B retained. High-end steady median 3.936 ms vs 2.756 ms reserve-disabled in this run (both already beyond 1.333 ms). Mixed actual callback 0.444 ms, normal median 0.122 ms, exact sibling 0.18750003, zero missed/no alloc.

## 5. Next priorities

- Exact current-base hosted Rust checks, release RT allocation guard and independent review, then ordinary merge readiness.
- Owner checks the 96 kHz live native Flanger mode transition and unaffected parallel route audibility, and reverse/48 kHz controls on intended matched build.

## 6. Git state and deliverables

Separate Q15 isolated candidate, not an edit to any active Claude branch or prior Q14/Q13. No audio files, project schema/dependencies or shared engine restart code changed.

## 7. Next-agent handoff

Keep this scoped branch on the current reviewed head. Re-run the exact release mixed guard and opt-in timing probe after any graph/worker timing change; preserve the original first red and bounded ownership tests. Do not mark accepted from numerical checks or extend the patch to unrelated worker startup, cold history, sidechain-only or direct hardware paths.
