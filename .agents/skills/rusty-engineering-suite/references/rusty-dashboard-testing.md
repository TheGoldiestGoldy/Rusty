# Dashboard and visualization testing

Validate Rusty progress charts, dashboard calculations, accessibility, rendering and interactions.

## Workflow
1. Define fixtures with known weighted totals, fractional gains, no-change sessions, duplicate and out-of-order events, missing weights and blocked/unknown tasks. Test raw precision separately from display rounding.
2. Verify event deduplication, chronological/session attribution, previous/current values and percentage-point deltas. Cross-check chart labels, scales, tooltip values and exports against fixture data.
3. Test loading, stale, empty and error states; keyboard navigation, accessible labels, contrast and non-color session cues. Test compact layout at 50% zoom and representative viewport sizes.
4. Use targeted screenshot regression for stable layouts and semantic tests for calculations. Do not require pixel identity across different fonts/platforms without justification.
5. Report fixture expectations, commands, actual results and failures with reproductions. Never substitute demo data for actual project metrics.
