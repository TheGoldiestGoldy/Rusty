# Brief 090 recording calibration and monitor clocks

## Implementation

Audio Settings can measure the returned signal from three low-level test bursts on the selected input and output. A private graph excludes project audio and input monitoring during measurement. The route preference keeps the measured and backend output values separate and lets the user override the measured correction. The measurement does not replace an existing preference on cancellation, an unavailable route, a corrupt return, or observed stream loss.

The capture timestamp, the output frame clock and the offset place a hardware take. Timed input applies the offset before punch clipping. Other physical takes preserve the sub-tick start on disk and keep the original WAV even if the clip needs leading trim. The live monitor has an independent fractional ring reader and the writer keeps raw PCM.

## Verification

- The synthetic return separates a 317-frame delay from unrelated noise and rejects a 600-frame discontinuity. A finalized WAV with a known impulse reopens at its exact corrected sample, including the project-zero clipping case. Input, output, rate and period changes look up distinct preferences.
- Compiled Settings ran on isolated JACK2 dummy at 48 kHz and 512 frames. An independent JACK client imposed 512 frames of additional delay and saw three pulses spaced by 28,800 frames with zero XRUNs. Rusty displayed 508 measured frames and 1,023 backend-reported output frames. A transport shortcut could not take the route while measuring. The earlier 128-frame trial encountered XRUNs and wrote no preference.
- The numbered handoff contains the exact candidate revision, full workspace and allocation check results, and compiled Settings captures. The AIR and an analogue cable were outside the virtual fixture.

## Remaining checks

Use the physical AIR loopback from brief 040 for analogue timing and listening. ALSA and JACK default aliases do not identify their underlying connectors. After restarting or intentionally rewiring the route, confirm the same connection in Settings or re-measure. The software correction cannot establish the hardware listening verdict.

The `manual/090-input-calibration` branch covers calibration, capture placement and monitor clocks. The numbered handoff records review, CI, merge and installation independently. Physical-device reconnection and routing remain in their assigned briefs.
