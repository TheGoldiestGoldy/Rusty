# Alpha.v2 engineering notes

Display release: alpha.v2. Semantic package/engine version: 0.3.0-alpha.2. Predecessor: 0.2.1. Read the original drum-character reference and its verified corrections alongside these notes. The original source document is preserved unchanged.

## Implementation map

- `scripts/synth.py`: public float/PCM interfaces, fixed preview, layered export, family calibration, manifest and ZIP validation.
- `scripts/membranes.py`: kick, snare, toms, rim, percussion and clap; stable identity, excitation controls and head-driven wire residual.
- `scripts/metallic.py`: shared hat identity, evolving cymbal residual, finite harmonic electronic source and collision shaker.
- `scripts/dsp.py`: filtered oversampling, dry shaping bypass, subsonic DC removal, final tapers, reconstruction estimate and TPDF quantization.
- `scripts/serve.py` and `assets/creator.html`: local-only generation, advanced controls, auditions, exact file allowlists and verified cache.

All rendering code is original procedural implementation using Python's standard library. No external recordings, learned weights, GPU, sample corpus or external runtime dependency were added.

## Model decisions

Kick/toms use a shared integrated phase and stable body tuning across the character control. Their pitch excursion, excitation and decay relationships morph. Snare body modes drive a smoothed wire-energy estimate; the coloured residual depends on that envelope. The wire model remains an approximation, with an internal ablation switch for causal comparison.

Open/closed hats share mode and electronic oscillator frequencies for each instrument identity. Contact and decay differ by articulation. Crash combines modes with separate residual bands and an evolving upper-band contribution; no universal spectral-centroid target is enforced. Electronic metal uses finite odd-harmonic wavetables capped at 14.5 kHz with interpolated lookup. Shakers use decaying motion energy to drive stochastic collisions.

Identity randomness is separate from hit randomness. Adding another design or repeated strike leaves earlier outputs unchanged. Velocity affects timbre and global amplitude; hardness and strike position affect excitation. A design variation can change an instrument, while a repeated strike preserves its body frequencies.

## Headroom and calibration

The prior engine normalized every hit to a stored-sample peak of 0.88, leaving substantial reconstructed overshoots in the audited set. Alpha.v2 uses a canonical full-velocity first strike to establish one gain for each instrument family, with per-voice targets and a fixed reserve. All velocity layers and repeated strikes share that gain. The calibration is independent of requested export counts.

The original plan preferred an adaptive shared kit attenuation. That conflicts with the requirement that adding variations preserve earlier sample bytes. Alpha.v2 resolves the conflict with stable family calibration and fixed reserve. Every final quantized sample is checked; an out-of-policy hit causes a clear error rather than clipping or independent layer normalization. A later policy change must retain this tradeoff explicitly.

The release target is -1 dBTP under independent evaluation. The internal implementation uses a named 4x, 32-tap-per-phase, Blackman-windowed sinc estimate and a -1.5 dB gate. It scans stored samples and interpolated positions with zero boundary extension. Absolute FIR bounds skip only blocks/contributions that cannot exceed the current peak. This is not a certified BS.1770 meter. Independent release checks compare SciPy reconstruction and selected FFmpeg true-peak reports.

Float processing removes subsonic DC at 5 Hz. The colour stage uses 2x interpolation and low-pass decimation, or 4x at higher drive. Its half-band filters also introduce high-band roll-off; this is a measured tradeoff, not a free increase in quality. Diagnostic scalar shape amount zero is a true bypass. Final TPDF dither is deterministic and does not add noise to exact silence or endpoints. Short fades address endpoint discontinuities without proving inaudible clicks in every case.

## Audition and export contracts

The standard pattern remains exactly twenty seconds: ten bit-identical circular bars at 120 BPM. Literal events and gains are unchanged. No timing humanization, fills, extra percussion or preview postmix normalization was added.

Optional diagnostic clips are separate. The all-voice clip presents the twelve manifest voices at two-second intervals; the last crash is tapered to fit the 24-second audition. Full crash audio remains in the one-shot. The dynamics clip presents four strengths followed by four same-strength repeated strikes for kick, snare and closed hats; tails are gated at half-second intervals for that diagnostic only.

Every manifest covers exact files, settings, all rendering source hashes, identity descriptions, calibration, velocity and repeated-strike indices, measurements and file digests. Source changes during rendering abort the export. Default names, count and WAV format remain compatible. Additional layers have explicit suffixes. ZIPs contain only manifest-listed members and use deterministic ordering/timestamps. Existing output paths are preserved.

The local player validates cache contents and keys them by complete rendering-source fingerprint and canonical settings. It accepts only bounded controls, binds to localhost and rejects nonlocal host/cross-origin requests. Files are served through an explicit allowlist with byte-range support. These are local workflow protections, not an external server deployment.

## Evidence and limits

Engineering validation and listening preference are distinct. The independent release report records the tested seeds/settings and actual results. Physically informed components, unique hashes, rising spectral centroid or reduced alias components do not establish acoustic realism or musical superiority.

No listening panel or preference win is claimed for alpha.v2. The release is an inspectable alpha candidate with comparison audio. No MIDI/SFZ map, DAW rack integration, automatic sampler choke groups, convolution room, machine-learning model or third-party sample library is included.

## Primary technical references

See the complete bibliography in `research-and-execution-plan.md` for all 28 sources. The implementation uses concepts, not copied source from these publications.

- Daniel Russell, Penn State: circular membrane modes and radiation. https://www.acs.psu.edu/drussell/demos/membranecircle/circle.html
- Avanzini and Marogna, modular physically based drum modelling. https://avanzini.di.unimi.it/downloads/publications/avanzini_taslp10.pdf
- Avanzini and Rocchesso, impact/contact modelling. https://avanzini.di.unimi.it/downloads/publications/avanzini_smc04_finalsub.pdf
- Chaigne, Touze and Thomas, nonlinear cymbal/gong behavior. https://perso.ensta.fr/~touze/PDF/ChaosGong.pdf
- Skare and Abel, cymbal synthesis. https://www.dafx.de/paper-archive/2019/DAFx2019_paper_48.pdf
- Werner and colleagues, circuit-informed bass drum. https://www.dafx.de/paper-archive/2014/dafx14_kurt_james_werner_a_physically_informed,_ci.pdf
- Werner and colleagues, circuit-informed cymbal. https://pure.qub.ac.uk/files/125044847/tr_808_cymbal_a_physically_informed_circuit_bendable_digital.pdf
- STK shaker model documentation. https://chuck.stanford.edu/doc/reference/ugens-stk.html
- ITU BS.1770-5, loudness and true-peak measurement. https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-5-202311-I!!PDF-E.pdf
- ITU BS.1284-2, subjective sound-quality assessment. https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1284-2-201901-I!!PDF-E.pdf
