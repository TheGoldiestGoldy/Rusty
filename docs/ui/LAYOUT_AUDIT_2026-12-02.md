# Rusty layout audit and phase-2 proposal

**Approval artifact for launch brief 01a, phase 1**  
**Audited build:** `Rusty v0.1.0-dev (a2ac4d8d6c22)` from merged `main`  
**Date:** 2026-12-02  
**Scope:** control placement and duplication only. This document makes no phase-2 code change.

> **Phase 2 status (2026-12-02):** C6 approved this proposal and phase 2 was implemented in `launch/01a-layout-audit`. The implementation matrix, before/after evidence and deferred P10 handover are in [LAYOUT_PHASE2_2026-12-02.md](LAYOUT_PHASE2_2026-12-02.md). The phase-1 inventory below is preserved as the approval artifact.

## Decision requested from Johnny

Approve the proposal table below as a whole, or edit individual rows. Phase 2 must implement only the approved rows.

The recommended phase-2 set is intentionally small:

1. Keep the approved top bar, clip trim, GRID and SNAP exactly where they are.
2. Make Library devices genuinely drag-only: a click selects/explains; dragging inserts.
3. Remove duplicate track-add buttons from Session and Mixer, keeping the approved top-bar `+ AUDIO`, `+ MIDI`, `+ GROUP` as their visible home and track context menus as shortcuts.
4. Remove the duplicate Arrangement `SNAP …` and `LOOP …` keys; the approved top-bar SNAP and transport LOOP remain, and the ruler loop bracket remains directly editable.
5. Put clip actions first in a clip context menu instead of making users pass through the complete track menu.
6. Remove persistent instructional sentences when the same instruction already has hover help; keep the footer for transient status.
7. Leave Help/tutorial removal and Settings search to brief 01b, but reserve the approved destination now.

## Placement principles

- Frequency decides prominence: every-minute controls are visible, every-session controls live in the relevant panel header, and rare controls live in menus or Settings.
- One home per action. A second path is acceptable only as a keyboard shortcut or a context menu.
- A control sits beside the thing it changes: clip tools with the clip/editor, track tools with the track, global transport in the top bar.
- Devices and samples arrive by drag from the Library. The bottom panel displays and edits the selected signal chain; it does not add devices.
- CHANNEL and Mixer read left-to-right/top-to-bottom in signal-flow order.
- Johnny's approved top bar, clip trim, GRID and SNAP do not move.
- Destructive actions should become undoable rather than gaining more confirmation UI. The existing non-undoable track-delete dialog is recorded as a functional debt, not expanded in this layout pass.

## Evidence

All images below are captures of the installed `a2ac4d8` binary under X11/Xvfb, not mockups. Xvfb had no usable audio device; repeated ALSA underrun messages mean these images prove layout only.

- [1280 × 800 current layout](img/layout-audit-1280x800.png)
- [1920 × 1080 current layout](img/layout-audit-1920x1080.png)
- [2560 × 1440 current layout](img/layout-audit-2560x1440.png)
- [Settings at 1920 × 1080](img/layout-audit-settings-1920x1080.png)
- [Annotated Arrangement](img/layout-audit-annotated-arrangement-1920x1080.png)
- [Annotated Session + Mixer](img/layout-audit-annotated-session-mixer-1920x1080.png)

Annotation legend: green = approved global controls; orange/red = duplicate controls proposed for removal; blue = Library/device home; cyan = main-view-local controls; yellow = bottom editor/mixer.

## Complete visible-control inventory

Repeated per-track, per-clip and per-device controls are inventoried once as a control family. Conditional error/recovery controls are included.

| Surface | Visible controls | Current purpose and frequency | Duplicate / placement note |
| --- | --- | --- | --- |
| Top row: identity | RUSTY wordmark; version + commit | Build identity; rare diagnostic | Keep. It makes stale builds visible. |
| Top row: modes | `ARR`, `SES`, `MIX` | Switch Arrangement/Session; toggle lower Mixer; frequent | Keep exactly: approved top bar. Bottom tabs are contextual destinations, not a competing global mode. |
| Top row: transport | return-to-start, Stop, Play/Pause, Record, Loop, CLICK; CLICK scroll adjusts volume | Global playback/recording; every minute | Keep exactly. LOOP is the global home; the Arrangement duplicate is unnecessary. |
| Top row: time | position/time LCD; tempo LCD drag; `TAP`; BEATS/BAR and BEAT VALUE with step keys | Global musical time; frequent | Keep exactly: explicitly approved. |
| Top row: monitoring | take time / lost frames (conditional); hover-help LCD; scope; L/R peak meter | Recording and output status; continuous | Keep. Hover LCD gives controls self-documentation. Scope yields first on narrow screens. |
| Menu row: File | Open, Save, Save As, Recover, Export WAV, Import audio, Import MIDI, export selected/all MIDI, New MIDI track, New group | Project/file lifecycle plus two track-creation duplicates | Keep file operations. Remove the two track-creation items; top-bar adds are the approved visible home and track context menus are the shortcut. |
| Menu row: Edit | Undo, Redo, Copy, Paste, Duplicate, Split, Delete, Import audio, Create MIDI track | Edit history/selection plus two creation duplicates | Keep edit actions. Remove Import audio/Create MIDI track here; they are not edit operations. |
| Menu row: View | Audio/MIDI devices, Settings, hover-help mode | Window/panel navigation; every session/rare | Keep devices and hover-help. Remove nested Settings because top-level Settings is already its home. |
| Menu row: Plug-ins | Rescan, insert on selected track, offline render selected clip, folders/scan report | Plug-in administration and exceptional actions | Keep. Insertion remains a compatibility path until Library drag covers all plug-in classes reliably; then reassess under brief 02/04. |
| Menu row: Settings / Help | top-level Settings; Help quick-start | Preferences; guidance | Keep Settings. Brief 01b removes Help and folds search/help into Settings. |
| Menu row: track creation | `+ AUDIO`, `+ MIDI`, `+ GROUP` | Global track creation/import; every session | Keep exactly because the whole top bar was approved. Remove the same buttons elsewhere. |
| Menu row: navigation/project | seek slider; GRID value; finer/coarser; SNAP; output backend; dirty LED; project name; SAVE | Global navigation, project identity and output | Keep exactly: approved top bar/GRID/SNAP. Settings remains the detailed output configuration. |
| Library chrome | side-collapse/narrower/wider keys, Rescan, search, Factory/Instruments/FX/Plug/Samples/Places/All categories | Find and size the Library; frequent/every session | Keep. Width buttons are discoverable but could become one drag handle later; not needed in phase 2. |
| Library rows | built-in instrument/effect/plugin/sample/MIDI/factory rows; preset disclosure; `+ ADD`; counts/status tags; Auto audition; Rescan SoundFonts | Browse, audition and currently click **or** drag to insert/import | Change device rows to `DRAG` and make click selection/help only. Sample click may audition; placement/import must be drag. This resolves the owner's drag-only rule. |
| Library Places/sample context | `+ Folder`, `+ Audio file`; Open in Sampler; Import to audio track | Manage sample roots and exceptional import actions | Keep Folder. Rename/reason the audio action in phase 2 so it is clearly a file chooser shortcut, not a second device-add path. Keep sample context actions as rare shortcuts only if Johnny approves. |
| Arrangement header | track/clip count; `SNAP <grid>`; `LOOP <range>`; zoom slider; persistent seek/loop/select instructions | Timeline status and local navigation | Keep count and Zoom. Remove SNAP and LOOP duplicates; keep direct ruler bracket. Remove the persistent sentence after ensuring hover/footer wording covers it. |
| Arrangement ruler | bar ruler, playhead, loop bracket/handles, click-to-seek | Direct timeline interaction; frequent | Keep. These are objects, not duplicate buttons. |
| Arrangement track header | number/type, name/select/open/context, audio input, Arm, Mute, Solo, Volume, Pan, track meter, input meter/take time | Track-local mixing/recording; frequent | Keep in place. A future compact mode may hide volume/pan at 1280, but not in phase 2. |
| Arrangement automation lane | lane On/Bypass, remove lane, value line/points | Track automation editing; per session | Keep with the track. |
| Arrangement clips | body select/seek/drag, left/right trim, previews, context menu | Clip-local editing; frequent | Keep trim exactly: it cuts/reveals source and does not warp. Reorder context-menu content only. |
| Session header | Launch Grid, `+ SCENE`, CANCEL QUEUED, STOP ALL, MIXER, `+ MIDI`, `+ AUDIO`, `+ GROUP` | Live launching plus duplicated global navigation/creation | Keep first four. Remove MIXER and the three track-add buttons: top `MIX` and top track-add keys remain visible. |
| Session track header | name/select/open/context, Mute, Solo, Volume, Stop Track, track meter, audio input/input meter | Track-local live performance/mixing | Keep. Arm is absent here; add only under recording brief 12, not this layout pass. |
| Session scenes/slots | scene LAUNCH; clip select/status/progress; clip launch; empty-slot `+ NEW MIDI CLIP` / `+ IMPORT AUDIO`; master meter | Scene/clip-local performance | Keep. Empty-slot creation is correctly local to the slot and is not track creation. |
| Bottom panel chrome | resize grip; `PIANO ROLL / CLIP`, CHANNEL, MIXER; selected track/clip; piano/step view switch | Contextual editor selection; frequent | Keep. `MIX` in top bar is the keyboard-like shortcut; bottom MIXER is the destination tab. |
| Piano Roll header | note count, root, scale mode, HIGHLIGHT, FOLD, IN KEY, GRID, LENGTH, GROOVE, COMMIT GROOVE | Clip-local note creation/view; every editing session | Keep with the clip. Project swing appears only as a groove readout/reset for legacy projects, not as a global Arrangement control. |
| Piano Roll edit row | persistent draw/move/select/delete sentence; selected note name; DUP, DEL, VEL | Clip-local editing | Keep selected-note controls. Remove persistent instructions once hover help/status covers them. |
| Piano controller lanes | Velocity, Pitch Bend, Mod, Expression, Sustain, Aftertouch, custom CC selector; DRAW/CLEAR; value/range; Set, ±10%, Random, Ramp, Compress, Expand and selection tools | Detailed MIDI expression editing | Keep. At 1280 the rightmost tools clip; wrap them or add a local overflow without moving the common lane selector. |
| Audio clip editor | source, Start, Length, Trim in/source frame, Clip gain, Fade in/out, waveform/zoom, Retry decode | Clip-local non-destructive audio edit | Keep. No warp control belongs here until brief 10. |
| CHANNEL | selected-track picker; input card/dropdown/meter; instrument; effect/plugin power and parameters; signal-flow arrows; empty-chain drop message | Inspect/edit selected signal chain | Keep. Static tests and source confirm no add-device menu/button remains; the entire tab is a Library drop target. |
| Mixer header | MIXER label; `+ MIDI`, `+ AUDIO`, `+ GROUP` | Mixer identity plus duplicated track creation | Keep label. Remove add buttons; approved top-bar keys remain visible. |
| Mixer strips | track name/select/open/context, input/input meter, Mute, Solo, level fader, post-fader meter, Pan, routing text; Library drop target | Channel-local mixing; frequent | Keep. Signal order is clear. |
| Mixer master | MASTER, stereo output label, L/R peak meter | Global output monitoring | Keep. Master chain selection arrives with brief 06. |
| Settings shell | AUDIO, DEVICES, PLUG-INS, ARRANGEMENT, GENERAL sections; close | Preference navigation | Keep. Brief 01b adds the search field above this navigation. |
| Settings: Audio | ALSA/PulseAudio/PipeWire-JACK; AUTO/44.1/48/88.2/96 kHz; buffer; Restart Audio; status LCD | Rare configuration and recovery | Keep. Top-bar output remains an approved quick selector. |
| Settings: Devices | Open Device Window | Hardware/editor navigation | Keep pending later consolidation; do not move device editors in this pass. |
| Settings: Plug-ins | Scan Now, Add Folder, remove folder, scan report | Rare plug-in administration | Keep. Plug-ins menu links here. |
| Settings: Arrangement | Library left/right | Layout preference | Keep. |
| Settings: General | hover-help mode, autosave count, SHOW GUIDE AGAIN | General preferences | Keep first two. Brief 01b removes SHOW GUIDE AGAIN/tutorial. |
| Context: track/empty area | channel copy/duplicate/paste, Rename, new tracks/import, group/move/ungroup, automation lanes, delete; empty-area new MIDI/audio/group | Rare track operations beside their target | Keep as shortcuts. Track creation is allowed here because it is contextual, not another persistent button row. |
| Context: clip | currently the entire track menu first, then Copy/Duplicate/Stretch/Split/Delete clip | Clip-local actions mixed with unrelated track actions | Put clip actions first; collapse track operations into `Track ▸` or remove them from the clip menu. |
| Dialogs | rename; track/clip delete confirmation; plug-in class picker; export/recovery/error windows | Conditional workflows | Keep layout stable. Track-delete undoability is a separate functional blocker; do not add more confirmation UI. |
| Footer/status | Ready/activity message, audio-engine state, F3/Ctrl+, Tab/Help hints; conditional Restart Audio, XRUN, Dropped | Transient status and shortcut reminder | Keep. Update Help wording in 01b; use this area for short contextual instruction instead of permanent canvas prose. |

## Proposal table for phase 2

| ID | Control / area | Decision | Reason and acceptance check |
| --- | --- | --- | --- |
| P01 | Top row 1 and row 2 | **Keep exactly** | Explicit owner approval. Pixel positions and shortcuts must not move. |
| P02 | Arrangement clip trim | **Keep exactly** | It trims/reveals source rather than warping. Regression UI tests must retain both handles. |
| P03 | Top GRID/finer/coarser/SNAP | **Keep exactly** | Explicit owner approval and global editing state. |
| P04 | Library device rows | **Change click to select; drag to insert** | Devices must be drag-only. Remove `+ ADD`, show `DRAG`; clicking must not mutate the project. Test every device kind. |
| P05 | Library samples | **Click auditions; drag places/imports** | Separates listening from project mutation. A single click must not create a track or clip. |
| P06 | CHANNEL empty/filled state | **Keep** | Already drag-only and ordered by signal flow. Retain the source test that rejects add-device controls. |
| P07 | File menu New MIDI/New Group | **Remove** | Persistent approved top-bar add keys are the home; track context menu is the shortcut. |
| P08 | Edit menu Import audio/Create MIDI | **Remove** | These are creation/import operations, not editing; duplicate approved paths. |
| P09 | View > Settings | **Remove nested duplicate** | Top-level Settings is the visible home; Ctrl+, remains the shortcut. |
| P10 | Help button/tutorial | **Reserve for 01b removal** | Do not implement in 01a phase 2 if 01b will immediately own the same files. |
| P11 | Arrangement `SNAP <grid>` | **Remove** | Duplicates the approved top SNAP/GRID. Verify Q and right-click grid still work from the top control. |
| P12 | Arrangement `LOOP <range>` | **Remove** | Duplicates approved transport LOOP. Keep direct bracket drawing/moving/resizing in the ruler. |
| P13 | Arrangement Zoom | **Keep** | It changes only the timeline and belongs beside it. |
| P14 | Arrangement persistent instruction line | **Remove** | Rare guidance belongs in hover help/footer; recover the horizontal space at 1280. |
| P15 | Session MIXER button | **Remove** | Duplicates top `MIX` and bottom MIXER tab. |
| P16 | Session `+ MIDI/+ AUDIO/+ GROUP` | **Remove** | Duplicates approved top-bar track creation. `+ SCENE` and empty-slot creation remain local and stay. |
| P17 | Mixer `+ MIDI/+ AUDIO/+ GROUP` | **Remove** | Same duplicate; Mixer should mix. |
| P18 | Clip context menu | **Move clip actions first; track actions under `Track ▸`** | Right-click target decides priority. No behavior is removed. |
| P19 | Track context menu | **Keep** | Context menus are permitted secondary paths and avoid permanent chrome. |
| P20 | Piano persistent instruction line | **Remove after help audit** | Hover help and footer can teach the same gestures; selected-note controls stay visible. |
| P21 | MIDI lane toolbar at 1280 | **Wrap/overflow locally** | Current capture cuts rightmost tools. All actions must remain reachable at 1280 without enlarging the window. |
| P22 | Library and bottom-panel resize controls | **Keep** | They preserve user intent and make 1280 usable. No automatic panel movement in this pass. |
| P23 | Output selector in top bar and Settings Audio | **Keep both** | Exception to frequency rule because the whole top bar was approved; Settings is detailed configuration, top bar is status/quick switch. |
| P24 | Project name/SAVE and File Save | **Keep both** | Visible save is an every-session quick action; File is the conventional menu path and Ctrl+S is the keyboard shortcut. |
| P25 | Status footer | **Keep; update wording in 01b** | It is the correct home for transient guidance and errors. |

## Phase-2 implementation boundary

If approved, phase 2 should touch the smallest UI-only surface: primarily `studio_views.rs`, `studio_session.rs`, `studio_track_management.rs`, `studio_clip_management.rs`, `studio_browser.rs`, and responsive MIDI-lane layout. It must not redesign Ember/Grid, change engine behavior, add new project fields, or implement Help search.

Required focused checks:

- 1280 × 800 and 1920 × 1080 headless frames: all retained controls reachable; no toolbar truncation.
- Clicking every Library device row leaves the project unchanged; dragging inserts at the selected/drop target.
- No persistent add-track buttons remain in Session or Mixer; top-bar and context-menu creation still work.
- Arrangement retains loop-bracket editing after the duplicate LOOP key is removed.
- Clip context menu exposes Copy, Duplicate, Stretch (MIDI), Split and Delete before track operations.
- No SWING control appears in the Arrangement, Session or global top bar. Allowed: per-clip Piano Roll groove readout/reset and Drum Rack pad swing.
- Top-bar snapshot/position tests remain unchanged except Help work owned by 01b.

## Findings not fixed by this proposal

- Track deletion still uses a confirmation because deletion is not undoable. This conflicts with the launch common rule; solve it as an undo/history task, not as layout polish.
- The 2560 × 1440 capture is very sparse at 1× X11 scaling; accessibility/scaling belongs to brief 27.
- Hardware audio was not available under Xvfb. No sound, latency or recording behavior is claimed.
- GNOME Wayland capture was not performed in this phase; X11/Xvfb screenshots cover the requested sizes. Johnny's phase-2 acceptance should include the installed GNOME Wayland build.
