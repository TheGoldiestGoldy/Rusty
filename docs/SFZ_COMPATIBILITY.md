# SFZ compatibility (MULTI-SAMPLER)

Rusty's MULTI-SAMPLER plays SFZ instruments natively. The parser is
`crates/daw-core/src/sfz.rs`, the realtime player `crates/daw-engine/src/multisample.rs`.
Anything an instrument uses that is not in the "Supported" table is **never dropped
silently**: the device panel lists every ignored opcode with how often it appears, and
`rusty-sfz-check INSTRUMENT.sfz` prints the same list.

## File structure

| Feature | Status |
|---|---|
| `<control>`, `<global>`, `<master>`, `<group>`, `<region>` headers and inheritance | Supported |
| `#include`, `#define` / `$variables` | Supported |
| `default_path`, `octave_offset`, `note_offset` | Supported |
| Note names (`c4` = 60) and values containing spaces | Supported |
| Generator samples (`*sine`, `*noise`, ...) | Skipped, reported |
| `<curve>`, `<effect>`, `<midi>` headers | Ignored, reported |

## Opcodes

| Area | Opcodes | Status |
|---|---|---|
| Mapping | `sample`, `key`, `lokey`, `hikey`, `pitch_keycenter`, `lovel`, `hivel` | Supported |
| MIDI channel | `lochan`, `hichan` | Supported. A track plays MIDI channel 1, so regions for channels 2-16 only are left out at load and reported |
| Velocity | `amp_veltrack`, `amp_velcurve_N`, `xfin_lovel/hivel`, `xfout_lovel/hivel` (equal-power) | Supported |
| Pitch | `tune`/`pitch`, `transpose`, `pitch_keytrack`, `pitch_random`, `bend_up`/`bend_down` (default ±2 semitones) | Supported |
| Level and pan | `volume`/`gain`, `amplitude`, `pan`, `amp_random`, CC7 volume, CC11 expression, `amplitude_onccN` (multiplicative, applied at block boundaries; extended amounts such as 200 are honored), `pan_onccN` (additive, with the final pan clamped; extended amounts such as 200 are honored) | Supported |
| Envelope | `ampeg_delay`, `ampeg_attack`, `ampeg_hold`, `ampeg_decay`, `ampeg_sustain`, `ampeg_release` | Supported |
| Playback | `offset`, `end`, `loop_mode`/`loopmode` (no_loop, one_shot, loop_continuous, loop_sustain), `loop_start`/`loop_end`, WAV `smpl` loops | Supported |
| Triggers | `trigger` = attack, release, first, legato; `rt_decay` | Supported |
| Round robin and random | `seq_length`, `seq_position`, `lorand`, `hirand` | Supported |
| Choke | `group`/`polyphony_group`, `off_by`, `off_mode` | Supported |
| Keyswitches | `sw_last`, `sw_lokey`, `sw_hikey`, `sw_default` | Supported |
| Sustain pedal | `locc64`/`hicc64`, `on_locc64`/`on_hicc64` (pedal noises), CC64 hold | Supported |
| CC conditions and defaults | `loccN`/`hiccN` for every controller (a region plays only while each controller is in range), `set_ccN` starting values (also feed CC7 volume, CC11 expression and the pedal state; restored on transport Stop/Seek, then an arrangement controller lane overrides any controller it chases) | Supported |
| CC modulation | `amplitude_onccN` (sources multiply, like sfizz; a controller at 0 silences the zone; negative amounts invert polarity), `pan_onccN`; a repeated or inherited declaration for the same controller and target replaces the earlier amount. Pathological combined amplitude modulation is limited to ±1,000,000× unity to keep its gain finite; it can still exceed full scale | Supported at block rate; `*_curveccN`, `*_smoothccN`, `*_stepccN` and other modulation targets are not |
| Labels | `sw_label`, `group_label`, `region_label`, `master_label`, `global_label`, `label_ccN` | Accepted (names only, no effect on sound) |
| Envelope mode | `ampeg_dynamic` | Accepted: envelopes never follow controllers here, so it changes nothing |
| Polyphony | `polyphony` (instrument-wide, 8-144 voices) | Supported |
| Not implemented | filters (`fil_*`, `cutoff`, `resonance`), LFOs, pitch/filter envelopes, `note_polyphony`, other `*_onccN` modulation, `sw_up`/`sw_down`/`sw_previous`, crossfades by key or CC | Ignored, listed on the panel |

## Measured on the factory instruments

Measured with `rusty-sfz-check` (48 kHz render of a fixed test phrase) on a 16-core PC.
See [`FACTORY_LIBRARY_REPORT.md`](FACTORY_LIBRARY_REPORT.md) for the full table.
