# Rusty launch scores

Snapshot: 27 DEC 2026 00:47 · LISBON.

Q07: core piano editing and exact pitch-wheel controls merged; desktop delivery, trimmed-note semantics, saved clip and owner acceptance open. Q08: owner accepted all five installed application tests on 767eef5c396f; scoped mixed export complete. Q02: MON discovery repaired; final physical retest and recovery clarity open. Q17: exact current sweep and repaired-patch boundaries verified; physical listening open. Q18: measured factory gain and cold-start fix verified; 287/290 offline pass, three random-layer cases, runtime limits and listening open. Q12: owner approved 75% after installed search, reopen and X verification; full owner desktop acceptance remains open. Q03: tested buffer refusal rollback merged; real backend reopen, physical calibration and owner acceptance open. Q13: STEP/piano history and overdub guard repairs merged; native gestures/playback and owner acceptance open. Q14: tempo bounds, dual-view restore and STEP pad bounds tested; full control matrix and installed desktop acceptance open. Q15: 96 kHz virtual-route 512-frame preference and exact release controls verified; physical AIR and high-load deadline open. Q19: remaining-case matrix and compact arrow repair merged; integrated desktop/owner gates open.

These are scoped engineering estimates, not release readiness. A dash means not yet scored.

Source: [progress.json](progress.json). Do not edit this generated table separately.

## First session

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 01 | Record independent takes and restart cleanly | 85% | 23 Dec 21:14 UTC: #265 merged at 9353fbd after Rust checks and DevSkim passed on 5a2318f. New regressions cover Stop/seek smoothing and restart attack, allocation-free transport cuts, readable crash/write-error WAVs, quit autosave media retention and offset mismatch rejection. Direct ALSA input priority added. Paired installed acceptance, actual AIR capture/replug and listening remain open. [#265](https://github.com/TheGoldiestGoldy/Rusty/pull/265), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51434847514), [#264](https://github.com/TheGoldiestGoldy/Rusty/pull/264) |
| 02 | Assign inputs and survive device loss | 75% | 24 Dec 05:25 UTC: #283 merged at 7929428 after exact integrated Rust and DevSkim checks passed for c465f94. Test-first regressions reproduced and fixed both previously open #276 review findings: same-poll AUTO MON rebinding isolates the replacement ring from the fading graph; successful missing route retires idle probe while failed discovery preserves it. Existing capture ownership and second Record confirmation preserved. Integrated 1631 UI tests passed, including both focused regressions and #267 confirmation. #276 previously delivered input assignment, session-only MON, per-track previews and recovery wording; earlier owner AIR tests and simulated multi-track drawing were on older revisions. Matched installed app/worker, final physical input/device loss/reconnection and 092-0 clarity remain open. Prior I1 test evidence retained. [#276](https://github.com/TheGoldiestGoldy/Rusty/pull/276), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51496702245), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51496702234), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/pull/276#pullrequestreview-6489931499), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/launch-progress/evidence-2026-12-23.md#queue-02), [#283](https://github.com/TheGoldiestGoldy/Rusty/pull/283), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51513581097), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51513581051), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51513581097/job/159200546121) |
| 03 | Explain real latency and apply buffers safely | 85% | 24 Dec 20:36 UTC: #310 merged at a668ee1 after exact head 22e0c6b passed Rust checks, DevSkim and Speed and coverage and independent review. Failed atomic preference save preserves prior preference, live stream and queued intent; stopped buffer changes request fresh rewarm, native PipeWire requires explicit fixed-size choice (even same size), ALSA actual period and native PipeWire mode/quantum identify applicable calibration. Focused native suite 76 passed, zero failed, one ignored; hosted UI 1734 passed, zero failed, 38 ignored. Prior #295 readout labels predicted delay versus actual block duration. Transactional rollback after backend rejection/deferred reopen, real native server, matched installed AIR round-trip/bridge timing and owner acceptance remain open. 25 Dec 10:43 UTC: #353 merged at 95c2eeb after exact head c8df8b8 passed Rust checks, DevSkim and Speed and coverage; independent code review approved with report-hygiene suggestion. Test-first fake backend refusal at stream-open proves restoration of the previous working setting, saved preference (including originally absent), stream, playback position and stopped state after delayed reopen. Superseding trials, route change and unsupported size/fallback classification covered. Rollback substantially delivered in fixture tests, not actual backend rejection. Physical AIR/real native server, stable and constrained backend, round-trip and bridge timing, matched install and owner acceptance remain open. [#295](https://github.com/TheGoldiestGoldy/Rusty/pull/295), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51614425507), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51614425484), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/6c1ceb94c1026953e23365e1a88c7a6cca6d122e/docs/agent-reports/2026-12-24-queue-03-latency-readout-report.md), [#310](https://github.com/TheGoldiestGoldy/Rusty/pull/310), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51658062256), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51658062394), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51658062435), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/a668ee1db34ab897ded6c483877de235172311f6/docs/agent-reports/2026-12-24-queue-03-buffer-selection-report.md), [#353](https://github.com/TheGoldiestGoldy/Rusty/pull/353), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51768912912), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51768912961), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51768912994) |
| 04 | Close the direct ALSA listening gap | 100% | Owner reported six tracks played without clicks or gaps through direct ALSA on the AIR 192\|6 at 48 kHz and a 128-frame period, installed build bfafd287f82a. This closes the scoped one-machine listening check, not two-machine acceptance. [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/a07b2091b390c077563aa3b984de6dbdb9fc5dfd/docs/agent-reports/2026-12-23-q05-mastering.md#paired-application-evidence) |
| 05 | Verify the installed editable chain prerequisite | 75% | On matched app and worker 937764449d01, verified Clean Finish and Drum Glue, order and edits, undo, cold reopen, decoded exports, bypass, monitor exclusion, and unchanged impulse peak position. Owner heard both Master audition states cleanly. The separate recipe UI and schema 21 draft and broader listening remain unqualified. [#209](https://github.com/TheGoldiestGoldy/Rusty/pull/209), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/a07b2091b390c077563aa3b984de6dbdb9fc5dfd/docs/agent-reports/2026-12-23-q05-mastering.md#paired-application-evidence) |
| 06 | Close delayed sample import and selection gaps | 92% | 23 Dec 23:06 UTC: #268 merged at beee365 after Rust checks and DevSkim passed on bdef085. Regressions cover pointer-targeted track and Session drops, ordered multiple-file import, built-in effect replacement and one Undo, and sampler readiness and Undo. Agent reported private Wayland-to-XWayland drags; installed owner desktop drag/listening not verified. 25 Dec 05:03 UTC: #340 merged with exact checks green; Master-strip drop now targets the selected track in both selection cases, while empty Arrangement still creates a track. Real installed desktop drop/listening and external plug-in, MIDI-effect and nested-rack swap unqualified. +3 provisional; published score unchanged. [#268](https://github.com/TheGoldiestGoldy/Rusty/pull/268), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51456111580), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/pull/268#discussion_r5039485600), [#258](https://github.com/TheGoldiestGoldy/Rusty/pull/258), [#340](https://github.com/TheGoldiestGoldy/Rusty/pull/340), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51724581277) |
| 07 | Edit selected notes and zoom pitch rows | 75% | 26 Dec 02:51 UTC: #373 merged at 1c2f1ed after exact 12d3557 passed Rust checks, DevSkim and Speed/coverage. Both-edge shared-delta resizing, group previews and one Undo, double-click-only creation, keyboard duration steps, and Alt-wheel 12–48 px/2 per notch pointer anchoring are implemented. Report records 144 local piano tests and a hidden-screen debug run; screenshot predates the final trimmed-outline fix. Right-end edits on trimmed notes use the visible end, cutting hidden tails rather than the specified stored-duration delta; prior tests require this behavior and Undo restores tails. Real compositor Alt-wheel/Alt+Space (GNOME intercepts Alt+Space), saved 440-0 nonzero-offset clip, narrow toolbar, exact installed owner acceptance and selection handoff remain open. Independent hosted review started after owner merge. [#289](https://github.com/TheGoldiestGoldy/Rusty/pull/289), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51848744147), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51848744100), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/pull/289#issuecomment-8076224636), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/4ceb09d6c96223e8c20872e28e897c9fae5249df/docs/agent-reports/2026-12-25-q07-pitch-zoom-merge-report.md), [#373](https://github.com/TheGoldiestGoldy/Rusty/pull/373), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51884307185), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51884307347), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51884307256), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/12d35575b9f001ba94fdd3317aa38eb09e11cdc0/docs/agent-reports/2026-12-26-q07-piano-editing-report.md) |
| 08 | Reproduce mixed CLAP and LV2 export | 100% | 24 Dec 01:59 Lisbon: owner explicitly accepted all five installed application tests on 767eef5c396f after #271 merged; this closes both wet CLAP/LV2 orders, WAV mixdown, save and reopen, track bounce and listening. Paired menu installation and all five manifest hashes verified. Release diagnostics reproduced 21 WAVs byte for byte with the installed worker, and both 400-block plug-in probes had zero dry fallbacks. Post-merge Rust checks and DevSkim passed. Scoped acceptance complete. [#271](https://github.com/TheGoldiestGoldy/Rusty/pull/271), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/commit/767eef5c396f8024b3258d9f31401c469b054e91), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51477803680), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51477803688) |

## Daily use

| Queue | Launch brief | Estimate | Evidence and remaining gates |
|:---|:---|---:|:---|
| 09 | Verify transport on the paired build | 100% | Verified the installed app and worker at bfafd287f82a. All 56 layouts passed and 112 transport crops matched the candidate. Tested press, release and live MIDI count-in on paced ALSA null. Physical listening remains separate. [#213](https://github.com/TheGoldiestGoldy/Rusty/pull/213), [#251](https://github.com/TheGoldiestGoldy/Rusty/pull/251) |
| 10 | Finish worker capacity and expression qualification | 85% | 24 Dec 00:10 UTC: #246 merged at c2223d5 after Rust checks and DevSkim succeeded on 7a9b123. Regressions cover grouped MIDI admission and rejection, bounded journal recovery, preserving accepted expression and held notes, release obligations and restart rebasing after tempo/rate changes. Prior draft review and MIDI reconciliation repairs are merged; earlier worker-capacity and expression fixture evidence retained. Exact installed pair, real MIDI/MPE/clock, punch and listening qualification remain open; Link deferred. [#246](https://github.com/TheGoldiestGoldy/Rusty/pull/246), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51354348328), [#243](https://github.com/TheGoldiestGoldy/Rusty/pull/243), [#232](https://github.com/TheGoldiestGoldy/Rusty/pull/232), [#223](https://github.com/TheGoldiestGoldy/Rusty/pull/223), [#240](https://github.com/TheGoldiestGoldy/Rusty/pull/240) |
| 11 | Verify plug-in lifecycle under load | 75% | 27 Dec: #399, #401, #405 and #408 merged (main at e29547d); hosted checks and independent review passed; installed build e29547d932e9 opened on a private display with a disposable profile. Tests cover editor cycles, crash and reopen, touch-to-arm, largest state and playback under load. A replay of the 19 December LV2 dropout under load: the pre-fix build dropped blocks, the fixed build 60648aa none in 15 runs. The LSP VST3 editor passed 20 cycles on a hidden display. Open: owner listening on real hardware under load, and CLAP and VST3 editors on the normal desktop, with a VST3 other than the listed LSP entry to judge playback by ear. [#399](https://github.com/TheGoldiestGoldy/Rusty/pull/399), [#401](https://github.com/TheGoldiestGoldy/Rusty/pull/401), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/agent-reports/2026-12-26-queue-11-plugin-lifecycle-report.md), [#405](https://github.com/TheGoldiestGoldy/Rusty/pull/405), [#408](https://github.com/TheGoldiestGoldy/Rusty/pull/408), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/agent-reports/2026-12-27-queue-11-followup-report.md) |
| 12 | Keep plug-in parameter searches local | 75% | 24 Dec 20:36 UTC: #312 merged at 3899f34, exact head 5b3e954 passed Rust checks, DevSkim and Speed and coverage, independent review approved. New mandatory regression uses two distinct actual CLAP fixture workers, independent queries and painted row counts, actual channel-strip reorder and callback graph adoption, retained PIDs and search focus through card hide/reopen, then typing isolated to the correct card. Prior #278 delivered stable identity, query/focus/scroll and separate-card tests; native/filter/wheel and shared CLAP PCM checks passed. Earlier local 08736ca passed 20 enabled parameter and automation cases; four external cases ignored. This is stronger real-worker fixture evidence, not an installed vendor replay. 26 Dec: owner approved 75%. Verified matched install 3a61706e77e3: both cards took focus, filtered independently, preserved queries through Channel reopen, and right header X removed only LSP. Matched #375 controls covered reorder/query persistence and focused Delete. Earlier apparent right-side failures were a clipped test pointer. Full owner desktop acceptance remains open. [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/launch-progress/evidence-2026-12-23.md#queue-12), [#278](https://github.com/TheGoldiestGoldy/Rusty/pull/278), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51606976381), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51606976447), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/5f3e037d1efa1ab7d64ac27f954013099066d6ec/docs/agent-reports/2026-12-24-queue-12-parameter-search-port-report.md), [#312](https://github.com/TheGoldiestGoldy/Rusty/pull/312), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51659929748), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51659929599), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51659929626), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/3899f34b7d85784b77efdfac6cabf80f3eea6cb7/docs/agent-reports/2026-12-24-queue-12-real-worker-search-report.md), [#375](https://github.com/TheGoldiestGoldy/Rusty/pull/375), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/commit/3a61706e77e3af0fc1a8825ebbf070e93b2067f3) |
| 13 | Fix only outstanding drum step gestures | 85% | 25 Dec 21:35 UTC: #362, #365 and #366 merged with exact hosted Rust checks, DevSkim and Speed/coverage green; #366 head 21a21ac, merge 4be63b7. Conflicting piano previews finish before STEP changes with separate Undo; active overdub target is refused without stopping the take. Rejected retry stays available across tabs; only affected clips must be visible, unrelated frozen/recording clips do not block it, multi-clip splits retain their own Undo and rank lookup avoids cubic scans. All review threads resolved; intentionally unsupported structural reorders coalesce with a warning and some structural shortcuts remain allowed as independent edits. Native double-click/drag/playback, real text-focus, installed owner acceptance and listening remain open. [#281](https://github.com/TheGoldiestGoldy/Rusty/pull/281), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51497116327), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51497116487), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51615658110), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51615658171), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/05dede334a2986cfe3431e096050ea79613e63a2/docs/agent-reports/2026-12-24-queue-13-step-drag-port-report.md), [#297](https://github.com/TheGoldiestGoldy/Rusty/pull/297), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51626849070), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51626849066), [#362](https://github.com/TheGoldiestGoldy/Rusty/pull/362), [#365](https://github.com/TheGoldiestGoldy/Rusty/pull/365), [#366](https://github.com/TheGoldiestGoldy/Rusty/pull/366), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51828777913), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51836442335), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51848496357), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51848496302), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/pull/366#discussion_r5057247524) |
| 14 | Make wheel controls and BPM consistent | 80% | 24 Dec 18:04 UTC: #299 merged at 5f34359 after exact head 159fcd1 passed Rust checks/DevSkim and independent review. TEMPO LCD wheel previews opening BPM with fine fractional accumulation, clamp and modifiers; commits once after 180 ms idle, preserving later tempo points, drag, TAP and recording clocks. Local/mapped transport, project replacement, tiny fine-wheel inputs and one refresh/Undo regression covered; agent reported 12 tempo LCD and 22 transport tests passed, including both views. This delivers the BPM wheel component, not the complete cross-control wheel matrix. Parameter bounds/restore, pitch-zoom ownership, card discovery and gain/channel identity, matched installed physical wheel/playback and owner acceptance remain open. 25 Dec 03:23 UTC: #313 merged at b60fbe5 after exact head e205f05 passed Rust/DevSkim/Speed and independent scoped review. Actual per-event Ctrl/Cmd zoom stays separate from ordinary and Shift-fine knob/fader changes; prior raw consumption honored, bounds and mixed events checked, real Mixer track ID/reorder/master ownership verified. Shared wheel ownership now substantially delivered. Full restored-value matrix, card discovery, physical wheel/playback and owner acceptance remain open; Q07 pitch-row zoom separate. 25 Dec 11:21 UTC: #356 merged at abbfb0f after exact head 5817b73 passed Rust checks, DevSkim and Speed and coverage; independent review approved with report-hygiene suggestion. Test-first fix prevents out-of-range opening tempos snapping in the wrong direction. Both Arrangement and Session now have drag step/bounds, one-decimal LCD and roundtrip restored opening/later tempo tests; STEP pad volume wheel bounds and serialization roundtrip also pass. Full native-control restored-value matrix, exact help-strip precision, Ctrl step/recording-lock behavior, card discovery and gain/channel identity, matched desktop/owner acceptance remain open. [#299](https://github.com/TheGoldiestGoldy/Rusty/pull/299), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51637026048), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51637025995), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/5f3435965b679ec2c9d86788c950ca9882f3d660/docs/agent-reports/2026-12-24-queue-14-tempo-wheel-report.md), [#313](https://github.com/TheGoldiestGoldy/Rusty/pull/313), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51693827901), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51693828036), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51693827896), [#356](https://github.com/TheGoldiestGoldy/Rusty/pull/356), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51774570208), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51774570238), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51774570313) |
| 15 | Check 96 kHz compensation transitions | 75% | 24 Dec 20:36 UTC: #305 merged at 9d7dd89 after exact head 31ab20f, Rust checks/DevSkim/Speed and coverage green and independent review approved. Reproduced #222 deferred 96 kHz sibling-route dropout (229 wholly silent postfade frames); bounded native PCM history and ownership transfer now pass six exact numerical regressions at 48/96 kHz, both mode directions, duplicate unequal-gain routes, warm/cold and prior swaps. Native/mixed allocation and release RT guards passed; hosted workspace 3121 passed, zero failed, 57 ignored. High-end 128-track steady 3.936 ms vs 2.756 ms reserve-disabled exceeds 1.333 ms/128-frame budget; memory and timing caveat retained. Complete queued rejection/retry and hardware/installed continuity/listening remain open. 25 Dec 11:21 UTC: #356 merged at abbfb0f, exact head 5817b73 passed Rust checks, DevSkim and Speed and coverage and independent review approved with report-hygiene suggestion. Release no-allocation test at 48 and 96 kHz fills two waiting graph slots, rejects a third compensated graph and retries it after the first callback frees room; all stereo sibling PCM frames remain exactly [0.25, 0.125], three graph swaps settle, no allocation. This closes the scoped queued rejection/retry fixture without a production DSP change. High-end callback budget, hardware/installed continuity and listening remain open. 26 Dec 15:56 UTC: paired 3a61706e77e3 exact-source engineering follow-up passed seven Flanger PCM and three release real-time tests. On the isolated 96 kHz stereo digital route, fixed-off and off/on/off with a 512-frame buffer preference had no multi-frame near-zero gaps; at 256, one 64-frame gap was fixed-off only. Prior 128-frame virtual route gaps occurred in both fixed and toggled runs, not an isolated mode defect. Exact synthetic 128-track/256-Flanger steady median still exceeds 1.333 ms budget (2.002 ms reserve, 1.857 ms comparator); max toggle adoption 0.0854 ms. This qualifies bounded engineering transition tests, not actual AIR period, high-end deadline or physical listening. [#305](https://github.com/TheGoldiestGoldy/Rusty/pull/305), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51652701109), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51652701256), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51652701105), [#222](https://github.com/TheGoldiestGoldy/Rusty/pull/222), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/9d7dd8966c3afd50864911b1b7b9f5c80a6419be/docs/agent-reports/2026-12-24-queue-15-flanger-compensation-report.md), [#356](https://github.com/TheGoldiestGoldy/Rusty/pull/356), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51774570208), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51774570238), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51774570313), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/commit/3a61706e77e3af0fc1a8825ebbf070e93b2067f3) |
| 16 | Check modulation across tempo and meter changes | 75% | Timeline-following modulation merged; integration and listening are open. Queue 15 compensation is separate. [#228](https://github.com/TheGoldiestGoldy/Rusty/pull/228) |
| 17 | Recover supported existing SFZ patches | 75% | 24 Dec 13:20 UTC: #280 merged at 510aaa6 after Rust checks and DevSkim passed on ae21b639. The bounded 10,240-region ceiling admits the 8,448-region keyswitched instrument; regressions verify exact edge/rejection, token and retained-path budgets and cancellation, while other independent limits stay intact. Earlier local e7b0e6b evidence: 18 parser and 16 sampler cases passed, catalogue 371/379 playable, 336 key/velocity cases finite and non-silent. Eight exceptions, exact merged-build catalogue sweep, matched installation and physical listening remain open. 26 Dec 04:23 UTC: local exact 985c697 checkout qualification confirms the prior repair: 371/379 playable, all 290 scoped candidate identities passed, same eight explicit exceptions. 336 valid key/velocity boundary cases non-silent within the established resource limit. This is local engineering verification of merged #280, not physical owner listening or new acquisition. 26 Dec: owner approved the 75% milestone. The local sweep qualified 371/379 playable patches and 336 key/velocity boundaries. Eight documented exclusions and physical listening remain. [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/main/docs/launch-progress/evidence-2026-12-23.md#queue-17), [#280](https://github.com/TheGoldiestGoldy/Rusty/pull/280), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51496719606), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51496719600), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/commit/985c697d8074850efa168e0efc0cacf3807d4b58), [#377](https://github.com/TheGoldiestGoldy/Rusty/pull/377) |
| 18 | Verify recorded patches and factory previews | 80% | Accepted-catalogue preview generation and fallback merged with hosted checks passing. A private package audit covered 290 instruments and 16 kits; installed preview listening and the full recorded-patch qualification matrix remain open. 25 Dec: #315 merged and exact Rust checks passed; ordinary fallback decoder matched two PCM samples and cleaned temporary files at 44.1/48/96-to-48 kHz. Full D-RI6 real catalogue/pack/installed preview matrix remains open. 26 Dec 04:38 UTC: local exact-source 985c697 matrix completed (242/290 pass; 45 diagnostic peak overshoots, three first-draw silent cases). Fresh-instance block comparison control matched all 90 comparisons exactly; individual random-layer silent draws remain unqualified. Four accepted-only preview entries passed generation/check; paired 1c2f1ed app/worker digital tests on isolated CC0 fixtures verified generated and raw fallback, direct playback and active preview stop. Existing normal installation content unchanged. Full D-RI6 runtime limits, gain policy, missing-file-with-manifest, transport isolation and physical owner listening remain open. 26 Dec 06:08 UTC: #380 merged at 4d3777d; corrected head a19a5f7 passed hosted Rust checks, DevSkim and Speed/coverage. New factory assignment seeds editable gain only on 45 exact candidate identities, preserving existing project gain, samples and SFZ definitions. Red/green factory assignment regression; all 45 targeted fixed phrases passed at 0.701–0.708 linear peaks, 287/290 overall. Local independent recheck approved unchanged product code and report wording; 3388 workspace and 99 release RT tests passed (one RT ignored). The three random-layer first-draw cases, broader D-RI6 runtime limits, normal install preview content, physical listening and formal catalogue qualification remain open. No claim of clipping ceiling for arbitrary chords. 26 Dec 10:09 Lisbon: independently reviewed #382 merged and installed in matched pair 3a61706e77e3. The Growlybass Excessive first-note replay peaked at 0.155652 linear with zero full-scale samples (previously 129). Source audio and SFZ files were preserved. Three silent random-layer draws, wider preview qualification and physical listening remain open. [#241](https://github.com/TheGoldiestGoldy/Rusty/pull/241), [#315](https://github.com/TheGoldiestGoldy/Rusty/pull/315), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51693818797), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/commit/985c697d8074850efa168e0efc0cacf3807d4b58), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/commit/1c2f1ed0b79fee8d253c99d2e436cd02148a008f), [#380](https://github.com/TheGoldiestGoldy/Rusty/pull/380), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51904328722), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51904328696), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51904328613), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/a19a5f7808904b2bd1c97719dcc259d236074ec4/docs/agent-reports/2026-12-26-factory-recorded-patch-gain.md), [#382](https://github.com/TheGoldiestGoldy/Rusty/pull/382) |
| 19 | Close only unmatched desktop and hardening cases | 50% | 26 Dec 15:07 UTC: matched installed 3a61706e77e3 five-file manifest verified. Local remaining-case matrix joins H11/310: Session pointer Off then L stayed Off, Arrangement L control toggled; OLED sampled hidden through 1863px and visible from 1864; scripted Settings and empty drum discovery; #215 LSP wheel save/reopen retained gain even with immediate Stop. Surge XT unavailable, normal owner discovery, rack Add choice, hardware and dependent Q11/Q18 acceptance remain. Compact Channel arrows reproduced failing at 1280×800; matched candidate 6e8f187b45f4 passed both arrows and Shift+wheel. #384 merged 15:58 at cb9eea9 after final 529f289 Rust checks and DevSkim green, prior exact product-head Codex code review clear; final Speed/coverage and report count review noted separately. Report records 12 matching tests. Integrated paired replay and owner acceptance remain open. First engineering estimate, not owner approval. [#215](https://github.com/TheGoldiestGoldy/Rusty/pull/215), [#384](https://github.com/TheGoldiestGoldy/Rusty/pull/384), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51969228199), [Evidence source](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/51969228230), [Evidence report](https://github.com/TheGoldiestGoldy/Rusty/blob/529f289c99afe2dab7df7884271b1a960f64b93e/docs/agent-reports/2026-12-26-channel-arrow-scroll.md) |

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
