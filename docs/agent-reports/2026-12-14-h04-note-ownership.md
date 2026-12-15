# H04 · Preserve the note selection after Stop or a dismissed menu

## 1. Change

The review of cf244cc9a1ac found an editing hazard. With three of four MIDI notes selected, clicking Stop or dismissing Edit followed by Delete removed the whole clip. The shortcut dispatcher in `studio_piano_tools.rs` now consults the existing persistent note owner when a neutral click loses pointer focus. Selecting an Arrangement object still transfers ownership. Channel, automation, modal windows and text fields retain their existing priority.

An [automated comment on PR #176](https://github.com/TheGoldiestGoldy/Rusty/pull/176#discussion_r4920772279)
identified a collision in the new keyboard transpose operation. Before any owner writes,
the dispatcher checks each destination against stationary notes in the same clip, using
the ordered patch indices to exclude only notes moving in this gesture. An occupied
pitch and tick reject the whole selection with an explanation. This applies to plain
Up/Down and command octave moves. Existing time nudges and unrelated transforms are unchanged.

## 2. Running app

The local H04 evidence directory `H04R-codex-cf244cc` contains the exact original screenshots in `stop/` and `dismiss/`. Compare `afterstop.png` and `afterdismiss.png` with each `afterdelete.png`. There is no change to the layout.

## 3. Development checks

With Rust 1.97.0, `cargo test --locked -p daw-ui neutral_chrome` reproduced the clip deletion before the repair. Afterwards `cargo test --locked -p daw-ui piano_tool_tests` passed 46 cases, including selected and empty note sets with Delete, native Cut and command-X. The original project's MIDI neighbors and timing are checked separately in the private screenshot harness.

On `17503c420144` the new two-clip keyboard test failed because a collision changed the
project. After repair all 47 piano tests passed. Coverage includes both directions at
one and twelve semitones, no partial write, retained selection, no undo on rejection,
and a legal moving chord followed by one undo and redo. Assertions check note IDs
directly because the display helper sorts equal-tick notes by pitch.

## 4. Limits

This pass changes keyboard routing and guards transpose destinations. It introduces no audio or file-format changes. Audio listening, installation and owner acceptance are separate.

## 5. Remaining verification

Use the H04 Resume entry to verify full candidate gates, GUI replay, CI and exact-head review before delivery.

## 6. Git and evidence

Branch `codex/h04-piano-focus` includes the previous H04 series and main ef3a5f4ea395. The prior writer's branch is unchanged. The new diff from the local integration consists of the dispatcher and its regression test, this report and AGENTS.md. Local validation artifacts stay in `H04-repair-codex`.

## 7. Handoff

A different reviewer must check the repair. Include actual editor ownership changes as well as neutral clicks, a second Delete on an empty selection, phrase rests, undo and multi-clip placement.
