# Roadmap: evidence before release dates

The roadmap has acceptance gates, not a promised v1 date. Rusty does not need complete commercial-DAW feature parity to be useful, but it does need a dependable recording-to-export workflow.

| Stage | Outcome | Remaining acceptance |
|---|---|---|
| Beta 1 — make and save a song | Core recording, MIDI/audio editing, Session, effects, save/reopen and export work together | Resolve startup failures; complete physical input/output, listening and alignment; confirm supported live-insert print workflow; finish packaging and notices |
| Beta 2 — make it dependable | Repeatable creator workflows across supported environments | Device/rate recovery, measured latency and underruns, long audio streaming, long Session/plugin runs, clean install/upgrade and at least two Linux hardware/distro combinations |
| v1 — usable production release | A documented, supportable workflow for real music projects | Automation, practical warp/time stretch, sends/returns and usable PDC, MIDI/stem interchange, migrations/recovery, versioned packages and compatibility evidence |
| Research alongside the DAW | Determine whether Autonatural earns an integrated role | Real-vocal listening and quality gates, reversible workflow testing and measured time-to-result |

## Development update — 12 December 2026

Rusty is a Linux development preview. Disk streaming, recording calibration and recovery, physical routing, plug-in management and delay compensation, Arrangement bounce and stems, tempo and meter maps, loop takes, project media collection, device presets, LV2 hosting and export, Session slot recording, and clip envelopes have merged. The [development update](../README.md#development-update--12-december-2026) links the implementation and test evidence.

## Immediate priorities

1. **Qualify physical recording and playback.** Verify ALSA/JACK routing, analogue loopback, click-free tracking, interrupted-take recovery, long-session streaming and low-buffer operation with production plug-ins.
2. **Finish audio stretch and pitch.** The processing foundation has merged. Review the [playback engine](https://github.com/TheGoldiestGoldy/Rusty/pull/134), then add project persistence and clip controls.
3. **Finish Session performance capture.** Verify [playback parity](https://github.com/TheGoldiestGoldy/Rusty/pull/132) when capture starts mid-clip or during a crossfade before merging.
4. **Qualify native PipeWire.** Review the [opt-in stereo backend and fallback](https://github.com/TheGoldiestGoldy/Rusty/pull/81).
5. **Validate the Beta 1 workflow and packages.** Record, edit, mix, save, reopen and export on hardware. Check paired app and worker packages and their licence notices. [Release decision](BETA1_RELEASE_DECISION.md)

Later work includes device racks, expanded sampler and drum workflows, MIDI clock, Library search and accessibility. Beta 2 also calls for long-session and cross-distribution testing.

## Follow-ups noted by the maturity plan

- Portable projects have landed. See the [project format](PROJECT_FORMAT.md) for collection, checksums and relinking, and verify moving and reopening a complete project during Beta 1 acceptance.
- Command-based undo with minimal live graph edits, once the engine's live-edit API exists (maturity brief 1).

## v1 release test

Produce, record, edit, mix, reopen and export a real project longer than ten minutes with supported hardware and plug-ins, without data loss. Publish measured latency and deadline/underrun results, verify old-project migration and missing-device recovery, exercise plug-in faults, and reproduce installation and regression checks.

The detailed engineering plan remains in [Beta 1 roadmap](beta-plan/00-ROADMAP.md) and [post-Beta path to v1](beta-plan/09-POST-BETA-TO-V1.md). Some planned items now have implementations; the acceptance gates, not unchecked historical lists, determine release status. Autonatural remains a separate research alpha outside the documented v1 gate.
