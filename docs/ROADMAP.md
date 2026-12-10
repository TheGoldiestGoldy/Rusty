# Roadmap: evidence before release dates

The roadmap has acceptance gates, not a promised v1 date. Rusty does not need complete commercial-DAW feature parity to be useful, but it does need a dependable recording-to-export workflow.

| Stage | Outcome | Remaining acceptance |
|---|---|---|
| Beta 1 — make and save a song | Core recording, MIDI/audio editing, Session, effects, save/reopen and export work together | Resolve startup failures; complete physical input/output, listening and alignment; confirm supported live-insert print workflow; finish packaging and notices |
| Beta 2 — make it dependable | Repeatable creator workflows across supported environments | Device/rate recovery, measured latency and underruns, long audio streaming, long Session/plugin runs, clean install/upgrade and at least two Linux hardware/distro combinations |
| v1 — usable production release | A documented, supportable workflow for real music projects | Automation, practical warp/time stretch, sends/returns and usable PDC, MIDI/stem interchange, migrations/recovery, versioned packages and compatibility evidence |
| Research alongside the DAW | Determine whether Autonatural earns an integrated role | Real-vocal listening and quality gates, reversible workflow testing and measured time-to-result |

## Development update — 8 December 2026

**Development preview; release acceptance remains open.** Evidence baseline: merged main `b5ea582` (7 December). The numbers below are reported by the cited test runs, not a new benchmark on the release build.

| Workstream | Merged implementation and evidence | Still open |
|---|---|---|
| Direct ALSA and JACK | [#82](https://github.com/TheGoldiestGoldy/Rusty/pull/82), [#86](https://github.com/TheGoldiestGoldy/Rusty/pull/86): AIR 192\|6 stereo capture at 48 kHz/128 frames; standalone JACK recording fixture | Physical listening, timing and backend acceptance |
| Disk streaming | [#83](https://github.com/TheGoldiestGoldy/Rusty/pull/83)–[#87](https://github.com/TheGoldiestGoldy/Rusty/pull/87): 20-minute PCM parity; 30-minute take; cached peaks; bounded export; 32-track, 60-second run with no steady disk starvation | Sustained hardware stress and listening |
| Recording calibration and recovery | [#89](https://github.com/TheGoldiestGoldy/Rusty/pull/89), [#90](https://github.com/TheGoldiestGoldy/Rusty/pull/90): measured/manual per-route offset, monitor drift handling, preservation of interrupted takes | Analogue loopback, audible alignment and recovery |
| Physical routing | [#91](https://github.com/TheGoldiestGoldy/Rusty/pull/91): selectable mono inputs and stereo output pairs; five-channel fixtures | Physical interface routing and listening |
| Plug-ins | [#55](https://github.com/TheGoldiestGoldy/Rusty/pull/55), [#80](https://github.com/TheGoldiestGoldy/Rusty/pull/80): VST3 editor/processor split, transport block timing, CLAP shared memory; 941 workspace tests and 48 allocation checks at the [reported checkpoint](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/agent-reports/2026-12-07-vst3-live-host-split.md) | Production VST3 listening, dynamic latency, VST3 shared memory and soak |
| Export | [#70](https://github.com/TheGoldiestGoldy/Rusty/pull/70): Arrangement bounce/freeze, aligned stems, WAV, FLAC, optional system LAME MP3, MIDI | Listening and documented freeze/sidechain restrictions |
| Project safety | [#88](https://github.com/TheGoldiestGoldy/Rusty/pull/88): Save As protects a read-only original even through equivalent paths | Desktop acceptance |

Next: close the physical audio and plug-in acceptance gates, then complete plug-in management, native automation, tempo/meter maps, comping and warping. Device racks, sampler/drum rack, instruments and effects, Session workflows, library improvements, accessibility, packaging and release qualification follow. No date or feature-completion percentage is promised. Native PipeWire desktop integration [#81](https://github.com/TheGoldiestGoldy/Rusty/pull/81) remains open.

## Immediate priorities

1. Qualify ALSA/JACK physical routing, tracking clicks, input calibration and interrupted-take recovery.
2. Exercise long Arrangement/Session audio, memory budgets and offline export on real hardware.
3. Finish dynamic plug-in latency, VST3 shared memory, measured bridge delay and production editor/soak acceptance.
4. Verify bounce, freeze, stems, save/reopen and real recording-to-export workflows.
5. Advance core editing, devices and Session work before final packaging, licensing and release acceptance.

## Follow-ups noted by the maturity plan

- Portable projects: collect referenced media into the project folder, relative paths with checksums and relinking (see [project format](PROJECT_FORMAT.md)). Not part of maturity brief 5.
- Command-based undo with minimal live graph edits, once the engine's live-edit API exists (maturity brief 1).

## v1 release test

Produce, record, edit, mix, reopen and export a real project longer than ten minutes with supported hardware and plug-ins, without data loss. Publish measured latency and deadline/underrun results, verify old-project migration and missing-device recovery, exercise plug-in faults, and reproduce installation and regression checks.

The detailed engineering plan remains in [Beta 1 roadmap](beta-plan/00-ROADMAP.md) and [post-Beta path to v1](beta-plan/09-POST-BETA-TO-V1.md). Some planned items now have implementations; the acceptance gates, not unchecked historical lists, determine release status. Autonatural remains a separate research alpha outside the documented v1 gate.
