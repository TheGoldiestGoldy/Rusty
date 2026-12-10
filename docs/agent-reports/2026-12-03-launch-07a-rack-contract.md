<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: drum rack and multisampler parameter metadata checkpoint

## Implementation

`daw-core::rack_params` defines seven pad-scoped drum fields with indices matching the current seven atomic cells per pad, and four multisampler parameter IDs corresponding to its separate atomics. Values use existing state defaults and engine limits. The drum engine consumes the shared field identities to address its cells, and the multisampler engine consumes the shared bounds. Multisampler gain explicitly distinguishes the 0.7 creation default from the 1.0 knob reset. Tests exercise every pad's identity and defaults, invalid pad indexes, multisampler defaults, and the engine's existing drum cell layout. Project serialization and user-facing controls are unchanged.

## Verification

Rust 1.97.0: full workspace 682 passed, 0 failed, 16 ignored; release `rt_no_alloc` 37 passed. Those ran before the final metadata-only `control_reset` addition; after it, strict workspace Clippy, format, diff check and both focused rack metadata tests passed. No new automation playback, export parity or physical listening is claimed.

## Remaining work

These IDs are foundations only. Their UI controls still need to consume the shared metadata. Drum decay stores 0–10 seconds, while the existing knob traverses 0–2 seconds; preserve or deliberately reconcile the separate storage and control ranges before wiring normalized values. There are no device/send/master automation targets, live dispatch, lanes or recording; 07A and 07 remain incomplete. The saved-model format merge gate, independent review, and realtime/seek/loop/export-parity tests remain mandatory.
