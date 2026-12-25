# Rusty Agent Report: 2026-12-25 / Queue 13 remaining waiting-edit issues

> **Status:** Implemented and tested locally; independent review and hosted checks pending at commit time.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/q13-close`, base `5d448cb29ee1d80526445eb05aa803a09bccb3d3`.
> **Agent and date:** Claude, 25 December 2026.

## 1. What I implemented

The owner asked to close the issues left open after #362 and #365.

- Retry and cancel for a waiting note edit show on every editor tab. A waiting drag no longer swallows shortcuts; note edits and undo still refuse while it waits.
- Retry needs only the clips the edit changes, and keeps waiting while one of its notes is trimmed away or its track is frozen.
- A clip changed by inserting or removing neighbors is no longer treated as reordered, so splitting several clips on one track gets its own undo step.
- An edit that still cannot be separated from a pending change says that it shares that undo step.

## 2. Current state and real screenshots

No screenshots. The bar appears only when pending note history exceeds its memory budget, which was not reached in the running app.

## 3. Verification

| Check | Result |
| --- | --- |
| New tests before the fix | Failed for the expected reasons |
| `bwrap --dev-bind / / --tmpfs /dev/snd --tmpfs /run/user/$(id -u) xvfb-run -a cargo test --workspace --locked` | 3,311 passed, 0 failed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings`; source layout and license checks | Passed |
| Native gestures, audio, hardware and listening | Not tested |

## 4. Known issues and limitations

A true reorder of tracks, scenes or clips made while another change is pending still shares that change's undo step, and Rusty now says so.

## 5. What remains: next priorities

Owner acceptance of the gestures in the running app.

## 6. Git state and deliverables

Branch `codex/q13-waiting-edit-reach`.

## 7. Next-agent handoff

No Queue 13 code work is outstanding. Dated ownership and evidence are in the owner's 350 manual-launch handoff, outside this repository.
