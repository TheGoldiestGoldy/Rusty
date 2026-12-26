# Browser drum rack and kit mix · 26 December 2026

Codex · `codex/web-drum-mix` · Homepage sequencer

## 1. What changed

The drums link brings the rack itself into view. The default grid fits the
entire bar, with eight lanes and sixteen pads visible. The grid menu switches
between 1/8, 1/16 and 1/32, starting at 1/8 on phones and touch screens and
1/16 on desktop. Use **all voices** for every lane. The selected pad controls
open on demand on phones, including odd/even step fills and a reset for the
current pad's volume. Desktop Rusty already mixes kit pads through
`drum_mix.rs`.

The sequencer stores hits on a 1/32 grid. The visible resolution does not
move or erase finer hits. A blue edge marks each visible cell that contains
a finer hit. The scheduler retains the original sixteenth-note swing timing.

The eleven browser kits now load with measured pad gains. Pads and steps use
the same gain. Switching kits recalls the level edits for that kit. Double-click
or press Delete on a row volume knob to restore that pad's starting level.

## 2. Browser and audio evidence

At 320×568 the old rack measured 1,817 CSS pixels high before scrolling the
step grid, with 44 px minimum step widths. At the same viewport the revised
default rack measures approximately 547 px high and shows the full bar.

The gain generator measures the shipped MP3s before applying Rusty's
drum-role targets. It uses the decoded samples, K-weighted hit loudness and
the most energetic 100 ms. For example, Boom's snare starts at 94% and
Punch's at 46%. Both land about 3 dB below their respective kicks.
The desktop gain range allows up to 200% to bring up quieter recorded sounds.
A lower web master trim leaves room for simultaneous hits.

## 3. Verification

- `scripts/test-site-mobile.py` checks default viewport fit at 320×568, 390×844,
  667×375, 844×390, 932×430, 768×1024, 1024×600 and 1280×720. It also checks playback, touch,
  mouse painting, grid changes during playback, retained off-grid hits,
  accessibility controls, visible loading failures with the pad controls
  closed and gain reaching the audition source.
- Chromium decoded all 176 assets at 48 kHz. The snare was 2.8–3.1 dB below
  the kick across all kits. The default grooves peaked between −2.2 and
  −1.9 dBFS. A stress render firing all 16 pads together peaked below −1 dBFS
  in each kit. Those peak measurements use the default mix and simulated
  browser output.
- JavaScript, the existing website and manual suites, site effects parity,
  local script tests and repository checks are tracked in the pull request.

## 4. Limits

Loudness measurements give a repeatable starting mix. Room, genre, sample
tails and individual preference affect a finished mix. A compact phone view
starts with wider eighth-note cells. Expanded lanes and finer grids can
take more space. Physical phone and speaker listening
remain open.

## 5. Next priorities

Check the rendered grid and a kit switch on the published homepage at
default zoom. Owner listening remains the final check for mix preference.

## 6. Git state and deliverables

The branch started from `8cca835ad76dee7f517e6e978f275d5e55e953d7`.
The [pull request](https://github.com/TheGoldiestGoldy/Rusty/pull/388) records
the tested revision. The site changes are the rack markup, responsive CSS,
drum sequencer script and generated gain table. The gain generator reads the
existing browser samples. It generates numeric gains and does not embed paths,
credentials or user data.

## 7. Next-agent handoff

The [kit notes](../../site/media/kits/README.md) give the target table and
regeneration command. Use the existing website tests with a local static
server. Compare per-kit gains after substituting any samples and recheck
the 320 px preview with the narrowest recorded kit labels.
