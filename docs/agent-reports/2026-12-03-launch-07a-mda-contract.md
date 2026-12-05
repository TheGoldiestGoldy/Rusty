<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: native mda metadata checkpoint

## Implementation

Moved the PNO-1, EPN-1, SYN-1 and FM-1 existing parameter descriptions, formatters and page tables into `daw-core::native_params`. Existing first factory preset values also live in core and are referenced by the engine's first preset; there is one copy. The engine re-exports its prior metadata types and uses the same tables, so the existing UI consumes them through the existing interface. The piano polyphony and FM ratio functions used in formatting and synthesis are shared directly to preserve the same formulas. The mda/JUCE credits and third-party notices remain intact.

`track_params` now exposes source names and first-preset defaults for the full stable parameter range even when an old project's native parameter vector is short, matching the engine's existing sanitization policy. Unknown banks retain the previous generic fallback. No persisted shape, schema, project migration or user-facing automation control changed.

## Verification

An initial new regression expected the wrong last FM-1 label and failed; the observed source label is `LFO rate`. The expectation was corrected before the final test run. `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` passed. `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` passed 37/37. `cargo +1.97.0 test --workspace --locked` passed 675 tests, 0 failed, 16 ignored across 22 suites. Format and diff checks passed. See the coordinator handoff for the final commit. Tests compare all four table lengths, default ranges and first/last names, and verify metadata listings against each bank's shared table/defaults.

## Remaining work and next agent

This does not complete 07A. Core-owned sampler, drum rack and multisampler parameter identities still need definitions based on the existing fields/cells; no automation target, live dispatch, lane UI, export/playback parity or recording is implemented. In particular drum rack requires an explicit stable pad-scoped identity. Preserve the format merge gate. Do not copy metadata into a second independent table; follow the shared-source pattern and retain all source attribution. Human listening is not claimed.
