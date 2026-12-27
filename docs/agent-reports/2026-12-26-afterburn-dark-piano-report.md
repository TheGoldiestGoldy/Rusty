# Afterburn piano and timing · 26 December 2026

## 1. What changed

The homepage film cuts away from the clip placement earlier and advances the
breakbeat recording to avoid a held moment. Its piano feature uses the Dark
Piano factory preset, compressor and stereo hall. The build-up hi-hats at
31–32.73 seconds are removed. The original film and project remain available.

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
The tested film commit is `0d672ff2090dcdf5cfc5bc0b3b5a5c1e39f9b08e`.
The local QA folder is
`/home/johnny/Documents/ChatGPT/Rusty/Rusty Film/edit-v7/qa/`. Its
`audio-verify.log`, `probe.log`, `workspace.log` and `rt.log` record packet,
frame and Rust checks. From the parent edit-v7 folder, `bash browser.sh`
tested the website in Chromium at five viewport sizes, including playback and
captions for both 60-second videos. `qa/browser-all.log` records its pass.

## 4. Limits

Headphone and physical speaker listening are owner acceptance steps. Piano and
timing choices have not been accepted by the owner yet.

## 5. Next priorities

Verify the published video and hear the piano transition on the intended speakers.

## 6. Git state and deliverables

The PR records the tested commit. Working film files and a disposable project copy
are retained locally. Only the film changes on the website.

## 7. Next-agent handoff

The local edit source is `/home/johnny/Documents/ChatGPT/Rusty/Rusty Film/edit-v7/`.
It contains `film.py`, `world.py`, `printfilm.py`, `piano.py`, `remix.py`,
`splice.py`, `score.wav`, `film.m4a` and a disposable project at
`source/Afterburn/Afterburn.rusty`. The full 1080p and corrected 4K videos
are in its parent folder as `Rusty - Afterburn v7 - 1080p.mp4` and
`Rusty - Afterburn v7 - 4K corrected.mp4`. The README lists their dependencies
on earlier edit folders. Keep the original project and recordings. Verify
audio and captions on the live site after deployment.
