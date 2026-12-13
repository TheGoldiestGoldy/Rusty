# Launch 380 spatial and analysis devices

## Implementation

- Convolution reverb uses a direct 256-tap first partition and a uniform FFT512 tail. The control side prepares FFT plans, scratch capacity and normalized IR partitions. Products from older input blocks run across the partition so only the current transform, its first tail product and the inverse remain at the boundary. The rack declares zero algorithmic latency to PDC. Predelay is an effect setting, up to 500 ms.
- The room, chamber, plate and hall presets use distinct early reflections feeding deterministic, independently seeded stereo noise with an exponential envelope. The spring adds repeated descending chirps. Rusty generates every factory impulse in code under D7. Users can load mono or stereo WAV responses into saved projects. IR size stretches the prepared input, trim shortens it, damping filters the wet signal, and width controls its side component. Unchanged convolution units keep their tails through the normal 256-frame graph fade. They share the previous FFT and predelay histories and each keeps its own bounded writes until the old graph retires.
- Plate and hall run separate eight-line delay patterns in the same modulated feedback network. An orthonormal Hadamard matrix diffuses energy and each line has a gain below one. Orthogonal all-pass steps provide delay modulation and passive damping. The rack exposes mix, decay, damping and width through the existing parameter and automation banks.
- Spectrum analyzes 4,096 Hann-windowed stereo samples with a log frequency display, tilt, averaging and peak hold. EQ8 uses the same analysis transport and FFT implementation for its optional overlay. Tuner uses YIN with a full-rate period refinement, then displays note, cents and a strobe. The stated tuner range is 50 Hz to 2 kHz. Analysis copies bounded frames from the callback and runs FFT and pitch estimation on the receiving side.
- Custom IRs use the project media manifest, relative paths, symlink containment and verified relink. Save As copies these required assets even when general media collection is declined. The saved project carries a relative reference and scalar settings. The input staging worker validates the WAV before replacing the device selection. Source files are preserved on rejection. The project fixture assigns a new schema version to the optional spatial settings and kinds.

## Verification

| Check | Command or result |
| --- | --- |
| Focused engine probes | The locked daw-engine spatial library filter ran eight DSP, IR and predelay regressions. The follow-up engine library suite passed 341 and ignored three at the reviewed engine checkpoint. |
| Pitch and spectrum | The FFT4096 test measured expected 1 kHz peak bins at 44.1/48/96 kHz and A4 within one cent. The harmonic-rich C3 and guitar E2 fixtures also passed at 192 kHz. Pure 48 Hz, 2.2 kHz, and 3 kHz inputs returned no pitch. |
| Production callback | Release rt_no_alloc ran spatial_convolution_fdn_spectrum_and_tuner_remain_allocation_free_through_a_live_swap. The graph rendered all four effects through a nonaligned live swap at 32-frame blocks. Output matched uninterrupted playback and the guard observed zero allocation or deallocation calls. The graph reported zero algorithmic latency. |
| Saved format | The locked daw-core test suite passed 200 unit tests and 20 project fixture tests. It exercised old fixtures and the additive schema. |
| App fixtures | The locked daw-ui spatial filter under Xvfb passed two tests. The custom WAV test verified staged file identity, Save As containment and manifest, relative reopen after removing the old copy, and traversal rejection. The return/master graph test matched 288,000 playback and export samples, including the wet tail. |
| Dependency and formatting | Workspace Rust format, diff whitespace and license compliance passed. RealFFT 3.5.1 and RustFFT 6.4.1 were already locked release artifacts. |

## Reference callback cost

A release render of the production graph ran 2,000 fully primed 32-frame callbacks per scene. These are elapsed callback measurements from one run on the reference host.

| Device or graph | 48 kHz p99 µs | 96 kHz p99 µs | 192 kHz p99 µs |
| --- | ---: | ---: | ---: |
| Baseline | 5.72 | 4.81 | 4.58 |
| Stereo convolution with a 192,000-frame IR | 86.07 | 90.67 | 82.53 |
| Plate and hall | 7.54 | 8.39 | 7.46 |
| Spectrum capture | 5.96 | 6.16 | 5.04 |
| Tuner capture | 6.67 | 6.43 | 6.38 |
| Two capped convolutions, plate/hall and both analysis taps | 198.45 | 199.44 | 198.56 |

Each single-device scene completed all callbacks inside its buffer period. The stack missed 0, 2 and 253 callbacks at the three rates respectively. At 32-frame buffers Rusty admits at most 384,000 aggregate prepared IR frames at 48 kHz and at most 192,000 at the two higher rates. Oversized live graphs can use a longer supported buffer or offline export, subject to the audio memory budget.

## Device faces

| Face | Job and stage | Controls and state |
| --- | --- | --- |
| convolution | Shape a room's response. One response readout and four color wires use the impulse cartridge metaphor. | Space page has mix in cobalt, predelay in amber, damping in bone and width in ember. Shape page sets size and trim. The impulse menu selects the route. |
| plate / hall | Add a modulated room tail. The plate's geometry reads the current controls. | Mix in cobalt, decay in amber, damping in bone and width in ember. Tap the voice selector to change the delay pattern. |
| spectrum | See where signal energy sits. The LCD shows the actual FFT snapshot. | Drag the slope and average controls, or tap peak hold. The line stops when the capture stops. |
| tuner | Find and center a note. The scale shows measured pitch. | Play one note and tune toward the center mark. The strobe follows measured cents and honors reduced motion. |

The spatial controls use the existing Ember/Grid chassis, LCD, fonts, compact device frame and distinct control colors. The reverb stage follows the controls it depicts. The analyzer and tuner paint live captures only. Compiled desktop screenshot and separate listening evidence are still due.

## Limits and handoff

The custom WAV loader bounds decoded source frames at 1,536,000 and the resampled and stretched response at 192,000 effective engine frames. The graph reserves coefficient, history, predelay and analysis memory alongside existing audio memory. The control side checks aggregate convolution work and defers high-cost graph edits until playback stops. Timing measurements are machine-specific and do not establish deadline safety with arbitrary plug-in, track or hardware combinations.

The owner checks remain the generated plate on a return and physical guitar tuning. The next steps are independent review at the exact candidate, merge after current-main schema reconciliation, install the paired Rusty/worker build, and capture the compiled UI and listening checks. The isolated branch is codex/380-spatial-analysis based on 7f292b0dfed54c75a928f397df05f259af419937. No source artifacts were pushed or installed during this implementation.
