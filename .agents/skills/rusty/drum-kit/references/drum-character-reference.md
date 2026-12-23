# Drum Character Reference for Training a Drum-Quality Model

Genre signatures, natural vs machine-sounding drums at the synthesis level, quality features, and training notes. Numeric ranges are heuristic priors from the literature and production practice: calibrate them on your own corpus.

## 1. Genre signatures

| Genre | Tempo (BPM) | Kick | Snare / clap | Hats / cymbals | Groove & timing | Processing / source (the "tell") |
|---|---|---|---|---|---|---|
| **Hip-hop (boom-bap)** | 80–100 | Short, punchy, 50–100 Hz body plus click, often sampled from breaks | Backbeat on 2 and 4, 150–250 Hz body plus 3–5 kHz crack, layered | Dull, low-passed closed hats | MPC-style swing of 54–66% on 16ths, partly unquantized | 12-bit samplers (SP-1200, MPC60): aliasing, quantization grit, vinyl noise, tape saturation, parallel compression |
| **Lo-fi** | 70–90 | Soft transient, rounded | Laid-back and late, low velocity variance | Rolled-off above 3–8 kHz | Loose, behind-the-beat, humanized | Sample-rate and bit reduction, wow/flutter, crackle, low-pass, low dynamic range |
| **Trap** | 130–170 (half-time feel 65–85) | 808 sub at 30–60 Hz, long decay (300 ms to over 1 s), tuned to key, with glide | Snare and clap on beat 3, short, layered | Bright (8–16 kHz) 1/8, 1/16, 1/32 and triplet rolls with velocity and pitch ramps | Grid-locked, almost no swing | Saturation or distortion on the 808 for harmonics on small speakers |
| **House** | 118–130 | Four-on-the-floor, 50–60 Hz, round, from 909-style kick | Clap or snare on 2 and 4, often layered with a rimshot | Offbeat open hat, swung 16th closed hat or shaker | Mild swing of 52–58%, groove from percussion layering | 909 and 707 sample heritage, sidechain "pump" on bass and pads |
| **Techno** | 125–150 (hard 140–160) | Dominant: long, tuned, saturated tail, often turned into "rumble" (reverb, low-pass, compression) | Sparse | Offbeat hats, rides, metallic and FM percussion | Rigid grid, hypnotic repetition | Evolution comes from parameter modulation (filter, decay, pitch) rather than sample choice |
| **Drum & bass** | 160–180 | Short, thin and clicky (50–80 Hz) to leave room for sub bass | Very sharp and loud, hit on 2 and 4 (steps 5 and 13 of 16) | 16th hats or ride, ghost notes | Two-step: kick on steps 1 and 11, then chopped breaks (Amen etc.) | Slicing, time-stretch and pitch-shift artifacts, heavy compression and limiting, transient shaping |
| **Rock** | 100–180 (metal up to ~250) | 22" bass drum, 50–80 Hz body, 2–5 kHz beater click, muffled | 14" snare: body at 150–250 Hz, wires at 4–10 kHz, rimshot crack | Dense, inharmonic acoustic cymbals | Human microtiming, ghost notes, large dynamic range | Close mics plus overheads plus room, bleed, real reflections, gated reverb (80s) |
| **Industrial** | 90–160 (EBM 120–135) | Extremely saturated, long distortion tail | Noise bursts plus metallic ring, gated | Metal-on-metal, anvil, found-sound percussion | Rigid grid on purpose, with noisy textures | Processing as the instrument: overdrive, waveshaping, bitcrush, ring mod, strong 2–8 kHz energy, inharmonic clang |

## 2. "Natural" vs "machine-sounding" at the synthesis level

### Natural-sounding drum: a high-dimensional, nonlinear, stochastic physical system

1. **Modal structure.** An ideal circular membrane has mode ratios from Bessel-function zeros: 1 : 1.59 : 2.14 : 2.30 : 2.65 : 2.92 for modes (0,1), (1,1), (2,1), (0,2), (3,1), (1,2). Real drums deviate because of air loading, shell coupling, stiffness and uneven tension, so the (0,1) mode is shifted and the partials are slightly inharmonic. Higher modes decay faster than lower ones (frequency-dependent damping).
2. **Nonlinearity.** Large displacement raises membrane tension, so the pitch starts high and glides down as amplitude decays. For kicks this is typically a 20–100 Hz drop over about 5–30 ms.
3. **Contact physics.** Stick or beater impact is a nonlinear contact force lasting roughly 1–5 ms. Harder hits have a shorter contact time and therefore a brighter spectrum, so velocity changes timbre, not just gain.
4. **Snare.** Wires are driven by head motion and add broadband noise, rattle and sympathetic resonance. The noise is coupled to the membrane's amplitude.
5. **Cymbals.** These are chaotic, with thousands of coupled inharmonic modes. Energy cascades from low to high frequencies after the strike (the "shimmer"), so the spectral centroid rises after the attack (Touzé and Chaigne).
6. **Variance.** No two hits are identical in amplitude, partial frequencies, noise phase or decay.
7. **Space.** Real early reflections (about 5–50 ms), mic bleed and room decay are correlated with the source.
8. **Human timing.** Microtiming deviations of roughly 10–30 ms are structured (pushed or laid back by instrument), not random jitter.

### Machine-sounding drum: low degrees of freedom, deterministic, decoupled

1. **Identical playback.** Same samples with the same phase and spectrum every time, giving the "machine-gun" effect.
2. **Velocity only scales gain**, or applies a crude low-pass, with no true timbre change.
3. **Minimal modes.** For example an 808 kick is just a sine with an exponential pitch envelope, f(t) = f∞ + Δf·e^(−t/τ), times an exponential amplitude envelope.
4. **Inharmonic spectra built from simple oscillators.** The 808 hat is six square waves (about 205–800 Hz) through a band-pass or high-pass. The 808 snare is two oscillators plus noise.
5. **Stationary noise.** The noise has no coupling to the tonal part.
6. **Gridded timing.** Quantized to 100%, with no instrument-dependent offsets.
7. **Fake ambience.** Artificial reverb that isn't correlated with the source.

**Key point for the model:** machine-sounding is also a legitimate aesthetic (808, 909, industrial). A "quality" label must therefore be genre-conditional. A good 808 is *low-entropy by design*, while a good rock kit is *high-entropy by physics*.

### Synthesis-level kick model (reference)

`x(t) = A(t)·sin(2π∫f(t)dt) + click(t) + noise(t)`, where f∞ is about 45–60 Hz, Δf about 20–100 Hz and τ_f about 5–30 ms.

- **Machine:** the three terms are fixed, and the click is optional or absent.
- **Natural:** add a second head mode, a beater click of 1–3 ms with broadband content, a shell resonance, per-hit random parameter variation, and a room impulse response.

## 3. Quality features to extract for the model

- **Spectral and temporal:** MFCCs, spectral centroid, rolloff and flux, log attack time, temporal centroid, crest factor, T60 per frequency band.
- **Modal and pitch:** inharmonicity and mode-ratio fit (via sinusoidal modeling), f0 contour (glide), harmonic-to-noise ratio, transient-to-sustain ratio.
- **Variation:** embedding distance between round-robin hits; velocity-to-timbre mapping slope (centroid vs velocity); count of velocity layers and round-robins.
- **Technical hygiene:** polarity and phase coherence (low end), stereo correlation and mono compatibility, noise floor, DC offset, clipping and inter-sample peaks, click-free fades, loudness matching across kit pieces, spectral non-overlap between pieces, tuning relative to key (kicks and toms).
- **Timing (for patterns):** per-instrument onset-offset distributions, swing ratio, and velocity-timing coupling.

## 4. Training notes

- **Datasets:** ENST-Drums, IDMT-SMT-Drums, MDB-Drums, the Groove MIDI Dataset and E-GMD (Gillick et al. 2019; Callender et al. 2020, human timing and velocity), plus your own genre-labeled one-shot libraries.
- **Approach:** combine hand-crafted features with a self-supervised audio encoder. Use contrastive or CLAP-style embeddings, then condition quality and realism scores on genre. DDSP-style differentiable synthesis (Engel et al. 2020) is useful for generating controlled "natural vs machine" training pairs by adding or removing the variance terms above.

## 5. Key references

Verify exact details before citing.

- Fletcher & Rossing, *The Physics of Musical Instruments*
- Rossing, *Science of Percussion Instruments*
- Touzé & Chaigne, cymbal and gong nonlinearity (2005)
- Avanzini & Rocchesso, nonlinear contact modeling (2001)
- Aramaki & Kronland-Martinet, impact-sound analysis-synthesis (2006)
- Serra & Smith (SMS), and Verma & Meng (transient modeling)
- Schloss, PhD thesis (1985), percussion transcription
- Danielsen, *Presence and Pleasure* (2006)
- Iyer (2002), expressive microtiming
- Davies et al. (2013), microtiming and groove perception
- Witek et al. (2014), syncopation and groove
- Reid, "Synth Secrets" (*Sound on Sound*) drum-synthesis series
- Engel et al. (2020), DDSP
