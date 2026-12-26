# Rusty Agent Report: 26 December 2026 / Eight silent recorded instruments

> **Status:** Implemented. Not listened to.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/silent-eight`
> **Agent and date:** Claude Code, 26 December 2026

## 1. What I implemented

All 379 recorded instruments make a sound; eight did not. Causes and numbers per patch are in [the catalogue audit](../RECORDED_CATALOGUE_AUDIT.md), slice 8.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| SFZ parser | `crates/daw-core/src/sfz.rs` | Inline directives, `$sample_dir`, `set_hdcc`, header volumes, built-in curves, a first layer that starts open | Working |
| Sampler | `crates/daw-engine/src/multisample.rs` | Curves, release and velocity tracking from controllers | Working |
| Catalogue | `tools/content/rusty_catalogue.py`, `docs/catalogue/` | The scan follows includes; all evidence regenerated | Working |
| Local tests | `scripts/test-local.py` | Files that tests leave behind go when each test program ends | Working |

## 2. Current state and real screenshots

No interface code changed. The evidence is `docs/catalogue/sfz-check-evidence.json`.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Tests seen failing first | `test-local.py -p daw-core -- sfz` | 5 of the new tests failed on the old code |
| Rust format and clippy | `AGENTS.md` commands | Passed |
| Rust tests | `scripts/test-local.py` | 3,408 passed. 7 in `daw-plugin-host` failed for a reason outside this change (section 4); that crate then passed 85 of 85 with Rust 1.97.0, as CI uses |
| Realtime | `rt_no_alloc`, release | 99 passed, 1 ignored |
| Script and content tests | `unittest discover` in `scripts/tests` and `tools/content` | 92 and 34 passed |
| Layout, licences | the two check scripts | Passed |
| Instrument sweep | `run_sfz_checks.py`, all 379 | 379 ok; 371 before |
| Balance and tails | Rendered six of the eight and measured them | Centred within 0.1 dB, louder with velocity; piano, flute and guitar notes fade out |
| Temporary files | `/tmp` counted before and after a full test run | No new files |
| Audio output | Listening | Not tested |

## 4. Known issues and limitations

- The pianos and the flute still miss filters, EQ, stereo width and their own release curve. The app lists what it ignores.
- **Local plug-in tests can fail after a cache cleanup.** `test-local.py` uses the default Cargo. Cargo 1.100 puts `librusty_test_clap.so` under `target/debug/build/`, but `editor_window.rs` and `sidechain_transport.rs` look in `deps/`. Until that is fixed, run `RUSTUP_TOOLCHAIN=1.97.0 python3 scripts/test-local.py`. CI is not affected.
- Headroom Piano needs 875 MB of memory.
- Eight saxophones are 2 dB louder and several Karoryfer instruments ring out longer, also in saved projects.
- Files that follow CC7 or CC11 without their own curve are turned down by Rusty's law as well. That was so before; changing it would alter saved projects.
- `$sample_dir` has one built-in value, for Karoryfer's banks. Rusty reads no bank files.
- An instrument preview that falls back to a raw sample refuses `../` paths. It does not reach the Shinyguitar, which is not an accepted candidate.

## 5. What remains: next priorities

P1: the owner listens to the eight instruments. P2: filters and `*_onccN` envelopes, which most `needs_review` patches wait for (Queue 17).

## 6. Git state and deliverables

- Branch: `claude/silent-eight`, from `6a47437`. The pull request names the reviewed commit.
- Secret and privacy checks: the evidence contains no host paths (`test_committed_contract.py`).

## 7. Next-agent handoff

To repeat the sweep, build `rusty-sfz-check` in release mode and run `tools/content/run_sfz_checks.py`. Then regenerate the acceptance and baseline files with the two tools beside it.
