<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: FILTER cutoff lane authoring

## What changed

**Show cutoff automation** on a CHANNEL FILTER card creates a lane at the current manual cutoff using the shared logarithmic parameter contract. It selects the Arrangement and scrolls the lane into view; re-opening an existing lane preserves its points and enabled state. Track lanes appear below their track; master lanes appear below the last track. Points display frequency in Hz, and the same Arrangement controls edit, bypass or remove both kinds of lane. The manual knob value is independent of the authored points.

UI changes are in `crates/daw-ui/src/{studio_devices,studio_automation,studio_plugin_params,studio_views}.rs`, limited to native device cards and Arrangement automation. `studio_export.rs` exercises authored track and master cutoff lanes through WAV export. The 01b Settings search code is outside this change.

## Verification

The headless egui test presses the actual FILTER card button for a track and for the master, checks duplicate prevention, automatic scroll, normalized initial value, point creation, lane toggle, unchanged manual cutoff and save/reopen. The PCM regression exercises authored track and master lanes. A synthetic project also opened in the release build on Xvfb. The first capture revealed that the MASTER header covered the lane controls; a follow-up moved the lanes beneath the header. Physical listening and owner GUI acceptance are pending.

## Git and handoff

Resumed from `a72b7c1` in `/home/johnny/Projects/Rustie-wt/07a-param-contract`; `origin/main` was the ancestor `2c39523`. No new persistence shape or audio engine changes. Independent QA and explicit owner approval are still required before merging the branch's schema 5 change.

Next: extend dispatch to another field only after defining how it combines graph-local ramp and knob smoothing, then cover PCM, chase and allocation. Also qualify live crossfade continuity and comparative CPU load. Broad lane discovery, master volume authoring, curves and recording remain open.
