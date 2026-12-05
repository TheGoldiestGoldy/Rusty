<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: Arrangement send automation

## What changed

- `daw-engine` compiles send automation commands through the existing Arrangement sequencer. Each routed edge stores one bounded linear ramp. Seek and loop chase set the gain immediately. Manual send commands still use the existing dB glide.
- `daw-ui` compiles automation for the actual send edges in the live or offline graph, including separate pre-fader monitor paths and post-fader plug-in buses where present. Pre-fader automation observes the same mute, solo and arm rules as the manual route. Changing those gates does not overwrite the ramp.
- Right-click a mixer send knob and select **Show send automation**. The Arrangement lane starts at the current manual send level. Disabling or removing the lane returns control to the manual send. Deleting a return removes its send lanes in the track deletion's undo step.

## Verification

Tests exercise authored lane playback/export PCM parity, live mute gating, and allocation-free chase and ramps on 64 send lanes alongside a master gain lane. These are headless tests; GUI inspection, independent QA and listening remain open.

## Git and handoff

Resumed from `86687b7` on `launch/07a-param-contract` in `/home/johnny/Projects/Rustie-wt/07a-param-contract`; integrated `origin/main` at `2c39523` in `c97616b`, resolving only the changelog by retaining both entries. No additional schema change. Schema 5 still requires explicit owner approval and independent QA before merge.

Native effect and instrument dispatch remain open. Start with one native effect ramp: keep the current base bank and a graph-local automation overlay, leave the base bank available to unautomated fields, and apply values inside both render paths. Verify that DSP smoothers follow a moving target without full-bank per-sample retargeting. Instrument-specific sample paths, broader lane authoring and 07B recording are still pending.
