# Rustie Agent Report: 24 December 2026 / Plug-in limits

> **Status:** Implemented, off by default. Commercial plug-ins are not tested.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/plugin-sandbox`
> **Agent and date:** Claude Code writer, 2026-12-24

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Limits | `crates/daw-engine/src/plugin_sandbox.rs` | Landlock through raw system calls, no new dependency | Working |
| Worker | `crates/daw-plugin-host/src/main.rs` | Applies them first in `main`, before any mode is chosen. If it cannot, it exits and loads nothing | Working |
| Choice | `crates/daw-ui/src/studio_plugin_limits.rs` | "limit plug-ins" in Plug-ins > manager, saved in Rusty's own settings | Working |
| Starts | `studio_plugin_discovery.rs`, `studio_plugin_render.rs`, `studio_live_plugins.rs` | All three places that start a worker pass the choice on. An editor window belongs to the live worker, so it has the same limits | Working |

`blocked_reason` also refuses every plug-in while limits are on and the kernel cannot apply them. Changing the choice replaces running workers.

A plug-in that crashes with limits on is blocked for as long as the choice stays, and that block is not saved. Changing the choice clears it. Blocks from crashes without limits stay.

**With limits on, a plug-in cannot**

- read `.ssh`, `.gnupg`, browser profiles, keyrings and the other places listed as `PRIVATE` and `PRIVATE_APPS`, the latter in the configuration, data and cache folders alike;
- change files, except in `/tmp`, `/var/tmp`, `TMPDIR`, `/dev`, `/proc/self`, existing app folders in `~/.config`, `~/.local/share` and `~/.cache` that are not listed as `GUARDED`, `.u-he`, `.Surge XT` and `Documents/Surge XT`, plus the one output file of a render;
- connect or listen with ordinary TCP.

**Not covered**

- UDP, Multipath TCP, and Unix sockets, both abstract and in the file system. Through D-Bus a plug-in can ask an unlimited program to act. An SSH agent still signs.
- X11, where a client can watch other windows' input.
- Descriptors opened before the limits, and environment variables.
- File names, sizes, permissions and times. A plug-in can list a private folder and change a file's permissions.
- A private file reached by a second mount or a hard link.
- Signals to the user's other processes.
- Private places, and folders whose content runs as a program, that are missing from the lists. The lists cannot be complete.
- A `TMPDIR` or XDG variable that names a broad folder makes that folder writable.

**Why it is off by default:** online activation needs TCP. A plug-in cannot create its first folder directly in `~/.config` or the home folder, because Landlock has no exceptions below an allowed folder. Neither can be shown harmless for commercial plug-ins.

## 2. Current state and real screenshots

The compiled debug app ran on a private X server with an empty home folder and no sound device. The choice showed unticked. A click ticked it and wrote `1` to `plugin-limits`. The captures were looked at and are not in the repository.

## 3. Verification

This computer: Linux 7.3.9, Landlock version 11.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Tests first | New worker tests before `main.rs` used the limits | 6 failed for the expected reason |
| Review fixes first | New probes and the crash test before the fixes | 3 tests failed; all pass now |
| Worker suite | `test-local.py -p daw-plugin-host` | 83 passed, 0 failed |
| Same suite, limits on | `RUSTY_PLUGIN_LIMITS=1` before the same command | 83 passed, 0 failed. `editor_opens_and_closes_twenty_times_without_a_late_audio_block`, a timing test, failed under load once and passed alone |
| Interface and engine | `test-local.py -p daw-ui -- plugin`, `-p daw-engine -- plugin` | 127 and 54 passed, 0 failed |
| Test is sensitive | Removed the choice from the render start | The start test failed; restored |
| VST3 fixture, limits on | `vst3_editor_playback.py`, pipe and `--shared` | Both finished |
| Real plug-in | LSP CLAP, 20 of 198 classes, limits off and on | 18 ready and 20 rendered both times |
| Clippy, format, layout | Changed crates | Passed |
| Audio output | None | Not tested |

A separate probe on this kernel, with TCP refused, saw Multipath TCP and UDP succeed and TCP Fast Open refused.

## 4. Known issues and limitations

- No commercial plug-in, yabridge, Wayland-native window or GPU-drawn editor was tested. Yabridge probably fails, because it writes to the runtime folder and the Wine prefix.
- The folders `.u-he` and `.Surge XT` come from general knowledge, not from an installed copy.
- Folders made in the home folder while a plug-in runs are unreadable to it until its worker restarts.
- The kernel without Landlock was simulated with a system call filter, not a real old kernel.

## 5. What remains: next priorities

- P1: the owner tries his own plug-ins with limits on, including activation, preset saving and the editor.
- P2: let the user add folders that plug-ins may change. Consider a D-Bus and X11 boundary before calling this protection against hostile plug-ins.

## 6. Git state and deliverables

- Branch `claude/plugin-sandbox`, pushed, one draft pull request.
- No real plug-in data was changed. The LSP run and the app used disposable home folders.
- Files checked for secrets: none.

## 7. Next-agent handoff

Read the head of `plugin_sandbox.rs` first. A new way to start a worker must call `limit_plugin_worker`. If a probe in `tests/plugin_sandbox.rs` marked as not covered is ever refused, update the documentation too.
