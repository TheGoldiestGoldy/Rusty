<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: private offline instrument parameter handles

## Implementation

Offline graph compilation now uses per-graph private track-keyed parameter-handle maps for LNF-1, mda native instruments, drum racks, samplers and multisamplers. Nodes for the same track within that offline graph share its bank, while live UI and audio handles remain separate. This prevents building an export graph from resetting a live bank and prevents future offline parameter writes from directly changing the live bank. It does not implement automation or establish concurrent automation/export parity.

## Verification

Rust 1.97.0: workspace 684 passed, 0 failed, 16 ignored; strict workspace Clippy and format checks passed. New tests keep a live and offline graph alive simultaneously and check their native handle references are separate; they additionally verify native, sampler and drum live values are not reset. PNO-1 exercises the shared mda branch; the other three mda models were not individually tested here. A multisampler test uses an in-memory synthetic empty sample set and verifies handle separation, not audible rendering.

The first full run failed two drum UI tests because they used an offline graph to initialize handles that their assertions treated as live. Both tests now construct a live graph and retain their original edit/undo assertions. A third old test now asserts that offline compilation does not populate the live drum-handle map. The final full run passed. No physical listening is claimed.

## Remaining work

For actual automation, implement stable instrument identities and per-field frame-accurate dispatch; validate multiple offline nodes and concurrent live/export automation with audible parity. LNF-1's shared change flag can cause one of several live consumers to miss an update and needs its own fix. See `2026-12-03-launch-07a-automation-design.md`. Format changes require the owner merge gate.
