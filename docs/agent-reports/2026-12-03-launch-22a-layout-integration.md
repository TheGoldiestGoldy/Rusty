# Rusty agent report: 2026-12-03 / launch 22a layout integration

> **Status:** Integrated with the layout changes; independent QA and owner listening remain open.
> **Agent:** OpenCode GPT-6.2 Sol, 2026-12-03.

## 1. What changed

Merged main at `2c3952309bdaefb60a034230d3857b8a62651ad2` (PR #59) into [PR #60](https://github.com/TheGoldiestGoldy/Rusty/pull/60). In `crates/daw-ui/src/studio_factory.rs`, Factory clicks select and audition, including on double-click, and insertion stays on the existing drag route. `studio_native_devices.rs` keeps selection highlighting while routing built-in device and preset clicks to the preview player. `studio_browser.rs` routes ordinary sample clicks through the named preview voice and keeps the existing drag payload and right-click shortcuts: **Open in Sampler**, **Slice to Drum Rack…**, and **Import to an audio track**. `CHANGELOG.md` and `docs/FEATURE_MATRIX.md` describe both sets of behavior.

## 2. Current state and screenshots

The exact release build opened under Xvfb/X11 at 1280×800. Local captures under `target/22a-gui/` show the Factory player, all three sample context-menu entries and Session view (`factory.png`, `sample-menu.png`, `session.png`). The app reported “audition needs a float output” in this environment. This verifies visible routing and menu availability; the drag placement check was automated, and the menu commands were not individually executed in the desktop smoke.

## 3. Verification

Tested source: `6d21f17ca64e804c90c0126961cb6ce3758a7a7c`.

| Check | Command | Result |
| --- | --- | --- |
| Format | `cargo +1.97.0 fmt --all -- --check` | Passed |
| Focused Factory tests | `cargo +1.97.0 test --locked -p daw-ui factory` | 12 passed |
| Workspace | `cargo +1.97.0 test --workspace --locked` | 699 passed, 0 failed, 16 ignored; prior #60 was 685 passed, main's prior independent run was 682 |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Realtime allocation | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 37 passed |
| Release build | `cargo +1.97.0 build --release --locked -p daw-ui`; `target/release/daw-ui --version` | Passed; `Rusty v0.1.0-dev (6d21f17ca64e)` |
| Compliance | `python3 -m unittest discover -s scripts/tests -v`; `python3 scripts/check-license-compliance.py`; `python3 scripts/generate-third-party-notices.py --check` | 19 Python tests passed; both guards passed |
| Dependency audit | `cargo-deny --locked check` (0.18.6) | Advisories, bans, licences, sources passed |
| Catalog | `render-previews --root /tmp/rusty-22a-catalog-e61kgocp --set all --yes --check` | 1,381 OK, 0 stale, 0 missing |
| Fixture replay | `render-previews --root "$PWD/target/22a-fixture-replay.yxA5hR" --set fixtures` (then normal rerun, `--force`, and `--check`) | 9 rendered, 9 skipped on rerun, forced output byte-identical by SHA-256, 9 OK on check. Decoded durations 2.8–4.8 s; peaks −6.78 to −5.50 dBFS. An older scratch fixture root had 7 stale fingerprints; the fresh run used the same fixture inputs. |
| Whitespace | `git diff --check origin/main...HEAD` | Passed relative to main; the imported layout audit already uses intentional Markdown hard breaks |

Workspace tests include Factory double-click non-insertion, sample decode error status, Library drag delivery, Session sample placement into an empty slot, and export/playback parity. Human listening and hardware behavior were not tested.

## 4. Known issues and limitations

Two 4/4 bars at 100 BPM take 4.8 seconds; this exceeds the separate 2–4-second target. The unusual Darbuka WAVs preview via the renderer fallback and still have a general import limitation. Preview packaging belongs to brief 28.

## 5. Remaining acceptance

Independent QA should verify the exact PR head and repeat the Library interactions in Arrangement and Session. Johnny should compare role-matched instrument and kit previews, listen for switching and stop behavior, and confirm drag placement and the sample context menu on his setup.

## 6. Git and evidence

Branch `launch/22a-factory-sound-previews`; the tested merge commit has #59's main merge and the prior #60 head `6f52c2538bbb430de6306151f460b381837ca3cb` as parents. This report is the only follow-up change. Local command logs are under `target/22a-integrated-*.log`. Captures use a demo project and a generated test WAV; they remain local because the in-app hover help includes a filesystem path. No catalog media or generated previews were committed.

## 7. Handoff

See the resume entry in `agents/22a-factory-sound-previews.md` in the launch plan. Leave #60 open until independent QA and Johnny's listening acceptance are recorded against the integrated build.
