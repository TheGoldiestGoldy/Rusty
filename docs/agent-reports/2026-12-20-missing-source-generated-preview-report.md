# Rustie Agent Report: 2026-12-20 / Missing-source generated preview fallback

> **Status:** Partial. The source change and regression test are written; execution and validation were blocked because the command tool was unavailable.
> **Workspace:** `~/Projects/rust-daw`
> **Agent and date:** Gitar, 2026-12-20

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Factory preview fallback | `crates/daw-ui/src/studio_factory.rs` | If a raw lookup completes with `MissingSource` but a generated preview is ready, start the generated preview instead of reporting the missing-source failure. Other generated-preview states retain the existing failure behavior. | Implemented; validation not run |
| Regression coverage | `crates/daw-ui/src/studio_factory.rs` | Added a test injecting a missing-source result while a generated preview is available; it asserts the generated file is selected and no preview error is reported. | Added; not executed |

This changes preview behavior, not appearance. No documentation about product behavior beyond this report was changed.

## 2. Current state and real screenshots

This is a non-visual fallback behavior change. No screenshot was needed or captured. The regression test is intended to observe the selected preview track and error state, but could not be run in this environment.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Focused regression | `mise x rust@stable -- cargo test -p daw-ui missing_raw_source_uses_ready_generated_preview` | Not run. The Bash execution tool returned `NOT AVAILABLE` before a command could execute. |
| Rust format | `mise x rust@stable -- cargo fmt --all -- --check` | Not run; command execution unavailable. |
| Workspace tests | `mise x rust@stable -- cargo test --workspace` | Not run; command execution unavailable. |
| Clippy | `mise x rust@stable -- cargo clippy --workspace --all-targets -- -D warnings` | Not run; command execution unavailable. |
| Release UI build | `mise x rust@stable -- cargo build --release -p daw-ui` | Not run; command execution unavailable. |
| App/audio behavior | No GUI or audio check performed. | Not tested; this was a narrow source-level fallback fix. |
| Git state/commit | `git status --short --branch && git add -A && git commit --no-verify -m "fix: use generated preview when raw source is missing"` | Not available: the Bash execution tool returned `NOT AVAILABLE`; no status inspection or commit occurred. Nothing was pushed. |

The validation status remains unavailable because no relevant check could execute.

## 4. Known issues and limitations

- The targeted regression and compilation have not been verified. Run them before relying on the change.
- The change handles the reported `MissingSource` case only. Raw lookup errors retain their prior behavior.
- Branch, HEAD, and pre-existing working-tree changes could not be inspected because command execution was unavailable.

## 5. What remains: next priorities

- **P0:** Run the focused regression, formatting check, workspace tests, strict Clippy, and release UI build. Address any failure introduced by the change.
- **P1:** If those checks pass, confirm the fallback in the running app with an asset whose raw source is missing while its generated preview remains available.

## 6. Git state and deliverables

- Branch and HEAD: Not checked; command execution unavailable.
- Committed: No. Pushed: No.
- Changed/untracked files: `crates/daw-ui/src/studio_factory.rs`; `docs/agent-reports/2026-12-20-missing-source-generated-preview-report.md`.
- New artifacts/screenshots: None.
- Secret/privacy checks: No dedicated scan performed; no content was published or sent externally.

## 7. Next-agent handoff

Run the focused `missing_raw_source_uses_ready_generated_preview` test first, then the repository Rust validation gates listed above. Inspect Git state before committing so pre-existing work is preserved. No audio or visual acceptance was performed or required for the code-level regression test.
