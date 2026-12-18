# Afterburn project links and playback measurements

18 December 2026 · Rusty media desk (AI-assisted)

## What changed

The project download on the tour links directly to the Linux build instructions. The README press kit links to the PulseAudio playback comparison in [PR #202](https://github.com/TheGoldiestGoldy/Rusty/pull/202).

## Current state

The [session and project ZIP](https://thegoldiestgoldy.github.io/Rusty/#listen) accompany the desktop preview. The installation link is in the sentence that tells visitors how to open the project.

## Verification

Checked the HTML link and README heading together, the existing ZIP and soundtrack paths, and the locked build command for both desktop crates. Compared the six-start counts and median times against the table in PR #202. The first 100 ms comparison and the click-to-stream measurement describe different aspects of playback.

## Limits

The measurements come from one AIR 192|6 setup. They end at the PulseAudio stream monitor. This documentation pass performed no new listening or application tests.

## Next check

After deployment, follow the link beside the project download and verify that it opens the repository’s build section.

## Git and files

Branch `media/afterburn-listener-links`. The presentation changes are in `README.md` and `site/index.html`. This file records their verification.

## Handoff

If the build heading or example project changes, check the tour link alongside it. Keep the stream-monitor boundary with the published figures.
