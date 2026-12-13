# Narrow transport clock and toolbar labels

## Implementation

The transport measures the musical position and elapsed-time glyphs. When they exceed the available width it stacks them, preserving both readouts. Minutes, seconds and hundredths come from the same integer frame count. The five toolbar menu titles, editable project name and unselected Session overdub label use the Session Performance colour, EG_EMBER. Boxed controls retain their existing styling.

## Running preview

[1280-pixel Session transport during playback](2026-12-13-narrow-clock.png). The local preview executable is target/clock-preview/rusty with its companion worker in the same folder.

## Verification

The optimized daw-ui build, cargo fmt check and git diff whitespace check passed. All 31 track_lane_context_tests passed, including readout bounds and separation at 1024, 1280, 1460 and 1640 points with long bar, beat and elapsed-minute values. Two captures of the final 1280 × 800 window during playback showed the clock advancing from 00:02.61 to 00:03.88. The Save and track-add button text retained its previous colour.

## Limitations and delivery

UI-only local preview. Full workspace CI and owner acceptance are pending. The desktop launcher still opens the previously installed version. No release or installation was performed.

## Git and handoff

The uncommitted changes are on codex/narrow-clock-labels at base 4b0a65c0e412. The affected source files are studio_views.rs, studio_plugins_menu.rs and studio_session.rs in crates/daw-ui/src. The shared build target was ~/.cache/rusty-build/target. Storage was 39.64 GB at pickup and 39.74 GB after the final build. Review the narrow screenshot or launch the preview before integrating.
