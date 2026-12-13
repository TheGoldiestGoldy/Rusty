# Library, menus and whole-app copy redesign (11 December 2026)

Branch `design/library-menus`, worktree `~/Projects/Rustie-wt/design-library`, from `origin/main` `d35041b`. Nothing committed or pushed.

The owner asked for the Library and menus to be reimagined, then for the remaining screens to be converted so the whole DAW is consistent before committing. Both passes are in this branch.

## 1. What I implemented

### Pass 1: Library, top menus, Channel empty card

- **Closed glyph set** (`ember_grid.rs`): `EgGlyph` now has Keys, Dots, Plug, Folder, Note, Crate, Grid, Circle and Wave, drawn by `eg_glyph_icon` in 1 px strokes. `Square` was removed.
- **List rows** (`eg_list_row`, new `eg_row` with `EgRow`):
  - No row fill; the selected row gets an ember bracket.
  - The `DRAG` tag is drawn as a six-dot grip.
  - In `code  description` names, the code is drawn in ink and the description dim.
  - Grab and grabbing cursors.
  - Presets are nested rows.
  - A sample audition shows a real progress line from `SamplePreviewer::progress_fraction`.
- **Category keys** (`studio_browser.rs`): the gradient tiles became eight keys. Each has a glyph, a real count (`eg_compact_count`), a lit LED on the open category and a lowercase name.
- **Preset folds**: `eg_disclosure_row` replaces `CollapsingHeader` for built-in instrument presets and SoundFont categories.
- **Empty states**: `eg_empty_state` shows one object, one line and an optional key. `eg_drop_slot` is a dashed socket that lights while a Library row is being dragged. The Channel empty card shows a static sine drawing.
- **Menu bar**: flat lowercase legends; shortcuts use egui `shortcut_text`. The duplicated "Track TRACK" label is removed.

### Pass 2: every other screen

- **One copy rule for the whole UI.** Every user-visible string in the non-test code of `crates/daw-ui/src/studio*.rs` is now lowercase. That covers menus, context menus, buttons, labels, hover help, settings, dialogs, status and error messages, about 1,800 literals.
  - **Kept uppercase:** device codes and names (PNO-1, DRUM RACK, SAMPLER, COMP and so on), silkscreen legends and hardware-key legends.
  - **Kept as written:** unit symbols (dB, Hz, kHz, ms, MB, kB), note names (C3, C4) and function keys (F1, F3).
  - **Conversion method:** three scripted passes, each reviewed through a dry-run diff before writing.
  - **Lines left alone:**
    - data comparisons and string searches
    - ids, file names and URLs
    - process arguments
    - logs
    - port and client names given to midir and PulseAudio
    - the persisted `"ALSA default PCM (stereo)"` label (it is matched when a saved project loads)
    - `"Untitled Session"`
    - `"Computer keyboard"`
    - the `pactl` parse prefix `Default Sink:`
- **One key style.** `eg_legend()` gives egui buttons that act as hardware keys the same mono legend as `eg_key`. It applies to 29 keys, including:
  - `+ AUDIO`, `+ MIDI`, `+ GROUP`, `CAPTURE`, `SAVE`
  - `+ AUTOMATION`, `+ SCENE`, `+ RETURN`
  - `CANCEL QUEUED`, `STOP ALL`, `+ NEW MIDI CLIP`
  - the editor tabs, `TOOLS`, `VIEW`, `LANE TOOLS`
- **Theme** (`theme.rs`):
  - Button corners use `EG_KEY_RADIUS`.
  - Hover is a neutral steel lift, as on `eg_key`, not an orange tint.
  - The inactive stroke is 1 px.
- **No more tofu.** Archivo has no `▸`, `▾`, `✓`, `●` or full-width `＋`, so those drew as empty boxes in menus.
  - Submenu labels lose their `▸`; egui draws the arrow itself.
  - Check marks became egui's `selected` state.
  - Dots in prose became words.
  - New test `every_ui_glyph_exists_in_the_interface_fonts` scans the UI sources and fails on any literal character that the body or mono face cannot draw.
- **Unit-safe silkscreen.** `eg_label` keeps dB, Hz, kHz and ms in standard case, so the master shows `STEREO OUT · 0 dB`.
- **Other fixes:** the shortcut help was rewritten in plain lowercase, the launch-grid picker shows lowercase values, and the lane tools menu became `LANE TOOLS` so it no longer collides with the piano-roll `TOOLS` menu.

### Pass 3: owner touch-up (`ui touchup.pdf`, `ui fix guide111227.pdf`)

| Owner note | Change |
| --- | --- |
| "colour scheme doesn't work with gray; swap the background to black and bolden the borders" (Settings, Session, Mixer) | Panels, windows, track headers and filled session slots sit on black (`EG_VOID`, or `EG_CARBON` where a fill must be opaque). Window title bars and open combos are no longer egui's mid gray. Panel, window, card, slot and track-header borders went from `EG_LINE` (35) to `EG_LINE2` (54) at 1 px. Window outlines use `EG_SMOKE`. Faint guides (ruler ticks, row underlines) stay faint. |
| "actual output · PulseAudio · AIR 192 6 Analog Stereo · pulseaudio:alsa_output…: cluttered and hard to understand" | One `output …… AIR 192 6 Analog Stereo` line, using the new `eg_value_row` (name dim on the left, value in mono on the right, cut rather than wrapped). The driver, device and system id move into the hover. The repeated "selected driver" line is gone, since the driver keys above already show it. |
| "buttons awkwardly sized, fonts inconsistent, text/symbols often too large for their buttons" | `eg_key` now draws every lettered legend (M, S, R, TAP, SAVE) in mono 11. Symbol legends (▶ ■ ‹ › ↻ ●) scale to half the key's short side, from 9 to 16 pt, so a 22 px key gets an 11 pt glyph instead of 16. LEDs only appear on keys at least 30 px wide, so they no longer crowd M and S. The mixer MASTER key uses mono instead of the display face. Menu titles never get a key body, and the open title is lit ember; "settings" matches the other titles. The launch-grid picker is lowercase ("1 bar"). |
| "every box the same size, components fit or use their box" (Channel) | The default-voice card and the drop socket share `EG_CARD_SIZE` (360 x 64). The card's copy is cut to one line. |
| Library header and empty-state arrows | The three header keys (‹ › ↻) are equal 24 x 20 `eg_key`s with fitted glyphs. The SoundFont empty note uses the row glyph's column and size, a shorter line and a 20 px key. |

### Pass 4: the other windows

- New `eg_window(title)` in `ember_grid.rs`. All 19 floating windows (settings, devices & plug-ins, export arrangement, exporting, export complete, plug-in manager, plug-in tools, insert plug-in, choose plug-in class, midi mappings, missing media, recover autosave, delete clip, rename track, confirm track removal, rename marker, save preset, slice to drum rack, credits & licences) go through it. Each gets the black ground and smoke outline from the theme, an uppercase display title like ARRANGEMENT and SESSION, no collapse arrow and one default position. Window ids now come from the lowercase title.
- In-window section titles (hardware midi, track midi input, midi out, project and global mappings, audio recording) use the same hairline group row as the Library instead of egui headings or a bare dim label.
- Plug-in manager status words are lowercase (`enabled`, `disabled`, `blocked`).
- Real captures: `windows-export-manager-insert.png` (export arrangement, plug-in manager, insert plug-in) and `windows-rename-remove.png` (rename track, confirm track removal). Settings was captured in pass 3.
- **Not captured:** midi mappings (my keystroke did not open it), plug-in tools, choose plug-in class, missing media, recover autosave, delete clip, rename marker, save preset, slice to drum rack, credits, exporting and export complete. They share the same helper and theme, so they should match, but I have not seen them.
- Verification: fmt, clippy `-D warnings` and daw-ui tests (520) pass. The full workspace passed on rerun at 1251 passed, 0 failed. One full run again had the 7 LV2 fixture failures in `daw-plugin-host`, which this branch does not touch; `cargo test -p daw-plugin-host` passes on its own, so I treat it as interference in the shared build folder, not a regression.

### Files

Every `crates/daw-ui/src/studio*.rs` file whose copy changed (66 files), plus `ember_grid.rs` and `theme.rs`. No engine, project format, drag payload or audio-thread code changed.

## 2. Current state / screenshots

All are captures of the compiled debug app under Xvfb at 1540x940, using an isolated HOME, the demo project and an idle audio engine.

| File | Shows |
| --- | --- |
| `docs/screenshots/2026-12-11-library-menus/arrangement-1540x940.png` | Arrangement, Library, top bar, track headers, piano roll |
| `session-1540x940.png` | Session grid and Mixer |
| `mixer-1540x940.png` | Mixer tab under Arrangement |
| `settings-1540x940.png` | Settings, AUDIO page |
| `track-and-clip-menus.png` | Track and clip context menus |
| `channel-equal-cards.png` | Channel: default voice and drop socket at one size |
| `file-menu.png`, `edit-menu.png`, `library-*.png` | Pass 1 captures of the same branch; Library and menu copy changed little after them |

## 3. Verification (toolchain 1.97.0, as CI)

- `cargo fmt --all -- --check`: pass.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: pass.
- After pass 3: workspace 1247 passed, 0 failed, 37 ignored. One earlier full run had 7 LV2 fixture failures in `daw-plugin-host`, which this branch does not touch. After rebuilding the worker in the shared target they passed, and so did the full rerun; most likely another agent's build was in the shared target.
- Before pass 3: `xvfb-run cargo test --workspace --locked`: 1157 passed, 0 failed, 37 ignored. After the last edits, the daw-ui suite on its own: 484 passed, 0 failed, 30 ignored. 513 daw-ui tests are listed; none were removed and 4 were added.
- **About 60 test expectations** were updated from old copy to new copy. Every update was a string assertion, not a behaviour change.
- **One flaky test:** `changing_clap_latency_preserves_paced_playback_and_export_positions` failed once in a run and passed on the next two. It is timing-based and was not caused by copy changes.
- `git diff --check`: clean. Storage: 25.31 GB of 60 GB.
- **Rubric** (rusty-design, menu and editor surfaces; rows 4, 5 and 7 n/a):

  | Row | Score |
  | --- | --- |
  | colour wiring | 2 |
  | live readout | 2 |
  | one-frame response | 2 |
  | shallow navigation | 2 |
  | no fuzz | 2 |
  | palette | 2 |
  | type and copy | 2 |
  | performance | not measured |
  | delight | 1 |

  That is 15/16 on the rows scored. It is a self-score; the five-second test belongs to the owner.

## 4. Known issues and honest limitations

- **Not verified:**
  - real mouse drag from a Library row onto a track
  - audition progress while audio plays
  - reduced motion
  - paint time
  - every dialog and window: export, plug-in manager, MIDI map, the five Settings pages beyond AUDIO, and the device faces were not captured
- **Copy left as is:**
  - User content keeps its own case: track, clip and preset names, and device and file names from the system.
  - Engine and daw-core messages that reach the UI were not converted (for example `Protocol error`, `Alsa · Default Audio Device`).
- **Help readout titles** (`.help("UNDO", …)`) stay uppercase. They are silkscreen legends.
- **Shipped effect names** stay as they are (for example `Vocal Reverb`, `Guitar Reverb`). Renaming a shipped device is the owner's call.
- **Selection colour:** the skill's cobalt c1 bracket is not used, because `EG_COBALT` is only added together with the first device face.
- **Merge conflicts:** open PRs #113, #114 and #81 touch many of the same files, and the copy pass changes lines across them. Whichever lands second needs a rebase. The conflicts are mechanical (string case) but numerous in `studio_track_management.rs` (#114) and `studio_views.rs`.

## 5. What remains

1. Owner review of the captures; the five-second test.
2. Capture and check the export dialog, plug-in manager, MIDI map, all Settings pages and the device faces.
3. Add `EG_COBALT` with the first device face, then move the list bracket to it.
4. Decide on renaming the shipped effects (owner).
5. Library briefs 450 and 460 build on the new rows.

## 6. Git and files

Uncommitted on branch `design/library-menus`; nothing pushed, no PR. 66 files modified under `crates/daw-ui/src/`. Untracked: `docs/screenshots/2026-12-11-library-menus/` and this report. Build target: `~/.cache/rusty-build/target`. The conversion scripts and raw captures are in the session scratchpad and are not part of the change.

## 7. Instructions for the next agent

- New UI copy is lowercase. Device codes, silkscreen legends and keys stay uppercase; units, note names and F-keys keep their standard form.
- Use `eg_legend()` for any egui button that is a hardware key.
- Run `every_ui_glyph_exists_in_the_interface_fonts` when you add symbols.
- Never lowercase a string that is persisted or parsed. Check `==`, `contains`, saved labels and port names first.
- Rebase on `main` after #113 and #114 land.
