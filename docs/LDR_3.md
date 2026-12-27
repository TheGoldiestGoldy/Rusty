# ladder · LDR-3

In the instrument library, search for **walnut bass** and drag the patch onto a MIDI track. The device itself starts on **Init**. The arrows beside the patch name step through the 38 sounds. Select the name to open the full list. An asterisk marks a change from the original patch.

## Play it

Try holding a low note and turning **cutoff**. The green ladder moves right as the sound gets brighter. **Resonance** raises the green peak and the orange climber on top. The small amber steps show tracking. **Contour** sets the direction and depth of the filter envelope. **Tracking** changes the strength of the sweep with pitch, so it needs an envelope or filter modulation to be audible.

The curve illustrates the controls. While playing, the ladder follows the newest sounding voice in the last rendering instance. The eight lights count its voices, including releases. The display is not a spectrum analyser or a sum of every clip.

Drag vertically to change a knob. Hold Shift to fine-tune or double-click to return to the selected patch's value. Use the channel's preset controls to save a variation. The project saves every knob.

| Tab | What to try |
| --- | --- |
| osc | Pick one, two or three. Choose a wave, octave, pitch and fine tuning. |
| mix | Blend three oscillators and noise. Open output to choose white or pink noise and set the patch level. |
| filter | Use tone to place the peak. Use sweep to set the envelope timing and sustain. |
| amp | Set attack, decay, sustain and release for volume. |
| mod | Route a low-frequency oscillator to filter, pitch or volume. The glide page also sets key sync. |
| arp | Select an order to start the arpeggiator. Hold latches a chord. Clock sets speed in Hz and gate length. |
| fx | Chorus depth blends in the moving delay. Feedback brings in the echo. Set each to zero to bypass it. |

Each track plays one eight-voice part. Use another track for a second patch. The ninth note replaces the oldest sounding voice. The output is mono on both channels. MIDI includes sustain, modulation wheel, volume, pitch bend, RPN 0 bend range, All Sound Off and All Notes Off. Program changes select patches locally, with the original 37 at zero-based indices 0–36 and walnut bass at 37. Select a patch in the editor to save it with the project.

LDR-3 adapts [rusted-moog](https://github.com/gpasquero/rusted-moog/tree/4eb89e60de6804ee7bc3c2e434cf7140ed9e9493) by gpasquero under the [MIT licence](../crates/daw-engine/src/native/LICENSE-rusted-moog.txt). The filter feedback, per-sample timing and handoff between voices differ from the original. The panel and the walnut bass variation are made for Rusty.
