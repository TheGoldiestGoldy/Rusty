# Rustie Agent Report: 27 December 2026 / Draw fewer frames when Rusty rests

> **Status:** Initial rollout and review repairs in PR #420. Desktop smoke repeated with the fixes.
> **Workspace:** `Rusty-wt/repaint`
> **Agent and date:** omp coding assistant, 27 December 2026

## 1. What I implemented

| Area | Exact files under `crates/daw-ui/src/` | Change | Status |
| --- | --- | --- | --- |
| Frame pacing | `studio_repaint.rs`, `studio.rs`, `studio_views.rs`, `ember_grid.rs` | Account for egui's early repaint scheduling. The playhead and meters update at about 30 Hz, or 10 Hz while unfocused. Meter decay uses elapsed time. | Earlier build observed |
| MIDI | `studio_midi_input.rs`, `studio_repaint.rs`, `studio_midi_fx_preview.rs` | Coalesced wakes for notes and mapped controls. Configured ports keep their reconnect checks even when no port is currently open. | Hotplug regression reproduced |
| Visible analysis and plug-in values | `studio_spatial_devices.rs`, `studio_plugin_params.rs`, `studio_plugin_editors.rs`, `studio_plugin_render.rs`, `studio_plugin_start.rs`, `studio_plugin_manager.rs` | Visible values still refresh promptly. A hidden analyzer gets a final expiry poll. | Analyzer regression reproduced |
| Device faces | `studio_beat_fx.rs`, `studio_devices.rs`, `studio_drum_rack.rs`, `studio_june.rs`, `studio_oled.rs`, `studio_sampler.rs` | Idle details rest when not visible or focused. | Earlier build observed |
| Background work | `studio_arrange_row.rs`, `studio_arrangement.rs`, `studio_boot.rs`, `studio_factory.rs`, `studio_file_windows.rs`, `studio_hover_help.rs`, `studio_input_calibration.rs`, `studio_input_picker.rs`, `studio_library_dnd.rs`, `studio_loss_notice.rs`, `studio_markers.rs`, `studio_missing_media.rs`, `studio_persistence.rs`, `studio_recording.rs`, `studio_session.rs` | Work deadlines and scene follow remain separate from visual motion. | Implemented |

## 2. Current state and real screenshots

The layout, controls, palette, and sources of the playhead and meter readings are unchanged. The affected surfaces are the dense editor, transport, meters and idle device faces.

- [Stopped after 65 seconds](repaint/stopped.png)
- [Playback](repaint/playing.png)

The captures show the debug build from `22793da69c` with the bypassed-analyzer repair, on a private Xvfb display with a private PulseAudio null sink. Over 4 seconds it showed 4 XDamage timestamps stopped (one reconnect poll per second), 107 playing and focused, and 40 playing and unfocused. The earlier `f9f875c` build measured 2, 118 and 39 respectively. XDamage is a visible-update proxy, not GPU draw time or hardware latency.

Motion review: transport still shows real playback state, pressing Space visibly starts playback, and idle details could settle without changing the controls. Applicable checks: live readout 2/2, input response 2/2, idle and motion budget 2/2. Existing layout and style were not rescored. Reduced motion and label-hidden treatment were not manually checked across every device face. Owner feel and five-second review not tested.

## 3. Verification

- At `8285b4f30`, 363 isolated tests passed for repaint pacing, scene follow, MIDI, OLEDs, modulation, beat effects and analysis devices. Before those fixes the wake-helper test missed its second event and the 96 kHz Spectrum test lost a held peak while unfocused. Both passed after the fixes. Profile fingerprints unchanged.
- The next review found two missing idle polls. Before the repair, `iso-test "$PWD" -p daw-ui -- an_unplugged_controller_keeps_its_reconnect_poll hiding_the_spectrum_schedules_the_last_reader_poll` failed both tests. After the repair, 174 isolated tests passed with `iso-test "$PWD" -p daw-ui -- repaint_tests spatial_device_tests virtual_midi_input_tests studio_plugin_params studio_plugin_automation studio_midi_input midi_port scene_follow`. The real plug-in cases used `rusty-cargo +1.97.0 build --locked -p daw-plugin-host -p rusty-test-clap`. The owner's profile was unchanged.
- The final reviewer found that a visible but bypassed analyzer still scheduled an expiry poll every ~80 ms. `a_visible_bypassed_analyzer_lets_the_window_settle` reproduced it before the new repair. After clearing its expiry marker while retaining the reader, **175 focused isolated tests passed** with the same filters and the owner's profile was unchanged.
- Scoped Clippy with warnings denied, formatting, source layout and license checks passed. Storage was 67.41 GB before the smoke build with the shared Cargo target; the next check read 70.52 GB. No new build started until the approved reclaim brought it to 67.77 GB. Final check: 69.43 GB of 70 GB.
- Visual smoke: started the bundled demo with an isolated home, waited 65 s, started playback using Space and moved focus into another X11 window. The screenshots and damage-timestamp counts above are from the actual window.
- Not tested: GPU drawing cost, audio heard on hardware, physical MIDI, and external plug-in windows.

## 4. Known issues and limitations

- Input, takes, pending MIDI panic and explicit work deadlines can wake a window faster than its normal pacing. Visible analysis displays run at about 30 Hz to avoid dropping samples when unfocused. An open plug-in editor can keep the main window active.
- Timers for device health and external inputs can still cause occasional redraws after decorative motion settles.

## 5. What remains: next priorities

- Obtain an independent recheck of the idle-poll repairs before pushing; rerun hosted checks on that revision.
- Check the new pacing with physical MIDI and third-party plug-in editors on the owner's hardware.

## 6. Git state and deliverables

- Branch `claude/repaint`, based on `b3bee19`. The first reviewed head was `8285b4f301f8b2fa774f81f4d033f9d012497750`; the accepted suggestion restoring the MIDI poll landed as `ad76601c855b30e6cdbeb37cca44fc15a97f47c2`. The follow-up preserves that change and updates plug-in value cadence, analyzer expiry, repaint tests, changelog and report index.
- Artifacts: `docs/agent-reports/repaint/stopped.png` and `docs/agent-reports/repaint/playing.png`, from `22793da69c` plus the bypassed-analyzer repair, using only the bundled demo and a private home. Neither capture uses the owner's project or profile.

## 7. Next-agent handoff

Use `repaint::motion` for ongoing activity, `repaint::idle` for decorations and `repaint::after` for work with a real deadline. Do not throttle recording or session dispatch by window focus.
