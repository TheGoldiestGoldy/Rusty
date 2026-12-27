# Afterburn piano and timing · 26 December 2026

## 1. What changed

The homepage film cuts away from the clip placement earlier and advances the
breakbeat recording to avoid a held moment. Its piano feature uses the Dark
Piano factory preset, compressor and stereo hall. The build-up hi-hats at
31–32.73 seconds are removed. The original mix and editable project remain available.

## 2. Source and observations

The editable Afterburn session was copied before changing the PNO-1 preset and
muting the early Tick notes. The new piano and backing were exported separately
through Rusty. The piano-roll view replaces the former Concert Piano picture.
A fade brings the original film mix back after the break. The later master
Utility and COMP automation is retained from the previous film mix.

## 3. Verification

Both MP4s decode and have 60 seconds and 1,800 frames. The film mix is
−11.9 LUFS with a measured −1.6 dB true peak. The decoded stereo mix matches
the previous film before 26 seconds and from 38 seconds onwards. The browser
site checks passed. English captions remain available.

The reviewed media asset is `site/media/afterburn-film.mp4`, SHA-256
`d1fb9bc37f48358f7fdef9e1892946ef541e32220ad7c263a6c5380bea26d8ca`.
The film asset was added in commit `0c0db277a9181aa28dda2b305e43aefbed108a70`. The previous film remains in the repository at base commit `74b85574709a72dfa1f0399c8c124aece5395811`.
The reviewer independently checked the media hash, audio packets, preset
parameters, note removal and local test logs. Playback and caption cues for
both videos were verified in Chromium at 1366×800. The local handoff retains
the private working paths and verification logs.

## 4. Limits

Headphone and physical speaker listening are owner acceptance steps. Piano and
timing choices have not been accepted by the owner yet.

## 5. Next priorities

Verify the published video and hear the piano transition on the intended speakers.

## 6. Git state and deliverables

The PR records the tested commit. Working film files and a disposable project copy
are retained locally. Only the film changes on the website.

## 7. Next-agent handoff

The private local handoff records the editable project, film scripts and
render paths. The original source and recordings remain in place. Verify audio
and captions on the live site after deployment.
