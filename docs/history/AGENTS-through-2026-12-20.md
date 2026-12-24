> Archived on 24 December 2026. These dated notes are evidence, not instructions. Use [AGENTS.md](../../AGENTS.md).

## Rusty launch bar chart

For the Rusty bar chart and new launch work, use the [Launch Queue](../launch-progress/README.md) and its [162-brief roster](../launch-progress/roster.json). Report current assignments as **Queue NN** plus the exact title, including the word Queue (for example, **Queue 01**). Earlier IDs are historical references, not assignments or transferable scores. Do not select work or clear holds from the chart. Report dated evidence and distinguish merge, installed verification, and owner acceptance.

# Publication snapshot — 22 November 2026

**2026-12-20 DevSkim cleanup candidate.** The local CI workflow filters 748 reviewed false positives and retains 54 of 802 DevSkim results. The [cleanup report](../agent-reports/2026-12-20-devskim-alert-cleanup-report.md) records the local scan and the remaining GitHub verification.

**2026-12-18 UX18-02 first song.** With no chosen template, startup opens an empty Arrangement. File → New Project always starts empty. New, demo and template actions protect pending edits and active takes. Double-click empty space on an editable MIDI lane for a one-bar clip in Piano Roll. See the [first-song report](../agent-reports/2026-12-18-launch-ux18-02-first-song.md) for scoped checks. Physical listening and desktop cursor timing remain open.

**2026-12-18 H02.** [AIR PulseAudio checks](../agent-reports/2026-12-18-h02-air-pulse.md) cover the 44.1 kHz output period and the limits of stream monitoring. Physical listening remains open.

**2026-12-16 H09 toolbar candidate.** A passive 64 × 24 OLED uses the space left by the existing controls and help. See the [H09 report](../agent-reports/2026-12-16-h09-oled.md) for reproduction and limits.

**2026-12-18 UX18-01 follow-up candidate.** Source commit `1316c43f201f` ranks unpinned outputs per backend while preserving explicit IDs and adds the opt-in `daw-audio-probe --lr-test` generated left/right stop test. Final local gates passed 1,834 workspace tests, strict Clippy, release `rt_no_alloc` 78, scripts, license, notices and diff. Private ALSA null passed generated L/R; private Pulse fixed-period mode stalled before the right half while server-managed mode carried both channels with larger nominal buffering. Physical AIR playback/listening remains open. See `docs/agent-reports/2026-12-18-ux18-01-audio-followup.md` and the UX18 evidence folder.

**2026-12-18 UX18-01 Pulse follow-up candidate.** Source commits `31cf34ce9755` and `4caadef8315c` add allocation-free lifetime per-channel peak telemetry, reject mono outputs for `--lr-test`, and print route, requested/selection/backend buffer facts, callback range and the callback-only guarantee. Final local gates passed 1,835 workspace tests, strict Clippy, release `rt_no_alloc` 78, release UI build, scripts, license, notices and diff. Private ALSA passed both generated halves; fixed Pulse reproduced the right-half stall at 44.1/48 kHz; server-managed Pulse passed both halves with about 5.92 s nominal buffering. X11 Settings captures are in the UX18 evidence folder. Physical AIR playback/listening remains open. See `docs/agent-reports/2026-12-18-ux18-01-audio-pulse-followup.md`.

**2026-12-16 H07 toolbar candidate.** Arrangement Loop sits next to Fit and Follow. The clock and menu legends have new alignment and the Arrangement and Session headers show generated track names in uppercase. See the [H07 report](../agent-reports/2026-12-16-h07-toolbar.md) for desktop verification and the measured toolbar geometry.

**2026-12-16 H06 editor dashboard candidate.** Channel keeps the input or instrument and ordered effects on one horizontal strip. Drum Sequencer is next to Piano Roll / Clip and reuses the existing Steps editor. See the [H06 report](../agent-reports/2026-12-16-h06-dashboard.md) for the controls, verification and the remaining owner gates.

**2026-12-15 H02 playback candidate.** Review repairs guard Session capture and distinguish unknown JACK output and failed fallback. Private ALSA and JACK fixtures exercised saved-rate startup, explicit conversion, missing links and peer recovery. Physical routes and listening remain open. See the [H02 report](../agent-reports/2026-12-14-launch-H02-playback.md).

**2026-12-03 07A local checkpoint:** Inherited FILTER resonance and BITCRUSHER wet automation overlays plus device lane authoring are in the isolated 07A working tree. Workspace 713 passed / 16 ignored, strict Clippy and release allocation 40 passed; headless graph handover matched an uninterrupted render after the crossfade. A 64-lane CPU comparison missed 443/11,250 deadlines even in the manual baseline on a loaded host; realtime capacity and human listening remain unqualified. Shared Git metadata is read-only, blocking fetch/commit/push. Schema 5 remains unmerged and owner-gated. See `docs/agent-reports/2026-12-03-07a-native-implementation-report.md`.

**2026-12-07 VST3 integration checkpoint:** The retained plug-in branch has a scoped, owner-approved VST3 host patch. In-tree dual- and single-component Xvfb fixtures passed 20 editor cycles each for effects and instruments, with zero late or substituted blocks. See the [VST3 verification record](../agent-reports/2026-12-07-vst3-live-host-split.md).

**2026-12-10 launch 290 LV2 checkpoint:** The isolated `daw-plugin-host` now discovers LV2 bundles with Lilv and hosts audio effects and MIDI instruments with Atom MIDI, `time:Position` transport, URID/options/worker/log, control-port parameters and POD state over the existing pipe bridge. `.lv2` bundles are listed and assignable in the Library. In-tree fixture tests, LSP Compressor Stereo and x42-dpl probes had zero fallback blocks; workspace 1068 passed / 36 ignored, strict Clippy and release `rt_no_alloc` 55 passed. Editors, file-backed state and export remain brief 300. Not merged or installed; independent review pending. See [the launch report](../agent-reports/2026-12-10-launch-290-lv2-hosting.md).

**2026-12-03 isolated launch 03A:** Draft PR #55 integrates main `2c395230`. A VST3 worker checkpoint bounds editor-mutex acquisition and preserves the latest skipped automation values. Dry/silent blocks and VST3 controller ownership remain unresolved. See the [03A contention report](../agent-reports/2026-12-03-launch-03a-vst3-contention.md) for gates and reproduction.

This public checkout includes the completed mic implementation and unfinished seek working state. Independent combined checks passed 164 tests including nine realtime allocation guards, with two opt-in tests ignored. The seek agent stopped before desktop/audio acceptance; mic headphone acceptance remains open. Beta 1 remains NO-GO. Read [current status](../PROJECT_STATUS.md) and [verification](../VERIFICATION.md) before historical handoff notes below. Local source-worktree paths describe provenance, not the public checkout location.

**2026-12-01 isolated stage 03c (`resume/03c-export`):** Arrangement WAV export now compiles enabled CLAP/VST3 instruments and effects into the playback graph with fresh isolated instances restored from captured/current project state. The offline-only bridge waits with bounded deadlines; the writer trims the longest summed latency and extends by the longest summed finite track/group tail. Missing/hung/fallback workers and infinite tails fail without retaining a partial WAV. Workspace gates passed 502 tests with 10 opt-in tests ignored; release `rt_no_alloc` passed 26. Real headless PCM tests passed the installed LSP Limiter Stereo CLAP and checksum-verified official Surge XT 1.3.4 CLAP/VST3 fixtures, including a VST3 Arrangement export with a 96,000-frame tail at 48 kHz. No speaker listening or universal audio parity was established. Parameters/automation, editor windows and deep-clean profiling remain after this gate. The source worktree is isolated, but the commit attempt was blocked because the shared Git worktree metadata is mounted read-only; nothing was pushed, merged or installed.

# Rusty: Native Linux DAW | Agent Handoff and Standing Instructions

**2026-12-15 H04 menu and gesture repair.** Review of draft #176 at `db74ff95665b`
found wrong-object deletion, hover paste and duplicate note starts. Six new regressions
failed on that revision. All 54 focused tests passed after repair, including an additional
native clipboard check. See the [repair report](../agent-reports/2026-12-15-h04-gesture-report.md)
and H04 Resume for the exact-head qualification and independent review status.

**2026-12-14 H04 transpose follow-up.** A multi-clip regression on PR #176 at
`17503c420144` confirmed an occupied pitch could be overwritten by a duplicate at the
same start. Arrow semitone and octave moves now reject the whole gesture before a write
when a stationary note occupies a destination. Moving chords may reuse vacated pitches.
All 47 focused piano tests passed. See the [repair report](../agent-reports/2026-12-14-h04-note-ownership.md)
and H04 Resume for the new head's verification and independent review status.

**2026-12-14 H04 note ownership follow-up.** Review of `cf244cc9a1ac` reproduced whole-clip
deletion after Stop or dismissal of Edit. The repair based on main `ef3a5f4ea395` uses the
existing note owner for shortcut dispatch. The new regression failed before repair and all 46
focused piano tests passed afterwards. See the [repair report](../agent-reports/2026-12-14-h04-note-ownership.md).
The changed head needs an independent review.

**2026-12-14 H04 repair:** The initial H04R requested changes at `23415e4`. The first follow-up
guards Session Envelopes and Steps, restores horizontal octave keys and uses active-clip placement;
pasted bands and history retain rests. A fresh H04R at `187d174` requested changes for five further
cases: automation Delete ownership, raw Cut/Delete with Settings/Devices open and modified Delete,
protected recorded Session captures, FOLD-hidden notes and additive selection losing rests.
A third H04R at `9d976a7` requested changes for the Settings/Devices pointer-focus transition,
Edit-menu note actions restoring note key ownership, repeat Delete in Automation focus, additive
individual-note clicks preserving rests, and velocity-menu Select All clearing obsolete spans.
A fourth H04R at `39e09e4` requested changes for Edit-menu Undo/Redo restoring note key ownership,
edge-crossing additive clicks preserving phrase coordinates and time nudges translating the
retained band. A fifth H04R at `38311b0` requested changes for empty-selection Redo and Channel
Delete ownership, floating History-window layer focus, left-boundary phrase nudge clamping and
separate additive notes outside the retained band. A sixth H04R at `89f20a2` requested changes for
 direct Channel-tab/Shift+Tab ownership, velocity-menu/History-window focus transitions, pitch-only
 tools retaining the phrase span and history distinguishing note-owned from Arrangement-owned
 selections. The Clippy-clean local source candidate is `7e89e2ab9c01` (tree
 `1d32219c0728`); its focused piano tests are 45/45, workspace tests are 1,599 passed / 0 failed /
 45 ignored with `RUST_MIN_STACK=16777216`, and release `rt_no_alloc` is 75 passed / 0 failed /
 1 ignored. See `docs/agent-reports/2026-12-14-h04-install-readiness-report.md` and the H04 Resume
 for exact-head checks. Independent review, merge, installation and physical audio acceptance remain
 outstanding. This supersedes the original H04 limitations on history and focus.

**2026-12-14 H04 piano-roll phrase editing (local candidate, not merged):** The isolated checkout
`/home/johnny/.codex/worktrees/ui-hardening-night/Rustie` adds plain ↑/↓ semitone transpose and
Ctrl/Cmd+↑/↓ octave transpose with group range rejection, a retained musical selection span, note
copy/cut/paste at a persistent ruler paste line (rests, multi-clip offsets and edge-crossing notes
preserved, one undo per action, native copy/cut/paste events de-duplicated), and Edit-menu note entries
that route through the same commands. `piano_tool_tests` 21 passed, strict Clippy and fmt passed,
release build passed, `rt_no_alloc` 75 passed, scripts/licensing/notices clean. The workspace suite is
665 passed / 4 failed where the same four automation tests also fail on untouched `e2a319e` in this
environment. Real GUI drag/copy/paste/cut/undo/save/reopen verified on a synthetic fixture. Not pushed,
not reviewed, not installed; see
`docs/agent-reports/2026-12-14-h04-piano-roll-phrase-editing.md` and the H04 Resume handoff.

**2026-11-22 microphone workflow:** Audio tracks now retain the PulseAudio device and physical channel selection. Arrangement, Session, and Mixer show the input meter with software monitoring off by default. Arrangement shows capture-driven REC time and the growing take. Native AIR 192|6 QA captured an 11.27-second mono take with zero dropped frames, saved and reopened the project, and measured equal channels on the interface's playback stream and in the export at centered pan. The owner confirmed the pre-REC meter. The [mic workflow report](../agent-reports/2026-11-22-mic-workflow.md) tracks headphone acceptance separately and identifies the local QA build. Beta 1 remains NO-GO.

**Desktop app identity and installation (20 Nov 2026):** User-facing name is **Rusty**, with build-time version and commit shown in the window title and top transport. The GNOME menu must point to `~/.local/bin/rusty`, backed by a matched versioned UI and plugin-worker pair under `~/.local/opt/rusty`. After every completed integration that you want the owner to test, **commit and run `scripts/install-rusty-local.sh`**, verify `rusty --version`, and do a GUI smoke, rather than leaving the menu pointing at old `master`. See `docs/RUSTY_DESKTOP_INSTALL.md`. Keep existing `.slate.json` projects loadable and do not move personal media files.

**Current dispatch state (21 November 2026):** `beta/integration` includes both beta waves, the Recording and Editing follow-ups, the isolated plug-in hardening and the approved SoundFont work. The verified source is `028e2b1a8cd530af99fcc5e0910a930b075e1167`. The combined Cargo gate passed 154 tests, including eight realtime allocation checks. Beta 1 is **NO-GO**. See the [release decision](../BETA1_RELEASE_DECISION.md) and [integration follow-up](../agent-reports/2026-11-21-beta-integration-followup-report.md) for current QA and handoff. Earlier dated descriptions are historical. Read this file at the beginning of each development session and update the handoff after completing work.

## Your role and objective

You are an engineering agent working on **Rusty**, a native Rust-based Linux digital audio workstation (DAW). The user-facing application brand is Rusty; the window title and top transport must display the current version and compiled source revision. Existing crate names, worktree paths and `.slate.json` projects remain unchanged for compatibility. The goal is a genuinely usable, low-latency professional music-production tool with a legally original interface inspired by familiar DAW workflows. The user approved the **Midnight Ember** design direction: near-black/graphite surfaces, restrained bright orange selection/playback states, purple contrast clips, polished compact layout, original UI components.

**Do the implementation, not merely planning or a generated mockup.** Prefer a smaller change that compiles and works over an attractive screenshot of unfinished behavior. Respect the user's existing changes and parallel agents.

Project on connected workstation: `~/Projects/rust-daw/`.
Known public repository intended for handoff: `https://github.com/TheGoldiestGoldy/Rustie`. The local checkout was observed with uncommitted files and no Git remote configured in the prior session; do not assume all work is on GitHub.

## Design standard: read before any user-visible change

Every design decision in Rusty follows the **rusty-design skill** at [`.agents/skills/rusty-design/SKILL.md`](../../.agents/skills/rusty-design/SKILL.md). That covers device and plug-in faces, menus, browsers, settings, dialogs, meters, icons, motion, UI copy, the website and the visuals in docs. The skill applies to every harness and model. Read it before you draw or change anything the user sees. Fill in its spec card for every device face, and put its rubric score and a screenshot of the running app in your report.

The skill adapts the owner's Teenage Engineering design book ([`references/te-design-book.md`](../../.agents/skills/rusty-design/references/te-design-book.md)) to egui and the Ember/Grid tokens. Each page has one job and at most four controls, each wired by colour to the part it moves. Drawings move only with real state, and each screen has one idle detail. Shapes stay simple with no gradients, shadows or blur, and copy is lowercase and plain. Idle screens cost almost nothing to draw. Device faces use the control colours cobalt, amber, bone and ember (the owner's decision of 11 December 2026). Where the skill differs from older design notes in this file, the skill wins. Owner instructions and audio-thread safety still come first.

Skill-aware harnesses discover the skill in `.agents/skills/` (Codex and others) and `.claude/skills/` (Claude Code), and in the local library at `~/.agents/skills/rusty-design/`. Agents in any other harness open the file directly.

## Historical milestones and verification notes

### Rust workspace and audio engine
- Workspace crates: `daw-core`, `daw-engine`, `daw-plugin-host`, `daw-ui` (the placeholder crates `daw-parser` and `daw-host-client` were removed in the deep clean).
- Native audio backend paths through CPAL/ALSA/PulseAudio/JACK; audio graph, basic mixing, transport, MIDI event scheduling, 16-voice built-in sine synthesizer and decoded in-memory sample playback.
- Audio graph supports RAM-backed looped audio sources; core/engine unit tests cover this but not every hardware behavior.
- Previously observed serious physical-output/startup latency: user reported hearing the first notes only around the fourth of eight demo notes. **The recent UI implementation did not measure or fix external playback latency.** Treat this as a high-priority functional defect and verify end-to-end output, scheduling and buffer behavior rather than guessing.

### Midnight Ember native interface, 17 November 2026
- Implemented in **Rust/egui**, not a browser mockup. Shared colors and widget styling in `crates/daw-ui/src/theme.rs`.
- Single-row transport with real play/pause/stop/return-to-start, editable tempo, time display, backend selection, project name and save. Recording is visibly disabled; master indicator is an engine peak meter, **not** a fabricated CPU meter.
- Full-height categorized left browser (Instruments, Effects, Plugins, Samples, Places, All), search, folder indexing/rescan, sample-import actions, basic synth insertion, original waveform preview. Discovered CLAP/VST3/LV2 plugins are **not loadable** yet.
- Arrangement: resizable dark timeline, bar grid, clip selection and dragging, MIDI/audio clip drawing, zoom/snap, track volume/pan/mute/solo, visible transport playhead.
- Piano roll: root/mode scale chooser, scale highlighting, folding, in-key guard, note creation/selection/move/edge resize/deletion/duplication, quantization and note length, selected-note velocity slider, visual velocity lane, pinned bar ruler, correct MIDI octave labels (MIDI 60 = C4), initial scroll aligned to clip notes. The 2026-11-17 pass also corrected bottom-editor resize persistence and expanded the piano to all 128 MIDI notes with regression tests.
- Session: responsive grid, individual clip launch, row-wide scene launch, track stop, Stop all, first empty slot add/import, colored state and real progress from transport. Live clip and scene launches now queue at a future bar boundary with 128-frame gain ramps and no driver restart; changes of view or starting/restarting playback still rebuild the graph. Physical gapless behavior remains unverified.
- Starter session: three actually routed MIDI synth clips/tracks (melody, sine bassline, sine chords) for visual and playback tests. They are not decorative sample waveforms.
- Default window 1540 x 940 with smaller minimum; `--session` starts in Session view.
- Confirmed **35 workspace tests**, `cargo fmt --all -- --check`, strict Clippy `-D warnings`, and `cargo build --release -p daw-ui` passing at the end of the last session. Both views were visually inspected as actual Linux window captures. A running GUI and unit tests do not prove physical audible output, low latency, or every mouse interaction.

### Canonical source and project documentation
- UI: `crates/daw-ui/src/main.rs`, `studio.rs`, `studio_views.rs`, `studio_browser.rs`, `studio_piano.rs`, `studio_session.rs`, `theme.rs`.
- Engineering: `crates/daw-engine/src/graph.rs`, `driver.rs`, plus other workspace crates.
- Docs: `README.md`, `docs/ARCHITECTURE.md`, `docs/GETTING_STARTED.md`, `docs/FEATURE_MATRIX.md`, `docs/SESSION_ENGINE.md`, `docs/LIQUID_UI_DESIGN.md`, `docs/LEGAL_REVIEW.md`, `docs/ROADMAP_UI.md`, `docs/CHANGELOG_2026-11-17.md`, `docs/GITHUB_RELEASE_CHECKLIST.md`.
- Actual screenshots checked into local working tree: `docs/screenshots/midnight-ember-arrangement.png` and `docs/screenshots/midnight-ember-session.png`. They are **real app captures**, not concept art.
- Prior standalone project ZIP on the user's PC: `~/Downloads/Rustie-Midnight-Ember-2026-11-17.zip`. It was integrity-tested at creation but may become stale.

**Latest verified pass, 23:00 UTC:** Bottom piano editor resized-height persistence corrected, full 0–127 MIDI keyboard and note-centered initial scroll implemented, simulated pointer-drag and note-range tests added. `cargo test --workspace`: 40 passed; format, strict Clippy and release build passed. GUI survived a 7-second smoke launch but real mouse/audio were not checked. Live Session queueing/fades are present in source (older reports were stale). CLAP and recording remain absent. See `docs/DAW_READINESS_AUDIT_2026-11-17.md` and `docs/agent-reports/2026-11-17-piano-resize-and-daw-audit.md`.

**Latest UX reviewer delivery (later on 2026-11-17):** `--project PATH` now opens a saved project at launch and `--check-project PATH` preflights JSON/IDs/audio decode headlessly. `scripts/start-ux-review.sh` starts a dedicated four-track/two-scene synthetic test project under `~/Music/Rustie UX Review` without overwriting saved reviewer edits. A GNOME app entry, 10-step UX review guide and feedback template are installed. All 40 workspace tests, strict Clippy and release build passed; review JSON + two WAV assets decoded; GUI launch survived 7-second smoke and then continued running for the tester. No physical audio, mouse click-through or screenshot evidence. Review `docs/agent-reports/2026-11-17-ux-review-ready.md` and `docs/UX_REVIEW_PROTOCOL.md` before further development.

**UX Round 2 engineering delivery (2026-11-17):** User reported passing playback, piano editing and Session triggering; dedicated Session mixer was missing, app sometimes crept horizontally and tracks lacked obvious creation/rename/group controls. Implemented real Group bus nodes with `TrackKind::Group` and optional persisted `group_id` using returns routed to Master; shared right-click track menus in Arrangement/Session/Mixer; new empty audio tracks and import into existing track, track renaming, grouping/ungrouping, safe group deletion with confirmation; separate Mixer lower tab auto-selected on Session entry; editing canvas `ScrollSource` now excludes background dragging to mitigate unintentional horizontal panning. Added headless drag and bus-audio regression tests. See `docs/UX_REVIEW_ROUND2.md`, `docs/UX_FEEDBACK_2026-11-17_ROUND1.md`, and the newest report in `docs/agent-reports/`. Real mouse drift outcome still needs user confirmation.

**Last verification:** Group JSON retrocompatibility and validation, group return-bus DSP and no-scroll-on-background-drag tests passed. Full workspace: **43 tests**; strict Clippy, fmt and release build passed. Valid existing 4-track review song and a temporary 5-track grouped JSON passed CLI preflight; the temporary group project survived 6 seconds of GUI startup. No manual click-through, speaker or screenshot verification. Report: `docs/agent-reports/2026-11-17-ux-round2-track-management-report.md`.

**UX Round 3, video-grounded fix (2026-11-18):** The user provided a 23.4s screencast of rightward drift even with playback stopped. Actual frames reveal the **Library sidebar width progressively expanding** and pushing arrangement/mixer right; earlier scroll-source hypothesis was incorrect. Library width is now controlled explicitly with `SidePanel::exact_width(self.browser_width).resizable(false)`, changed by `‹`/`›` buttons; nested content no longer sets its own width from available width. Arrangement track lane and clip bodies, and Session slots, expose real track-specific right-click menus. Mixer now has separate vertical channel strips/vertical level faders, M/S, pan and a real master peak meter, no fake per-channel meters. New regressions test 120 redraws with a stable Library edge and right-click in track content. Full build verification **45 tests**, strict Clippy, format, release build passed. Manual new-version visual/mouse test still necessary. See `docs/UX_REVIEW_ROUND3.md` and `docs/agent-reports/2026-11-18-video-confirmed-drift-and-mixer.md`.

**2026-11-18 verification and implementation, output clock + seek:** The working tree at session start contained many pre-existing modified/untracked files, including functional recording, offline legacy VST2 rendering, WAV export and improved transport code not reflected in older report limitations; preserve these as inherited work rather than describing them as this agent's achievements. A silent real-device transport probe on the PulseAudio AIR analog sink at 44,100 Hz advanced 253 callbacks in 800 ms and produced 10.39 ms *reported* playback delay. A forced 48,000 Hz probe with the same output reported one callback, zero advanced project frames and failed; this is a reproducible stream-clock defect, not measured speaker latency. Updated `studio.rs::negotiate_sample_rate` to query the **actual default output sink** via `pactl list short sinks`, with injected-environment and unit parser regressions; a mock daemon advertised 48 kHz while the selected sink advertised 44.1 kHz, and the new binary chose 44.1 kHz. Updated `studio_views.rs` to seek from left-click in **empty arrangement track lanes**, not only the ruler, while avoiding clip click seeks; synthetic egui pointer tests cover a four-second jump at 44.1 kHz. A subsequent silent probe at 44.1 kHz advanced 327 callbacks in 1,000 ms with 15.23 ms reported playback delay. All **59 workspace tests**, strict Clippy, format check, release build and Git diff whitespace check passed. A six-second compiled GUI startup returned only the expected `timeout` exit (124), with no launch log errors; user mouse/physical audio and updated UI screenshots **not verified**. A rate read during the audio-probe sequence briefly reported 48 kHz before an idle follow-up returned 44.1 kHz: sink clock state can change, so keep the watchdog/recovery path and do not treat this as a universal solution. Details and handoff: `docs/agent-reports/2026-11-18-output-clock-and-timeline-seek.md`. No commit/push or system sound-profile changes.

**2026-11-19 / live hardware MIDI delivery:** Added `midir 0.11.1` ALSA MIDI input port choice in the Devices dialog, selected-track note input, bounded callback event queue and held-note routing across track selection. Engine now supports stopped-transport MIDI-only monitoring with the song clock fixed and ordinary audio clips silent; in Session, each MIDI track has a dedicated monitor node separate from quantized clip nodes. Added parser and engine monitor regression tests. The real AIR 192|6 MIDI port was discovered and connected via `--probe-midi 'AIR 192 6'` (no MIDI data saved); current 44.1k sink advertised compatible input formats and a silent transport probe advanced 205 callbacks in 650ms with predicted 10.55ms output delay (not speaker latency). **61 full-workspace tests**, strict Clippy, fmt and release build passed. Actual physical key press, speaker monitoring and updated GUI mouse/screenshot remain **unverified**. The older running app was deliberately left untouched; reopen the release executable to see this change. New report: `docs/agent-reports/2026-11-19-live-midi-input.md`. Do not misrepresent this as hardware MIDI take recording or realtime VST3/CLAP hosting; neither is complete.

**2026-11-19 second beta audio/effects/plugin pass:** New real project-persisted metronome node and transport click, four original no-allocation DSP insert effects (EQ3, EQ8, Vocal Reverb, Guitar Reverb) and saved bypass/order/settings; a compact Devices window with FX Chain, Plug-ins and Audio/MIDI tabs, EQ8 drag graph evaluating actual filter coefficients; live input monitor routed into selected track/group with explicit opt-in; physical mic source filtering prevents treating PulseAudio output monitor as microphone. Real AIR capture probe at 44.1 kHz recorded **15,038 frames, 0 dropped queue frames**, then deleted temporary WAV. Integrated `clack-host` in the separately supervised offline plugin worker, supporting actual class scanning, CLAP audio-effect processing and MIDI-instrument processing. Verified `/usr/lib/clap/Surge XT.clap` synthetic MIDI output 2.0 s (peak 0.333), and `/usr/lib/clap/lsp-plugins.clap` limiter output 1.5s (peak 0.275), both stereo float WAV via ffprobe. **74 tests passed**, strict Clippy, fmt, release GUI+worker build passed; new GUI survived 6s timeout with no stderr. No manual mouse/speaker/guitar/mic alignment listening, no realtime CLAP/VST3 hosting/state restoration. **Do not call offline render "live plugin hosting"**. Report: `docs/agent-reports/2026-11-19-beta-audio-effects-clap.md`. Git pre-existing dirty work untouched, no commit/push. The old running app must be closed and relaunched by user to see the new binary. Next narrow priority is verified live CLAP/VST3 hosting isolated from the audio callback, sample-accurate note/audio scheduling and saved plugin states, alongside actual WAV take latency tests.


**Further input-clock root-cause correction:** CPAL's default PulseAudio capture buffering was reporting ~1010 ms input latency and captured ~1s of audio during a nominal 350ms test. Changed PulseAudio input requests to a 512-frame fixed buffer and added a stream-ready plus capture-timestamp gate, keeping stale pre-roll out of WAV takes. Verified three additional 350ms tests on the real AIR 192|6 input: **339, 342, 342 ms recorded**, opening **5-6 ms**, **0 dropped queue frames**; no temp audio retained. This measures file/callback alignment only, not real analogue input-to-speaker round-trip latency.

**2026-11-20 / five beta blockers:** The current working tree already had a functional metronome, native EQ3/EQ8/Vocal Reverb/Guitar Reverb, compact FX Chain/Plug-ins/Audio-MIDI Devices tabs, PulseAudio live WAV recording, CLAP/VST2/VST3 offline rendering and experimental realtime CLAP audio effects. This pass added a saved metronome-volume control (live 128-frame gain ramps), safer explicit microphone-source selection (never silently substitute another mic), and bounded/nonblocking CLAP IPC reads/writes. Extended the isolated realtime bridge to VST3 AUDIO effects on audio tracks/groups with a new VST3 worker, CLI probe and Plug-ins insert button. Real AIR 192|6 input captured **15,082 frames** in 342 ms at 44.1 kHz with **zero dropped**; CLAP LSP limiter survived 400 blocks and zero fallback; real Surge XT Effects VST3 survived 400 blocks with **17 fallback** on final run. The LSP VST3 bundle could not load due to conflicting class metadata in the current VST3 host. **82 workspace tests**, strict Clippy, fmt, release GUI+worker build and `git diff --check` passed. This does **not** mean universal VST3 hosting, plugin-state recall, realtime external instrument MIDI, hardware speaker performance or fully certified recording. Preserve all dirty inherited work; no commit/push. Latest details: `docs/agent-reports/2026-11-20-beta-five-blocker-hardening.md`. New GUI and device effects still await human hands-on review.

**2026-11-20 / Agent 4 live MIDI instruments:** The isolated 128-frame bridge now carries bounded, sample-offset MIDI note-on/off/panic events to **realtime CLAP and VST3 instruments on MIDI tracks**, while CLAP/VST3 audio effects remain supported on audio/group tracks. The built-in sine is replaced only after a child-process activation readiness signal; invalid CLAP effect classes fail rather than silently becoming instruments. Parent pipes are nonblocking with full-packet deadlines. Real installed Surge XT CLAP and VST3 synthesizers each produced audible-range nonzero PCM in **550-block headless probes at 44.1k with zero missed blocks** (not physical speaker evidence). Existing LSP CLAP effect stayed at zero misses in 400 blocks, Surge XT Effects VST3 still produced 16 effect fallback blocks; physical AIR recording probe captured 15,082 frames/342ms at 44.1k with zero queue loss. **86 workspace tests**, strict Clippy, format, release UI+worker build, diff whitespace and a five-second startup smoke all passed. The GUI insertion path, MIDI hardware keys, audio quality, presets/state recall, pitch bend/CC and universal VST3 compatibility remain unverified or unimplemented. All prior worktree changes preserved, no Git commit/push. Full handoff: docs/agent-reports/2026-11-20-agent4-live-midi-instruments.md.

## Remaining work: tackle in this order, adjusting to the user's new request

**P0: preserve and verify functionality.**
1. Inspect the working tree and source. Other agents may have modified the same files; never silently overwrite their work, reset the repository, or reformat unrelated files.
2. Reproduce and measure audio startup and scheduling latency. Distinguish GUI playhead timing, graph command delivery, sound-server buffering, physical M-Audio AIR 192|6 output routing and real audible onset. Log actual frames/times, backend settings, callback/underrun telemetry and measurements. Fix root causes without simply lowering visual/audio quality or changing unrelated device routing during active calls.
3. Smoke-test MIDI playback, imported audio, seeking, pausing, tempo changes, mute/solo/pan, project save/open and MIDI editing. Record what is and is not confirmed.

**P1: close real DAW interaction gaps.**
4. Qualify the newly implemented bar-quantized Session switching under live audio/MIDI load. Preserve independent clip nodes and 128-frame gain ramps, fix queue-failure atomicity and UI-fed scheduling, and add a durable independent Session clip-slot model.
5. Improve arrangement and piano interaction: stable selection/drag capture, horizontal/vertical scrolling, note velocity editing in the lane, zooming, clip trim/duplicate, copy/paste, undo integration and playback cursor synchronization. Add regression tests where feasible.
6. Implement real audio recording/input monitoring and eventually hardware MIDI input. Do not show fake functional record controls.
7. Establish actual CLAP/VST3 plugin hosting safely, including licensing, isolation, latency and state restoration; alternatively keep plugin entries clearly disabled.
8. Improve effects, automation, warping, streaming/resampling and production-ready metering after the minimum recording/playback path is stable.

**P2: visual polish matching the approved concept.**
9. Maintain near-black/orange Midnight Ember, now governed by the [rusty-design skill](../../.agents/skills/rusty-design/SKILL.md). Improve original vector icons, waveform drawing, track meters, responsiveness, panel splits, keyboard shortcuts, hover/selected states and accessibility. Do not add blur; glow follows the skill's rule (only on the one bright moving thing) and must not compromise audio deadlines. Never copy Ableton logos, proprietary artwork, exact branding, bundled sounds, code or trade dress.
10. Do not claim the concept mockup is the actual app. When presenting visuals, provide **verified captures of the running compiled application**, with a working file/URL. Screenshots are evidence of appearance, not of correct audio or interactions.

## How to begin a session

1. Inspect `git status --short`, active branch and worktree; note any parallel edits. Read `README.md`, `docs/LIQUID_UI_DESIGN.md`, `docs/SESSION_ENGINE.md`, `docs/FEATURE_MATRIX.md` and the relevant source before touching it.
2. Identify one or more concrete, feasible deliverables aligned with the user's immediate request. Avoid task drift or speculative rewrites.
3. Make safe changes directly on the authorized workstation. Do not change system audio configuration while other apps or calls are using it unless explicitly approved.
4. Verify appropriately using:
   ```bash
   cd ~/Projects/rust-daw
   cargo fmt --all -- --check
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   cargo build --release -p daw-ui
   git diff --check
   ```
   Open the actual GUI, inspect both views and test the specific new interactions. Where hardware/audio tests are blocked, mark them **not tested**, not passed.
5. Write tests for changes, capture real app screenshots if presentation changes, update any architecture/feature docs and preserve existing user data. Scan reports and files for private details/secrets before publishing.
6. Do not commit, push, change Git remotes, create GitHub PRs or publish screenshots/repo content unless the user authorizes that action. Document local changes so a later authorized push is straightforward.

## Mandatory end-of-task reporting contract

**This is a deliverable, not an optional courtesy. Every agent must create the same evidence-based progress report after its work.** Include it in (a) the final chat response, and (b) a new Markdown file in `docs/agent-reports/` named `YYYY-MM-DD-short-task-report.md`; choose a unique suffix if another agent already used the name.

Use `docs/AGENT_REPORT_TEMPLATE.md` and include ALL these sections:
1. **What I implemented:** concrete features, exact files changed, whether functional or UI-only.
2. **Current state / screenshots:** actual app screenshot(s) if UI changed, path and working link where possible; never substitute a generated concept.
3. **Verification:** exact commands, pass/fail counts, and actual behavioral/audio testing. Clearly distinguish compile/tests from sound heard through speakers and measured latency.
4. **Known issues and honest limitations:** including anything partial, disabled, unverified or regressed.
5. **What remains and recommended next priorities:** prioritize by usability/impact; specify a narrow next milestone.
6. **Git and files:** branch/commit status, changed and untracked files, produced artifacts and exact file paths. Say explicitly whether anything was committed or pushed.
7. **Instructions for the next agent:** update this `AGENTS.md` verified-state section and all relevant docs if milestones materially changed; pass on unresolved bugs, measurements and reproduction steps.

**Never claim “fully implemented,” “fixed,” “audible,” “published,” or “tested” without corresponding evidence.** Do not end the handoff with a mere promise to finish later. Complete the agreed scope or explicitly document the blocker and independently completed work.

## Definition of done for a development pass

The requested change is present in actual source files; compilation/tests run and results are honestly recorded; the specific user-facing behavior or UI is inspected wherever feasible; Git remains in a safe understood state; documents and a per-agent end report are written; final answer includes direct usable file/artifact links when available.
