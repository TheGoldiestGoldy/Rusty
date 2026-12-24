# Rustie Agent Report: 2026-12-24 / SFZ include limits

> **Status:** Implemented.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/sfz-limit`
> **Agent and date:** Claude Sonnet 5.6, 2026-12-24

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Reader | `crates/daw-engine/src/sfz_file.rs` | 8 MiB a file, 16 MiB together, regular files only. The parser already limits include depth (16) and count (2,048). | Tested |
| Callers | `multisample.rs`, `studio_factory.rs` | Instrument load and size estimate use the reader. | Tested |

The 8 and 16 MiB values are the parser's own limits.

## 2. Current state and real screenshots

No visual change.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New tests before the fix | `cargo test -p daw-engine --lib sfz_file` | 2 passed, 3 failed |
| Engine tests | `--lib sfz`, `--lib multisample` | 8 and 16 passed |
| UI factory tests | `test-local.py -p daw-ui -- factory` | 63 passed |
| Clippy, fmt, layout | `daw-engine` and `daw-ui`, `-D warnings` | Passed |
| App launch/UI, audio output | none | Not tested |

## 4. Known issues and limitations

- Sample files named by an SFZ are not covered by this change.
- The preview lookup keeps its own, stricter 4 MiB reader.

## 5. What remains: next priorities

P2: bound and type-check sample file reads.

## 6. Git state and deliverables

- Branch: `claude/sfz-include-limit`. See the pull request for the head commit.
- Secret/privacy checks: the diff holds no personal data.

## 7. Next-agent handoff

Get an independent read-only review.
