# Rusty JUNE-6

Find **JUNE-6** in the synth library. Drag **Velvet Dusk** onto a MIDI track, open **channel**, and play a chord. Switch between **OFF**, **I**, and **II** while it rings. The dry output is centred. I adds gentle stereo movement. II moves faster.

## Playing the instrument

**Expand** opens the full panel. The eight memory keys recall the original sounds below. **Reset** restores the selected factory memory. Use the host preset strip to save your own patch or compare A and B. Drag a slider or knob vertically, hold Shift for fine changes, or double-click to return to the memory's setting. The two switches above the blue strips change the PWM source and envelope polarity.

| Memory | Patch | What to listen for |
| --- | --- | --- |
| 1 | Soft Brass | A swelling saw with a little sub and delayed vibrato |
| 2 | Ice Keys | A crisp pulse and saw attack with a shorter body |
| 3 | Rubber Bass | A low dry octave, bass boost, gate and plucked filter |
| 4 | Velvet Dusk | Moving pulse width, a rounded attack and wide chorus II |
| 5 | Silver Rain | A high register, filtered noise and a light low end |
| 6 | Slow Orbit | The longest rise and release with a slow triangle sweep |
| 7 | Glass Bell | A thin manual pulse through a bright resonant filter |
| 8 | Night Train | An inverted filter sweep over a low, driven oscillator |

The audition keyboard spans four octaves and a final C. Drag to play, or use **hold** to build a chord one note at a time. Tap a held key again to release it. The six lights show this keyboard's held notes. Bend springs back to centre. Switching tracks, closing the editor or losing app focus releases the audition notes.

The engine plays up to six different keys. Another key waits for a new press when all six are physically held. A pedal-held voice can be reassigned. Repeated notes articulate the same key. All nonzero velocities have equal gain. MIDI supports note on and off, sustain (CC64), modulation (CC1), volume (CC7), bend (±2 semitones), programs 0–7, sound off, reset controllers and all notes off. Program changes affect the sounding instance. Use the editor to save a patch with a project.

## Sound design

Start with chorus off, drift and drive at zero, air at 50%, width at 100%, HPF at 1 and range at 8′. On the oscillator, enable one wave at a time. The three wave buttons are independent. The pulse and ramp share a running oscillator clock, and the sub runs at exactly half its frequency. Noise is shared between voices. The PWM slider either changes pulse width by hand or sets how much the single delayed triangle moves it. The LFO also moves pitch and filter cutoff.

One ADSR drives the filter and optionally the amplifier. Gate mode leaves the filter envelope active. Cutoff displays the unmodulated corner. Key follow tracks one octave per octave at full travel. With all wave switches off, no noise and high resonance, the filter can oscillate on its own. Lower the output first. HPF position 0 boosts bass, 1 passes the signal, and 2 and 3 roll off increasing amounts of low end.

The four large knobs are Rusty extensions. Drift changes the pitch by up to eight cents, drive pushes the filter input, air tilts the high end and width scales the chorus side signal. Width has no audible effect in dry mode. Watch the ridges, sun, clouds and waves for the corresponding settings.

## Implementation and limits

This is an original digital interpretation of the 106 architecture. The rising ramp and moving comparator use polynomial step correction. The four-pole low-pass runs twice per sample with trapezoidal integration and a nonlinear feedback solve. The control clock is eight samples with interpolation of the pole coefficient. After the voice mix, four high-pass settings feed a complementary-clock fractional-delay chorus. A shared buffer with filtered input and independent reconstruction filters approximates the two bucket-brigade paths. Its clock model starts at 0.51 and 0.86 Hz around a nominal 3.45 ms delay. These values, the oscillator mix, envelope curves, filter gain, resonance and high-pass corners are engineering estimates. No circuit measurements or hardware listening comparison have been made.

The first version uses normal poly assignment. Alternate assign modes, portamento, exact clock quantisation, individual chip calibration, hardware hiss, service adjustments and patch-dump compatibility are outside this version. Delay-line storage is prepared at construction. The render path reads normalized values and uses fixed state. Project bank `rusty-june-6` stores 29 values in the order in `crates/daw-core/src/native_params/june.rs`. Keep that order stable. The graph estimates release length for song export. A deliberately bounded export range can cut a tail.

## Reproduce the listening and bench files

From a clean checkout, choose unused output paths.

```sh
cargo run --locked -p daw-engine --example june_check -- /tmp/june-demo.wav
cargo run --locked -p daw-engine --example june_check -- /tmp/june-bench.wav --calibrate
```

The example renders stereo 48 kHz, 16-bit PCM directly through the native instrument. The demo gives each memory five seconds with the same isolated C and C major voicing. No mastering, reverb, normalisation or other inserts are applied. The bench file holds A2 (MIDI 45, 110 Hz) for 4.5 seconds and rests for half a second in each of eight windows. The oscillator, square, sub, boost, filter, resonance, chorus I and chorus II windows begin at 0, 5, 10, 15, 20, 25, 30 and 35 seconds. See the example for the exact switch and slider positions. Record the same notes directly from an authorized hardware unit at the same sample rate and fixed input gain. Match levels on the dry ramp and compare the other seven windows using the [acceptance plan](JUNE_6_PLAN.md). A passing test does not establish a hardware match.

## Credits

JUNE-6 engine, interface and original factory patches by Rusty contributors, GPL-3.0-or-later. Behavioral references include [Roland's JUNO-106 owner's manual](https://static.roland.com/assets/media/pdf/JUNO-106_OM.pdf), especially pp. 16–23 and 29, and [Electric Druid's Juno DCO analysis](https://electricdruid.net/roland-juno-dcos/). Roland and JUNO-106 identify the reference instrument. This independent project is unaffiliated with Roland. No proprietary samples, preset banks, firmware, logos, external instrument code or new dependencies are included.
