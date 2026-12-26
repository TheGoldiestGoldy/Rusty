# Website drum kit sources

Boom, Punch, Tight, Dust and Steel are the existing Rusty native factory renders.
Studio Rock, Tape Room, Dry Break and Live House are original acoustic-inspired
synthesis from the Rusty Drum Kit Creator alpha.v2. Each website kit has 16 mono
MP3 one-shots. The four additions are browser demo assets.

The creator's engine version is `0.3.0-alpha.2`, with engine SHA-256
`4e19b2a89867ed74ea1e4e5dbdebbacbf688b5a6c7a547f510f99206a75f8eeb`.
Use the following settings with the installed Rusty skill's
`drum-kit/scripts/synth.py`.

| Kit | Genre | Machine | Seed |
| --- | --- | ---: | ---: |
| Studio Rock | rock | 8 | 421 |
| Tape Room | lo-fi | 14 | 668 |
| Dry Break | hip-hop | 11 | 731 |
| Live House | house | 18 | 986 |

Render with `--genre GENRE --machine MACHINE --seed SEED --variations 2 --output FRESH_DIR`.
Use variation 01 for matching voices. The rack's alternate slots use
`snare_02` (snare B), `closed_hat_02` (pedal hat), `perc_01` (cowbell),
`perc_02` (conga) and `crash_02` (ride). These are synthesized sound substitutes
for the corresponding rack slots. Encode the WAV files using
`ffmpeg -i INPUT.wav -c:a libmp3lame -b:a 96k OUTPUT.mp3`.

## Recorded browser kits

The dropdown's recorded kits use stereo one-shots from two CC0 libraries.
The per-kit credits list the pinned source, recording used for each pad, and
its browser encoding settings.

- [Big Rusty Drums](big-rusty-drums-kit/ATTRIBUTION.md) by Karoryfer Samples.
- [Virtuosity Drums](virtuosity-drums-kit/ATTRIBUTION.md) by Versilian Studios and Karoryfer Samples, played by Austin McMahon.

## Starting mix

The browser sets pad gain from the MP3 shipped for each pad. After replacing a
kit sample, regenerate and commit the gain table with
`python3 scripts/measure-site-drums.py > site/drum-levels.js` (FFmpeg required).

The generator measures the loudest 100 ms of each hit with BS.1770 K-weighting,
matching the method in Rusty's desktop drum mixer. Its targets describe the
measured hit relative to the kick. The pad percentage is a linear gain
calculated separately for every sample. The kick and snare anchor together
before individual pad peak and gain limits are applied.

| Sound | Starting target relative to kick |
| --- | ---: |
| Kick | 0 dB |
| Snare | −3 dB |
| Alternate snare, recorded rimshot and stickshot, toms | −5 dB |
| Synthesized clap | −6 dB |
| Crash, stack, sizzle, conga | −8 dB |
| Synthesized rim, sidestick, cross-stick | −10 dB |
| Open hi-hat | −12 dB |
| Ride, ride bell, flat ride, cowbell | −13 dB |
| Closed hi-hat | −14 dB |
| Pedal hat, synthesized shaker | −17 dB |

The notes describe the sound of each asset. The recorded kits also use
familiar rack slots for different sounds. Big Rusty's conga slot is a floor
tom at −5 dB. Virtuosity's conga slot is a flat ride at −13 dB. Their clap
slots play rimshot and stickshot at −5 dB, and their shaker slots play stack
and sizzle at −8 dB.

These targets follow the native Rusty presets. The recordings and genres
determine how far to turn each individual pad up or down. [Avid's drum mixing
guide](https://www.avid.com/pro-tools/learn/mixing-drums) anchors the mix on kick
and snare, then brings the supporting elements into balance.
[Sound On Sound's drum miking guide](https://www.soundonsound.com/techniques/practical-drum-kit-miking-part-2)
describes the kick and snare as the main elements and explains the large
difference between a drum hit's peak and average level.
