# Rusty Agent Report: 28 December 2026 / Build this worktree's own code

> **Status:** Implemented.
> **Workspace:** branch `claude/own-code`, from `main` at `ae87c6d8`
> **Agent and date:** Claude, 28 December 2026 (UTC)

## 1. What I implemented

Worktrees on one computer share a build folder. Cargo decides by file times: a source file older than the last build counts as unchanged, even if another worktree made that build. A test run or an installer could then use the other worktree's code without a word.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Tests | `scripts/test-local.py` | It already gave the files in `crates` a new time before each build in the shared folder. Now it does the same for the patched crates in `third_party`. | Working |
| Installers | `scripts/install-rusty-local.sh`, `scripts/install-rusty-factory-preview.sh` | Both give every Rust file in `crates` and `third_party` a new time before they build. Until now they did nothing about it. The preview installer also takes a lock, as the main one does, because files renewed during another build would look old again after it. | Working |
| Script tests | `scripts/tests/test_test_local.py`, `scripts/tests/test_installers.py` | A stand-in for Cargo checks that no Rust file is older than the last build, and that an installer waits for another one. | Working |

The installers checked only the revision that the program prints. That value forces a new build of `daw-ui`, but not of `daw-core`, `daw-engine` or the plug-in worker.

## 2. Current state and real screenshots

No interface change, so there are no screenshots.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New tests against the old scripts | `python3 -m unittest scripts/tests/test_installers.py scripts/tests/test_test_local.py` with the three scripts from `main` | All 4 new tests failed, as they should |
| Script tests | `python3 -m unittest discover -s scripts/tests` | 101 passed |
| Shell syntax | `bash -n` on both installers | Passed |
| Source layout and licences | `scripts/check-source-layout.py`, `scripts/check-license-compliance.py` | Passed |
| Rust format, tests, Clippy | No Rust file changed | Not run here, CI runs them |
| Real installation | The installers were stopped at their first Cargo call | **Not tested** |
| App launch, audio output | No change to the program | Not tested |

## 4. Known issues and limitations

- An installer now always compiles Rusty's own crates, the patched ones and whatever uses those again, also when nothing changed. All other dependencies stay cached.
- `test-local.py` compiles these crates again on every run in the shared folder. It did so before for Rusty's own crates.
- Branches from before this change still carry the old scripts.

## 5. What remains: next priorities

None for this change.

## 6. Git state and deliverables

- Branch `claude/own-code`, from `main` at `ae87c6d8`. The pull request shows the exact commit.
- Changed files: the three scripts, their two test files, this report and its index entry.
- Secret and privacy check: the tests use made-up names and temporary folders.

## 7. Next-agent handoff

A new script that builds into a shared folder needs the same two steps in this order: take a lock, then renew the file times. Copy both from `scripts/install-rusty-local.sh` and add the script to `scripts/tests/test_installers.py`.
