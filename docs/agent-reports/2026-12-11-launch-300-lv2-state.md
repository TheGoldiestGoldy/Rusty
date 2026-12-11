# Rustie Agent Report: 2026-12-11 / Launch 300 LV2 state, editors and export

> **Status:** Partial. State and export are IMPLEMENTED and locally TESTED; LV2 plug-in windows are not hosted (generic parameter card only). Committed as `a09f16d` on `launch/300-lv2-state` (PR #124); not yet REVIEWED, MERGED or INSTALLED.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/300-lv2-state`, branch `launch/300-lv2-state`, base `fb5c3b9516d7e3cb74f996d2f6c4c59207766a2d`.
> **Agent and date:** Claude Code (Sonnet 5.5), 2026-12-11.

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| State blob | `crates/daw-plugin-host/src/lv2_state.rs` (new), `lv2_host.rs` | `RLV3` blob: keys/types by URI (the 290 blob stored raw URIDs, which differ between processes), files carried inside the blob, control-port values saved by symbol; legacy `RLV2` still loads. Also fixed `urid_unmap`, which returned a non-NUL-terminated Rust string. | Working, tested |
| Project-local paths | `lv2_state.rs`, `lv2_sys.rs` | `state:mapPath`, `makePath`, `freePath` into a private 0700 scratch folder; escapes, links and special files refused before plug-in code loads | Working, tested |
| Offline export | `lv2_render.rs` (new), `main.rs`, `studio_live_plugins.rs`, `studio_plugin_render.rs` | Project export no longer refuses LV2; new `render-lv2-effect` / `render-lv2-midi` worker modes back the Plug-in clip render | Working, tested |
| Editor fallback | `studio_plugin_editors.rs` | LV2 insert opens the parameter card; status text no longer says "arrive with brief 300" | Working, tested (unit) |
| Fixtures | `tests/fixtures/05-lv2/filestate.c`, `rusty-test.lv2/*.ttl` | New file-state plug-in using makePath/mapPath | Test-only |
| Docs | `docs/LV2_HOSTING.md` (new), `docs/FEATURE_MATRIX.md` | Packaging, state format, limits, export | Docs |

Not done: `ui:X11UI` / external UI hosting (Suil is not installed or shipped; LSP declares X11UI on its plug-ins). The brief allows the generic card instead, and that is what ships. Hosting windows would need a new dependency or direct X11 hosting in the worker (a reviewed follow-up).

## 2. Current state / screenshots

No UI layout changed, so no screenshot. No GUI click-through was run.

## 3. Verification (tested head = uncommitted working tree on `fb5c3b9`)

| Check | Command | Result |
| --- | --- | --- |
| Red first | `cargo test -p daw-plugin-host --test lv2_fixture file_backed` before the code | failed as expected |
| Plug-in host | `rusty-cargo +1.97.0 test --locked -p daw-plugin-host` | 10 unit (4 state) + 15 LV2 integration pass |
| Product cold-reopen + parity | `... -p daw-ui lv2_` | pass: state saved through the control path, new worker restores gain 2.0, playback and export both equal 2x the reference tone |
| Real plug-ins (opt-in) | `RUSTY_PLUGIN_WORKER=<worker> ... -p daw-ui real_ -- --ignored` | LSP Compressor Stereo and x42-dpl Stereo: export vs playback worst difference 0, no fallback. The tone stays below both thresholds (peak 0.15), so this proves path parity, not compression. 6 unrelated Surge opt-in tests fail without their env vars |
| fmt / clippy | `fmt --all -- --check`; `clippy --workspace --all-targets --locked -- -D warnings` | pass |
| Workspace | `xvfb-run -a -e /dev/stderr rusty-cargo +1.97.0 test --workspace --locked` | 1254 passed, 0 failed, 39 ignored |
| RT guard | `test -p daw-engine --release --locked --test rt_no_alloc` | 57 passed (no audio-callback code changed) |
| Scripts / licences / notices / whitespace | `unittest discover -s scripts/tests`; `check-license-compliance.py`; `generate-third-party-notices.py --check`; `git diff --check` | 25 OK; pass; pass; pass |
| Crash / hang isolation | 290 tests still pass (crash kills only its worker; hang fixture) | pass |

Logs: `/home/johnny/.cache/rusty-build/brief300-logs/`. Storage 25.35 GB before, 26.69 GB after (budget 60 GB).

## 4. Known issues and honest limitations

- No LV2 window hosting (see above). OWNER-ACCEPTED: nothing. No speaker or listening test.
- Embedded state files share the 256 KiB native-state cap; a plug-in that stores large samples fails to save with an error. Raising it is an owner decision.
- Files a plug-in names outside the state folder are not portable and are not saved.
- `atom:URID` values are remapped; URIDs nested inside other atom objects are not.
- Atom output events, CV ports and `patch:writable` parameters are still not exposed (from 290).
- The 256 KiB cap and blob contents sit inside the existing opaque plugin-state field, so saved-project schema 11 is unchanged (optional, additive). Flagged for the owner to confirm; no change to 230's files.

## 5. What remains

1. Independent exact-head review (audio/plug-in isolation/persistence need it), then commit, PR, merge, install.
2. Owner pass: LSP/x42 effect on an audio track, instrument on a MIDI track, save/reopen, export-vs-playback by ear.
3. Optional follow-up: LV2 `ui:X11UI` hosting.

## 6. Git and files

Branch `launch/300-lv2-state`, base `fb5c3b9`, committed as `a09f16d` (PR #124). Review follow-ups below are in the working tree, uncommitted until authorised. Changed: `lv2_host.rs`, `lv2_sys.rs`, `main.rs`, `lv2_fixture.rs`, fixture ttl, `studio_live_plugins.rs`, `studio_plugin_editors.rs`, `studio_plugin_render.rs`, `FEATURE_MATRIX.md`. New: `lv2_state.rs`, `lv2_render.rs`, `filestate.c`, `docs/LV2_HOSTING.md`, this report.

## 7. Next agent

Review the diff, commit as one scoped PR (suggested title "Launch 300: LV2 state, project-local paths and offline export"), and rerun the gates on the combined tree.

## 8. Review follow-ups (gitar-bot, PR #124) · working tree, TESTED locally

1. Clip render tempo: `render-lv2-effect` takes an optional seventh argument (project tempo, 20-300, default 120) and the Plug-in clip render passes it; test `offline_effect_render_uses_the_project_tempo` (new `tempo.c` fixture, output = input x bpm/100) written red first (the seventh argument was rejected), now passes for 60, 200 and default 120, and refuses 5.
2. Leaked state folders: `StateDir::sweep_stale` removes only real directories named `rusty-lv2-state-<pid>-<n>` whose pid is gone, once per worker before creating a folder; test covers a dead pid (swept), a live pid, a foreign name, near-miss names and a stale-named symlink (not followed). `docs/LV2_HOSTING.md` now describes this.
Gates: plugin-host 11 unit + 16 LV2 integration pass; `daw-ui lv2_` 2 pass; fmt, clippy `-D warnings`, `git diff --check` pass. Full workspace not re-run.
