# Layout phase 2 implementation matrix — launch 01a

**Approval:** C6 approved the phase-1 proposal as written (see `LAYOUT-PROPOSAL.md` and `CONFIRMATIONS.md`).
**Base:** merged `main 1e9bc355c62033f48b57c3f8fe5ee92b310396c5`.
**Worktree:** `/home/johnny/Projects/Rustie-wt/01a-layout-audit`, branch `launch/01a-layout-audit`.
**Scope:** approved UI placement/duplication only. No project-format, audio-engine or plug-in-host change.

## Pre-change evidence and baseline

- Installed `1e9bc35` under X11/Xvfb, demo project, 1280×800 and 1920×1080:
  - `docs/screenshots/2026-12-02-layout/before-1280x800.png`
  - `docs/screenshots/2026-12-02-layout/before-1920x1080.png`
- Phase-1 audit and annotated captures remain in `docs/ui/LAYOUT_AUDIT_2026-12-02.md` and `docs/ui/img/`.
- Baseline source inspection found the expected violations: Library click-to-add and `+ ADD`; duplicate Arrangement `SNAP`/`LOOP`; Session/Mixer add-track rows; Session MIXER duplicate; persistent instruction lines; clipped MIDI tools at 1280.

## Before/after top bar

`P01–P03` are invariants. The top two bar rows were compared at the same sizes and build context:

- Pre-merge branch (`f710968` on `1e9bc35`) vs installed `1e9bc35`: rows 1–2 pixel-identical at 1280×800 and 1920×1080.
- Final merged build (`ec602d8`, which includes 29's SPDX-header-only source changes): all top-bar controls are in the same positions and row 2 is pixel-identical; row 1 differs only in the build SHA label and the hover-help readout text.
- The demo project, Library width and bottom-panel height were unchanged between captures.

## 25-row implementation matrix

| ID | Decision | Actual change and source | Status |
| --- | --- | --- | --- |
| P01 | Keep exactly | `studio_views.rs::studio_transport` / `TopBarMetrics` untouched; pixel comparison identical at 1280 and 1920. | PASS |
| P02 | Keep exactly | `studio_clip_management.rs` trim/split/reverse/repitch paths untouched; existing trim and clip-menu tests pass. | PASS |
| P03 | Keep exactly | `studio_views.rs::grid_selector` visual position and Q shortcut untouched. Added a right-click grid-size submenu with its own popup id so the removed Arrangement SNAP context route survives. | PASS |
| P04 | Click selects; drag inserts; `+ ADD` → `DRAG` | `studio_browser.rs`, `studio_native_devices.rs::native_instrument_browser`, `studio_instruments.rs::instrument_rack_browser`, and `studio_factory.rs`: clicking selects without inserting; drag payloads still insert. Tests: `library_row_selection_is_ui_only`, `double_clicking_factory_rows_never_changes_the_project`, existing `a_dragged_library_row_is_delivered_to_the_drop_zone`, `dropping_an_effect_on_a_track_adds_it_to_that_track`. | PASS |
| P05 | Samples click-audition; drag places/imports | `studio_browser.rs`: sample click calls the existing real `SamplePreviewer` and never imports; drag still imports. MIDI-file click selects, drop imports. Context menu import stays as a shortcut. | PASS (audition itself NOT RUN under Xvfb: no output device) |
| P06 | Keep CHANNEL drag-only | `studio_channel.rs` untouched; existing `the_add_device_rack_and_plugin_section_are_gone_from_the_bottom_panel` and channel render tests pass; drop zone unchanged. | PASS |
| P07 | Remove File New MIDI/New Group | Removed from `studio_views.rs` File menu; approved top-bar adds and track context menu remain. | PASS |
| P08 | Remove Edit Import audio/Create MIDI | Removed from Edit menu; top `+ AUDIO`/`+ MIDI` and context menus remain. | PASS |
| P09 | Remove View > Settings duplicate | Removed nested item; top-level Settings, F3 and Ctrl+, remain (`studio_settings.rs` tests pass). | PASS |
| P10 | Leave Help for 01b | `Help` button and tutorial untouched; handover below. | DEFERRED to 01b |
| P11 | Remove Arrangement SNAP duplicate | Removed from `studio_arrangement`; top GRID/SNAP stays; right-click grid submenu preserved on top GRID; Q and ruler grid tests pass. | PASS |
| P12 | Remove Arrangement LOOP duplicate | Removed; transport LOOP and ruler bracket editing untouched; `dragging_the_top_of_the_ruler_draws_moves_and_resizes_the_loop_without_seeking` passes. | PASS |
| P13 | Keep Arrangement Zoom | Kept in `studio_arrangement`. | PASS |
| P14 | Remove persistent Arrangement instruction line | Removed; clip/ruler hover help and footer remain; test `arrangement_header_keeps_zoom_without_duplicate_snap_loop_or_instruction`. | PASS |
| P15 | Remove Session MIXER duplicate | Removed from `studio_session.rs` header; top MIX and bottom MIXER tab remain; test `session_header_has_no_duplicate_mixer_or_add_track_keys`. | PASS |
| P16 | Remove Session add-track keys | Removed `+ MIDI/+ AUDIO/+ GROUP`; `+ SCENE`, empty-slot creation and empty-area context menu remain. Same test. | PASS |
| P17 | Remove Mixer add-track keys | Removed from `mixer_editor`; `+ RETURN`, strips, master and context menus remain; test `mixer_header_keeps_returns_without_duplicate_track_add_keys`. | PASS |
| P18 | Clip actions first; track actions in `Track ▸` | `studio_clip_management.rs::clip_context_menu` reordered. Copy/Duplicate/Reverse/Slice/Stretch/Split/Delete first; full `track_context_menu` inside `Track ▸`; timeline grid submenu still follows. Test `clip_context_menu_puts_clip_actions_before_the_track_submenu`; screenshot `clip-menu-1280x800.png`. | PASS |
| P19 | Keep track context menu | Standalone track header/lane context menus untouched; only the clip-menu copy moved under `Track ▸`. Existing right-click lane test passes. | PASS |
| P20 | Remove persistent piano instruction line | Removed from `studio_piano.rs`; DUP/DEL/VEL and hover help remain; piano render tests pass. | PASS |
| P21 | MIDI lane toolbar reachable at 1280 | `studio_midi_lanes.rs`: below `LANE_TOOLS_INLINE_MIN_WIDTH` the velocity tools move to a local `TOOLS ▾` menu; wide editors keep them inline. Tests `narrow_piano_lane_header_moves_tools_behind_a_local_menu`, `wide_piano_lane_header_keeps_every_tool_inline`, `velocity_tools_keep_every_action_available`; screenshot `midi-tools-menu-1280x800.png`. | PASS |
| P22 | Keep resize controls and user sizing | Library width keys and bottom-panel grip untouched; `browser_does_not_grow_over_idle_frames`, `library_renders_on_the_chosen_side_and_switches_live`, `detail_height_clamp_keeps_any_in_range_value` pass. | PASS |
| P23 | Keep output selector + Settings Audio | Top output selector, Settings Audio and F3 path untouched; settings tests pass. | PASS |
| P24 | Keep quick save/File Save/Ctrl+S | Save controls and shortcut untouched; durability/save-reopen tests pass; no disposable project was saved through the GUI file dialog under Xvfb. | PASS (source/tests; GUI dialog NOT RUN) |
| P25 | Keep status footer | Footer untouched; wording remains for 01b. | PASS |

## Screenshots (after)

- [Arrangement 1280×800](../screenshots/2026-12-02-layout/arrangement-1280x800.png)
- [Arrangement 1920×1080](../screenshots/2026-12-02-layout/arrangement-1920x1080.png)
- [Session + Mixer 1280×800](../screenshots/2026-12-02-layout/session-mixer-1280x800.png)
- [Session + Mixer 1920×1080](../screenshots/2026-12-02-layout/session-mixer-1920x1080.png)
- [Clip menu 1280×800](../screenshots/2026-12-02-layout/clip-menu-1280x800.png)
- [MIDI `TOOLS ▾` 1280×800](../screenshots/2026-12-02-layout/midi-tools-menu-1280x800.png)

Captures are debug builds of this branch under X11/Xvfb. Xvfb had no usable audio device; no sound, audition, latency or hardware claim is made. Wayland was not captured by this agent.

## Focused verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p daw-ui` | 302 passed, 0 failed, 14 ignored |
| New layout tests | 8 focused tests pass (selection-only, duplicate removal, clip-menu order, narrow/wide MIDI tools, every tool present) |
| Existing drag/drop and trim tests | Pass |
| `cargo fmt --all -- --check` | Pass |
| `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Pass |
| `cargo +1.97.0 test --workspace --locked` | 676 passed, 0 failed, 16 ignored |
| `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 37 passed, 0 failed |
| Visual 1280×800 and 1920×1080 | Captured on final `ec602d8`; top-bar control positions unchanged, row 2 pixel-identical, row 1 differs only in build SHA/help text |
| Audio/listening | NOT RUN (no output device in Xvfb) |

## Deferred and handover

- **P10 (01b):** the top-level `Help` key and tutorial remain. 01b owns removing/folding Help into Settings; do not treat 01a as having changed it.
- **P25/01b:** footer wording remains unchanged.
- **22a:** Library gesture contract is now: single click selects (samples audition), drag inserts/imports. `+ ADD` no longer exists. 22a should keep this contract for browser sound previews and must not reintroduce click-to-insert.
- **22/22a:** this pass did not touch browser file scanning or preview assets.
- **03A/03B:** this pass did not touch plugin editor files; re-run the layout tests after 03A/03B integration because `studio.rs`, `studio_views.rs` and `studio_channel.rs` are shared UI surfaces.
- **29:** if the broad SPDX-header pass is integrated, reconcile headers in the files listed above; behavior does not change.
