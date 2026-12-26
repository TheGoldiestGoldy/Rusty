# Rustie Agent Report: 26 December 2026 / Remove devices with an X or the Delete key

> **Status:** Implemented. Owner acceptance is open.
> **Workspace:** `Rusty-wt/device-remove`, branch `claude/device-remove`
> **Agent and date:** Rusty Claude agent, 26 December 2026

## 1. What I implemented

The owner missed a way to remove an effect or instrument and asked for an X at the top right of every box, an orange selection in the bottom panel, and the Delete key for the selected channel, effect or instrument.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| X | `studio_device_strip.rs`, `ember_grid.rs` | `device_close` draws one X for every kind of box. The old "remove" keys are gone. | Working |
| Selection | `studio_device_remove.rs`, `studio_channel_clipboard.rs` | The selected device is the edit focus, `EditFocus::Device`. Its box is orange. Text fields and focused drum pads keep Delete. | Working |
| Removal | `studio_device_remove.rs` | One path for instruments, MIDI effects, effects, plug-ins, racks and master effects, in one undo step. Racks and instruments could not be removed before. | Working |
| Channels | `studio_track_management.rs` | Delete opens the existing question, now for several channels, with Enter and Escape. | Working |
| Mixer | `studio_track_management.rs` | A strip is selected by a click beside its controls. | Working |

All source paths are under `crates/daw-ui/src/`.

Decisions:

- Removing a device doesn't ask, because undo restores it. Removing a channel asks, because its clips go too.
- After Delete nothing else is selected. A held key can't clear the whole chain, and undo selects the device again.
- The input, the master fader and the default sine have no X and can't be selected.
- A knob or key keeps the selection where it is. While the drum pads have keyboard focus, Delete leaves the rack alone.
- A device in a channel that isn't shown, or without a box, is out of reach of the Delete key.
- Pointing at an Arrangement row shows its channel, but Delete keeps to the channels that were clicked.
- Creating a channel or group selects the new one, so a later Shift-click cannot accidentally include the source.

The independent review found that Delete did nothing after a click on a grip, that a channel could go during a MIDI take, that an instrument behind a plug-in could be removed unseen, that undo lost a sound set in a plug-in's own window, and that Delete meant the channel after a recording. A second review found that removing a plug-in could select the instrument behind it, a new Session take could leave Delete on the channel, and a channel menu could leave Delete on a different channel. A further review found that stale piano-edit focus could also keep Delete from reaching a new Session clip. The fixes have regression coverage. Drum-pad keyboard focus also keeps Delete from removing the rack.

Rubric for the changed header, scored by the author: colour wiring 2, live readout 2, one-frame response 2, four controls n/a, metaphor n/a, navigation 2, idle life n/a, no fuzz 2, palette 2, type and copy 2, performance 2 (nothing repaints at rest), delight 0. Total 16 of 18.

## 2. Current state and real screenshots

I looked at the running debug app in an isolated display with test projects: drum rack, sampler, SoundFont, piano, MIDI effects, plug-in with fallback, and three effects. There I selected a box, pressed Delete, undid it, clicked an X and confirmed the channel question.

![UTILITY selected, with an X on every device](2026-12-26-device-remove.png)

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `rusty-cargo +1.97.0 clippy -p daw-ui --all-targets --locked -- -D warnings` | Passed after the second review fixes |
| Focused channel tests | `python3 scripts/test-local.py -p daw-ui -- device_strip track_management input_picker channel_clipboard` | 64 passed, 0 failed after the channel-creation selection fix |
| Earlier recording and device tests | `python3 scripts/test-local.py -p daw-ui -- session_recording midi_recording recorder device_strip` | 247 passed, 0 failed at `448856f12b1943cef1d4f8653ebf5e61bccdf390` |
| Earlier focused tests | `python3 scripts/test-local.py -p daw-ui -- device_strip session_recording drum_rack_ui undo_brings midi_recording channel mastering` | 196 passed, 0 failed at `29ffad615a65b95a1a44d31233df41c16dbc6524`, before the further review fix |
| Earlier workspace tests | `python3 scripts/test-local.py` | 3,387 passed, 0 failed at `4cdc79cb7aee410522c768bfdeb77672eaa506a8`, before the second review fixes |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | Passed at `4cdc79cb7aee410522c768bfdeb77672eaa506a8` |
| Scripts and licences | the commands in `AGENTS.md` | Passed at `4cdc79cb7aee410522c768bfdeb77672eaa506a8` |
| Source layout | `python3 scripts/check-source-layout.py` | Passed after the second review fixes |
| Every device | `every_device_goes_with_its_x_or_the_delete_key_and_comes_back_with_undo` | The X and the key remove every instrument, MIDI effect, effect, plug-in and rack. Undo restores the same project. No key or label is under an X. |
| Safety | `delete_leaves_devices_alone_when_they_are_locked_hidden_or_not_in_focus` | A recording, another channel, the mixer and an automation focus all keep the device |
| Channels | `delete_asks_before_it_removes_the_selected_channels` | Nothing goes unasked, and undo restores the clips |
| Plug-in sound | `undo_brings_a_removed_plugin_back_with_its_latest_sound` | A running test plug-in comes back with the value set in its window, for a removed device and a removed channel |
| Audio output | none | Not tested |

## 4. Known issues and limitations

- Real plug-ins were not removed while they played. The tests use Rusty's own test plug-in.
- Automation of a removed device stays in the project, as before, so that undo finds it.

## 5. What remains: next priorities

P2: the owner decides whether the selection and the X feel right.

## 6. Git state and deliverables

- One pull request from `claude/device-remove`. It has the reviewed commit, the review and the CI results.
- Secret and privacy checks: test projects only, no personal files, paths or credentials.

## 7. Next-agent handoff

A new kind of box needs a `StripDevice` in `studio_device_remove.rs` and an entry in `removable_devices` in `studio_device_strip_tests.rs`. Keep the device selection and Delete target consistent; focused text fields and drum pads keep the key.
