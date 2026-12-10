# Launch 260 — Complete Arrangement editing and navigation

**Date:** 10 December 2026 · **Branch:** `launch/260-arrangement-editing` · **Base:** `fd0a5fce53bd` (PR #104/#105/#106 merged and installed) · **PR:** #107 · **Candidate:** `7243413`

## What I implemented

- **Markers.** `Project.markers: Vec<Marker { id, at, name, color }>` with optional serde defaults. The Arrangement has a marker strip under the ruler: `M` adds at the playhead, click jumps, double-click renames, `,`/`.` step strictly previous/next, and the ruler/marker menus set a loop between the surrounding marker pair. A rejected pair leaves the loop untouched.
- **Insert / delete time.** Shift-drag on the ruler selects a tick range; the ruler menu offers Insert silence and Delete time. One transaction shifts or splits clips, automation points, tempo points, markers, the loop and the punch bracket across every track. Clips crossing a boundary are split through the existing split command, preserving source offsets, MIDI notes and controllers; ids survive except the intentional split part. Frozen tracks reject before any mutation.
- **Crossfades.** Overlapping audio clips on a track get an equal-power sin/cos lane mix (or linear), applied in the existing clip lane with no new node. A draggable handle shortens the fade; it ends at the overlap's end. Correlated material sums to the documented +3 dB at the midpoint.
- **Consolidate.** Audio renders only the selected lane clips through the existing offline track path with the channel chain stripped, then replaces the selection with one clip over the exact tick range; source media is untouched. MIDI merges notes and controllers over the exact combined range.
- **Navigation and colour.** `Z` zooms to fit, `Shift+Z` zooms to the selected clips, a FOLLOW toggle scrolls with the playhead, and a compact overview strip shows the song, loop and visible window. Clips follow the track colour unless a per-clip override is chosen.

Files: `daw-core/src/{model,time}.rs`, `daw-engine/src/graph.rs` (+ streamed clip placement), `daw-ui/src/{studio,studio_views,studio_editing,studio_clip_management,studio_track_print,studio_media,ember_grid}.rs`, plus test fixtures and examples updated for the new optional fields.

## Current state

The candidate builds and runs headless tests. No screenshots were captured for this report; the marker strip, crossfade X/handle, overview strip and colour menu are drawn in the existing Arrangement surface.

## Verification

- `cargo fmt --all -- --check`, strict Clippy `-D warnings`, `git diff --check`: pass on `3374aad`.
- Locked workspace under Xvfb: **1,082 passed, 0 failed, 36 ignored**.
- Release `rt_no_alloc`: **55 passed**, including a new overlap-crossfade callback-allocation guard.
- Python script tests: 25/25. License compliance and third-party notices: pass.
- New focused tests cover old-project marker round trip, marker navigation/loops, tempo insert/delete, equal-power/linear/shorter crossfades, insert/delete across tracks with one-step undo, frozen rejection, MIDI consolidate exact range, controller edge preservation, audio consolidate exact length and zoom bounds.
- Owner listening, a saved-project UI pass and physical/hardware behaviour remain unverified.

## Known issues and limitations

- Crossfade display length uses the opening tempo for its pixels-per-tick estimate; playback uses the exact tempo map.
- Insert/delete assumes the existing split command cannot fail for a real clip; validation covers frozen tracks and overflow but not a hypothetical split failure mid-transaction.
- Consolidate requires a saved project (the existing offline render path writes beside the project).
- No new schema version: the fields are optional serde defaults, matching the accepted 180 meter/tempo additions. Old projects omit them.

## Review and remaining work

Gitar reviewed the exact head independently. Its first pass requested three changes: opt-in crossfades for legacy overlaps, a frozen-track guard before audio consolidate, and MIDI consolidate window/groove handling. All three are fixed and covered by new tests; the follow-up review approved and left one controller-edge suggestion, now also fixed. Hosted CI passed on the unchanged prior head after a VST3 editor attach timeout was rerun; the final head is waiting for its CI pass. Merge, merged-main install with matching worker/checksums, normal-launcher smoke and owner listening remain. The bounded next milestone after acceptance is 260-2A.

## Git and files

Committed on `launch/260-arrangement-editing`; pushed; PR #107. Test/evidence logs: `/home/johnny/Desktop/Rustie-launch-plan/final-optimized-manual-launch-2026-12-10/evidence/260-3374aad`. Storage after gates: 27.81 GB / 60 GB.
