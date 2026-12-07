<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Live VST3 processor and controller split · 7 December 2026

The owner-approved Rusty patch keeps VST3 processing separate from the editor, controller readback, parameter formatting and state serialization. The retained PR #55 branch includes current main `4e2b803`. The original MIT `vst3-host` 0.11.1 source and licence are recorded separately from the patch.

## Implementation

- The worker borrows a scoped processing handle. The initialization thread services the view and controller of the same VST3 instance and retains module ownership through worker join, view detach and teardown. The split supports both shared COM identity and separate controller instances.
- Controller feedback and state snapshots arrive asynchronously. A capture ID stays with the outstanding exchange so a timed-out reply cannot complete a later save. The CLAP bridge keeps polling for delayed state with playback stopped and accepts state replies announced on a later shared-memory slot. Shared-memory protocol version 2 identifies the transport and reply flags.
- Each worker gets its own editor identity so a replacement can reopen an editor even if the allocator reuses memory. CI exercises the held-attach VST3 fixtures and delayed CLAP saves on both transports.

## Observed behavior

The Xvfb fixture opened and closed the editor 20 times for each dual- and single-component effect/instrument combination. The worker delivered the expected wet PCM across 769 measured blocks, with zero substituted or late blocks. The longest measured reply was 0.24 ms against the 512-frame bridge budget at 48 kHz. The fixtures also checked owner-thread calls while state serialization and parameter formatting were held, then restored the captured state and reopened the editor after a killed worker.

## Verification

- `cargo +1.97.0 fmt --all -- --check` and strict locked workspace Clippy passed.
- `RUSTY_REQUIRE_X11_TEST=1 cargo +1.97.0 test --workspace --locked` passed 941 tests with 30 ignored.
- `xvfb-run -a python3 crates/daw-plugin-host/tests/vst3_editor_playback.py --worker target/debug/daw-plugin-host --target-dir target` passed all four cases.
- The stopped CLAP state-capture integration test held the callback beyond the first reply's 20 ms collection window and passed on shared memory and pipe framing without submitting audio.
- `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` passed 48 tests. Licence bundle, source compliance, 25 compliance fixtures and diff checks passed.

## Remaining limits

The VST3 playback result is for in-tree fixtures. Hardware listening and an editor from a production VST3 bundle remain unqualified. The shipped IPC still carries completed control payloads over the worker pipe. A slow transfer can delay later PCM. A follow-up removed CLAP owner-thread waits from both transports and added a held-state playback test plus active shared-memory editor notice coverage. VST3 shared memory and dynamic latency compensation remain separate work.

## Git and resume

The existing branch is `launch/03a-integration`. The prior untracked independent-resume report and other worktrees were preserved. Run the tests on the exact candidate before integration and attach the independent review and GitHub checks to that revision. Installation follows the merged-main policy. See manual brief 110 and the preceding follow-up for the earlier Red VST3 reproduction.

## Pull request checks

The independent review of `29c9d83591cb03897e589ab367f6e1bc31eef315` observed 770 VST3 blocks over 80 editor cycles, with zero late or substituted blocks and a maximum reply time of 0.21 ms. It also checked held owner-thread work, state restore, crash/reopen and CLAP playback during held state capture. The pinned release worker passed 776 VST3 blocks over the same matrix and Rusty opened its X11 window with the candidate revision. Three addressed GitHub review threads were resolved.

The initial GitHub Rust job could not start the editor tests' private X servers. CI now runs the same tests under a shared private Xvfb instance, uses distinct test window titles and exposes server startup errors. CodeQL flagged a vendored warning that logged an unexported plug-in class ID. The warning still identifies the failing compatibility mapping without printing the ID. Both changes leave the reviewed processor and control paths intact.
