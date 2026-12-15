# H04 gesture repair · 15 December 2026

## Implementation

- `crates/daw-ui/src/studio_views.rs`, `studio_channel_clipboard.rs` and `studio.rs` share Delete between the menu and keyboard. The visible label identifies notes, automation points or clips. An empty note selection keeps the note target disabled.
- `studio_piano_tools.rs` routes native and keyboard clipboard input once according to explicit focus. It reads arrow modifiers at press time. Moves and paste validate every clip before writing. Two incoming notes cannot share the same pitch and tick within one clip. Moving notes can reuse one another's vacated positions.
- `studio_clip_management.rs` gives a successful clip copy or cut a short system clipboard description, as note copies already do. This lets egui-winit forward Paste on a fresh display.

## Current state and screenshots

The private review directory is `ui-hardening-2026-12-14/evidence/H04-repair-20261215/` in the December 10 launch pack. Compare `baseline/menu/edit.png` and `baseline/menu/after.png` with the corresponding candidate files in `menu/`. The saved projects are the data checks. The H04 Resume records the tested revision and completed checks.

## Verification

On the isolated release at `db74ff95665b`, Edit → Delete removed the clip, hover redirected paste, held Alt+Right created a duplicate and quick Alt+Right moved the clip. Native Cut left an explicitly selected Arrangement clip untouched. The test-only patch produced 47 passes and six failures with `rusty-cargo +1.97.0 test --locked -p daw-ui piano_tool_tests`. The repaired source passed 54 tests, including a seventh regression covering Channel and Automation. Logs are `red`, `green` and `clipboard-green`. Use the dated draft and H04 Resume for subsequent full gates.

## Limitations

This pass changes editor input. It makes no audio, hardware, reduced-motion or timing claim. It does not repair duplicates in existing projects. The note and clip snapshots remain internal. Text on the OS clipboard alone cannot recreate them.

## Priorities

Obtain a fresh independent H04R verdict before integration. Owner acceptance remains open.

## Git and deliverables

Draft [#176](https://github.com/TheGoldiestGoldy/Rusty/pull/176) on `codex/h04-piano-focus` starts this repair from `db74ff95665b` against `ef3a5f4ea395`. This pre-push record travels with the five Rust sources, feature matrix and handoff. No private project or screenshot belongs in the commit.

## Next agent

Verify the draft head, tree and base against the latest H04 Resume. Compare Delete twice, Cut and Undo after Stop and menu dismissal. Hover over the roll after choosing an Arrangement clip. Test held and quick nudges, a colliding paste and a moving chord with a second owner. Check that the entire saved project and history remain unchanged on refusal.
