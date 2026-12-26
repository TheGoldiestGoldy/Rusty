# Afterburn control sound · 26 December 2026

Codex · `codex/afterburn-audio-sync` · Film audio

## 1. What changed

The [homepage film](../../site/media/afterburn-film.mp4) now lets listeners hear the pan and compression as the knobs move. The other changes are this report and a changelog entry. The downloadable project and session replay keep their original audio.

## 2. What the film shows and plays

I read the pan and threshold values from the original capture at 30 frames per second. In a copy of Afterburn I automated the two master inserts in Rusty. Utility goes from center to full right, full left and 59% right. COMP goes from −15 to −56 dB and back. The project keeps its original ratio, attack, release, makeup gain and limiter.

I exported the master in Rusty, matched the film’s sample rate and trim, then faded back to the original mix over 70 ms at the end of the shot. I copied the video stream and replaced 121 of 2,814 AAC packets.

## 3. Verification

- The previous film failed the pan test. In the new film the left channel falls below −100 dBFS at 38.55–38.71 seconds and the right channel does the same at 39.01–39.27 seconds. During 40.33–40.51 seconds, the right channel measures −23.7 dBFS RMS, down from −11.0 in the previous cut.
- Compared compressed video packets, timestamps and decoded stereo samples against the previous MP4. All 1,800 video frames match. The first changed sample occurs at 38.2933 seconds and the last at 40.8960 seconds. Both fall inside frames 1145–1226, counting from zero.
- FFmpeg measured −11.8 LUFS integrated and −1.5 dB true peak. A browser check tapped the video element with a Web Audio channel splitter and measured the pan, compression and return to center.
- Formatting, Clippy, 91 script tests, layout, license and notices checks passed. This change touches no Rust source. The PR records the remaining checks.

## 4. Limitations

The curves interpolate between displayed values. Browser measurement used silent device output. Physical listening and phone checks remain open. No app installation or release build was needed for this media edit.

## 5. Next priorities

Compare the public MP4 with the reviewed file after deployment. Check the move in headphones and the return to full level on a phone.

## 6. Git state and deliverables

Base `8e8af7bccdd5b1ee0324de1fca3f1ab21621137d`. The pull request records the commit. The MP4 has SHA-256 `fcf944afd482e3780871fc271932db3e77c05eae1010a6feb2ddf55b5d55ab86`. Its metadata contains the title, film description and encoder information. The working project and intermediate renders stay local.

## 7. Next-agent handoff

For a repeat check, extract each revision with `git show REV:site/media/afterburn-film.mp4`. Compare video hashes with `ffmpeg -v error -i FILE -map 0:v:0 -c copy -f hash -`. Decode audio with `ffmpeg -v error -i FILE -vn -f f32le -` and compare pairs of floats at 48 kHz. Outside the shot, stereo samples before index 1,832,000 and from index 1,963,200 onward must match exactly.
