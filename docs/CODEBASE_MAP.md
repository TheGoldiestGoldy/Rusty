# Codebase map

Where things are, and what may depend on what. See [architecture](ARCHITECTURE.md) for how they work.

## Crates

```text
daw-core ────► daw-engine ────► daw-ui
                 ▲    │            │ starts as a separate program
daw-stretch ─────┘    └──────► daw-plugin-host
```

| Crate | Holds | Must not |
| --- | --- | --- |
| `daw-core` | Project, tracks, clips, time, presets, file formats and migration | Know about audio devices or the interface |
| `daw-engine` | The audio graph, instruments, effects, devices, recording and export rendering | Block, allocate or log in the callback |
| `daw-stretch` | Time stretching | |
| `daw-tines-pcm` | The decoded Tines 73 recordings, built without optimisation; used by `daw-engine` | Hold code |
| `daw-web-instruments` | The native instruments of `daw-engine`, compiled from the same files as WebAssembly for the website | Hold its own sound code |
| `daw-plugin-host` | A separate program that runs CLAP, VST3 and LV2 plug-ins, so that their crashes stay outside Rusty | Trust what a plug-in sends |
| `daw-ui` | The `daw-ui` program: interface, saving, recording control, plug-in management | Wait on the interface thread |

## Where to look

| Task | Start in |
| --- | --- |
| Project fields | `daw-core/src/model.rs` |
| Opening old or damaged projects | `daw-core/src/migrate.rs`, `daw-core/tests/hostile_files.rs` |
| Saving | `daw-core/src/snapshot.rs`, `daw-ui/src/studio_persistence.rs`; which save runs when: `studio_saving.rs` |
| Autosave, session lock, recovery offers | `daw-ui/src/studio_recovery.rs` |
| Closing with unsaved work | `daw-ui/src/studio_close.rs` |
| Project file held or changed by others, backup before a format change | `daw-ui/src/studio_project_file.rs` |
| Templates and their dialog state | `daw-ui/src/studio_templates.rs` |
| Changing the project and marking it unsaved | `daw-ui/src/studio_document.rs` |
| What is one undo step: when it stays open and when it closes | `daw-ui/src/studio_undo_steps.rs` |
| Who gets a key: what is in front, a text field, the widget with the keyboard, or the song | `daw-ui/src/studio_keys.rs` |
| What counts as a double-click | `daw-ui/src/studio_clicks.rs` |
| Imported and recorded media | `daw-ui/src/project_media.rs`, `daw-engine/src/media/` |
| Audio graph and nodes | `daw-engine/src/graph.rs`, `graph/` |
| Turning a project into a graph | `daw-ui/src/studio_graph_build.rs`; `compiled_export_routing` in `studio.rs` prepares and runs it |
| Commands, transport and scheduling | `daw-engine/src/engine.rs`, `transport_tail.rs` |
| Multi-core rendering | `daw-engine/src/parallel.rs` |
| Audio engine process and recovery | [Engine process](ENGINE_PROCESS.md), `daw-engine/src/process/`, `studio_audio_health.rs` |
| Sound devices | `daw-engine/src/driver.rs`, `driver_devices.rs` |
| Session launching | `daw-engine/src/session.rs`, `daw-ui/src/studio_session.rs` |
| Which plug-ins may start | `daw-ui/src/studio_plugin_manager.rs` (`blocked_reason`) |
| What plug-ins may reach (optional limits) | `daw-engine/src/plugin_sandbox.rs`, the choice in `daw-ui/src/studio_plugin_limits.rs` |
| Running plug-ins | `daw-ui/src/studio_live_plugins.rs`, `daw-plugin-host/src/` |
| The row of device boxes, its zoom and shared frame | `daw-ui/src/studio_device_strip.rs`; the channel's cards in `studio_channel.rs` |
| Selecting and removing devices, and what the Delete key does | `daw-ui/src/studio_device_remove.rs` |
| File dialogs | `daw-ui/src/file_window.rs`, `studio_file_windows.rs` |
| Crash log | `daw-ui/src/crash_log.rs` |

## The interface

`main.rs` starts the program. `studio.rs` holds the `Studio` state, the frame loop and the list of modules. Every other `studio_<part>.rs` is a real module below it, with its tests in `studio_<part>_tests.rs`. A module begins with `use super::*;`, which brings in the shared imports and what the other parts export. Most parts add their own `impl Studio` block.

Items are private unless another file needs them; then they are `pub(super)`. New state that belongs to one part goes in a type of that part, held by one field in `Studio`.

## Limits

`scripts/check-source-layout.py` keeps files from growing and lists the ones that are already too long. The longest are `studio_recording.rs`, `studio.rs`, `studio_midi_input.rs`, `graph.rs` and `engine.rs`. Move a part out whenever you work in one.
