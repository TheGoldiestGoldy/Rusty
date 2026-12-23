# End-to-end QA

Test Rusty workflows and regressions across supported Linux desktop, audio engine, plugins, export and web surfaces.

## Workflow
1. Define acceptance criteria, build/commit, environment, test data and supported hardware. Build a risk-based matrix with normal, boundary, failure, recovery and persistence cases.
2. Run documented automated tests first, then applicable real UI/hardware workflows: transport, record/playback, editing, routing, plugin load/failure, export, save/reopen, device changes. Avoid destructive tests on production data.
3. Capture reproducible steps, expected vs actual, severity, logs/screenshots and exact build. Mark each case pass/fail/blocked/not run; do not equate unit tests with hardware acceptance.
4. Fix only authorized defects, re-run the failed case and neighboring regressions. Confirm actual output (for audio, include relevant sample/format/latency checks).
5. Return a concise matrix, release blockers, evidence and residual risks.
