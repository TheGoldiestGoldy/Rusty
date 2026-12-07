# Cube 25A validation — 2026-12-04

> **Status:** Blocked at Git checkpoint; implementation and automated coverage preserved in the working tree.
> **Workspace:** `/home/johnny/Projects/Rustie-wt/cube-25A`
> **Agent:** Codex, 2026-12-04 (Lisbon/WET)

## 1. What I implemented

`crates/daw-engine/src/driver.rs` factors the existing first-callback conditional into the narrowly exposed, doc-hidden `StartupTiming::on_callback`, called by the actual CPAL closure. `crates/daw-engine/tests/rt_no_alloc.rs` tests the first and 1,000 later invocations under the release-capable allocation guard and verifies pending/first-value behavior. `docs/agent-reports/2026-12-03-cube-25a-pipewire-audit.md` has two inherited trailing spaces removed. No audio backend, routing, graph, project schema, device or UI change.

## 2. Current state / screenshots

No UI was changed and no screenshots, physical device, speaker, listening or latency measurements were made. The timing boundary is entry to `AudioDriver::start` through the first callback's existing monotonic clock reading, not audible onset. Its helper starts after clock acquisition and ends before xrun processing and rendering. The optional production `rt-guard` currently wraps `health.guarded_process` only; expanding its warning-enabled guard to backend timestamp and other callback operations changes its scope and behavior, so that was not done. This isolated test does not measure CPAL or the clock call.

## 3. Verification

All commands below ran in the worktree using Rust 1.97.0. Logs are retained under ignored `target/25a-*`; `target/25a-tested-source.sha256` binds the tested driver, allocation test and lockfile, and `sha256sum -c` passed after testing. The candidate is the clean starting HEAD plus the listed source changes; no commit contains them yet. The initial focused-test baseline was 3 passed; a complete pre-change workspace count was not measured.

| Exact command | Observed result |
| --- | --- |
| `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25A/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --locked startup_timing --lib` | Exit 0; 3 passed, 0 failed, 199 filtered. |
| `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25A/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 fmt --all -- --check` | Exit 0. |
| `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25A/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Exit 0. |
| `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25A/target CARGO_BUILD_JOBS=2 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe __GLX_VENDOR_LIBRARY_NAME=mesa /usr/bin/xvfb-run -a /home/johnny/.cargo/bin/cargo +1.97.0 test --workspace --locked` | Exit 1: Xvfb aborted and `xvfb-run` failed to kill it. Test binaries reported 714 passed, 0 failed, 17 ignored; this is not a successful command gate. |
| `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25A/target CARGO_BUILD_JOBS=2 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe __GLX_VENDOR_LIBRARY_NAME=mesa __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json /usr/bin/xvfb-run -a /home/johnny/.cargo/bin/cargo +1.97.0 test --workspace --locked` | Exit 0; 714 passed, 0 failed, 17 ignored. Process-local EGL selection only. |
| `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-25A/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | Exit 0; 38 passed, 0 failed, including the new startup case. |
| `git diff --check d514f0f7a5e2978269291fa7417e00b32e06c4ae HEAD` | Exit 2 at unchanged starting HEAD: prior audit lines 3 and 4 had trailing whitespace. Working-tree correction is present but cannot affect this HEAD-only check until committed. |
| `git diff --check d514f0f7a5e2978269291fa7417e00b32e06c4ae` | Exit 0 for tracked candidate changes; this does not include this untracked report. |
| `git add -- crates/daw-engine/src/driver.rs crates/daw-engine/tests/rt_no_alloc.rs docs/agent-reports/2026-12-03-cube-25a-pipewire-audit.md docs/agent-reports/2026-12-04-cube-25a-validation.md` | Exit 128: cannot create `/home/johnny/Projects/Rustie/.git/worktrees/cube-25A/index.lock`: read-only file system. No commit was possible. |

Diagnostic: `/usr/bin/xvfb-run -a -e target/25a-xvfb-error.log /usr/bin/true` reproduced exit 1; the saved backtrace includes NVIDIA EGL and a segmentation fault. The same no-op with the Mesa EGL environment above exited 0. This supports an environment-specific diagnosis, not a claim about the root cause inside the graphics libraries.

## 4. Known issues and honest limitations

No new runtime allocation defect was observed. This is coverage, not proof about CPAL internals, acoustic latency or the hardware path. Native PipeWire, durable identity, async startup and the full PipeWire brief remain incomplete. `object.serial` is transient. Independent review is required for the new candidate. The original workspace command and committed-HEAD diff gate have not passed in this sandbox.

## 5. What remains and recommended next priorities

The supervisor should verify the preserved files and hashes, stage and commit the four owned files in an environment authorized to write the existing Git metadata, confirm a clean worktree and rerun the base-to-new-HEAD diff check. Preserve the initial workspace failure and the successful Mesa EGL workaround. Stop for fresh independent review bound to the resulting commit. Later work must design native backend ownership and durable device identification, then carry out hardware and listening acceptance.

## 6. Git and files

Starting and current HEAD `c64cc797ad5682592fd7b21ebaf50450286ecb8f`, original base `d514f0f7a5e2978269291fa7417e00b32e06c4ae`, branch `cube/25A`. Modified: `crates/daw-engine/src/driver.rs`, `crates/daw-engine/tests/rt_no_alloc.rs`, `docs/agent-reports/2026-12-03-cube-25a-pipewire-audit.md`. Untracked: this report. Logs and hashes are ignored under `target/`. No commit, push, merge, or installation by this run; no media or screenshots produced. The report contains no device inventory or personal media.

## 7. Instructions for the next agent

Read the current policy, 25A restart task and preserved audit. Preserve this worktree and report, inspect final status and source-bound logs, and obtain an independent review of the final candidate before any integration. The coordinator owns external plan, brief and ledger updates. No milestone warrants editing outside the assigned paths in this task.

## Resume handoff

Blocked at Git staging, Codex, 2026-12-04 00:31 WET. Subscription usage and reset times unknown. Worktree, branch, starting/current SHA, dirty paths, checks, failure and next action are above. The external brief and ledger are outside assigned writable paths; coordinator must copy this checkpoint. Initial independent review predates this continuation; no fresh review, merge, push, installation, or device acceptance occurred. No tests remain running. Preserve source, commit through authorized writable Git metadata, verify clean status and base-to-HEAD diff, then arrange independent review. Owner hardware/listening and later integration gates remain open.

### Reconciled checkpoint — 2026-12-04 00:37 WET

The preceding report records the original attempt, not the current Git state. The supervisor preserved its four files in commit `a421d96725d6643d8448a8fbb128bfd0ba53ad09` on `cube/25A`; the worktree was clean at this continuation's start. `sha256sum -c target/25a-tested-source.sha256` passed for both source files and `Cargo.lock`. The original attempt's execution records confirm exit 0 for focused tests (3 passed), fmt, strict Clippy, release allocation tests (38 passed), and the Mesa EGL-selected workspace run (714 passed, 17 ignored). These checks were run on the matching source; no new source edits were made here.

`git diff --check d514f0f7a5e2978269291fa7417e00b32e06c4ae HEAD` now exits 0. The exact requested workspace command was rerun on this checkpoint and again exited 1: the test binaries reported 714 passed, 0 failed, 17 ignored, but `xvfb-run` reported `kill: (13) - No such process`. The log is `target/25a-reconciled-workspace.log`; the original failed run, diagnostics and successful process-local Mesa EGL run remain in the logs listed above. The exact unmodified workspace command is therefore still a failed gate, not a passing one.

Next: resolve the Xvfb environment and rerun the exact requested workspace command; preserve both failures and the successful EGL-selected result. Commit this reconciliation report only where the existing Git metadata is writable, verify clean status and the base-to-final-HEAD whitespace check, then stop for fresh independent review. The callback measurement is not audible onset; native PipeWire, durable identity, hardware and listening acceptance remain open. No push, merge, installation, hardware probe, or independent review occurred during this continuation. Subscription usage and reset are unknown; the coordinator owns the external brief and ledger.

Staging this report with `git add -- docs/agent-reports/2026-12-04-cube-25a-validation.md` exited 128: `/home/johnny/Projects/Rustie/.git/worktrees/cube-25A/index.lock` is on a read-only file system. The report remains the sole modified path; HEAD remains the preserved checkpoint. No commit was possible in this sandbox.

### Supervisor recovery — 2026-12-04 01:40 WET

The owner assigned the parent brief to OpenCode GPT-6 Astra. Both prior 25A
wrapper/child identities were verified dead and a fresh scoped process scan
found no remaining writer. The coordinator retains 25A's blocked ownership;
24B is active and prevents the idle-only checkpoint-resume transition.

At `a421d96725d6643d8448a8fbb128bfd0ba53ad09`,
`sha256sum -c target/25a-tested-source.sha256` independently matched the driver,
allocation test and lockfile. Original `item.completed` execution records in
`25A-5bfe9b4cefd44ae0a16348f46b8ebe7c/stdout.log` confirm exit 0 for focused tests
(3), fmt, strict Clippy, release allocation tests (38) and the Mesa EGL-selected
workspace command (714 passed, 17 ignored). These are inspected prior results,
not fresh test runs. The base-to-working-tree whitespace check also passed.

The accepted workspace environment uses the already successful process-local
Mesa EGL selection; the failed unmodified Xvfb runs above remain historical
failures, not passing gates. The current task handoff now explicitly records this
replacement and source-bound evidence reuse. No test was weakened and no system
graphics configuration changed. This report is the only changed file during
supervisor recovery. Preserve it in a clean commit, then recover through the
existing coordinator after its active attempt finishes and obtain independent
exact-commit review. Source integration and all full native-backend,
hardware/listening acceptance remain pending. Subscription counters/reset unknown.
