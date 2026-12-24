# Rustie Agent Report: 2026-12-24 / Queue 18 ordinary preview-rate compatibility

> **Status:** Test-only positive renderer qualification; no product defect reproduced. Latest focused tests, production compilation and strict lint passed. Hosted draft-head checks remain pending.
> **Workspace:** Isolated checkout of main `9d7dd8966c3afd50864911b1b7b9f5c80a6419be`.
> **Agent and date:** Codex, 2026-12-24 UTC.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Regression | `crates/daw-engine/src/preview_render.rs` | Extend existing `preview_accepts_twenty_byte_pcm_format_chunk`, +62/−26 test-only, with ordinary 44.1/48/96 kHz input to 48 kHz renderer compatibility conversion | Passed |
| Report | This file | Record positive evidence separately from Q18 catalogue and listening | Added |

The original two mono nonmusical PCM sample bytes `[0,64,0,192]` are unchanged. Only the source and byte-rate metadata vary. The existing disposable unit-test write/decode path is reused; each temp file is removed before assertions or unwrapping the decode result. No production code, parser, resampler, fixture sample values, content pack or audio assets changed. No files persisted or delivered as audio.

## 2. Current state and real screenshots

This numeric unit test exercises the actual `decode_preview_source` compatibility path: the ordinary decoder rejects the original 20-byte PCM-format header at all three ordinary rates, then the renderer fallback succeeds. All returned stereo frames are finite with equal channels and start frame zero; the same-rate original positive/negative checks still pass.

| Source → target | Actual frames | Absolute channel peak |
| --- | ---: | ---: |
| 44.1 → 48 kHz | 3 | 0.49666578 |
| 48 → 48 kHz (control) | 2 | 0.5 |
| 96 → 48 kHz | 1 | 0.08918014 |

No desktop screenshot, actual factory patch, installed preview, audio output or owner listening was tested. The direct-decoder rejection assertion pins current compatibility-path coverage; if a future ordinary decoder supports this format, update or retire the fallback case rather than preserving rejection as a user-facing requirement.

## 3. Verification

| Check | Exact procedure | Observed result |
| --- | --- | --- |
| Initial positive regression | `cargo test --offline --locked -p daw-engine --lib preview_accepts_twenty_byte_pcm_format_chunk -- --nocapture --test-threads=1` on `03829e5329ccc3ce2693deec827aabb6a718822d` | 1 passed / 0 failed / 0 ignored / 641 filtered; all three rate cases and original control passed |
| Latest chart-only base | Main `13448c3d8a3094aff84bb124416da1f647bd99c5` after #309; exact source blob unchanged | Same focused unit 1 passed / 0 failed / 0 ignored / 641 filtered; identical recorded values |
| UI-only merge base | Main `a668ee1db34ab897ded6c483877de235172311f6` after #312 and #310; engine tree and Cargo.lock unchanged | Same focused unit 1 passed / 0 failed / 0 ignored / 641 filtered; identical recorded values |
| Current engine merge base | Main `9d7dd8966c3afd50864911b1b7b9f5c80a6419be` after #305; graph/effects changed, preview/decoder/multisample blobs and Cargo.lock unchanged, so engine test rebuilt | 1 passed / 0 failed / 0 ignored / 645 filtered; identical recorded values |
| Existing normalization control | `cargo test --offline --locked -p daw-engine --lib preview_render::tests::normalization_hits_minus_six_and_rejects_silence -- --exact --nocapture --test-threads=1` | 1 passed / 0 failed / 0 ignored on each of the three newer bases, including the rebuilt engine |
| Production compilation | `cargo check --offline --locked -p daw-engine --lib` | Passed on all three newer bases, including the rebuilt engine |
| Strict Clippy | `cargo clippy --offline --locked -p daw-engine --all-targets -- -D warnings` | Passed on all three newer bases, including the rebuilt engine; no other tests executed |
| Format, layout, licence, diff | Pinned Rust 1.97.0 formatter, source layout, license compliance, `git diff --check` | Passed on initial and all newer bases |

## 4. Known issues and limitations

This is ordinary positive fallback-rate coverage only, not a malformed-input, fuzz or complete renderer qualification matrix. No hostile-input tests, audio encoding, content downloads, pack reconstruction, factory preview regeneration or private catalogue access was run. Existing #241 package evidence and #303 shared guard remain distinct. The actual recorded-candidate D-RI6 matrix, exact authorized content, complete installed preview catalogue and physical listening remain open; the full private Q18 brief is unavailable. No score or owner acceptance inferred.

## 5. What remains: next priorities

- P0: Exact draft-head hosted tests and independent review, with any findings resolved. Retain the original 48 kHz control and three ordinary compatibility cases.
- P1: On an authorized existing content copy and matched app/worker, qualify the accepted preview package and actual documented per-patch matrix after recovering its thresholds; owner listening remains separate.

## 6. Git state and deliverables

Local test/report only, latest tested engine source base `9d7dd8966c3afd50864911b1b7b9f5c80a6419be`. No production modifications, new audio assets, credentials, workstation details or user project data. No owner install, merge or auto-merge.

## 7. Next-agent handoff

Keep this narrow test/report scope. Do not duplicate #241/#303 or promote the catalogue from two synthetic samples. Revalidate exact current hosted integration on a draft head; no 75% or owner claim from this isolated regression.
