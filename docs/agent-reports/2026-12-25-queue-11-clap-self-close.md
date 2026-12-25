# Rusty agent report · 25 December 2026 · Queue 11 CLAP editor self-close

> Status: focused verification passed. This change adds regression coverage for existing host behavior.
> Base: `f757cd4b3b524ec6d264e2da03a547295e839dbd`.

## 1. What changed

| File | Change |
| --- | --- |
| `crates/daw-plugin-host/tests/fixtures/rusty-test-clap/src/lib.rs` | Adds two opt-in fixture paths for plug-in initiated close, with and without plug-in-side GUI destruction. Checks GUI destruction and recreation. |
| `crates/daw-plugin-host/tests/editor_window.rs` | Exercises both paths on paced audio, requiring one close notice, a successful editor reopen, exact nonzero fixture PCM and the original worker process. |

The embedded X11 editor can close before its map notification reaches the host. The fixture accepts one close report with or without a preceding open report. The initial assertion requiring an open report failed on the close-before-map sequence observed in a first run.

## 2. Observable behavior

Both self-close paths passed using a private Xvfb display. The CLAP editor reopened on the original worker. Returned PCM matched the fixture level of 0.25 during the paced exchanges. No production host code or interface changed.

## 3. Verification

| Check | Command or procedure | Observed result |
| --- | --- | --- |
| Focused host suite | `RUSTY_REQUIRE_X11_TEST=1 cargo +1.97.0 test --locked -p daw-plugin-host --test editor_window -- --test-threads=1` | 5 passed, 0 failed, 0 ignored. |
| Formatting | `rustfmt +1.97.0 --edition 2024 --check` on both Rust files | Passed. |
| Source layout | `python3 scripts/check-source-layout.py` | Passed. |
| Whitespace | `git diff --check` | Passed. |

A separate desktop comparison used the earlier installed app and worker `767eef5c396f`, a private 48 kHz Pulse sink, and saved 128 frames. The idle and bounded-load replays used the same saved project and transport commands with identical four-CPU affinity. LSP CLAP compressor and x42 LV2 Balance both appeared active. Their sampled fallback counters stayed at zero. The app logged 5 callback timing gaps in the idle run and 17 in the loaded run. Both compared captures contained nonzero audio. This comparison used a separate installed revision and does not establish a product code defect or a change in behavior from the fixture patch.

## 4. Limits

The desktop timing figures cover one run per arm. The actual callback frame range, audio matched to a bypass control, and hardware listening remain open. The new self-close regression uses an in-tree fixture and tests worker pipe transport. Production vendor editor gestures and large completed control transfers on the production bridge need separate qualification.

## 5. Next priorities

Check completion of large control payloads while the production bridge receives known wet PCM. For the timing observations, repeat the matched replay on the selected paired release candidate and record the actual callback buffer interval before attributing a gap to any component.

## 6. Git state and deliverables

The initial focused verification ran on the two changed test files above against the named base. No product build or installed revision was changed. Raw private run records and media are retained outside the repository. This report contains only the observed counts, revisions, and public test paths.

## 7. Handoff

Use the focused suite with Xvfb required when rechecking any change to the fixture. The app-only replay remains a separate installed qualification step. Judge its callback gap counter and the plug-in card fallback counters independently.
