# Rusty Tines 73

Open **Library → synths → Rusty Tines 73**. Drag it to a MIDI track and open **channel**. Press near the top of a key for a gentle strike or near the front for a harder one. Drag across the keyboard to play several notes. Try the same strike on each of the six presets.

| Preset | Listen for |
| --- | --- |
| 1977 Original | The recorded chime and natural decay, with drive, tremolo and spring off |
| Midnight Jazz | A rounder attack, softer highs and slow movement |
| Warm Soul | Fuller lows and a little preamp compression |
| Suitcase Stereo | Alternating left and right pulses across the whole chord |
| Funk Bark | Harder strikes, short damping and a driven attack |
| Dreamy Rhodes | A long release and wide spring tail |

## Controls

Drag a knob, hold Shift for fine changes or double-click to return to its preset value. A star marks an edited sound. Use the channel's **save as** to keep a variation. **Instrument automation** exposes all sixteen controls.

| Page | Controls |
| --- | --- |
| strike | **Velocity** changes how your touch shapes the volume and sample choice. **Bark** shifts the velocity boundaries. Both act on new strikes. **Bell** colours the attack. **Pickup** adds asymmetric harmonics. |
| action | **Decay** shortens the held recording. **Release** scales the damper time for each register. **Noise** mixes a synthesised key return. **Tone** tilts the sound before the amp. |
| amp | **Bass** and **treble** adjust the two shelves by up to 12 dB. **Drive** adds soft saturation. **Level** sets final volume. |
| space | **Tremolo** and **speed** set depth and rate. **Width** goes from mono through the original stereo image at 100% to a wider image at 200%. **Spring** blends the reverb tail. |

The drawings show settings. The hammer and damper respond to the on-screen and typing keyboards. The speaker and level drawings show control positions, not meters.

Striking a key that still rings, with or without the pedal, replaces its sound instead of adding a second copy. All Sound Off (CC120) fades everything, including the spring, within a twentieth of a second. Transport Stop silences the instrument, including its tail.

The instrument plays A0–C8 with up to 32 simultaneous voices. A MIDI keyboard can send sustain (CC64, including partial damping), volume (CC7), extra width (CC1), pitch bend (±2 semitones) and the six factory programs (0–5). The track's pitch-bend range replaces the ±2 semitones. Program changes affect playback locally. Use preset buttons to store the starting sound with the project.

Full-song exports reserve four seconds for the damper and spring, including presets that start dry because automation may turn the spring up. Exact time ranges keep the selected length. The stereo output stays linear up to 0.8 full scale and softens peaks above that point to keep loud chords below full scale.

## Recordings and distribution

Samples from [jRhodes3d](https://github.com/sfzinstruments/jlearman.jRhodes3d) by **Jeffrey Learman** under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Learman recorded his 1977 Rhodes Mark I Stage 73. The stereo patch includes subtle doubling. Reduce width to zero for the mono sum. Rusty uses the full-length stereo set, adapts the CC0 mapping and supplies its own effects. See [the source record](../crates/daw-engine/assets/tines/README.md) and [the author's licence](../crates/daw-engine/assets/tines/LICENSE).

Cargo decodes 65 FLAC recordings into one read-only table of 75 regions. This adds about 150 MiB of PCM to a linked player, shared by every track. The first Tines 73 instrument in a session reads the table into memory on a helper thread, so strikes normally don't wait for the disk. No plug-in, SoundFont, network connection or external sample directory is needed at runtime. The Library's separate cue previews use the normal native preview generator.

The table lives in the `daw-tines-pcm` crate, which the workspace builds without optimisation. Keep it that way: optimising a library that embeds this much data needs over 6 GB of compiler memory.

## Reproduce the comparison

Run from the checkout with a new destination path. Each four-second section plays a soft C, a hard C and a sustained C major chord in the order above. The renderer prints the stereo peak of each section.

```sh
cargo run --locked -p daw-engine --example tines_check -- /tmp/tines-check.wav
```
