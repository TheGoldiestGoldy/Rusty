# Rusty demo phrases for factory previews

These four JSON files are original Rusty material written for this feature.
They are not a transcription or arrangement of any existing song. They are
licensed GPL-3.0-or-later, like the rest of the repository.

All phrases are two bars of 4/4 at 100 BPM, so one rendered musical preview is
exactly 4.8 seconds. The common A-minor progression is Am - F - C - G, two
beats per chord.

| File | Roles | Content |
| --- | --- | --- |
| `lead.json` | lead, FX, plucks and unknown instruments | melody over the progression |
| `keys.json` | keys, pads, pianos, strings and harmony | the four chord voicings |
| `bass.json` | bass | root movement matching the progression |
| `drums.json` | drum kits and drum racks | kick, snare, hats and a closing fill |

`drums.json` names drum roles (`kick`, `snare`, `closed hat`, `open hat`, toms,
`crash`), not fixed MIDI notes. The renderer maps each name to the actual kit's
pad role, falling back to the General MIDI note only for standard names.

The phrase version is exported as `PHRASE_VERSION` in
`crates/daw-core/src/preview.rs`. Change it whenever these files change so
existing previews are invalidated by their manifest fingerprints.
