# Rusty Agent Report: 2026-12-25 / Queue 13 waiting piano edit follow-ups

> **Status:** Implemented and tested locally; independent review and hosted checks pending at commit time.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/q13-followups`, base `6146800f6c17e297c504c4cfdd90446fabeca5a0` (merge of #362).
> **Agent and date:** Claude, 25 December 2026.

## 1. What I implemented

Three non-blocking findings from the #362 review.

- Releasing a move or resize that would reveal a trimmed note shows why nothing changed.
- Retry applies a waiting velocity-lane edit while another clip is open.
- Retry keeps waiting, with a message, until every clip captured with the edit is selected again, so a move is never applied in part.

## 2. Current state and real screenshots

No screenshots. The running app was not inspected.

## 3. Verification

| Check | Result |
| --- | --- |
| Three new tests before the fix | Failed for the expected reasons |
| `bwrap --dev-bind / / --tmpfs /dev/snd --tmpfs /run/user/$(id -u) xvfb-run -a cargo test --workspace --locked` | 3,305 passed, 0 failed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings`; source layout and license checks | Passed |
| Native gestures, audio, hardware and listening | Not tested |

A first UI run failed 49 plug-in worker tests because the helper binaries had been removed with the debug build output; rebuilding the workspace restored them.

## 4. Known issues and limitations

- While a note edit waits, keyboard shortcuts other than Escape do nothing, and the retry and cancel bar shows only in the piano roll.
- A structural edit that cannot be separated from a pending gesture joins its undo step without a message.
- The retry check covers every clip that was open when the edit was refused, which can include a clip the edit does not change.

## 5. What remains: next priorities

Owner acceptance of the gestures in the running app.

## 6. Git state and deliverables

Branch `codex/q13-preview-followups`. Not installed.

## 7. Next-agent handoff

The findings left open here are addressed in `2026-12-25-queue-13-waiting-edit-reach-report.md`. With the owner's approval, `~/.cache/rusty-build/target/debug` was deleted to get back under the storage limit; it rebuilds with `cargo build --workspace`.
