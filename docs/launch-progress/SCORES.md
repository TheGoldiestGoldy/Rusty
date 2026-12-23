# Rusty launch scores

Snapshot: 23 DEC 2026 02:24 · LISBON.

Queue 04 direct ALSA listening passed. Queue 05 verified Master and bus edits on the installed pair. Wider listening and performance checks remain open.

These are scoped engineering estimates, not release readiness. A dash means not yet scored.

Source: [progress.json](progress.json). Do not edit this generated table separately.

## First session

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 01 | Record independent takes and restart cleanly | 75% | Multitrack recording, media publication, combined repairs and later waveform/restart tests merged. MIDI recording follow-up #246, physical recording/monitoring and AIR acceptance remain open. [#235](https://github.com/TheGoldiestGoldy/Rusty/pull/235), [#237](https://github.com/TheGoldiestGoldy/Rusty/pull/237), [#239](https://github.com/TheGoldiestGoldy/Rusty/pull/239), [#242](https://github.com/TheGoldiestGoldy/Rusty/pull/242), [#245](https://github.com/TheGoldiestGoldy/Rusty/pull/245), [#254](https://github.com/TheGoldiestGoldy/Rusty/pull/254), [#255](https://github.com/TheGoldiestGoldy/Rusty/pull/255), [#256](https://github.com/TheGoldiestGoldy/Rusty/pull/256), [#246](https://github.com/TheGoldiestGoldy/Rusty/pull/246) |
| 02 | Assign inputs and survive device loss | — |   |
| 03 | Explain real latency and apply buffers safely | — |   |
| 04 | Close the direct ALSA listening gap | 100% | Direct ALSA listening passed on bfafd287f82a using the M-Audio AIR interface at 48 kHz with a 128-frame period. Six tracks played cleanly without clicks or gaps. This covers the requested listening check on one machine. [Paired application evidence](https://github.com/TheGoldiestGoldy/Rusty/blob/f4e5bd3490e8abccaea3086ac68306ad088e7565/docs/agent-reports/2026-12-23-q05-mastering.md#paired-application-evidence). [#257](https://github.com/TheGoldiestGoldy/Rusty/pull/257) |
| 05 | Verify the installed editable chain prerequisite | 75% | Checked the paired 937764449d01 install with Clean Finish and Drum Glue, including order, edits, undo, cold reopen, decoded exports, bypass and monitor exclusion. Both sides of the Master comparison sounded clean. Wider listening, discovery, performance and true-peak protection remain open. [Paired application evidence](https://github.com/TheGoldiestGoldy/Rusty/blob/f4e5bd3490e8abccaea3086ac68306ad088e7565/docs/agent-reports/2026-12-23-q05-mastering.md#paired-application-evidence). [#209](https://github.com/TheGoldiestGoldy/Rusty/pull/209), [#257](https://github.com/TheGoldiestGoldy/Rusty/pull/257) |
| 06 | Close delayed sample import and selection gaps | 75% | Queued import and Undo fixes merged; remaining hold-through-drag and direct Library drag or installed acceptance are not signed off. [#226](https://github.com/TheGoldiestGoldy/Rusty/pull/226), [#230](https://github.com/TheGoldiestGoldy/Rusty/pull/230), [#234](https://github.com/TheGoldiestGoldy/Rusty/pull/234) |
| 07 | Edit selected notes and zoom pitch rows | — |   |
| 08 | Reproduce mixed CLAP and LV2 export | — |   |

## Daily use

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 09 | Verify transport on the paired build | 100% | Verified the installed app and worker at bfafd287f82a. All 56 layouts passed and 112 transport crops matched the candidate. Tested press, release and live MIDI count-in on paced ALSA null. Physical listening remains separate. [#213](https://github.com/TheGoldiestGoldy/Rusty/pull/213), [#251](https://github.com/TheGoldiestGoldy/Rusty/pull/251) |
| 10 | Finish worker capacity and expression qualification | 75% | Per-note expression capture, playback and export plus combined recording/MIDI repairs merged. MIDI recording follow-up #246, installed paired verification and physical MPE qualification remain open. [#223](https://github.com/TheGoldiestGoldy/Rusty/pull/223), [#232](https://github.com/TheGoldiestGoldy/Rusty/pull/232), [#240](https://github.com/TheGoldiestGoldy/Rusty/pull/240), [#243](https://github.com/TheGoldiestGoldy/Rusty/pull/243), [#245](https://github.com/TheGoldiestGoldy/Rusty/pull/245), [#246](https://github.com/TheGoldiestGoldy/Rusty/pull/246) |
| 11 | Verify plug-in lifecycle under load | — |   |
| 12 | Keep plug-in parameter searches local | — |   |
| 13 | Fix only outstanding drum step gestures | — |   |
| 14 | Make wheel controls and BPM consistent | — |   |
| 15 | Check 96 kHz compensation transitions | — |   |
| 16 | Check modulation across tempo and meter changes | 75% | Timeline-following modulation merged; integration and listening are open. Queue 15 compensation is separate. [#228](https://github.com/TheGoldiestGoldy/Rusty/pull/228) |
| 17 | Recover supported existing SFZ patches | — |   |
| 18 | Verify recorded patches and factory previews | 50% | Accepted-catalogue preview generation and fallback merged with hosted checks passing. A private package audit covered 290 instruments and 16 kits; installed preview listening and the full recorded-patch qualification matrix remain open. [#241](https://github.com/TheGoldiestGoldy/Rusty/pull/241) |
| 19 | Close only unmatched desktop and hardening cases | — |   |

## Release

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 20 | Complete keyboard and screen-reader access | — |   |
| 21 | Clear source and sound rights once | — |   |
| 22 | Measure and repair proven performance regressions | — |   |
| 23 | Build one paired Linux staging tree | — |   |
| 24 | Qualify the Flatpak sandbox | — |   |
| 25 | Qualify Debian RPM and Arch recipes | — |   |
| 26 | Prove safe updates and rollback | — |   |
| 27 | Refresh shortcuts manual and demo evidence | — |   |
| 28 | Finish the optional desktop tour | — |   |
| 29 | Update the architecture explainer by difference | — |   |
| 30 | Run the reliability matrix on one candidate | — |   |
| 31 | Run the musical acceptance on both machines | — |   |
| 32 | Verify final packages and reproducibility | — |   |
| 33 | Validate site and launch assets against the build | — |   |
| 34 | Issue the candidate release decision | — |   |
| 35 | Cut the specifically approved release | — |   |

## Composition and guidance

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 36 | Build one chord library and insertion path | — |   |
| 37 | Recognize chords and follow the effective scale | — |   |
| 38 | Suggest and audition the next chord | — |   |
| 39 | Guide a private mastering pass | — |   |

## Usability run

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 40 | Compare named mixer snapshots | — |   |
| 41 | Program conditional notes and ratchets | — |   |
| 42 | Recover the last minute of master audio | — |   |
| 43 | Find similar sounds and exact duplicates | — |   |
| 44 | Audition ranked replacements in context | — |   |
| 45 | Extract a groove from a recording | — |   |
| 46 | Render a playable SFZ instrument | — |   |
| 47 | Switch between named track versions | — |   |
| 48 | Follow a drifting performance tempo | — |   |
| 49 | Convert a single melody to MIDI | — |   |
| 50 | Edit an Arrangement chord lane | — |   |
| 51 | Preview repeatable MIDI variations | — |   |
| 52 | Bring selected tracks into another project | — |   |
| 53 | Import DAWproject tracks | — |   |
| 54 | Import LMMS patterns | — |   |
| 55 | Import Ableton Arrangement clips | — |   |
| 56 | Import FL Studio note patterns | — |   |
| 57 | Import GarageBand audio regions | — |   |
| 58 | Align a doubled vocal to its guide | — |   |

## Mix and master

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 59 | Bind existing services | — |   |
| 60 | Capture and measure | — |   |
| 61 | Audition and commit | — |   |
| 62 | Verify delivery | — |   |
| 63 | Finish | — |   |
| 64 | Set trim | — |   |
| 65 | Ride a phrase | — |   |
| 66 | Make room | — |   |
| 67 | Find costly peaks | — |   |
| 68 | Check translation | — |   |
| 69 | Rough balance | — |   |
| 70 | Use this balance | — |   |
| 71 | Check a reference | — |   |
| 72 | Separate kick and bass | — |   |
| 73 | Clear a return | — |   |
| 74 | Keep punch | — |   |
| 75 | Glue a group | — |   |
| 76 | Soften sibilance | — |   |
| 77 | Place supporting parts | — |   |
| 78 | Desk color | — |   |
| 79 | Capture check | — |   |
| 80 | Check related microphones | — |   |
| 81 | One dynamic bell | — |   |
| 82 | Control a ringing note | — |   |
| 83 | Whole toolkit qualification | — |   |

## Foundry start

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 84 | Compare the legacy renders | — |   |
| 85 | Draw the basic rack face | — |   |
| 86 | Decode a strict v1 recipe | — |   |
| 87 | Replay the numeric design oracle | — |   |
| 88 | Generate fixed listening assets and blind order | — |   |
| 89 | Canonical bytes and seed streams | — |   |
| 90 | Declare worker-only render types | — |   |
| 91 | Wire style tables and Bank A | — |   |
| 92 | Resolve bounded physical roles | — |   |
| 93 | Contact pulse and stable modes | — |   |
| 94 | Reserve render memory before dispatch | — |   |
| 95 | Render tuned kick and tom bodies | — |   |
| 96 | Filtered noise and metal oscillator | — |   |
| 97 | Define sample-table swap messages | — |   |
| 98 | Head-driven snare wires | — |   |
| 99 | Shared hat pole bank | — |   |

## Foundry core

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 100 | Bound and cancel background jobs | — |   |
| 101 | Calibrate physical and rack gain | — |   |
| 102 | Four-times clean saturator | — |   |
| 103 | Keep retired pad voices alive through the fade | — |   |
| 104 | Dither and PCM conversion | — |   |
| 105 | Add electronic kick transient | — |   |
| 106 | Rim and clap voices | — |   |
| 107 | Hat contact and pedal tick | — |   |
| 108 | Attach a versioned per-bank binding | — |   |
| 109 | Stage document-owned immutable WAVs | — |   |
| 110 | Final PCM ceiling and room | — |   |
| 111 | Lock and evolve per pad | — |   |
| 112 | Publish verified decoded samples to the cache | — |   |
| 113 | Swap one complete bank at a block boundary | — |   |
| 114 | Route render jobs to registered voices | — |   |
| 115 | Index live drum targets as the graph is built | — |   |
| 116 | Relocate on save and collect | — |   |
| 117 | Connect generation to the encoder and UI job result | — |   |
| 118 | Keep undo and recovery assets reachable | — |   |
| 119 | Drive the audition transaction from control state | — |   |
| 120 | Hand, wood and bell voices | — |   |
| 121 | Route preview and Apply to the live rack | — |   |
| 122 | Shaker collisions and bounded FM | — |   |
| 123 | Exercise persisted Apply and restore | — |   |
| 124 | Linear ride and crash | — |   |
| 125 | Connect Basic controls and keyboard flow | — |   |
| 126 | Snare articulations | — |   |
| 127 | Prove the first playable project | — |   |
| 128 | Complete sixteen-pad dispatch | — |   |
| 129 | Compile velocity intervals | — |   |
| 130 | Write the portable export directory | — |   |
| 131 | Plate ablation fixtures | — |   |
| 132 | Prepare and record producer pilot | — |   |
| 133 | Apply accepted 350 layer slots | — |   |
| 134 | Freeze descriptor scoring for discovery | — |   |
| 135 | Add the family-specific voice inspector | — |   |
| 136 | Bounded similarity selection | — |   |
| 137 | Import and share canonical recipes | — |   |
| 138 | Verify full kit bundle import | — |   |
| 139 | Layer playback and export parity | — |   |
| 140 | Build the rights and package inventory | — |   |
| 141 | Map all Advanced pages and file controls | — |   |
| 142 | Audit release DSP against reference fixtures | — |   |
| 143 | Benchmark click-to-audition and RAM | — |   |
| 144 | Expose native accessibility and verify focus | — |   |
| 145 | Stress callback, failure paths and portability | — |   |
| 146 | Apply the blinded confirmation rule | — |   |
| 147 | Capture portability and recovery evidence | — |   |
| 148 | Write and walk the user procedure | — |   |
| 149 | Verify final candidate and integrate | — |   |
| 150 | Qualify installed app with owner | — |   |

## Foundry optional

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 151 | Write a deterministic stored ZIP | — |   |
| 152 | Reject invalid or oversized ZIP directories | — |   |
| 153 | Build the inverse target and loss fixture | — |   |
| 154 | Run fixed-budget fitting comparison | — |   |
| 155 | Run the differentiable membrane comparator | — |   |
| 156 | Evaluate tabulated and learned priors | — |   |
| 157 | Decide learned prior from blind evidence | — |   |
| 158 | Implement the offline nonlinear plate reference | — |   |
| 159 | Implement the bounded Studio transfer comparator | — |   |
| 160 | Score the Studio comparison | — |   |

## Post-beta

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 161 | Qualify Atomik Rack before synth integration | — |   |
| 162 | Add the qualified synth editor and sounds | — |   |
