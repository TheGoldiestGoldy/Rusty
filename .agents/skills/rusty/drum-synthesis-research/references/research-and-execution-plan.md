# Rusty drum synthesis research and execution plan

Prepared for the project owner on 8 December 2026. Product: Rusty drum kit creator, previously DrumForge. Inspected engine: 0.2.1.

The immediate opportunity is to improve the existing instrument models, their excitation and interactions, and the export gain policy. The present engine already includes modal synthesis. A larger preset collection or a learned quality score would leave the most concrete weaknesses unresolved.

This plan combines the supplied drum character reference, primary research, direct source inspection and a reproducible render audit. The original reference remains intact. Its numerical genre ranges are working priors; verified corrections below take precedence when a generalization conflicts with evidence. Implementation targets are project decisions, distinguished from published findings.

## Contents

1. Decision and definition of improvement
2. Current engine and measured baseline
3. Corrections to the supplied reference
4. Proposed synthesis architecture
5. Implementation work packages
6. Listening and technical acceptance
7. Research data and code reuse
8. Resource limits and execution order
9. Research maintenance
10. Sources

## 1. Decision and definition of improvement

Develop an efficient, offline, instrument-specific synthesizer with controlled variation and a reliable evaluation process. Preserve the small deterministic engine while testing richer excitation, mode relationships and residual noise. Work first on Hip-Hop and Rock, the two families represented in the measured baseline. These give contrasting electronic and acoustic-inspired targets.

Define improvement on separate axes:

| Axis | Question | Evidence |
|---|---|---|
| Technical integrity | Does it render, export and replay without unintended numerical or file defects? | Automated format, provenance, peak, stability and reproducibility checks |
| Musical usefulness | Would a producer use it for the stated purpose? | Blind preference and use-case ratings |
| Character | Does it express the requested acoustic-inspired or electronic character? | Separate character rating; no assumption that one end is better |
| Articulation | Does changing strike strength or position produce a coherent response? | Controlled velocity and repetition probes |
| Kit cohesion | Do its voices work together at the intended balance? | Fixed-gain full-kit audition |
| Controllability | Do controls act predictably across their ranges? | Parameter sweeps and user judgments |
| Cost | Is the improvement worth the added render time and storage? | Measurements on the same host and retained-file accounting |

“100 times better” is an ambition, not an available measurement. An internal alpha decision can be based on a blind preference for the revision and the absence of technical regressions. Broader claims require independent listeners and uncertainty estimates.

The distinction between sound quality and descriptive attributes follows established listening-test practice; the proposed product axes and release gates are specific to Rusty. [S14, S15]

## 2. Current engine and measured baseline

### What was inspected

The current installation contains version 0.2.1 under the create-drum-kit skill, with the implementation in scripts/synth.py. Its SHA-256 is:

97c6e699764cc48bc53aa89a671af8f6be389d5369f655c48d111e0d651858a7

This is different from the temporary fallback used for the earlier Hip-Hop ZIP in this conversation. The present findings concern the installed 0.2.1 engine and newly rendered audit fixtures.

The current product provides twelve voices, two variations by default, a Natural-to-Machine control, deterministic seeds, mono 44.1 kHz 16-bit WAVs, a manifest and a ZIP. Its standard preview is exactly twenty seconds: ten bars at 120 BPM in 4/4, kick on beats 1 and 3, snare on 2 and 4, closed hats on eighth notes, with fixed event gains and variation one. Those are current code observations.

### Render audit

The audit generated Hip-Hop and Rock at machine settings 0, 50 and 100, using seed 42 and two variations of each voice. It measured 144 one-shots and six standard previews.

| Check | Observed result | Interpretation |
|---|---|---|
| One-shot format | 144/144 mono, 44.1 kHz, signed 16-bit PCM | Export format is consistent in this tested set |
| Stored-sample peaks | All approximately −1.1106 dBFS | Consistent with independent normalization to 0.88 |
| Full-scale stored samples | Zero in the tested files | Does not establish reconstruction headroom |
| Estimated reconstructed peaks | 70/144 exceed 0 dBFS using 4× interpolation | Sample peaks alone miss a concrete headroom issue |
| Largest 4× estimate | +3.468 dBFS, Rock machine 100 snare variation 1 | About 4.58 dB above its stored-sample peak |
| Independent reconstruction checks | +3.4683 dBFS at 8×; +3.4684 dBFS at 16×; FFmpeg true-peak report +3.6 dBFS | The finding persists across estimators; exact values depend on reconstruction filters |
| Preview duration | Six of six have 882,000 frames | Exactly twenty seconds at the specified rate |
| Preview repetition | Each preview has ten identical bars | Confirms periodic repetition, not perceptual seam quality |
| ZIP check | One complete export passed CRC; 26 members | Bounded archive integrity check |
| Deterministic rerender | Three representative voices matched their saved PCM exactly | Same-environment check, not a cross-platform guarantee |
| Total audit wall time | Approximately 15.1 seconds on this execution host | Includes rendering, analysis, one archive and rechecks; not pure synthesis time |

The peak estimators are useful diagnostics, not a claim of BS.1770 conformance. The files are not proved to have audibly clipped. They have insufficient reconstruction headroom at unity gain for some playback or resampling paths. The current standard distinguishes true peaks between stored samples for this reason. [S16]

A separate isolated waveshaper fixture used a one-second 7 kHz sine at amplitude 0.8 and the Industrial distortion amount. It produced a component at 9.1 kHz, the expected folded-fifth-harmonic location, about 20.96 dB below the fundamental. This measures that controlled nonlinear stage; it is not the aliasing level or audibility of an exported drum.

The audit code and per-sample CSV accompany this plan. No listening judgments were collected.

### Code observations that explain the next work

| Current implementation | Consequence for design |
|---|---|
| Natural kick/toms already have supplementary modes; snare has four; hats have 22 and crash 28 | Improve excitation, damping and interactions before adding mode count |
| No velocity or strike-position input | The engine cannot yet express those articulations directly |
| Snare wire noise has its own exponential envelope | Wire activity is not dynamically driven by the head |
| Open and closed hats generate separate random mode banks | They are not clearly two states of one cymbal pair |
| Hip-Hop kick bases are 45.6 Hz and 57 Hz before variation tuning | The midpoint blends differently pitched bodies; this needs an explicit pitch policy |
| The slider linearly mixes endpoint audio | It is not a calibrated measure of acoustic realism or perceptually uniform change |
| shape(signal, 0) still applies tanh(signal)/tanh(1) | A genuine dry bypass is needed for component comparisons |
| Every one-shot is independently peak-normalized | Adding velocity only as input gain would be largely canceled |
| Variation tuning spans ±0.045 octaves, or ±54 cents | Valid for sound-design alternatives; unsuitable as an assumed subtle round-robin policy |
| The preview uses only kick, snare and closed hats | It cannot expose defects in the other nine voices or demonstrate future velocity layers |

These observations identify testable hypotheses. They do not prove which aspect caused the user's previous listening dissatisfaction.

## 3. Corrections to the supplied reference

### Ideal membrane physics is a starting model

The familiar circular-membrane ratios describe an idealized uniform membrane. Real output also depends on air, a second head, losses, excitation and radiation. Higher-frequency modes do not necessarily decay faster: radiation can make a low mode lose energy more quickly than a higher mode. Use independently adjustable damping rather than enforcing one monotonic frequency rule. [S01, S02]

The file's kick pitch-drop and contact-duration ranges can initialize experiments. They should not become acoustic-realism thresholds. Impact behavior depends on the interacting bodies and force law; contact changes can alter both duration and spectral content. [S03]

### A cymbal needs time evolution

Cymbal research supports nonlinear interaction, amplitude-dependent spectral changes and transfer between modes. One published crash example shows high frequencies emerging after the initial impact. That is a useful mechanism to investigate, not proof that every cymbal must have a rising spectral centroid or the same bloom delay. Dense fixed partials alone also do not reproduce all nonlinear behavior. [S04, S05]

### Electronic character is a valid target

An exponentially swept sine is an efficient kick model. It is not a full description of an 808 circuit, whose analysis separates excitation, resonance and different frequency effects. The 808 metal source also differs from a few high-frequency sine tones. Conversely, Roland states that the 909 used recordings for its hats and cymbals. Preserve original procedural designs and describe historical influences accurately. [S07, S08, S09]

### Timing and timbre are separate

Keep the Natural-to-Machine control about sound character. Do not silently use it to add timing jitter. Davies and colleagues found that most systematic microtiming deviations in their tested short rhythms reduced groove and naturalness ratings, with a shuffle exception. That result is limited to the tested stimuli, but it undermines a universal “more timing variation is better” rule. [S17]

Genre BPM and swing ranges remain contextual examples. A one-shot does not have a song tempo. Arrangement density can affect useful decay length; it does not define whether an isolated drum is good.

### Equal peaks, equal loudness and good balance differ

Match corresponding A/B versions during evaluation. Preserve intentional differences among kick, snare and hats. The goal is a useful relative balance, not identical perceived loudness for every voice. Ordinary programme loudness uses analysis windows that can exceed the duration of a hat or rim; use explicitly defined short-time measurements for hits and complete loops for programme comparisons. [S16, S28]

Do not require spectral non-overlap across voices. Treat masking as a contextual issue; forcing disjoint frequency regions would unnecessarily constrain sound design.

### Space and randomness need causal meaning

Artificial reverb can be explicitly tied to room geometry and source/receiver positions. Its artificial origin does not make it unrelated to the sound. Keep dry one-shots useful and make shared room character optional. [S27]

Variation should preserve an instrument identity. Change strike properties and noise realization within controlled limits. Randomly moving all resonances per hit does not by itself establish realism.

### Descriptor values are not a validated quality model

MFCCs, spectral centroid and embeddings describe aspects of a signal. A text-audio match to “punchy snare” does not establish useful decay or listener preference. FAD research shows that reference-set choice, embedding choice and sample count can bias evaluation. Validate any future score against independent drum-specific listening judgments. [S23]

## 4. Proposed synthesis architecture

Build on the present code with a clear separation of roles:

| Component | Responsibilities | Main controls |
|---|---|---|
| Instrument identity | Stable body or circuit properties | Tuning, mode family, material/circuit family, base damping |
| Excitation | How energy enters the instrument | Velocity, impact hardness, strike position, pulse/noise shape |
| Body | Resonant response | Mode frequencies, per-mode decay, coupling approximation |
| Residual | Wires, metallic wash or collision texture | Energy coupling, spectral envelope, event density |
| Character mapping | Acoustic-inspired/electronic transition | Documented per-voice parameter mappings |
| Pickup and optional space | Output weighting and coherent room response | Close/distant balance, room parameters |
| Processing and export | Intentional colour, gain and files | Bypass, antialiasing, calibrated gain, reconstruction-aware headroom |

The modular physical-model literature supports separating interacting components; this particular implementation layout is an engineering choice for a small offline product. [S02]

### Kick and toms

Retain an efficient tonal body and independent impact. Improve strike weighting, mode-specific damping and velocity response. Add a low-order second-head/air approximation only if a controlled comparison warrants it.

For an exponential frequency contour, integrate frequency to phase. If f(t) = f_end + delta_f exp(−t/tau), the phase is phi_0 + 2 pi [f_end t + delta_f tau (1 − exp(−t/tau))]. Multiplying the instantaneous frequency by time inside a sine is a different frequency law. The current engine already integrates frequency by phase accumulation; preserve that property.

Provide a separate electronic resonator family if circuit-inspired attack and pitch-sigh behavior prove useful. Hardware emulation is not a prerequisite for an original musical kick. [S07]

### Snare and clap

Give the snare four independently diagnosable roles: head body, stick impact, rim contribution and wires. For an efficient first experiment, drive a coloured residual from a smoothed estimate of head motion or energy. Control wire tension/damping and residual intermittency. This is a physically informed approximation, not an exact collision model.

Keep clap synthesis distinct: multiple short excitations followed by a separate diffuse tail. A snare with a different label is not sufficient control over that behavior.

### Hi-hats and crash

Use one hat-pair identity with articulation-dependent excitation, damping and contact behavior. Open and closed hats need not have identical spectra; the relationship should be explainable rather than independently random.

For acoustic-inspired cymbals, compare a moderate modal bank plus evolving residual against the current version. Test impact, bloom and tail separately. For electronic hats, a filtered rectangular-oscillator or ring-modulated source is an appropriate separate candidate. [S05, S08, S11]

Choking is playback-state behavior. A standalone WAV cannot cause another WAV to stop. If implemented later, demonstrate it in the audition renderer or an explicitly supported map.

### Shaker and accessory percussion

Prototype a stochastic collision model for the shaker: decaying motion energy controls a series of small resonant events. This gives a causal relationship between texture, event density and motion. The STK Shakers model documents this approach. Rim and tuned percussion can remain compact resonator models with better excitation. [S13]

### Character and variation

Use the slider as a musical macro. Define a per-voice mapping for impact, damping, noise coupling and processing. Where a parameter morph is meaningful, prefer it; where models must be layered, align the intended body tuning and measure the blend.

Keep three concepts separate: a different designed sound, a different strike of the same sound, and a different velocity. Derive stable random streams from kit identity, voice, articulation, component and hit index. Adding a new variation must not change earlier exports.

## 5. Implementation work packages

All work starts from a verified editable source of the current plugin, not by modifying an installed cache or substituting an improvised engine. Recheck the live version before execution. Preserve the existing package identity and authorized audience.

### D00 Establish evidence

**Status: completed for the bounded baseline.**

Read and retain the user's reference; verify the major scientific claims; inspect the actual 0.2.1 source; render the two-genre baseline; save the audit and measurements. Carry forward the limits on listening, seed coverage and peak-estimator conformance.

### D01 Correct export headroom and expose dry diagnostics

**Priority: first. Dependency: D00. Complexity: small to medium.**

Entry points: shape, generate, kit, preview and export_zip.

1. Add a genuine bypass for the shaper in development diagnostics.
2. Define an alpha reconstructed-peak ceiling of −1 dBTP using a specified reference meter. This is a proposed product policy, not a universal sample-pack standard.
3. Apply gain reduction rather than a limiter for the first correction. Prefer one shared kit reduction, preserving existing relative gains; future velocity families must share their calibration.
4. Check the final quantized PCM again. Record actual reduction, estimator/version and peak measurements in the manifest.
5. Preserve standard-preview events and gains. Re-render it from the exported samples.
6. Compare actual ZIP member names and file digests with the manifest, not just file count.

**Acceptance:** the baseline set meets the declared ceiling with the chosen meter; audio shape is unchanged apart from gain/quantization; default sample count and preview duration remain correct; deterministic checks pass. Before broader coverage claims, check all eight genres at machine 0, 50 and 100, seeds 0 and 42, and two variations: 1,152 one-shots and 48 previews. This remains a bounded regression set, not exhaustive coverage of every seed.

An interpolation-based internal estimate can remain standard-library compatible; validate it against an independent meter before relying on its margin. Analysis dependencies do not need to become product dependencies.

### D02 Define voice, hit and character contracts

**Priority: second. Dependency: D01. Complexity: medium.**

Entry points: generate and _natural_setup. Add a floating-point render boundary beneath the existing PCM-facing interface. Keep the existing API usable while separating instrument parameters from hit parameters.

Define internal fields for velocity, strike position/hardness, articulation, identity seed and hit seed. Use fixed documented random-stream derivation. Set an explicit pitch policy for the character slider: body tuning stays stable unless the user changes tuning or selects an intentional layered design.

**Acceptance:** component renders can be compared before processing; added variations leave earlier output unchanged; all supported controls yield finite internal values; machine settings 0, 25, 50, 75 and 100 have explainable behavior. Slider monotonicity means predictable character, not a promise that every acoustic descriptor increases monotonically.

Avoid a large framework rewrite. Helpers in the existing module are sufficient until the interface is demonstrated.

### D03 Improve kick, snare and tom response

**Priority: third. Dependency: D02. Complexity: medium to high.**

Refine the existing modal branches. Add velocity-dependent excitation, independent attack/body controls and mode-specific damping. Make any nonlinear pitch movement coherent across the relevant modes. Introduce the head-driven snare residual behind an ablation switch.

Use the existing model, an excitation-only revision, and an excitation-plus-coupling revision as three controlled candidates. Calibrate output gains independently of the model change.

**Acceptance:** isolated resonator fixtures reproduce commanded frequency and decay within declared numerical tolerances; no growing tails or nonfinite states; the user can distinguish the intended strike changes; blind preference supports at least one candidate for its stated use. A stronger physical model that loses the listening comparison does not automatically replace the baseline.

### D04 Improve hats and crash

**Priority: fourth. Dependency: D02; may proceed alongside D03 after the shared interface is frozen. Complexity: high for acoustic resemblance.**

Share hat identity, implement articulation-dependent damping, and prototype an evolving metallic residual. Compare a small number of modal-density settings with the same residual and level controls. Develop a distinct electronic-metal candidate only if it serves the endpoint better.

**Acceptance:** open/closed articulations are coherent; tails are controlled; dense wash has no unintended isolated whistle; the midpoint remains useful; extra compute buys a preference gain. A bloom descriptor can document behavior without becoming a universal pass condition.

Full nonlinear plate simulation is a later research option. Efficient nonlinear modal algorithms exist, but their stability properties do not transfer to an arbitrary coupled-oscillator implementation. [S06]

### D05 Implement playable velocity and repeated-hit variation

**Priority: fifth. Dependencies: D03 and D04. Complexity: medium.**

Use the hit controls already defined in D02 to render a velocity ladder and repeated same-velocity strikes. Calibrate a family together rather than normalizing each layer independently. Preserve voice identity across strikes and distinguish it from sound-design variation.

Keep the default twenty-four-sample export contract. Additional velocity layers/round robins are a later explicit export mode with declared counts and metadata.

**Acceptance:** intended dynamics remain after export; level-compensated comparisons reveal a coherent timbre progression; repeated hits avoid accidental duplicates without changing instrument identity. Waveform correlation alone is insufficient because fresh noise can make unrelated metrics look diverse.

### D06 Improve nonlinear processing where measurements justify it

**Priority: targeted work after D02; integrate before final preset calibration. Complexity: medium.**

Prototype 2× and 4× oversampling around nonlinear/discontinuous sections, with an explicit low-pass before decimation. Compare against a higher-rate reference using aligned pure-tone and sweep fixtures. Measure passband changes, alias components and rendering cost.

Consider antiderivative antialiasing only if it offers a concrete improvement. It has numerical edge cases, delay and frequency-response consequences; it is not a free quality switch. [S10]

**Acceptance:** documented numerical improvement on diagnostic inputs and no unwanted transient or brightness regression in the target voices. A noisy cymbal and a clean pitched kick need different perceptual priorities.

### D07 Calibrate the complete kit and eight genre profiles

**Priority: after the core voice candidates win. Dependencies: D03–D06. Complexity: medium plus listening.**

Tune Hip-Hop and Rock first. Evaluate the standard preview, all twelve voices separately, tom relationships, residual tails and body balance. Then map the validated controls into Trap, House, Techno, Drum & Bass, Lo-Fi and Industrial.

Genre profiles should select body/impact/residual/processing relationships, not merely a global distortion value and decay. Keep the reference's tempo and frequency ranges available as context, not gates. If room is useful, add one shared optional room after the dry sources pass.

**Acceptance:** every genre has a written use case, checked extremes and retained accepted examples. The default preview is still identical in event structure.

### D08 Decide whether learning or fitting is warranted

**Priority: conditional later work. Dependencies: reliable labels and a demonstrated DSP limitation.**

First try bounded parameter search against accepted feature ranges and listening preferences. Next consider a small predictor for a narrowly defined defect or preference task. Keep source/kit families out of both training and test partitions.

DDSP can combine interpretable synthesis with learned parameter estimation. Drum-specific work separates sinusoidal, noise and transient components and reports mixed results across instrument types. DrumGAN demonstrates feature-conditioned generation, but neither establishes that a large learned generator is the right first step for this product. [S24, S25, S26]

**Acceptance:** a learned component beats the strongest lightweight baseline on held-out, human-rated cases and meets storage/runtime/provenance constraints. Synthetic labels derived only from this engine's own switches do not constitute independent validation.

## 6. Listening and technical acceptance

### Controlled audition assets

Retain the standard twenty-second preview exactly. Add separate diagnostic files:

- Every voice once, with enough space to hear its tail.
- Kick/snare/hat component comparisons with dry and processed versions.
- Low/mid/high tom relationships.
- Hat open/closed transitions when the audition renderer supports choking.
- Repeated same-velocity hits and a velocity ladder once those features exist.
- A long enough crash-tail probe to expose static ringing and truncation.

Never silently replace the established beat with a more flattering groove. Do not use a famous recording as the preview or claim an artist-identical sound.

### Proposed preference protocol

Use one change at a time and record the baseline/candidate hashes. Choose representative and failure cases before examining which version wins. Randomize A/B identity/order with a separate fixed evaluation seed.

Match corresponding playback levels using recorded nondestructive comparison gains. For whole kits, use one gain per complete mix so relative instrument balance remains intact. Keep an additional fixed-gain comparison for assessing that balance.

Ask “Which would you use for this purpose: A, B, or no preference?” Collect a brief reason and separate judgments for transient, body, decay, harshness, character and kit cohesion. Acoustic resemblance is relevant only when requested.

Begin with the user's own blind decisions. An 8–12-listener pilot is a practical later proposal, not a statistically justified universal sample size. Keep sessions short, allow replay, include a few repeated trials and declare exclusions before analyzing results. Analyze listener and kit dependence; repeated votes by one person are not independent population evidence.

This is a product protocol informed by ITU practice, not a standards certification. MUSHRA is useful when there is a suitable reference and impairment question; original timbre preference often has no single pristine reference. [S14, S15]

### Automated gates and descriptive diagnostics

| Hard engineering gates | Descriptive measurements |
|---|---|
| Expected sample and manifest inventory | Attack and early/late band energy |
| Valid PCM and archive, complete hashes | Whole-file and windowed RMS, crest factor |
| Finite internal floating-point states | Pitch trajectory where confidence is sufficient |
| Declared reconstruction-headroom policy | Mode and band decay |
| Reproducible same-version/settings renders | Variation similarity and timbre progression |
| Correct preview frames and events | Kit balance and masking in context |
| No unstable growth or accidental truncation | Render time, memory and artifact size |

Zero endpoints are useful but do not prove click-free sound. A finite hit's nonzero mean does not by itself establish harmful DC. The time containing 99% of energy is not T60. Keep estimator definitions with every measurement.

A preference result should report listener count, kit count, ties and uncertainty. No automatic metric substitutes for the listening decision.

## 7. Research data and code reuse

### Dataset decisions

| Source | Verified publisher terms and origin | Product use decision |
|---|---|---|
| GMD | CC BY 4.0; human performances on a TD-11 electronic kit; MIDI-only archive 3.11 MB | Suitable later input for timing/velocity study with attribution |
| E-GMD | CC BY 4.0; recordings of 43 TD-17 kits; 90 GB compressed and 132 GB expanded | No bulk download; a small justified subset only |
| ENST-Drums | Official page specifies research only and no commercial use | Study published methods; exclude recordings from the default permissive product pipeline |
| IDMT-SMT-Drums | Evaluation purpose; CC BY-NC-ND 4.0 | Same exclusion |
| MDB-Drums | Audio/annotations CC BY-NC-SA 4.0 | Same exclusion |

The dataset terms and provenance above come from their publishers. [S18–S22] They are not a universal legal analysis of every possible training use.

GMD and E-GMD are not acoustic-instrument ground truth. E-GMD's default sequence splits contain all forty-three kits, so an unseen-kit evaluation needs an additional kit-level split. Reading a paper, training on its data, copying its code and redistributing its audio are separate decisions.

For acoustic calibration, use explicitly rights-cleared original recordings or a carefully documented permissive corpus. Procedural generation remains the product default.

### Code candidates

DaisySP contains compact drum implementations and explicitly documents MIT licensing for its hi-hat source; the root license retains the relevant contributor notices. Use selected modules as implementation references, pin a revision and preserve notices if adapting code. Audit dependencies and replace any global random state with the product's deterministic streams. C++ source does not require adding a C++ runtime to the Python prototype. [S11, S12]

Treat papers and manufacturer circuit documents as explanations. Their availability does not automatically license accompanying software, samples or trained weights.

## 8. Resource limits and execution order

No GPU or large dataset is needed for the next implementation batch. The current bounded audit completed in about fifteen seconds on this host. Future comparisons must use the same host and method before interpreting speed changes.

Proposed experiment policy:

- Keep one baseline, current candidate and accepted listening examples.
- Retain parameters, hashes, measurements and source provenance for all accepted decisions.
- Cap regenerable audition/cache output at 250 MB initially; review before increasing it.
- Do not delete user recordings or unique work as part of cache management.
- Expand seed/genre coverage only to address a specific gate, not to generate an unlimited library.

Execution order is D01, then D02, then D03 and D04 in parallel. D06 may run separately after the interface is frozen. D05 integrates articulation, D07 calibrates the kit, and D08 remains conditional.

Use one integrator for the shared renderer and manifest. Assign separate voice modules or non-overlapping sections to parallel implementers. Every task must return its exact source changes, render settings, tests, measured differences and listening status. Do not let multiple workers independently redesign the same controls.

The first reviewable candidate should include the headroom correction, explicit character/pitch behavior, an improved kick/snare pair, coherent hat identity, the unchanged standard preview, diagnostic clips and a comparison report. Publish a synthesis revision only after the relevant engineering and listening gates are met.

## 9. Research maintenance

Use the original user file as the standing reference and this document as its verified companion. For new drum questions:

1. Identify the voice, desired character and actual product version.
2. Consult the supplied reference and the relevant corrections.
3. Read the current implementation before diagnosing it.
4. Consult primary research or official documentation when the question exceeds the retained evidence.
5. Record what the source establishes, what is inferred and what remains a testable design choice.
6. Add new accepted evidence with its date, source and limitations.

Retain concise explanations and source links rather than copies of papers or uncontrolled datasets. This process supports accumulated, inspectable expertise without treating every published technique as an automatic feature requirement.

## 10. Sources

Primary sources were consulted on 8 December 2026. Each entry states its relevance; proposed Rusty parameters and acceptance targets remain project choices.

- **S01 — Daniel A. Russell, Penn State, Vibrational Mode Shapes of a Circular Membrane.** Ideal modes, excitation and radiation-dependent decay. [Academic explanation](https://www.acs.psu.edu/drussell/demos/membranecircle/circle.html).
- **S02 — Avanzini and Marogna, 2010. A Modular Physically Based Approach to the Sound Synthesis of Membrane Percussion Instruments.** Nonlinear membrane, air and string/head coupling; physically informed modular architecture. [Author PDF](https://avanzini.di.unimi.it/downloads/publications/avanzini_taslp10.pdf).
- **S03 — Avanzini and Rocchesso, 2004. Physical Modeling of Impacts: Theory and Experiments on Contact Time and Spectral Centroid.** Contact parameters and impact spectrum; simplified models, not universal drumstick ranges. [Author PDF](https://avanzini.di.unimi.it/downloads/publications/avanzini_smc04_finalsub.pdf).
- **S04 — Chaigne, Touzé and Thomas, 2005. Nonlinear Vibrations and Chaos in Gongs and Cymbals.** Nonlinear regimes and modal energy transfer. [Author PDF](https://perso.ensta.fr/~touze/PDF/ChaosGong.pdf).
- **S05 — Skare and Abel, 2019. Real-Time Modal Synthesis of Crash Cymbals with Nonlinear Approximations, Using a GPU.** Dense modes and approximations for evolving cymbal spectra; model-specific costs. [DAFx paper](https://www.dafx.de/paper-archive/2019/DAFx2019_paper_48.pdf).
- **S06 — Ducceschi, Bilbao and Webb, 2023. Real-Time Modal Synthesis of Nonlinearly Interconnected Networks.** Efficient nonlinear networks and numerical methods. [DAFx paper](https://www.dafx.de/paper-archive/2023/DAFx23_paper_17.pdf).
- **S07 — Werner, Abel and Smith, 2014. A Physically-Informed, Circuit-Bendable, Digital Model of the Roland TR-808 Bass Drum Circuit.** Circuit blocks, attack jump and pitch sigh. [DAFx paper](https://www.dafx.de/paper-archive/2014/dafx14_kurt_james_werner_a_physically_informed,_ci.pdf).
- **S08 — Werner, Abel and Smith, 2014. The TR-808 Cymbal: a Physically-Informed, Circuit-Bendable, Digital Model.** Rectangular-oscillator metal source, filters and envelopes. [Institutional PDF](https://pure.qub.ac.uk/files/125044847/tr_808_cymbal_a_physically_informed_circuit_bendable_digital.pdf).
- **S09 — Roland, The TR-909 Story.** Manufacturer confirmation of sampled hats/cymbals. [Manufacturer page](https://www.roland.com/uk/promos/roland_tr-909/).
- **S10 — Parker, Zavalishin and Le Bivic, 2016. Reducing the Aliasing of Nonlinear Waveshaping Using Continuous-Time Convolution.** Antialiasing methods, delay and response tradeoffs. [DAFx paper](https://dafx.de/paper-archive/2016/dafxpapers/20-DAFx-16_paper_41-PN.pdf).
- **S11 — DaisySP official hi-hat source.** Separate metallic-source options and explicit source notice. [Official source documentation](https://docs.daisy.audio/DaisySP/hihat_8h_source/).
- **S12 — DaisySP LICENSE.** Contributor and MIT notices to retain when adapting code. [Official license](https://github.com/daisyaudio/DaisySP/blob/master/LICENSE).
- **S13 — Cook and Scavone STK Shakers documentation.** Stochastic collision-based synthesis. [Official documentation](https://chuck.stanford.edu/doc/reference/ugens-stk.html).
- **S14 — ITU-R BS.1284-2, 2019. General Methods for the Subjective Assessment of Sound Quality.** Comparison methods, attributes and session design. [Standard](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1284-2-201901-I!!PDF-E.pdf).
- **S15 — ITU-R BS.1534-3, 2015. Method for the Subjective Assessment of Intermediate Quality Level of Audio Systems.** MUSHRA context and limitations of applying reference-based methods. [Standard record](https://www.itu.int/rec/R-REC-BS.1534-3-201510-I/en).
- **S16 — ITU-R BS.1770-5, 2023. Algorithms to Measure Audio Programme Loudness and True-Peak Audio Level.** Programme-loudness and reconstructed-peak definitions; not a drum-quality score. [Standard](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-5-202311-I!!PDF-E.pdf).
- **S17 — Davies, Madison, Silva and Gouyon, 2013. The Effect of Microtiming Deviations on the Perception of Groove in Short Rhythms.** Bounded experimental evidence against indiscriminate humanization. [Institutional record](https://repositorio.inesctec.pt/items/38083482-243e-4090-bfa6-735d148ee1ff/full).
- **S18 — Google Magenta, Groove MIDI Dataset.** Provenance, license and small MIDI-only distribution. [Dataset owner](https://magenta.tensorflow.org/datasets/groove).
- **S19 — Google Magenta, Expanded Groove MIDI Dataset.** Electronic-kit re-rendering, split structure, license and size. [Dataset owner](https://magenta.tensorflow.org/datasets/e-gmd).
- **S20 — Gillet and Richard, ENST-Drums.** Original dataset description and research-only terms. [Author page](https://perso.telecom-paristech.fr/grichard/ENST-drums/).
- **S21 — Fraunhofer IDMT, IDMT-SMT-Drums.** Dataset provenance and CC BY-NC-ND terms. [Dataset owner](https://www.idmt.fraunhofer.de/en/publications/datasets/drums.html).
- **S22 — Southall and colleagues, MDB-Drums repository.** Audio and annotation terms. [Official README](https://github.com/CarlSouthall/MDBDrums/blob/master/README.md).
- **S23 — Gui, Gamper, Braun and Emmanouilidou, 2024. Adapting Frechet Audio Distance for Generative Music Evaluation.** Embedding, reference-set and sample-size sensitivity. [Author institution](https://www.microsoft.com/en-us/research/publication/adapting-frechet-audio-distance-for-generative-music-evaluation/).
- **S24 — Shier and colleagues, 2023. Differentiable Modeling of Percussive Audio with Transient and Spectral Synthesis.** Transient/noise/sinusoidal decomposition and an explicit hi-hat counterexample. [Author demonstrations](https://jordieshier.com/projects/differentiable_transient_synthesis/).
- **S25 — Engel, Hantrakul, Gu and Roberts, 2020. DDSP: Differentiable Digital Signal Processing.** Interpretable DSP components integrated with learning. [Paper](https://arxiv.org/abs/2001.04643).
- **S26 — Nistal, Lattner and Richard, 2020. DrumGAN: Synthesis of Drum Sounds With Timbral Feature Conditioning Using Generative Adversarial Networks.** An alternative learned generation architecture. [Paper](https://arxiv.org/abs/2008.12073).
- **S27 — Fontana and colleagues, 2024. A Highly Parametrized Scattering Delay Network Implementation for Interactive Room Auralization.** Source/receiver geometry and room-driven artificial reverb. [DAFx paper](https://www.dafx.de/paper-archive/2024/papers/DAFx24_paper_34.pdf).
- **S28 — EBU Tech 3343, November 2023. Guidelines for Production of Programmes in Accordance with EBU R 128.** Programme versus component levels and production metering. [Guidance](https://tech.ebu.ch/docs/tech/tech3343.pdf).
