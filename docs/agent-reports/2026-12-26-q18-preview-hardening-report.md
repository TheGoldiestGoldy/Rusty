# Rusty Agent Report: 26 December 2026 / Queue 18 preview hardening

> **Status:** Implemented. Hosted checks and review are recorded in the pull request.
> **Workspace:** `Rusty-wt/q18-hardening`, branch `claude/q18-preview-hardening`
> **Agent and date:** Claude, 26 December 2026 UTC

## 1. What I implemented

This brings in the one part of the saved Queue 18 preview work that had not reached `main`: local commit `61ea4f3` on `codex/q18-preview-reconcile`. The rest of the older `saved/codex-rusty75-q18-preview` branch was already on `main` or is replaced by this commit.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Library preview | `studio_factory.rs` | Sound files open without waiting and must be regular files. A pack sound must stay inside its pack, also for one-shots, loops and replay. An output error belongs to one stream, so a late one can't stop the next sound. A worker that can't start is reported. | Working |
| SFZ reading | `crates/daw-core/src/sfz.rs` | Every attempted region counts towards the limits. Messages about impossible zones are short and have their own 1 MiB limit. | Working |
| Preview builder | `render-previews.rs`, `render_previews/` | A synced log outside the pack proves which files the writer made. An interrupted build is finished or undone from that proof. Anything unproven stays untouched and stops the build. | Working |
| Structure | `render_previews/{files,transaction,recovery,tests}.rs`, `check-source-layout.py` | The builder is four files and a test file. Its special limit of 4,300 lines is gone. | Working |

Three changes to the saved work:

- It refused every linked file. That would have stopped previews of samples a user links into a folder, so only packs refuse links now. `a_linked_sample_of_the_user_still_previews` covers it.
- It trusted only folders owned by the user or by user 0, so the builder refused to run in a container, where the system's folders carry another owner. It now accepts the owner of `/`.
- Its change to the wait in an export test was dropped. `main` has a simpler fix.

## 2. Current state and real screenshots

No control or layout changed, so there is no new picture and the design rubric does not apply.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Format, layout, licences, script tests | the commands in `AGENTS.md` | Passed |
| Clippy | `clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `python3 scripts/test-local.py` | 3,405 passed, 0 failed |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 99 passed, 1 ignored |
| Builder failures | `cargo test -p daw-engine --features test-gates --bin render-previews --test preview_cli`, debug and `--release` | 10 and 25 passed in both. Run before the container fix; the full run after it covers debug. |
| Recorded catalogue | `run_sfz_checks.py` with a release `rusty-sfz-check` over the 379 installed patches, compared with the saved results of `985c697` | Same 371 playable and the same eight failures with the same reasons. Regions, samples and messages are equal. One peak reads 0.359 instead of 0.360. |
| Audio output | Listening | **Not tested** |

The different peak is `vcsl` Triangles. It reads 0.359 on every run, and its regions and samples are equal. The likely cause is the new starting gain from #382, which landed after `985c697`. [INFERENCE]

## 4. Known issues and limitations

- A preview build that an older version left unfinished is kept and reported, not repaired. The installed content has no such build.
- The builder refuses a cache folder that is reached through a link.
- A copied content folder can't finish a build that was interrupted in the original, because the proof stays with the original folder.
- Physical listening and the full Queue 18 matrix stay open. This work claims no score.

## 5. What remains: next priorities

- P1: the owner listens to a few Library previews.
- P2: the three random-layer patches that can be silent on the first note, listed in the Queue 18 handoff.

## 6. Git state and deliverables

- Branch `claude/q18-preview-hardening`. The exact head is in the pull request.
- Sweep results stay on the owner's computer, because they hold local timings.
- Secret and privacy check: no private paths or names in the changed files.

## 7. Next-agent handoff

Read `tools/content/PREVIEWS.md` before you change the builder. Run its failure tests with `--features test-gates`, in debug and with `--release`. Leave the locked `queue19/q18` checkout to its owner.
