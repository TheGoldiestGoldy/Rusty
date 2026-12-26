# Rustie Agent Report: 26 December 2026 / Remove devices with an X or the Delete key

> **Status:** Implemented. Owner acceptance is open.
> **Workspace:** `Rusty-wt/device-remove`, branch `claude/device-remove`
> **Agent and date:** Rusty Claude agent, 26 December 2026

## 1. What I implemented

The owner missed a way to remove an effect or instrument and asked for an X at the top right of every box, an orange selection in the bottom panel, and the Delete key for the selected channel, effect or instrument.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| X | `studio_device_strip.rs`, `ember_grid.rs` | `device_close` draws one X for every kind of box. The old "remove" keys are gone. | Working |
| Selection | `studio_device_remove.rs`, `studio_channel_clipboard.rs` | The selected device is the edit focus, `EditFocus::Device`. A box is orange exactly when Delete removes it. | Working |
| Removal | `studio_device_remove.rs` | One path for instruments, MIDI effects, effects, plug-ins, racks and master effects, in one undo step. Racks and instruments could not be removed before. | Working |
| Channels | `studio_track_management.rs` | Delete opens the existing question, now for several channels, with Enter and Escape. | Working |
| Mixer | `studio_track_management.rs` | A strip is selected by a click beside its controls. | Working |

All source paths are under `crates/daw-ui/src/`.

Decisions:

- Removing a device doesn't ask, because undo restores it. Removing a channel asks, because its clips go too.
- After Delete nothing else is selected. A held key can't clear the whole chain, and undo selects the device again.
- The input, the master fader and the default sine have no X and can't be selected.
- A knob or key keeps the selection where it is.
- A device in a channel that isn't shown, or without a box, is out of reach of the Delete key.
- Pointing at an Arrangement row shows its channel, but Delete keeps to the channels that were clicked.

The independent review found that Delete did nothing after a click on a grip, that a channel could go during a MIDI take, that an instrument behind a plug-in could be removed unseen, that undo lost a sound set in a plug-in's own window, and that Delete meant the channel after a recording. All are fixed, each with a test that fails without its fix or an assertion in an existing test.

Rubric for the changed header, scored by the author: colour wiring 2, live readout 2, one-frame response 2, four controls n/a, metaphor n/a, navigation 2, idle life n/a, no fuzz 2, palette 2, type and copy 2, performance 2 (nothing repaints at rest), delight 0. Total 16 of 18.

## 2. Current state and real screenshots

I looked at the running debug app in an isolated display with test projects: drum rack, sampler, SoundFont, piano, MIDI effects, plug-in with fallback, and three effects. There I selected a box, pressed Delete, undid it, clicked an X and confirmed the channel question.

![UTILITY selected, with an X on every device](2026-12-26-device-remove.png)

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Rust tests | `python3 scripts/test-local.py` | @TESTS@ passed, 0 failed |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | Passed |
| Scripts, layout, licences | the three commands in `AGENTS.md` | Passed |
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

A new kind of box needs a `StripDevice` in `studio_device_remove.rs` and an entry in `removable_devices` in `studio_device_strip_tests.rs`. Keep orange for the device that Delete removes.
