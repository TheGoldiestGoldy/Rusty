# Dependency waves

Owner-directed manual launches remain paused. The waves are a dependency map. Apply live prerequisites, ownership, two-lane limit, shared build and independent review gates before the owner launches a specific brief. Software from 180 (#104) and 201 (#105) is merged and installed. Their acceptance caveats and dependency edges remain. Existing 220 is already assigned and retains its hard manifest gate. 040’s objective matrix and owner JACK listening are documented. Direct ALSA listening remains open. 110 residual qualification and the website packet remain separate.

Qualification precedes the implementation tranche inside 240, 290, 360, 370, 380 and 390. The owner selects each tranche. 360/370/380 share one exact FunDSP dependency decision and feature set. They can run their native-only work independently until shared-file ownership or package selection requires serialization. 390’s measured CPU failure holds product integration. Its architect owns the next bounded profile. 400 and 420 wait for the accepted manifest, asset policy and channel/event contract. Preserve 220 → 230, 240 → 250 → 340, 270 → 280/370, and 290 → 300. 490 consolidates accepted inventory from 240/300/360/370/380/400/420. Keep the introduction gates on their individual PRs and retain the original release gates.

## What can be handed off now

- **Engineering after ordinary pickup checks:** 190 (automation gestures) and 320 (presets and A/B) are clear first handoffs. 270 can start from the existing meter and mixer code. 210, 410 and 430 have their software prerequisite refs on main; check live worktree ownership before selecting one. 310 is desktop acceptance. For 260, confirm the normal-launch and feature smoke closeout in 201's handoff before starting the Arrangement and Precision Timing chain.
- **Qualification first:** 360’s first chorus pilot selected the native delay after comparing pinned FunDSP; the owner accepted listening. The bounded flanger-kernel qualification passed on 10 December. Its FunDSP import is held for owner approval, and later 360 effects remain paused. 240 can start its pinned Signalsmith wrapper probe and 290 can start the real Lilv worker fixture. 380 can qualify the locked FFT path and an eight-line FDN. These are bounded first steps and require an owner-selected launch.
- **Held work:** 390 has a failed CPU target and an architect-owned profile next. 400 and 420 require the accepted 390 handoff. 220 stays with its current owner and its hash/manifest decision remains open. 040 has an owner listening item on direct ALSA. Check the original live handoffs for any later decisions.

Precision Timing follows 260 → 260-2A → 260-2B → 260-2C. 350 also needs 260-2A; 470 also needs 260-2C, which retains 470 → 480/520 and their existing successors. 270 and 250 retain their original ordering. Owner dispatch remains paused; do not launch until Johnny explicitly selects a brief. [File ownership and handoffs](precision-timing-agents/README.md).

| ID | Prerequisite | Status / model | Assignment file | Next gate |
|---|---|---|---|---|
| 260-2A | 260 | WAIT-PREREQUISITES / M | [Grid math and independent STEP density](precision-timing-agents/260-2A-grid-math-and-step-density.md) | Accept 260 implementation, smoke and install; then owner-selected launch. |
| 260-2B | 260-2A | WAIT-PREREQUISITES / M | [Fixed/adaptive grids, zoom and bounded viewport](precision-timing-agents/260-2B-fixed-adaptive-grid-and-zoom.md) | Accept 2A implementation, tests, review and install; then owner-selected launch. |
| 260-2C | 260-2B | WAIT-PREREQUISITES / M | [MIDI precision, quantization and timing readout](precision-timing-agents/260-2C-midi-precision-and-quantize.md) | Accept 2B implementation, cross-editor tests, review and install; then owner-selected launch. |


Downstream gates remain on their existing assignments: 470 verifies accessible controls after 2C; 480 profiles visible-grid rendering at max zoom/far offset; 510 refreshes the final feature-bearing package smoke; 520 updates the manual/demo; 550 checks undo/reopen and unchanged playback/export; 560 performs owner musical/hardware acceptance. Package infrastructure can proceed on its existing schedule; do not treat an earlier package run as evidence for the later feature-bearing candidate.
Wave 1: 040, 190, 210, 220, 240, 260, 270, 290, 310, 320, 360, 380, 390, 410, 430
Wave 2: 230, 250, 260-2A, 280, 300, 330, 370, 400, 420, 440, 450
Wave 3: 260-2B, 340, 350, 460, 490
Wave 4: 260-2C, 500
Wave 5: 470, 502, 504
Wave 6: 480, 510
Wave 7: 520
Wave 8: 530, 540
Wave 9: 550
Wave 10: 560, 570
Wave 11: 580
Wave 12: 590
Wave 13: 600

## Reuse sessions without weakening gates
Related pairs/families: 180→260 (clock), 190→440 (automation capture), 201→260 (render), 210→440 (capture), 220→230 (durability), 240→250→340 (warp), 270→280/350/370 (mixer), 290→300 (LV2), 320→330/400/450 (presets), 360/370/380 (device registration pattern), 390→400 (synth), 410→420 (MIDI), 430→440 (Session), 450→460 (library), 500→502/504→510 (packaging), 520→530/540 (docs), 550→560/570→580→590→600 (release). Reuse context, test fixtures and controlled target only when compatible. Owner may launch successive IDs in one session, but complete each original acceptance, independent review, commit, merge/install and ledger before starting next. Do not merge unrelated scope or bypass prereqs. Avoid concurrent writers on common graph/model/UI paths. No automatic dispatch.
