# Full 1/16 bar on phones · 26 December 2026

## 1. What changed

On phones, the sequencer fits all 16 sixteenth-note steps of a 4/4 bar across
the rack. Phones still start at 1/8. The 1/32 grid keeps its wider touch targets.

## 2. Browser evidence

The 320×568 browser fixture showed horizontal overflow at 1/16 before the
fix. The revised grid uses the available width after the voice labels.

## 3. Verification

The browser regression switches from 1/32 to 1/16, verifies that the timeline
fits, and taps the last step twice without scrolling. It also checks that
1/8 is the initial resolution on touch devices and a finer hit survives
resolution changes. The pull request records the other checks.

## 4. Limits

At 320 CSS pixels, the sixteenth-note tiles are narrower than the 1/8 tiles.
Long meters such as 7/4 can still scroll. Physical phone testing remains open.

## 5. Next priorities

Check the deployed 4/4 rack at 1/16 with the same browser fixtures.

## 6. Git state and deliverables

The patch updates the homepage stylesheet, its cache key, the browser suite
and the changelog. It contains no local data, credentials or samples.

## 7. Next-agent handoff

Run `scripts/test-site-mobile.py` against the website. Retain the 320×568
fixture and test the rightmost cell using viewport coordinates.
