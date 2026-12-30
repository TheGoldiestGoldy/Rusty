# Rusty JUNE-6 • build and acceptance plan

The musical target is a working six-voice polysynth with the pitched edge, bass weight, rounded resonant sweep and moving stereo field of a well-serviced Juno-106. The source of truth for the interface is the owner's approved JUNE-6 sunset design. Ship an original native Rusty device, GPL-3.0-or-later, without ROMs, samples, patch dumps, proprietary art or runtime downloads.

## Order of work

1. Freeze a stable bank and parameter order with a failing registry test. Use Rusty's native preset, project, automation and graph infrastructure. Preserve the existing four devices and make the parallel Tines work easy to integrate.
2. Build from the inside out. Check oscillator ratios and motion with the chorus off, then envelope, filter, bass boost, level and chorus separately. Keep every render path bounded with all voice and delay storage prepared before the callback.
3. Voice eight original sounds. Soft Brass demonstrates a plain six-voice chord. Ice Keys and Glass Bell exercise short attacks. Rubber Bass tests fundamental weight. Velvet Dusk and Slow Orbit show PWM and stereo movement. Silver Rain and Night Train test noise and resonance. Match front panel units to synthesis laws.
4. Implement the compact face for quick edits, then the expanded panel. Both edit the same values. Keep visual feedback honest, controls discoverable, and audition notes safe on release, focus loss and closure.
5. Exercise actual factory construction, project recall, preset reset, hostile values, automation, pedal, voice assignment, timing, oversampling, mono fold-down, panic, silence and real-time allocation. Open the compiled app and inspect both sizes. Generate reproducible diagnostic audio with the production engine.
6. Deliver locally with an agent brief, reproducible tests, clean commits, visual captures and outstanding hardware work. Do not publish, install, or change the owner's audio setup.

## Signal path and priorities

One continuously cycling DCO per voice. Derive a rising ramp, comparator pulse and divided sub from the same clock, add common noise. Use a delayed triangle LFO for pitch, pulse width and filter modulation. Route one ADSR to the four-pole resonant low-pass and the envelope VCA, with a separate gate setting and filter polarity switch. Start with normal six-key poly assignment, fixed velocity response, no added oscillator detune at zero drift. Process the mix through the four-position bass boost / flat / low cut / higher cut stage, then complementary variable delays. Keep drive, air and width neutral for calibration. No default reverb, doubling or compression to mask discrepancies.

## Fidelity gate

- [Roland owner's manual](https://static.roland.com/assets/media/pdf/JUNO-106_OM.pdf), especially the DCO, VCF, VCA, ENV, HPF, chorus and key assign sections, is the behavioral reference. [Electric Druid's Juno DCO analysis](https://electricdruid.net/roland-juno-dcos/) explains clock division, reset and comparator wave generation. Roland and JUNO-106 identify the reference instrument. No endorsement is implied.
- Treat component response, panel tapers, modulation rates and levels as adjustable estimates until measured. Separate a good engineering test from evidence of matching the hardware.
- On a known 106 in normal poly mode, capture dry isolated notes at 48 kHz or higher with all effects bypassed. Log unit, tuning, patch settings and gain. Match pulse/saw/sub ratios and PWM before fitting filter tracking and resonance, then fit attack, decay and release at several slider positions. Last, compare chorus I and II on held notes in stereo and mono. Measure sideband rate, side/mid energy and peak headroom. Keep unmatched dry files with the owner.
- Repeat level-matched blind comparisons on bass, stabs and sustained chords. Aim for dry tuning within 3 cents, harmonics within 2 dB through the first eight audible partials, envelope times and filter knee within 10%, chorus rate within 5%. These are targets. Record deviations, rerun tests and ask the owner to judge tone and playability.

## Device face spec card

- Synth • JUNE-6 • shape six voices at sunset.
- The four macro controls move a single seaside landscape. Cobalt drift (17) tilts saw ridges. Amber drive (18) lifts the sun. Bone air (19) raises the clouds. Ember width (20) stretches the water.
- Compact face adds the four quick sliders, chorus and a full-panel key. Expanded view uses the approved fixed synthesis sections in signal order. The top strip keeps Rusty's own preset management.
- Audition feedback uses held editor keys only. No audio meter or simulated engine activity. The sun opens its mouth on the first frame with an audition key down. Drag to sweep a fader or play the keys. A brief blink every four seconds stops after 60 seconds without input, on reduced motion and off screen. Since 28 December 2026 it needs a playing song or a moving meter.
- No separate device bypass or empty sample state. Follow the track mute. A closed editor releases its audition keys and wheel.
- Hover help follows each parameter spec. Drift adds slow pitch variation, drive pushes the filter, air lifts the top, width spreads the chorus. No physics bodies or textures. Limit blink refresh to its transition, and clip the stage to its own bounds.
