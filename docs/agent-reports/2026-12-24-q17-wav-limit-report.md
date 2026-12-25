# Rustie Agent Report: 2026-12-25 / Queue 17 plain WAV size limit

> **Status:** Implemented.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/q17-wav-limit`
> **Agent and date:** Claude writer, 25 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Zone sample fallback | `crates/daw-engine/src/multisample.rs` | The plain WAV fallback refuses files over 879 MiB with "sample file too large" and reads no more than the limit | Working (test) |
| Notes | `CHANGELOG.md` | One entry | Done |

The limit is the existing frame limit (10 minutes at 96 kHz) in stereo 64-bit float, plus 1 MiB. It caps file bytes, not frames.

## 2. Current state and real screenshots

No visible interface change beyond the error text. No screenshots.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Test first | `test-local.py -p daw-engine -- oversized_plain_wav` before the fix | Failed with "wav: missing data chunk" after reading the file |
| Focused tests | `test-local.py -p daw-engine -- multisample` | 21 passed, 0 failed |
| Read bound, test first (after review) | `test-local.py -p daw-engine -- read_stops_at` with an unbounded read | Failed, then passed |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy -p daw-engine --all-targets --locked -- -D warnings` | Passed |
| Layout | `python3 scripts/check-source-layout.py` | Passed |
| Full suite, release, app, audio | | Not run |

## 4. Known issues and limitations

- The cap is on file bytes, so long multichannel files with an unusual header can be refused: they can exceed 879 MiB within the frame limit, and loaded before. Files Symphonia reads are not affected.
- The read bound is tested on an in-memory source with a small limit, not on a real device.

## 5. What remains: next priorities

Independent review, the full gates and CI.

## 6. Git state and deliverables

- Branch: `claude/q17-wav-limit`. Committed and pushed; head in the pull request.
- Privacy: the diff was read; it has no private details or secrets.

## 7. Next-agent handoff

Review the limit value and the first item in section 4.
