# Launch 23 — Native project paths and autosave completion

## What changed

- The File picker, project open and save paths, and headless project preflight use
  the owner-approved `.rusty` suffix. Generated demo and UX review projects use
  the same suffix. Project JSON and schema version are unchanged.
- Autosave completion marks only the revision captured by a successful write.
  Failed and disconnected writes leave it eligible for another attempt. An
  earlier project's pending write can finish without marking the new project saved.
- Recovery lists regular timestamped `.rusty` autosaves and rotation applies to
  those files. Old project files and recovery files are left on disk.
- Runtime changes are in `crates/daw-ui/src/{main,studio,studio_persistence}.rs`.
  Focused regression and fixture paths cover the persistence, boot, settings,
  clip management, export and stress tests. Desktop and project-format docs
  describe the corresponding behavior.

## Current state

The prior dirty checkpoint was preserved privately and reconciled with merged
main. The native CLI validated a freshly generated four-track project with eight
Arrangement clips, eight Session slots, and two decoded audio files. The suffix
guard rejected a legacy test path. The generator left that old file intact.
The native file-picker interaction and hardware/listening were outside this pass.
No screenshots were taken.

## Verification

Rust 1.97.0 with offline Cargo, two build jobs, and a private Xvfb display with
Mesa llvmpipe for workspace tests. Pinned checks run from the project worktree.

- `cargo +1.97.0 fmt --all -- --check`: passed.
- `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `xvfb-run -a cargo +1.97.0 test --workspace --locked`: 842 passed, zero failed,
  19 ignored on merged base `9bff35643d41`. This includes the brief 27 contrast test.
- `cargo +1.97.0 build -p daw-ui --locked`: passed.
- Compiled `daw-ui --check-project` on actual generated `.rusty` and unsupported
  legacy test paths. Verified generator did not overwrite the old file.
- Shell syntax, Python parse and `git diff --check`.

The tests cover successful, failed and disconnected autosave completion, old
worker completion after project replacement, rotation and recovery, valid
save/reopen, corrupt project rejection, and newer-version overwrite protection.
The checkout-local logs are in `target/launch-23-readiness/`.

## Remaining work

Independent review and protected CI remain before integration. Media collection,
relinking, templates, history UI and the package/MIME work remain beyond this
checkpoint. Older JSON contents remain covered by schema fixtures, while the
application requires the approved native extension for project paths.

## Git handoff

The existing `launch/23-project-durability` branch contains the bounded changes.
The original uncommitted material is preserved in a private local checkpoint.
This pass does not publish, merge, or install. Use the clean exact tip for
independent review and run CI on its current-main merge candidate.
