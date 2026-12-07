<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: FILTER cutoff playback

## What changed

Saved FILTER cutoff lanes on tracks and the master compile to Arrangement commands addressed by graph node, native effect UID, and parameter ID. The compiler rejects missing, ambiguous, bypassed and wrong-kind effects. Audio track monitor and clip nodes receive the same cutoff curve.

The native rack dispatches only the supported cutoff parameter. Each FILTER stores its own fixed-size log-frequency ramp and feeds it into the existing per-sample cutoff smoother. The ramp leaves the shared manual bank untouched. Sequencer replacement clears old overlays before chase, so an absent or bypassed lane returns to manual cutoff. Graph swaps get separate overlays for the old and new graph.

## Verification

The headless export regression compares PCM at 1, 64, 128 and 512 frames per callback, checks seek and loop chase, and exercises replacing an active schedule with one that disables the lane. It also checks bypassed and replaced IDs and master node binding. The release allocation suite adds 64 simultaneous cutoff lanes plus a mixer lane under seek and loop. No GUI or listening pass.

## Git and next work

Isolated worktree `/home/johnny/Projects/Rustie-wt/07a-param-contract`, branch `launch/07a-param-contract`; baseline `ead3100`, with `origin/main` at ancestor `2c39523`. No new format change. Schema 5 still waits for independent QA and explicit owner approval before any merge.

Remaining: qualify live graph swaps and comparative stress CPU, implement additional native effect/instrument fields with device-specific smoothing, and add native/master lane authoring. Recording and manual override are 07B.
