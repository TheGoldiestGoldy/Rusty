# Launch 08A nested-group checkpoint

**4 December 2026 · Codex · `launch/08a-routing`**

## 1. What changed

- Audio, MIDI and group tracks can route into another group using the existing
  `group_id`. The loader rejects missing parents, self-links and longer cycles.
  The shared track menus omit invalid parents. The action handler also rejects
  invalid assignments before changing the project.
- Arrangement group controls fold every descendant and preserve the inner fold
  state when an outer group reopens. Folding is local to the Arrangement view
  and resets when a project opens. It leaves audio routing and project history intact.
- Playback and WAV export use the same parent-bus routes. Solo keeps the selected
  track's parent path open, and mute on an outer group also gates pre-fader sends
  through its descendants. Export sums plug-in delay and tails along the full
  group path.

The main implementation is in `model.rs`, `studio.rs`,
`studio_track_management.rs`, `studio_views.rs`, and `studio_export.rs`.

## 2. UI evidence

The test project has a Beat group, a Drums subgroup with a MIDI clip, and a
separate Bass track. The expanded, folded and reopened screenshots are stored
locally under `target/08-gui/`. The graphical check used the compiled Rusty app
in Xvfb with Mesa software rendering and isolated XDG paths.

## 3. Verification

| Check | Command or evidence | Result |
| --- | --- | --- |
| Format and whitespace | `cargo +1.97.0 fmt --all -- --check` and `git diff --check` | Passed |
| Workspace gates | `xvfb-run -a cargo +1.97.0 test --locked --workspace` | 738 → 742 passed, 0 failed, 19 ignored |
| Strict Clippy | `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Callback allocation guard | `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 38 passed, including nested bus routing |
| App build | `cargo +1.97.0 build --release --locked -p daw-ui` | Passed |
| Nested versus flat | `nested_group_graph_matches_the_flat_equivalent_sample_for_sample` | All 256 stereo frames matched exactly |
| Group folding | `arrangement_group_fold_hides_nested_rows_and_preserves_inner_fold` | Pointer interaction, row hiding, reopening and unchanged project state passed |
| Export | `plugin_export_sums_serial_and_nested_group_latency_and_tails` | Delay and tail included both ancestors |

## 4. Limits

Nested groups serialize in the existing version 4 shape. Older builds with
flat-only validation reject files saved with nested group routes. Speaker and
hardware listening, independent review, integration and installation are pending.

## 5. Remaining work

Track input taps and their sample-aligned WAV recording come next, followed by
CLAP and VST3 sidechains. Utility, loudness meters, colours and the rest of the
mixer layout are part of the second PR in the brief.

## 6. Git

The checkpoint is based on `6956affba015d6df1785b5af07a13389b9fa4f63`.
The app was built in the existing 08 worktree. Test logs and UI captures are
under its ignored `target/` directory. The captures use a synthetic project.

## 7. Handoff

Use the current entry of `08-mixer-and-routing.md` in the launch plan for the
exact source revision, branch, PR and ownership. Group routing uses the
existing engine graph edges. For the next stage, identify the graph position
of each tap, reject cycles before graph construction, and verify transport
placement and matching samples through the WAV recording path.
