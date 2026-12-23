# Verified corrections and working rules

Reviewed 8 December 2026. Source identifiers refer to the full bibliography in research-and-execution-plan.md. The user's original file is preserved as drum-character-reference.md.

## Physics

- Treat circular-membrane ratios as idealized templates. Real output depends on loading, coupling, damping, excitation and radiation. Higher modes do not necessarily decay faster; use mode-specific damping. [S01, S02]
- Treat kick frequency, pitch-drop, contact-time and genre tempo ranges as starting priors. They are not universal laws or quality thresholds. Impact mass, stiffness, damping, geometry and velocity affect the excitation. [S03]
- Distinguish a physically informed snare residual from a full head/wire contact model. The first is a practical approximation to evaluate.
- Cymbal nonlinear interaction and delayed high-frequency development are supported mechanisms. A fixed bloom time or universally rising centroid is not an acoustic-quality test. More modes alone does not establish a better sound. [S04, S05]
- Physical simulation can be deterministic. Useful repeated-hit variation changes excitation and articulation while preserving body identity.
- Artificial reverb can model source/receiver geometry and room properties. Its artificial origin does not make it unrelated to the source. Keep room optional and evaluate dry voices first. [S27]

## Electronic voices

- An exponential swept sine is an efficient kick approximation, not the complete 808 circuit. Distinct excitation and resonance effects matter. The electronic metal source can use filtered rectangular-wave clusters or ring modulation. [S07, S08, S11]
- The 909 used recorded hats/cymbals. Do not imply that a wholly procedural preset is an exact historical reproduction. [S09]
- Nonlinear waveshaping creates harmonics and can create aliases. Compare oversampling/filtered decimation before adding sophisticated antialiasing. ADAA has delay, response and numerical tradeoffs. [S10]
- Integrate frequency to oscillator phase. For exponential f(t), use its analytic integral or suitable phase accumulation, not f(t) multiplied by time.

## Evaluation

- Acoustic resemblance, electronic character, musical preference, genre fit and technical integrity are different outcomes.
- Do not add arbitrary timing jitter as a universal naturalness improvement. Microtiming effects depend on the performance and tested rhythm; keep the fixed preview unchanged. [S17]
- Match corresponding A/B versions at playback. Preserve relative instrument balance. Equal peaks do not imply equal loudness; ordinary programme loudness windows are unsuitable for naive ranking of very short hits. [S16, S28]
- Do not enforce spectral non-overlap. Assess masking and tuning interactions in the intended arrangement.
- Embeddings and spectral features are descriptors. FAD is affected by embeddings, reference sets and sample count. Validate a future predictor against independent, held-out human judgments. [S23]
- Unique hashes do not prove useful variation. Zero endpoints do not prove click-free sound. Finite decoded int16 values do not prove all internal float states are finite. Energy-percentile duration is not T60.
- Reconstructed peak estimates above full scale identify a headroom risk; they do not prove that the file's stored samples clipped or that distortion was audible on every device.
- Use a small blind preference pilot for internal decisions. Do not treat repeated votes by one person as independent population evidence. MUSHRA and ABX answer different questions from original-timbre preference. [S14, S15]

## Data and scope

- GMD/E-GMD contain human performance captured/rendered through electronic kits; they are not acoustic-instrument ground truth. GMD MIDI-only is 3.11 MB; E-GMD audio is 90 GB compressed / 132 GB expanded. Both are published under CC BY 4.0. [S18, S19]
- ENST has research-only/no-commercial terms; IDMT-SMT-Drums is CC BY-NC-ND; MDB-Drums audio/annotations are CC BY-NC-SA. Exclude these from the default permissive product pipeline unless the intended rights are separately established. A paper's license is not its dataset's license. [S20–S22]
- Copy code only after checking exact module and dependency licenses. DaisySP's inspected hat source and root notices provide MIT candidates; preserve notices and pin revisions. [S11, S12]
- Prioritize source models, articulation, processing and evaluation before training a broad quality model. DDSP or generative models are conditional tools for a demonstrated limitation. [S24–S26]

## Dated engine baseline

Engine 0.2.1 has modal branches, a waveform crossfade, common tanh processing, independent peak normalization and a fixed preview. It has no velocity input. Its Natural/Machine kick bases can differ; its open/closed hat banks are independently seeded; snare noise is not head-driven.

The 8 December audit rendered 144 one-shots and six previews. All stored peaks were about −1.11 dBFS; 70 reconstructed-peak estimates exceeded full scale. The worst estimate was about +3.47 dBFS, corroborated by higher interpolation rates and an FFmpeg report of +3.6 dBFS. These are bounded measurements, not listening results. Reinspect a newer engine before reusing this diagnosis.
