# Afterburn on the Rusty homepage

Codex · 18 December 2026 · Website change

## What changed

The [homepage](../../site/index.html) opens with the one-minute Afterburn film. Below the sequencer, a separate recording follows the same piece through Arrangement, Mixer, the piano roll, the drum sequencer and the bass clip. Six buttons seek by bar at 176 bpm. Starting another player, the sequencer or a drum pad pauses the previous player. Starting a video or instrument preview also cancels active and pending drum hits. Chapter controls appear only after JavaScript connects them. The project includes the piano and drum MIDI, six audio tracks, drum hits and credits. The manual landing page and press kit point to the same song. Earlier media remain available at their previous URLs.

## Current view

[Film title frame](../../site/media/afterburn-film.jpg) · [Running Rusty session](../../site/media/afterburn-session.jpg)

The film poster doubles as the play target. Both players use native controls during playback. Neither video starts automatically. The site uses the existing Ember/Grid colours and type. For the website rubric, live position, shallow navigation and palette scored 2 each. Copy scored 1 for multiword labels. Device-specific criteria do not apply.

## Verification

- Ran `node --check site/site.js`, `node --check site/drums.js`, `python3 scripts/check-license-compliance.py` and `python3 -m unittest discover -s scripts/tests`. All passed, including 25 fixture tests.
- Ran `python scripts/test-site-mobile.py` with Playwright and Chromium. Five viewport sizes, existing drum interactions, both videos, six section seeks, mutual exclusion and the download passed. The loopback test adapts Python HTTP server responses to support the byte ranges used by Pages. Repeated the playback checks with a separate range server and no interception. Keyboard playback, replay after the end and native controls with scripting disabled also passed.
- Reproduced an overlapping pad, a delayed drum hit after starting a video and six inactive chapter buttons without JavaScript. Repeated the checks after the fix with the sample decoder held and released during playback, a loaded crash pad and a step tap. The delayed hit stayed silent, the live pad stopped when the film resumed and the step paused the film. Reproduced the same issue on kit changes and verified both cached and pending kits, including a change during pattern playback. With scripting off, both native players remained and the chapter buttons were hidden.
- Verified 1,800 frames and 60 seconds per film with ffprobe. The two AAC streams have identical SHA-256 digests. The main capture was aligned against the recorded playhead. Extracted the ZIP and ran `rusty --check-project Afterburn.rusty` from its project folder. Rusty reported 8 tracks, 74 Arrangement clips, 74 Session slots and 58 decoded audio clips. The archive also includes eight drum hits. All project files match their originals.

## Limits

Local browser checks use emulated mobile viewports. No physical phone, loudspeaker or latency test was performed. Seeking needs a server that supports byte ranges. The Rust application is unchanged.

## Next checks

Check the live player, chapter seeks and download hashes after Pages publishes the merge.

## Git and files

Branch `codex/afterburn-home`. The pull request contains this report, the six `site/media/afterburn*` assets, the content registry, README, homepage, manual landing page, site styling, playback and drum scripts, and the browser test. The project was checked for local absolute paths. No application or installation changes.

## For the next editor

Keep the session recording and the film on the same audio master. If the tempo changes, update the bar conversion in site.js, the cue labels and the corresponding test together. Keep the Media and Credits folders beside the project file.
