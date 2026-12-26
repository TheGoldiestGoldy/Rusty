# Rustie Agent Report: 26 December 2026 / Queue 07 piano roll editing

> **Status:** Implemented and reviewed once. Real desktop key delivery, sound and owner acceptance are not tested.
> **Workspace:** `Rusty-wt/q07-merge`
> **Agent and date:** Claude Code, 26 December 2026 UTC

## 1. What I implemented

The rest of the Queue 07 brief. Pitch zoom by buttons had merged earlier.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Resize | `studio_piano.rs`, `studio_piano_gestures.rs`, `studio_piano_tools.rs` | Either end resizes: 8 px inside and 2 px outside, short notes split in thirds, resize cursor and a 2 px line before the press. A selection changes by one shared amount, previews together and undoes in one step. A change that cannot apply to all notes is refused whole, with a reason | Working |
| Cancel | `studio.rs` | Escape, loss of window focus and a changed target cancel without marking the project | Working |
| Clicks | `studio_piano.rs`, `studio_piano_gestures.rs` | One click on empty grid clears the selection and sets the paste line. A double-click creates one note or stamps one chord | Working |
| Keys | `studio_piano_gestures.rs`, `studio_piano_tools.rs`, `studio.rs` | Shift+Left/Right and Alt+Space+Left/Right change length by one grid step. TOOLS has both steps | Working in injected input |
| Pitch zoom | `studio_piano.rs`, `studio_piano_gestures.rs`, `studio_editing.rs` | Alt+wheel, 2 px a notch, 12 to 48, keeps the pitch under the pointer, waits during a drag, returns to 18 on zoom reset | Working |
| Fix | `studio_piano.rs` | Selecting or deselecting a note no longer moves the grid | Working |
| After review | `studio_piano_gestures.rs`, `studio_piano_tools.rs`, `studio_piano.rs` | A held Space no longer starts playback once Alt is let go. A box selection stretches with the notes it holds, trimmed ones too. A roll that cannot edit keeps the length chords | Covered by tests |
| Docs | `GETTING_STARTED.md`, `UX_REVIEW_PROTOCOL.md`, `LIQUID_UI_DESIGN.md`, `CHANGELOG.md` | New gestures | Done |

## 2. Current state and real screenshots

![Three notes box-selected, then lengthened with Shift+Right. The outline follows the longer notes.](2026-12-26-q07-piano-editing.png)

Taken on a hidden screen with no sound device, from the code before the last small outline fix for trimmed notes, which does not change this case. The corner label shows an older commit because a repeated debug build does not refresh it.

Rubric: not scored or claimed as passed. Paint time, reduced motion and the hidden-labels check were not run.

Design notes: no new colour or type. The edge line uses the existing hover accent. The new menu rows and status lines are lowercase.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed before the review fixes; CI covers the final commit |
| Rust tests | `python3 scripts/test-local.py` | 3362 passed, 0 failed before the review fixes; CI covers the final commit |
| Realtime | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored before the review fixes, which do not touch the engine |
| Scripts, layout, licences | `unittest`, `check-source-layout.py`, `check-license-compliance.py` | Passed (85 script tests); layout passed again after the fixes |
| New tests | `studio_piano_gestures_tests.rs`: 23 for the brief, 4 for the review findings | All 144 piano tests passed here on the final code (`test-local.py -p daw-ui -- piano`), and `clippy -p daw-ui --all-targets` was clean. The full suite on the final commit is the pull request's `check` job |
| App launch/UI | Debug builds, demo song, private hidden screen without sound devices | Edge line and help on hover; one click adds nothing; double-click adds one note; right-end drag and undo; box select then Shift+Right and a left-end drag change four notes; Alt+Space+Right lengthens without playing; Alt+wheel keeps the row under the pointer; Space alone plays. After the review fixes: box select, Shift+Right, outline follows |
| Audio output | not applicable | Not tested |

## 4. Known issues and limitations

- GNOME binds Alt+Space to the window menu on the owner's computer (`org.gnome.desktop.wm.keybindings activate-window-menu`). Rusty does not change desktop shortcuts, so Shift+Left/Right and the TOOLS rows do the same job.
- Delivery of these keys and of Alt+wheel by a real desktop compositor is not tested. Some compositors use Alt+wheel themselves.
- Pointer feel, such as whether 8 px edges are comfortable, needs the owner.
- Changing the right end of a note that runs past its clip, by drag or keys, counts from the end you can see, so the hidden tail is cut. A left-end drag keeps it. That is how a drag already behaved, and two existing tests require it. Review suggested keeping the tail when lengthening; that change broke both tests and was taken out. The brief asks for duration plus delta, so this differs from it for trimmed notes only. Undo restores the tail.
- At 1600 px wide the GROOVE menu runs past the right edge. This change does not touch the toolbar layout.
- The owner's retest 440-0 (a saved clip with four notes in its second half) has not been run.

## 5. What remains: next priorities

P1: owner tries resize, double-click and Alt+wheel in the installed app.
P2: UX19-05 and UX20-06 take the handoff below.

## 6. Git state and deliverables

- Branch and HEAD: `claude/q07-note-editing`, based on `main` `058508d`
- Committed: see the pull request. Pushed: see the pull request.
- Changed/untracked files: `crates/daw-ui/src/studio.rs`, `studio_editing.rs`, `studio_piano.rs`, `studio_piano_tools.rs`, `studio_piano_tool_tests.rs`, `studio_piano_gestures.rs` (new), `studio_piano_gestures_tests.rs` (new), `CHANGELOG.md`, four docs
- New artifacts/screenshots: `2026-12-26-q07-piano-editing.png`
- Secret/privacy checks: read the diff; no personal paths, project data or credentials

## 7. Next-agent handoff

- **UX19-05:** rows come from `PianoView::row_height()` and `piano_grid_height`. New notes are selected by the `PianoNoteId`s that `PianoNotePatch::apply` returns. The five-note resize fixture is `FIVE_NOTE_CHORD` in `studio_piano_gestures_tests.rs`.
- **UX20-06:** Alt+wheel is taken only over the keys and grid below the ruler (`PianoView::row_zoom`). Ctrl+wheel still zooms time.
