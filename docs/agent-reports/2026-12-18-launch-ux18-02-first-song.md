# Rustie Agent Report: 2026-12-18 / UX18-02 first song

> **History** — The initial OpenCode run below predates the review repairs. The newer Codex checks are listed separately.
> **Workspace:** `/home/johnny/.codex/worktrees/ux18-02-first-song/Rustie` (branch `launch/ux18-02-first-song`, base `ad0d2793309aaa1d3b1892c0f355328f3df527b5`)
> **Agent and date:** OpenCode · SubQ Savant 1.4 Free · 18 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Empty launch and explicit demo | `crates/daw-ui/src/studio.rs`, `crates/daw-ui/src/studio_boot.rs`, `crates/daw-ui/src/main.rs` | `empty_project()` is the one ordinary project (no tracks, clips or notes; Master stays). The demo is `demo_project()` and opens only through File → open demo song or `--demo`. A default template selected in Settings → General still opens at launch. | Working |
| New Project | `crates/daw-ui/src/studio_views.rs`, `crates/daw-ui/src/studio_persistence.rs`, `crates/daw-ui/src/studio.rs` | First File entry plus Ctrl+N (also with the computer MIDI keyboard on). Save / Discard / Cancel prompt for unsaved work; a failed or cancelled save keeps the project and autosave; a take blocks the switch. A successful switch stops transport, resets undo/redo, file identity, dirty state, selection, gestures, background search, the plug-in render receiver (its result can never be added to the new project) and meters, then writes its own recovery lock. | Working |
| Loading window | `crates/daw-ui/src/studio_boot.rs`, `crates/daw-ui/src/main.rs` | A failed audio stage now offers SETTINGS beside RETRY and CONTINUE; SETTINGS opens the editor on Audio → Devices. Startup timings append to `~/.cache/rusty/startup.log` (cold/warm profile, process → splash → handoff, first delivered input, no busy cursor is ever set). | Working |
| Hover channel selection | `crates/daw-ui/src/studio_views.rs` | Pointer over an Arrangement row selects that channel, mapped by whole row (no widget-to-widget flicker). Suppressed during any pointer-down drag, resize, take, menu/pop-up, text entry, rename, modal or floating window. | Working |
| First MIDI clip | `crates/daw-ui/src/studio_views.rs`, `crates/daw-ui/src/studio_clip_management.rs` | Double-click on empty MIDI lane space creates one empty one-bar clip in the local meter at the snapped tick, selects it, marks the document dirty and opens the Piano Roll. The first click's seek is put back by the double-click, so the gesture creates without retiming. It never overwrites or truncates: an occupied bar is refused with the conflicting clip and next free bar named. One history step; the clip can be trimmed, deleted, recreated and filled with notes. | Working |
| Tests | `crates/daw-ui/src/studio_first_song_tests.rs` (new, included from `studio.rs`) | Focused coverage includes empty launch/master, demo identity, empty Arrangement and Session render, New Project reset and take guard, pending/failed save, 4/4 · 3/4 · 7/8 lengths, meter boundary, snap on/off, collision refusal, clip lifecycle, Ctrl+N under computer MIDI keys, empty save/reopen/template, real double-click and hover/drag frames. | Working |

No schema, dependency or licence change. Existing project files, recovery, templates and settings are preserved.

## 2. Current state and real screenshots

Captured from the compiled app under Xvfb/X11 in private HOME profiles (no system audio or desktop files touched; the audio backend was set to JACK, which was unavailable, so no device was grabbed):

- `evidence/02/boot-audio-failure-wide.png` — 420 x 140 loading window, AUDIO ENGINE FAILED, with SETTINGS / RETRY / CONTINUE.
- `evidence/02/main-empty-settings-wide.png` — after SETTINGS: empty editor (00 TRK · 00 CLP, Master available, Untitled), Settings on Devices, audio error in the footer.
- `evidence/02/new-project-prompt-wide.png` — one MIDI track added, File → new project shows “unsaved changes · save / discard / cancel”.
- `evidence/02/empty-narrow-with-recovery.png` — 1000 x 700 narrow layout with the empty Arrangement and the preserved crash-recovery window from an earlier killed run.

Measured startup (`evidence/02/startup-interaction.log` and the warm run): splash painted 70–104 ms after process start on cold profiles, 85 ms warm. Handoff time in this environment is operator-paced because the unavailable audio device needs CONTINUE; no audio latency is claimed.

## 3. Verification

The initial results below belong to the OpenCode candidate. On the subsequent merged-base candidate `27b816b`, 34 focused tests passed. The full workspace with a private ALSA null device passed 1,872 tests with 52 ignored. The release allocation guard passed 78 with one ignored. Cold and warm X11 launches matched nine interaction captures each. A private save reopened through `--project` without changing the saved bytes.

The 37 focused tests at `69489a9` covered template switching during recording and unsaved edits, stale rename drafts, delayed seeks after unrelated clicks and clip-creation retries. Splash text bounds were checked by source inspection. The subsequent repair also tests a pending render during a template switch and guards Open and Recover during MIDI capture. See the PR checks for the final candidate.

### Initial OpenCode results

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `$PLAN/rusty-cargo +1.97.0 fmt --all -- --check` | Passed |
| Clippy | `$PLAN/rusty-cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Workspace tests | `RUST_MIN_STACK=16777216 xvfb-run -a $PLAN/rusty-cargo +1.97.0 test --workspace --locked` | 1,852 passed / 0 failed / 52 ignored (daw-ui: 824 passed / 35 ignored). `RUST_MIN_STACK` is the repository's documented requirement for deep UI test stacks. |
| Release allocation guard | `$PLAN/rusty-cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 78 passed / 0 failed / 1 ignored |
| Scripts | `python3 -m unittest discover -s scripts/tests -v` | 25 tests, OK |
| Licence / notices | `python3 scripts/check-license-compliance.py`; `python3 scripts/generate-third-party-notices.py --check` | Both passed; no manifest change |
| Release build | `$PLAN/rusty-cargo +1.97.0 build --release -p daw-ui --locked` | Passed |
| Diff hygiene | `git diff --check` | Passed |
| App launch/UI | Private-profile Xvfb runs described above | Verified: empty Arrangement, narrow layout, boot failure keys, SETTINGS handoff, New Project prompt |
| Audio output | No physical device was opened or heard | Not tested; owner acceptance remains open |
| Regression | Initial `first_song_tests` and the full daw-ui suite | Passed |

## 4. Known issues and limitations

- The demo is now explicit; anyone used to the starter song on launch will see an empty project. That is the requested behaviour.
- Save from the New Project prompt uses the native file picker and then the asynchronous save; the transition waits for the real save result.
- Double-click refuses an occupied bar rather than moving the neighbouring clip.
- Hover selection is Arrangement-only and intentionally inert during any active edit.
- Startup handoff timing could not be measured without an operator click on this machine's unavailable audio device; only splash latency is a natural measurement here.
- The existing deep-stack tests need `RUST_MIN_STACK=16777216`; this predates the change.
- Physical listening, hardware input and the owner's installed check remain owner gates.

## 5. What remains: next priorities

1. **P0 owner installed check:** clean profile → first usable empty editor → add MIDI track → create and resize a one-bar clip → add a note → reopen → cancel New → confirm New → check the audio route status from UX18-01 is visible.
2. **P1 review:** independent read-only review of this PR, then CI follow-through.
3. **P2 physical:** real audio output and listening on the AIR 192|6; not claimed here.

## 6. Git state and deliverables

- Branch and HEAD: `launch/ux18-02-first-song`, based on `ad0d2793309aaa1d3b1892c0f355328f3df527b5`; exact candidate head and tree are recorded in the PR and the launch handoff.
- Committed: after this report, in scoped commits. Pushed: to `origin/launch/ux18-02-first-song`. Draft PR against `main`.
- Changed files: `crates/daw-ui/src/main.rs`, `studio.rs`, `studio_boot.rs`, `studio_clip_management.rs`, `studio_persistence.rs`, `studio_settings.rs`, `studio_views.rs`, new `studio_first_song_tests.rs`, plus docs (`FEATURE_MATRIX.md`, `KNOWN_LIMITATIONS.md`, `CHANGELOG.md`, `AGENTS.md`, this report).
- Evidence: `evidence/02/` beside the launch brief (screenshots, test logs, startup log).
- Secret/privacy checks: private HOME profiles, no user project or media opened, no credentials or machine logs included.

## 7. Next-agent handoff

Read `02-first-song.md` Resume handoff, this report and `evidence/02/`. Reproduce with `RUST_MIN_STACK=16777216 xvfb-run -a <rusty-cargo> +1.97.0 test -p daw-ui first_song_tests --locked`. The independent reviewer should focus on the New Project transition (save race, read-only, template instance, lock ownership) and the double-click creation's history and collision behavior. Do not merge or install from this writer.
