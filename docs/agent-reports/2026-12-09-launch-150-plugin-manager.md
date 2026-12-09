# Launch 150 · Plug-in Manager and channel chains

## Implementation

- Plug-ins → Manager lists discovered bundles and shows isolated inspection results, available class metadata, and the last worker failure. Manual enablement is an app preference. A worker signal or timeout during inspection blocks its bundle immediately. Three separate live worker failures block a bundle for subsequent graph builds. Reset clears automatic blocks and leaves manually disabled bundles disabled. A failed Channel worker can be reloaded with its saved state.
- The Channel tab shows effect order and accepts Library effect drops in the gap before a device. External effects can follow either a native MIDI instrument or an external one. Async inspection retains the target card and track IDs. Save, reopen, copy and Undo preserve order. MIDI fallback controls remain available while an external instrument is assigned.
- Owner-approved schema 7 adds `Track.device_chain`. Projects without that field keep their previous instrument selection and rack topology. This release v7 field uses existing insert and effect IDs. It adds no dependency, worker protocol change or new audio-callback operation.

## Verification

The exact local base is `6661149a956c5473092e8125147d853acf8cf315` on `manual/150-plugin-manager`. Evidence concerns the working candidate on that branch. The integration record will bind review and hosted checks to the candidate commit.

- The v7 generator ran with Rust 1.97.0. All 13 active project fixture tests passed. They cover the v6 migration, version 7 round trips, key inventory, copied device IDs, and removing or repairing an external instrument without promoting an effect.
- The isolated CLAP test reaped three failed workers, observed the block without a new process, reset the block, and started a working worker. The existing shared CLAP and VST3 harness recovered latency-aligned dry output when its synthetic children stopped or exited, and reaped both children.
- The isolated DC fixture produced matching playback and offline peaks of 0.5 when the plug-in followed the high-pass, and 0 after placing the high-pass last. A graph swap retained the worker PID and applied the new order. This measures a software fixture, with physical I/O outside the run.

## Handoff

- Worktree `/home/johnny/Documents/ChatGPT/Rustie/brief150-plugin-manager`.
- Builds use `/home/johnny/.cache/rusty-build/target`, storage accounted by the launch guard. No source or build appears in external archives. Scratch evidence is retained for review.
- Parent owns independent review, Git/PR, merge, and merged-main install. The retired coordinator stays paused. Hardware and listening remain owner acceptance steps.

## Integrated candidate checks

- Locked Rust 1.97.0 workspace tests under Xvfb passed 954 tests with 36 ignored and zero failures. The project fixture, inspection selection, and stable device ID checks ran in that suite. Strict all-target workspace Clippy, workspace formatting, source compliance, notice consistency, and diff whitespace passed.
- The independent release allocation run passed all 49 checks. It used the shared controlled target and left total storage at 30.56 GB. A matched debug app and worker build succeeded and left total storage at 30.94 GB.
- The independent compiled GUI run opened Plug-ins → Manager, displayed the invalid-bundle scan error and the valid fixture's class, vendor, and version, and exercised Disable and Enable. Library drops opened the class picker, attached an external instrument and a following external effect, and inserted FILTER at the gap between them. The screenshots are under `/tmp/rusty-brief150-independent/` for the local handoff. Save/reopen, Undo, and exact mixed-rack rendering also passed through automated fixtures.
