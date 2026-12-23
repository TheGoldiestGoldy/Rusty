# Root-cause investigation

Diagnose Rusty bugs, crashes, CI failures, audio dropouts and regressions before proposing a fix.

## Workflow
1. Define symptom, expected behavior, reproduction, affected commit/environment and severity. Collect logs, traces and relevant code. Preserve evidence and do not start with speculative edits.
2. Form a small ranked set of hypotheses; for each identify a discriminating observation or test. Reproduce with the smallest safe case and compare known-good behavior.
3. Trace the causal chain to the failing invariant. Separate root cause from symptoms and unrelated warnings; explicitly label confidence and alternative causes.
4. Propose minimal fix and a regression test that fails before and passes after. Implement only if authorized; verify the original reproduction and adjacent cases.
5. Report evidence, exact commands, diagnosis, fix status, remaining uncertainty and blockers.
