# Rustie Agent Report: 27 December 2026 / Draw fewer frames when Rusty rests

> **Status:** Implemented, tested locally and observed in the desktop app. Not pushed.
> **Workspace:** `Rusty-wt/repaint`
> **Agent and date:** omp coding assistant, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change |
| --- | --- | --- |
| Frame pacing | `crates/daw-ui/src/{studio_repaint,studio,studio_views}.rs` | Account for egui's early repaint scheduling. Playhead and meter updates normally run around 30 Hz, or around 10 Hz while unfocused. Meter decay uses elapsed time. |
| MIDI | `crates/daw-ui/src/{studio_midi_input,studio_repaint}.rs` | A coalesced wake handles notes and mapped controls without continuous polling on an idle connection. An event wakes the window during a meter follow-up wait, too. Retry, disconnect and clock polling still run. |
| Background jobs and device faces | Callers of `studio_repaint` | Separate work deadlines from animation and let idle details rest when the window is not visible or focused. Scene-follow deadlines are still scheduled explicitly. |

## 2. Current state and real screenshots

The layout, controls, palette, and sources of the playhead and meter readings are unchanged. The affected surfaces are the dense editor, transport, meters and idle device faces.

- [Stopped after 65 seconds](repaint/stopped.png)
- [Playback](repaint/playing.png)

Both captures show the running debug build at `f9f875c`, on a private Xvfb display with a private PulseAudio null sink. That build showed 2 XDamage timestamps in 4 s while stopped after 65 s, 118 in 4 s while playing and focused, and 39 in 4 s while playing and unfocused. XDamage is a visible-update proxy, not a GPU draw-time or real-hardware latency measurement. The subsequent cleanup removed an unused field and simplified two early returns.

Motion review: transport still shows real playback state, pressing Space visibly starts playback, and idle details could settle without changing the controls. Applicable checks: live readout 2/2, input response 2/2, idle and motion budget 2/2. Existing layout and style were not rescored. Reduced motion and label-hidden treatment were not manually checked across every device face. Owner feel and five-second review not tested.

## 3. Verification

- Isolated tests for repaint pacing, scene follow, MIDI, OLEDs, modulation, beat effects and analysis devices: 363 passed. Before the review fixes, the new MIDI wake test timed out during a note burst and the 96 kHz Spectrum test lost its held peak while unfocused. Both passed after the fixes. Profile fingerprints unchanged. The isolated desktop smoke used no physical MIDI or audio devices.
- Scoped Clippy with warnings denied, formatting, source layout and license checks passed.
- Visual smoke: started the bundled demo with an isolated home, waited 65 s, started playback using Space and moved focus into another X11 window. The screenshots and damage-timestamp counts above are from the actual window.
- Not tested: GPU drawing cost, audio heard on hardware, physical MIDI, and external plug-in windows.

## 4. Known issues and limitations

- Input, takes, pending MIDI panic and explicit work deadlines can wake a window faster than its normal pacing. Visible analysis displays run at about 30 Hz to avoid dropping samples when unfocused. An open plug-in editor can keep the main window active.
- Timers for device health and external inputs can still cause occasional redraws after decorative motion settles.

## 5. What remains: next priorities

- Exact-head independent review, then hosted checks.
- Check the new pacing with physical MIDI and third-party plug-in editors on the owner's hardware.

## 6. Git state and deliverables

- Branch `claude/repaint`, merged from `main` at `b3bee19`.
- `CHANGELOG.md` describes the change. Screenshots are from the bundled demo only; no owner project or profile was used.

## 7. Next-agent handoff

Use `repaint::motion` for ongoing activity, `repaint::idle` for decorations and `repaint::after` for work with a real deadline. Do not throttle recording or session dispatch by window focus.
