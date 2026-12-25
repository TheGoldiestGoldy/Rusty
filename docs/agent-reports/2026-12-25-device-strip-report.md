# Rusty Agent Report: 25 December 2026 / Device strip

> **Status:** Implemented. The look and feel are **not accepted yet**: only the owner can do that.
> **Workspace:** `~/Projects/Rusty-wt/device-strip`, branch `claude/device-strip`
> **Agent and date:** Claude Code, 25 December 2026

## 1. What I implemented

Owner request, 25 December: devices run from left to right in boxes with real borders. All boxes have one height, only the width differs, and dragging the panel up makes every box larger in the same proportions.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Shared box and zoom | `studio_device_strip.rs` | A border, a header band and the contents, laid out at `DEVICE_HEIGHT` (324). The strip is drawn in its own egui layer and zoomed in steps of 5% to fill the panel, from 70% up. Below 70% it scrolls. | Working |
| Sharp text | `sharpen_text` in the same file | egui stretches the text of a zoomed layer. The strip lays it out again at the size it is shown. | Working |
| Channel | `studio_channel.rs`, `studio_devices.rs`, `studio_device_racks.rs` | Input, instruments, MIDI effects, effects, plug-ins and racks use the box. The scroll, group and rack keys moved to the tab row. | Working |
| Tall devices | `studio_drum_rack.rs`, `studio_sampler.rs`, `studio_lnf1.rs`, `studio_native_devices.rs` | Two or three columns side by side instead of one tall stack | Working |
| MIDI effects | `studio_midi_fx_editor.rs`, `studio_midi_fx_preview.rs` | One box per effect. The chain list and the expand and dock buttons are gone. | Working |
| Effect faces | `studio_effect_faces.rs`, `studio_beat_fx.rs`, `studio_dynamics.rs`, `studio_spatial_devices.rs` | Full-width displays over the knobs. The existing drawings and colours are unchanged. | Working |
| Master and chains | `studio_sends.rs`, `studio_mastering.rs` | The same boxes in the same row | Working |
| Recording guard | `studio_presets.rs`, `studio_drum_rack.rs` | A preset that changes an instrument's sounds, and new pad layers, wait for the take to end. The review of PR 367 found these two. | Working |
| File drops | `studio_library_dnd.rs` | An open tooltip no longer counts as a window that covers the target | Working |

## 2. Current state and real screenshots

The compiled app ran in a private Xvfb display without sound devices at 1900 x 1060. I looked at the drum rack, sampler, multisampler, LNF-1, PNO-1, all 24 effects, the arpeggiator and chord, and Master with three effects at the default height of 420, and the drum rack and reverbs at 800. The strip at 230 was checked with the drum rack and effects. A preset menu opened at its button at 2.4 times the size. The captures are in `~/.cache/rusty-strip` and are not committed.

## 3. Verification

| Check | Observed result |
| --- | --- |
| `cargo fmt --all -- --check`; workspace Clippy with `-D warnings` | Passed |
| `python3 scripts/test-local.py` | 3,339 passed, 0 failed |
| `rt_no_alloc` in release | Passed |
| Script tests, source layout, licence compliance | Passed |
| Whole faces | A test draws every built-in effect, MIDI effect and instrument, opens each of their pages, and fails when contents reach past a box or a text is cut off. It found the chorus hiding four knobs. |
| Pad layers, fallback instrument | Tests scroll to the layer keys and use them, and play a bypassed plug-in's fallback during a take |
| Equal boxes | A test at four panel heights checks one height, one proportion and no empty space below |
| Pointer | A test clicks, drops a device in a gap and scrolls at more than 1.9 times the size |
| Frame cost | Six effects took 5.7, 5.2 and 5.0 ms at heights 420, 600 and 860 in a debug build. The zoom adds no measurable cost. |
| Audio device, headphones | **Not tested**; the audio engine is unchanged |

Tests that pinned the old layout were changed: card size, the automation button's place, the grip's glyph and the MIDI effect selection.

## 4. Known issues and limitations

- Opened drum pad layers are longer than the box, so that column scrolls.
- A plug-in instrument's fallback has its own box when it plays. Otherwise a key on the plug-in's box shows it.
- Multiband has eight pages of controls instead of showing them together.
- The sampler scrolls inside its box when a zone or slice is selected, because its knobs need another row. A plug-in's or rack's long parameter list scrolls too.
- A knob still takes the wheel for itself, also when the wheel moves sideways. This is older behaviour.
- Undo during a Session-to-Arrangement take is not refused. This is older behaviour that the review of PR 367 noted.
- Pack kits that share a sound start at the quietest kit's level. Freesound Mix 2 and 3 are about 3.9 dB quieter than they need to be, Phazite Electronic 3.7 dB, Karoryfer Acoustic 1 1.4 dB.
- Real CLAP, VST3 and LV2 plug-ins were not opened in the new box.

## 5. What remains: next priorities

- P1: the owner tries the strip and says which devices should be wider or narrower. The widths are in `instrument_box_width` and `effect_box_width`.
- P2: refuse undo during a Session take.
- P2: a face for BITCRUSHER, UTILITY and CHORUS, which have only knobs and keys.

## 6. Git state and deliverables

- Branch `claude/device-strip` from `origin/main` with PR 367. See the pull request for the commit.
- Secret and privacy check: the changed files hold no names, credentials or private paths beyond the workspace above.

## 7. Next-agent handoff

A new device needs a width in `instrument_box_width` or `effect_box_width` and a face that fits `DEVICE_HEIGHT`; `every_device_shows_its_whole_face_in_its_box` tells you when it doesn't. Inside the strip, `ui` coordinates are not window coordinates. Use `to_screen` and `from_screen` when you mix them, and `response.interact_pointer_pos()` instead of the raw pointer.
