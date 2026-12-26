# Rusty agent report · Sandbox loopback probes · 26 December 2026

Codex implemented this change on `codex/sandbox-loopback`.

## 1. What I implemented

In `crates/daw-plugin-host/tests/plugin_sandbox.rs` and
`crates/daw-plugin-host/tests/fixtures/rusty-test-clap/src/lib.rs`, the probes
now use typed IPv4 loopback addresses and let the OS choose the ports.
The sandbox policy and expected TCP and UDP results are unchanged.
`AGENTS.md` records the rule and `scripts/tests/test_loopback.py` checks
integration tests and fixtures in the existing CI suite.

## 2. Current state and real screenshots

The regression test identified the four literals from DevSkim DS162092
alerts #878–881 at sandbox lines 296, 297, 302 and fixture line 1199.
It found none after the change. No interface changed.

## 3. Verification

The writer ran `python3 -m unittest scripts.tests.test_loopback`,
`python3 scripts/check-source-layout.py` and
`python3 scripts/check-license-compliance.py`. All passed after the fix.
The separate tester owns Rust checks. The writer did not build, launch or
listen to the app.

## 4. Known issues and limitations

The guard detects common quoted endpoints in Rust integration tests.
It cannot prove runtime network isolation or certify a clean GitHub scan.

## 5. What remains

Confirm the sandbox suite still passes and check DevSkim on the PR.
Verify closure on the default branch after an authorized merge and scan.

## 6. Git state and deliverables

The writer prepared the four files above and this report from
`dae07f302f92a1864e38fb3ccb12f35ca8297b57` for local commit.
Reviewed the changes for private data. The lead handles push and review.

## 7. Next-agent handoff

Read current `AGENTS.md`. Run the guard and
`python3 scripts/test-local.py -p daw-plugin-host --test plugin_sandbox`.
Check TCP refusal and UDP success on a supported kernel. Keep the probes
and scanner enabled.
