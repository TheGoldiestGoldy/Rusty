# Rustie Agent Report: 28 December 2026 / Crossfade edits during playback

> **Status:** Implemented and tested without a sound device. Not listened to.
> **Workspace:** `checkouts/crossfade-live`, branch `claude/crossfade-live`
> **Agent and date:** omp coding assistant, 28 December 2026

## 1. What I implemented

Changing a crossfade while the song played was not heard until another edit rebuilt that track. That applied to the curve in the clip menu and to dragging the crossfade's length. Now the curve is heard at once, and the length when the handle is released, because the app rebuilds the track then.

A live edit keeps a track's playing clips when their state key is unchanged. The key left out the crossfade's length and curve, so the engine kept the old clips.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| State key | `crates/daw-engine/src/graph.rs`, `graph/streamed_clip.rs` | `LaneClipPlacement::hash_into` adds the whole placement to the key, crossfade included. It names every field, so a new one does not compile until someone decides what to do with it | Working |
| Test | `crates/daw-engine/tests/live_state.rs` | Edits the curve, the length, and turns the crossfade off and on, in the middle of the overlap | Working |

## 2. Current state and real screenshots

No interface change, so no screenshots. Once the swap fade is over, the output equals an engine that had the edited song from the start, bit for bit.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Test before the fix | `cargo test -p daw-engine --test live_state -- a_crossfade_edit` | Failed: the old curve "is still heard" |
| Live edit tests | `cargo test -p daw-engine --test live_state --test live_swap` | 11 passed |
| Engine suite | `cargo test -p daw-engine --features test-gates` in a private home folder | 1,055 passed, 0 failed |
| The other crates | `cargo test -p daw-ui -p daw-core -p daw-plugin-host -p rusty-test-clap` in a private home folder | 2,780 passed, 0 failed |
| Callback allocations | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 100 passed, 1 ignored |
| Through the app's edit path | Temporary `daw-ui` test, not committed: menu action, song compile, live swap, compare the sound | Passed with the fix. Without it the output was off by 0.07 at a level of 0.21 |
| Format, Clippy, layout, licences | The commands in `AGENTS.md`, Clippy for the whole workspace | Passed |
| App window | – | Not tested |
| Audio output | – | Not tested. No sound device was used |

## 4. Known issues and limitations

- An edit of the crossfade restarts the track's clips under the usual short swap fade, as an edit of a clip's gain or fades does. A stretched clip prepares its audio again.
- Session clips have no crossfade and did not change.

## 5. What remains: next priorities

Nothing for this fix.

## 6. Git state and deliverables

- Branch `claude/crossfade-live` from `main` at `2dd8f896`.
- Changed: the files above, `CHANGELOG.md`, this report and its index entry.
- Privacy: the tests use generated sound. No personal data.

## 7. Next-agent handoff

A new field that changes how any clip sounds belongs in `LaneClipPlacement`. The compiler then stops at `hash_into` until the field is dealt with. The fields of stretched and Beats clips (`WarpParams`, `BeatSlice`) have no such guard: `derived_state_key` lists them by hand.
