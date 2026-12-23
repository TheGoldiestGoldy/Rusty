# Rusty drum kit creator — alpha.v2

> Absorbed from `skills/create-drum-kit/SKILL.md` in the 2026-12-10 export. Body is unchanged. Read this when generating, auditing or serving a kit. All paths below are relative to `drum-kit/`.

## Settings and menu

Present exactly eight genres when settings are unspecified: **Hip-Hop, Trap, House, Techno, Drum & Bass, Lo-Fi, Rock, Industrial**. Their engine keys are `hip-hop`, `trap`, `house`, `techno`, `drum-and-bass`, `lo-fi`, `rock`, `industrial`.

For an invocation without settings, show one supported interactive menu: eight genre choices, a Natural-to-Machine slider from 0 to 100 (default 50), and Generate Kit. Use actual host controls; never print unsupported UI markup or imply that a static menu generates audio. If those controls are unavailable, use an available choice/question tool or concise numbered choices. Do not require advanced settings. If the user supplied settings, generate directly.

Defaults remain seed 42, two design variations per voice (24 samples), one full-strength strike, mono 44.1 kHz signed 16-bit PCM WAV. Machine 0 is acoustic-inspired synthesis; Machine 100 is electronic synthesis. This is a sound-character macro, not a measured realism percentage.

## Use the bundled implementation

Resolve this skill's installed base directory (the `rusty` skill directory, then `drum-kit/`). The engine is [scripts/synth.py](scripts/synth.py), alongside its required [DSP](scripts/dsp.py), [membrane](scripts/membranes.py), and [metallic](scripts/metallic.py) modules. Keep these files together. Do not modify the installed cache or silently substitute another synthesizer. Cloud-only execution requires reading and materializing all four modules from this skill's resources, preserving the relative paths.

```bash
python3 /absolute/skill/directory/scripts/synth.py --genre rock --machine 15 --seed 42 --variations 2 --output /absolute/fresh/Rusty_Rock_alpha_v2 --zip
```

The runtime uses Python's standard library. The plugin-root `engine/synth.py` remains a compatibility entry point to this implementation. Output directories and ZIPs must be fresh; existing work is never overwritten.

The display release is **alpha.v2**; its strict package/engine version is **0.3.0-alpha.2**. The manifest's engine fingerprint covers all four rendering modules, not just the entry point.

## Advanced articulation and exports

Use advanced controls only when requested or useful for an explicitly layered kit:

- `--variations 1..8`: distinct designed instruments, preserving all earlier variations when more are requested.
- `--velocity-layers 48,88,127`: MIDI strengths, distinct integers 1..127, up to six, including 127 for the fixed preview. Default `127`.
- `--round-robins 1..4`: repeated strikes of the same identity; default 1. Changes excitation/noise without retuning the instrument.
- `--strike-position 0..1`: center to edge; default .35. This is an excitation control, not a measured physical position.
- `--hardness 0..1`: impact hardness; default .5.
- `--diagnostics`: separate all-voice and dynamics audition WAVs.

Count = 12 × design variations × velocity layers × round robins, capped at 1,152 one-shots per request. A 2-variation, 3-strength, 2-repeat kit contains 144 one-shots. Report the actual count.

Full-strength first strikes retain names such as `kick_01.wav`. Other files use names such as `kick_01_v048_r02.wav`. A stable canonical strike calibrates each instrument family; velocity layers and repeated hits are not independently peak-normalized. Velocity changes excitation and level. The manifest records identity parameters, calibration, velocity, repeated-strike index, measurements and hashes.

## Fixed preview

Every kit contains `preview_20s.wav`: exactly 20 seconds, 120 BPM, ten 4/4 bars. Preserve the engine's fixed kick on beats 1/3, snare on 2/4, and closed-hat eighth notes. Event positions and gains are identical for every kit. It uses design variation one, MIDI velocity 127 and repeated strike one. Tails wrap to form a periodic loop. Do not add a one-off intro, fill, extra percussion, or an end fade. This is an original generic backbeat, not a named-song transcription.

Optional `voices_24s.wav` auditions each voice at two-second intervals, with the last crash tapered for that clip; the full crash one-shot remains available. Optional `dynamics_12s.wav` auditions kick, snare and closed hats: four strengths, then four strikes at strength 96. Those diagnostic hits are gated at half-second intervals. Neither replaces the standard preview.

## Verify and deliver

The twelve voices are kick, snare, clap, closed_hat, open_hat, low_tom, mid_tom, high_tom, rim, shaker, perc and crash.

Before reporting success, verify the expected one-shot count, mono 44.1 kHz 16-bit WAVs, exactly 882,000 preview frames, manifest settings/version, source fingerprint and file hashes, and readable ZIP with exactly the declared members. `validate_kit()` and `export_zip()` implement these checks. Do not include arbitrary directory files in the ZIP.

The engine checks final quantized PCM using its named 4x windowed-sinc reconstruction estimator and a -1.5 dB internal gate. The release target is -1 dBTP under independent evaluation. These are engineering policies, not certification or a promise about every converter. Do not claim good sound from numerical export checks alone.

Return the kit ZIP and a separate preview WAV. Save deliverables through the host's supported persistent-file workflow. State genre, character setting, seed, sample count and optional layers briefly. Expose diagnostics when generated. Do not report listening preferences without listening evidence.

## Local player

When the user requests a local interactive player and has authorized the execution environment:

```bash
python3 /absolute/skill/directory/scripts/serve.py --output /absolute/chosen/kit-directory --port 8783 --open
```

Keep the server, engine modules and [assets/creator.html](assets/creator.html) in their relative locations. The server binds to 127.0.0.1. The page supports genre/character selection, advanced articulation/exports, playback and downloads. Playback requires the user's Play action. Reuse verified same-bundle/settings exports. Do not expose the server publicly, change audio devices/volume or claim a hosted ChatGPT audio widget exists.

## Research and scope

For drum synthesis questions or changes, consult [the supplied drum reference](references/drum-character-reference.md), then its [verified corrections](references/verified-corrections.md), and [alpha.v2 implementation notes](references/alpha-v2.md). Keep the original file unchanged. Check primary sources for uncertain claims and inspect the live engine before applying dated observations.

All sounds are generated procedurally without third-party recordings. Modal bodies, head-driven snare residuals, shared hat identity, evolving cymbal residuals and stochastic shaker collisions are physically informed approximations. The electronic metal source uses finite harmonic tables, and nonlinear processing uses filtered oversampling. These features do not establish acoustic realism or listener preference.

The product exports audio files. MIDI grooves, SFZ maps, automatic sampler choke groups, room simulation, learned models and Rusty DAW rack integration are not implemented. Do not present them as current features. The fixed preview and reproducible settings are part of the product contract.

