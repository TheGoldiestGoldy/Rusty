# Rusty Agent Report: 26 December 2026 / Queue 18 preview hardening

> **Status:** Implemented for the Library preview and SFZ reading. The saved preview-builder rewrite was rejected in review and is not included.
> **Workspace:** `Rusty-wt/q18-hardening`, branch `claude/q18-preview-hardening`
> **Agent and date:** Claude, 26 December 2026 UTC

## 1. What I implemented

One part of the saved Queue 18 preview work had not reached `main`: local commit `61ea4f3` on `codex/q18-preview-reconcile`. This brings in what holds up from it.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Library preview | `studio_factory.rs` | Sound files open without waiting and must be regular files. One-shots and loops of a pack must stay inside it, also on replay. An output error belongs to one stream, so a late one can't stop the next sound. A worker that can't start is reported. | Working |
| SFZ reading | `crates/daw-core/src/sfz.rs` | At most 1,000 short messages about impossible zones, and a count of the rest. No limit on what plays has changed. | Working |
| Preview builder | `crates/daw-engine/tests/preview_cli.rs` | No code change. A new test kills the builder at two stages and expects the next run to succeed. | Working |

Not included: the saved rewrite of the preview builder. The first review of this pull request found that a kill while it installs a file blocks every later run, and that its proof of ownership depends on device numbers that btrfs can change on a restart. The builder on `main` recovers from the kill. The rewrite stays on local branch `saved/q18-preview-builder-v3` and in commit `ff727bc9`.

Also changed from the saved work:

- It refused every linked file. Only packs refuse links now, so samples a user links into a folder still play.
- It refused a whole instrument for too many impossible or silent zones. Those are skipped, as before.
- Its change to the wait in an export test was dropped. `main` has a simpler fix.

## 2. Current state and real screenshots

No control or layout changed, so there is no new picture and the design rubric does not apply.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Format, layout, licences, script tests | the commands in `AGENTS.md` | Passed |
| Clippy | `clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `python3 scripts/test-local.py` | 3,402 passed, 0 failed |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored |
| Recorded catalogue | `run_sfz_checks.py` with a release `rusty-sfz-check` over the 379 installed patches, compared with the saved results of `985c697` | Same 371 playable and the same eight failures with the same reasons. Regions, samples and messages are equal. The peak of `vcsl` Triangles reads 0.359 instead of 0.360, likely from the starting gain in #382 [INFERENCE]. |
| Audio output | Listening | **Not tested** |

## 4. Known issues and limitations

- From reading the code, the builder on `main` can still refuse to continue after a kill while it writes a staged file, its journal or the new manifest. A device number that btrfs changes on a restart can stop its rollback too. It keeps every file and says which one is in the way. None of this is new.
- The kill test stops the builder at two stages, not while it installs a file, and needs a debug build.
- Physical listening and the full Queue 18 matrix stay open. This work claims no score.

## 5. What remains: next priorities

- P1: the owner listens to a few Library previews.
- P2: the three random-layer patches that can be silent on the first note, listed in the Queue 18 handoff.
- P2: let the builder discard its own half-written files after a kill, with a test that kills it at each step.

## 6. Git state and deliverables

- Branch `claude/q18-preview-hardening`. The exact head is in the pull request.
- Sweep results stay on the owner's computer, because they hold local timings.
- Secret and privacy check: no private paths or names in the changed files.

## 7. Next-agent handoff

Read `tools/content/PREVIEWS.md` before you change the builder. Leave the locked `queue19/q18` checkout to its owner. Read the review in the pull request before you reuse the saved rewrite.
