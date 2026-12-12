# Brief 240 slice 5 timing candidate

## Implementation

- Re-prime the mapped Tonal and Texture stretcher off the callback on speed transitions. Crossfade over 128 frames on the same absolute quantum grid used for playback and export. Keep discarded preroll out of buffers that already contain output.
- Keep saved source anchors intact. Decline mapped render schedules outside 0.25×–2× and surface the existing playback and export diagnostics. Keep the existing fixed-ratio seek, latency compensation and playback range for legacy map-free clips.
- Use the same mapped renderer for continuous playback, export and prepared loop wraps. A wrap gets its own worker-owned state, preserving an in-progress fade. Bound mapped reads at the saved exclusive source endpoint and discard a damaged chunk before promoting either adapter.

## Current state and verification

The resident Arrangement candidate follows the slice-5 map and editor work on PR #145. The intermediate DSP review records the fixed-speed latency and transient level probes. The focused warped-voice suite passed 21 tests, including a prepared jump across a knot and a source-end isolation check. The 48 kHz lossless WAV fixture placed the moved transient at 71,995 (target 72,000) and the stationary transient at 104,026 (target 104,025). The second knot is off the 64-frame grid. Export and paced playback samples matched exactly. Final candidate checks and desktop evidence are tracked in the numbered launch handoff.

## Limits and remaining gates

The owner approved the 2× limit for mapped resident Tonal/Texture and the in-range fixture on 12 December. The fixture retains the timing and amplitude thresholds. The 5-cent pitch row, streamed warp, Beats and owner audition remain open. Obtain independent review and qualify the exact combined tree before integration. Finish this handoff before running the desktop installer.

## Git and handoff

The timing follow-up was prepared on `launch/240-slice5b-timing` from PR #145 head `262a7b2`, using the existing assigned worktree. The earlier investigator's report is retained alongside this report. Use the existing warp parity, legacy ratio seek and paced 16-voice fixtures on the final candidate. Confirm actual PR and install state in the numbered brief.
