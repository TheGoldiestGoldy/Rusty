<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Plug-in editor, transport and IPC follow-up · 7 December 2026

The retained `launch/03a-integration` branch now includes upstream `5490bf4`, a project-switch editor fix and a transport timestamp fix. Briefs 110, 120 and 130 remain partial. Codex performed this owner-requested follow-up. Subscription allowance and resets were unavailable.

## What I implemented

- Merged `origin/main` into the topic branch at `df5cfcf`. The conflict resolution kept both changelog histories, retained the required Xvfb tests alongside the upstream MP3 build dependency, and regenerated the third-party notices and dependency inventory from the combined lockfile.
- `6e96ec9` clears editor-open wishes on project installation and queues close commands for old workers whose windows are open or opening. The graph can keep old workers alive while the audio device stays warm. A regression test installs two projects with identical track and insert IDs.
- `99a2d92` sets transport at each insert's 128-frame worker block boundary and latches it when that block starts. The engine regression exercises uneven callbacks, a mid-block loop wrap and a seek across a tempo change. It checks project frames, beat position, tempo, loop state, meter and bar start.

## Current state

The pinned release build opened Rusty’s 1540×940 main window under Xvfb and displayed `99a2d9294151` in its native title. The CLAP worker opened and closed its X11 editor 20 times under Xvfb. The project-switch regression exercised `Studio::install_project` headlessly. No physical audio or owner listening was exercised.

## Verification

| Check | Result |
| --- | --- |
| Two new regressions before repair | The project-switch test kept the old wish. The first worker block reported frame `1037` for audio starting at `1000`. Both passed after repair. |
| `cargo +1.97.0 fmt --all -- --check` and `git diff --check` | Passed. |
| `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed. |
| `RUSTY_REQUIRE_X11_TEST=1 cargo +1.97.0 test --workspace --locked` | 941 passed, 27 ignored. Includes 15 plug-in host tests and 8 shared-memory ring tests. |
| `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 47 passed. |
| `cargo +1.97.0 build --release --locked -p daw-ui -p daw-plugin-host` | Passed for the combined source tree. A rebuild with `RUSTY_BUILD_REVISION=99a2d9294151` produced the same revision in `daw-ui --version`. |
| `python3 scripts/generate-third-party-notices.py --check`, `python3 scripts/check-license-compliance.py`, `python3 -m unittest discover -s scripts/tests` | Passed, including 25 compliance fixtures. |
| Installed LSP CLAP fixture via the workspace UI test executable with `--ignored --test-threads=1 --nocapture real_lsp_` | 4 passed. Export and 48 kHz paced playback samples matched exactly after compensating for 512 frames. This fixture uses fixed latency. |
| Existing held-attach VST3 scratch fixtures against the updated worker, with the current 80-byte transport header | Dual- and single-component effects and instruments each substituted 4/4 blocks. Zero replies were late at the 512-frame deadline. Wet output was present before attach and recovered after release. These four tests deliberately failed their wet-playback assertions. |

## Known issues

- **110.** `vst3-host` 0.11.1 still puts the processor, controller, view and state behind one plug-in object. VST3 editor attachment substitutes dry effect audio or silent instrument audio. Controller/state thread affinity, real VST3 editor cycling and CLAP self-close acknowledgement also remain open. The simple stopped CLAP state-capture smoke passed. Delayed state replies, request correlation and save/reopen with a gated fixture remain unqualified.
- **120.** The worker header carries transport, including the opening meter and block-start timing. Dynamic latency/tail callbacks, PDC re-padding during playback, state-dirty/rescan/flush support and end-to-end tempo-sensitive plug-in tests remain open. The header regression observes the worker input ring. The LSP comparison checks PCM with a fixed-latency plug-in.
- **130.** #69 worker adoption and #80 CLAP shared memory are in the candidate's main ancestry. The CLAP ring uses three stereo 128-frame slots and validates the region's version, rate and layout, with an 80-byte transport header in each input slot. The subprocess test verifies that the worker publishes PCM before a large state reply. The parent bridge can still wait for control payloads before forwarding PCM. VST3 audio still uses pipes. Both-format IPC, shutdown and retention soak remain open.

## Next priorities

Use the existing staged VST3 fixture to test a split-capable host boundary after the outstanding host-source decision. Keep controller state and editor calls on their owning thread. In parallel where ownership allows, test gated CLAP state and parameter work through the actual parent bridge over shared memory and pipe fallback. The dynamic latency subtask needs a plug-in that changes latency while it processes and a sample-aligned impulse reference.

## Git state

Tested source `99a2d92941511b63f5043d4b821c922793d78c90` contains the published #55 head `dd3ffcb` and `main` `5490bf4`. The pre-existing untracked `docs/agent-reports/2026-12-03-launch-03a-independent-resume.md` and the separate 03B/04B worktrees were preserved. Reports and local logs were checked separately from source. PR #55 remained open at `dd3ffcb`. Exact-head independent review, push, merge to main and installation are pending.

## Resume

Read the current manual handoffs for 110, 120 and 130. The remaining VST3 regression is the held-attach effect/instrument test, repeated with both component layouts. Count actual substitutions separately from replies after the deadline. The coordinator remains paused.
