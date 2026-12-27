# Built-in instruments

Rusty ships playable instruments and eleven drum kits that need no SoundFont, plug-in or sample download. They appear at the top of the Library's **Instr** category under **BUILT-IN INSTRUMENTS**, and on the **Devices → Built-in** tab.

![SYN-1 panel](screenshots/builtin-syn1-panel.png)

| Device | What it is | Presets | Voices | Origin |
|---|---|---|---|---|
| **PNO-1** acoustic piano | Sampled piano, 15 keygroups, velocity-sensitive, stereo spread | 8 | 32 | mda Piano (MIT) |
| **EPN-1** electric piano | Tine electric piano with tremolo/auto-pan and overdrive | 5 | 32 | mda ePiano (MIT) |
| **Rusty Tines 73** stage piano | Recorded electric piano with tremolo, drive and spring reverb; its own [guide](TINES_73.md) | 6 | 32 | jRhodes3d by Jeffrey Learman (CC BY 4.0) |
| **SYN-1** analog poly synth | Two-oscillator poly synth with resonant filter, glide and mono modes | 52 | 8 | mda JX10 (MIT) |
| [**JUNE-6**](JUNE_6.md) polysynth | Clocked ramp, pulse and sub with stereo chorus | 8 | 6 | Original Rusty synthesis |
| **FM-1** FM synth | Two-operator FM with modulator envelope and vibrato | 32 | 8 | mda DX10 (MIT) |
| **[LDR-3](LDR_3.md)** ladder synth | Three oscillators, dual envelopes, glide, arpeggiator, chorus and delay | 38 | 8 | rusted-moog by gpasquero (MIT) |
| **Drum kits** Boom, Punch, Tight, Dust, Steel, Studio Rock, Tape Room, Dry Break, Live House | 16 synthesised pads in GM order (notes 36 to 51) for the Drum Rack | 9 kits | 16 pads | Original Rusty code |
| **Recorded kits** Big Rusty Drums, Virtuosity Drums | 16 recorded hits in the same pad order | 2 kits | 16 pads | CC0 recordings, [credits](../crates/daw-engine/assets/drums) |

## Using them

- Click **ADD** on a row to put the device on the selected MIDI track, or drag a row or one of its presets onto a track.
- LDR-3 has seven tabs and up to four controls on each page. Its preset name opens the patch list.
- On JUNE-6, choose **expand** to open the full panel, memory buttons and keyboard.
- The mda instruments have a dot-matrix preset display (‹ › steps through presets, an amber **EDITED** tag shows unsaved tweaks), page buttons, eight knobs per page and a keyboard strip. Shift-drag for fine control, double-click a knob to reset it.
- Knob values are saved with the project (`native_params` on the track's instrument) and reach the audio thread through lock-free atomics, so turning a knob never rebuilds the graph or allocates in the audio callback.
- Drum kits load through the Drum Rack or the DRUM SEQUENCER's kit menu. Hats share a choke group by default, and each pad starts at its place in the kit's mix (`crates/daw-engine/src/drum_mix.rs`). After changing a voice or a kit, run `cargo run --release -p daw-engine --example measure_drum_levels -- crates/daw-engine/src/drum_levels.json`.

## Credits

JUNE-6 is an original Rusty instrument. See its [credits and reference notes](JUNE_6.md#credits).

PNO-1, EPN-1, SYN-1 and FM-1 are Rust ports of the mda plug-ins by **Paul Kellett**, from the JUCE edition by **Matthijs Hollemans** (https://github.com/hollance/mda-plugins-juce). Both are credited on each device panel and in [`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md), which also reproduces the MIT licence. The piano and electric-piano sample tables come from the same MIT repository and were converted to 16-bit files without changing any values.

## For developers

- Engine: `crates/daw-engine/src/native/` (one file per device, `presets.rs`, `drums.rs`, and `mod.rs` with the parameter store and registry).
- Core registry: `daw_core::NATIVE_DEVICES` and the `*_BANK` markers in `crates/daw-core/src/instruments.rs`.
- The shared editor lives in `crates/daw-ui/src/studio_native_devices.rs`. JUNE-6 uses `crates/daw-ui/src/studio_june.rs`.
- Listen to every device and kit: `cargo run -p daw-engine --release --example native_demo -- /tmp/rusty-demo`.
- Tests check that every device sounds, stays finite, plays A4 at 440 Hz (within 2 Hz), shares parameter updates across instances, and renders without allocating.
