# Rusty Agent Report: 19 December 2026 / UX18-03 toolbar, product boundary and streaming

> **Status:** Implemented. Toolbar, product-boundary and streaming changes are in source with focused tests; the full local gates passed. Physical listening and the installed desktop check remain separate.
> **Workspace:** isolated UX18-03 worktree on `launch/ux18-03-workspace`
> **Agent and date:** OpenCode writer (SubQ Savant 1.4 Free), 19 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Toolbar | `crates/daw-ui/src/studio_views.rs` | COUNT is spelled in full with its value (COUNT, COUNT 1/2/4) in a 68 px key; AUTO sits immediately beside it; PUNCH, CLICK, Loop and RE-EN keep their cells; the metrics gain `count_key`. | Working |
| Product boundary | `studio_plugin_manager.rs`, `studio_browser.rs`, `studio_settings.rs`, `studio_plugin_render.rs`, `studio_plugins_menu.rs` | A reversible visibility policy removes the separately installed Auto Natural bundle from the Library and plug-in pickers by default: an exact-identity predicate plus saved Show/Hide choices in their own `plugin-visibility.json`, while `plugin-policy.json` keeps its exact `[disabled, blocked]` shape. Canonical identities are resolved once per scan, so filtering a redraw does no filesystem I/O. | Working |
| Product content | `docs/PITCH.md`, `docs/DIFFERENTIATION.md`, `docs/ROADMAP.md`, `docs/README.md`, `docs/AUTONATURAL.md` | Removed product promotion, comparison and roadmap entries; kept dated history, verification, architecture notes and the external research snapshots with an owner-decision note. | Documentation |
| Streaming | `studio_media.rs`, `studio_media_tests.rs`, `crates/daw-engine/src/media/cache.rs`, `studio_settings_search.rs` | Removed the global Disk Streaming switch and its search entry; automatic long-file streaming stays the default; an older saved resident preference is still honoured; `RUSTIE_STREAMING=1` forces streaming for one run and the page shows the mode the loader actually uses. | Working |

No Auto Natural device, demo, menu, template, preset, manifest or installer entry exists in this repository; the only product references were documentation and the locally installed external bundle.

## 2. Current state and real screenshots

Captured from the compiled release app in a private Xvfb profile with synthetic plug-in fixtures (the real separate bundle is never loaded):

- Arrangement at 980, 1280 and 1920 px: COUNT in full (including COUNT 4 at the minimum width) with AUTO beside it and Loop in the ruler row.
- Session at 1540 px: COUNT AUTO ⟲ in one row, PUNCH CLICK below.
- Settings > Plug-ins in the disposable profile: `FOUND 55 PLUG-INS ... · 1 hidden in plug-ins > manager`.
- Settings > Audio: the media group shows only the budget picker and Audio RAM; no streaming switch.

The captures are private desktop evidence kept with the launch evidence, not published.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo +1.97.0 fmt --all -- --check` | Passed |
| Rust tests | `xvfb-run cargo +1.97.0 test --workspace --locked` (private null ALSA, no Pulse/JACK, `RUST_MIN_STACK=16777216`) | 1895 passed on the first head and 1896 passed on the repair head / 0 failed / 52 ignored across 39 binaries |
| Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Release | `cargo +1.97.0 build --release --locked -p daw-ui` | Passed |
| Realtime allocation | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 78 passed / 1 ignored |
| Scripts | `python3 -m unittest discover -s scripts/tests -v` | 25 passed |
| Licence / notices / whitespace | `check-license-compliance.py`, `generate-third-party-notices.py --check`, `git diff --check` | All passed |
| Long media | 60-minute reference reopen and full resident fallback comparison (ignored test, run explicitly) | Passed in 648.75 s; bit-identical PCM asserted by the test |
| Memory pressure | 512 MB budget demotion and alias reuse (ignored test, run explicitly) | Passed in 44.62 s |
| App launch/UI | Release app under Xvfb at 980/1280/1540/1920 with synthetic fixtures | Verified; COUNT 4 readable at 980 |
| Audio output | Physical AIR output and listening | Not tested |
| Regression | New toolbar, visibility, rollback, disposable-profile (symlinked HOME, late install), identity-cache, streaming-note and settings tests; existing seek, starvation, underflow and export-parity suites | Verified in the workspace run |

The 050 limits are retained: offline export still uses resident PCM, read-ahead rings and peaks stay outside the media budget, and sustained multi-track qualification plus owner listening remain pending. This brief does not claim to fix audio clicks.

## 4. Known issues and limitations

- Hidden-bundle identity is the exact canonical bundle path resolved at scan time. A bundle moved elsewhere appears again until it is hidden there, and the default predicate only matches the standard `~/.clap` location.
- With HOME unset, empty or relative, the home-relative plug-in folders are skipped instead of resolving against the working directory; `CLAP_PATH` and user folders still scan, and no default exclusion is invented.
- A project opened with an older saved resident streaming preference still loads resident by design; `RUSTIE_STREAMING=1` overrides it for one run, and the settings page states which mode the loader uses.
- The Session L-key behaviour noted by the H11 replay (L stayed off after pointer Off) is unchanged by this brief; the toolbar captures and tests compare existing behaviour rather than claiming a fix.
- The toolbar row is wider at some widths, so the OLED scene breakpoint moved from 1884 to a measured 1864 px; every old and new boundary width is asserted.
- Physical audio, listening and the installed desktop check remain with the owner.

## 5. What remains: next priorities

1. Owner listening and the installed desktop check at two widths (COUNT/AUTO and Loop, a clean Library search for both product names, Settings, and a long streamed clip reopen with controlled memory).
- P1: if a bundle is found through another CLAP root, hide it there too through the same manager action.

## 6. Git state and deliverables

- Branch and HEAD: `launch/ux18-03-workspace`, based on `4462a7d2d9453f0814f7a6084511f49adde68c14`; the tested head is recorded in the numbered handoff and pull request.
- Committed and pushed through the brief's workflow; no merge, installation or publication here.
- Changed files: the table in section 1, plus `docs/FEATURE_MATRIX.md`, `docs/KNOWN_LIMITATIONS.md`, `docs/AUDIO_ENGINE.md`, `CHANGELOG.md` and this report.
- Secret/privacy checks: no user project, profile, plug-in bundle or private audio was read or changed; captures and logs stay private.

## 7. Next-agent handoff

Read the numbered brief's latest Resume handoff and the PR. The hidden-bundle policy is in `studio_plugin_manager.rs`; toolbar geometry is in `TopBarMetrics` and the toolbar block in `studio_views.rs`; streaming mode display is `streaming_note` in `studio_media.rs`. Do not re-add a global streaming switch or point visibility at `plugin-policy.json`.
