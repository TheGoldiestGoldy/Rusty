# Website groove library · 26 December 2026

## 1. What changed

The website drum rack draws from 180 one-bar grooves. There are 20 in 4/4
and 16 in every other meter. Each meter shuffles through its own pool before
repeating a pattern. The opening pattern counts towards that shuffle.
Groove shows the loaded name and skips a groove restored by Undo while it is
on the grid. Undo restores the prior pattern and its name. Changing meter keeps the current edits until Groove
loads a bar for the new meter.

Space starts and stops playback when the rack has focus or the pointer is
over it. Space also plays from the tempo, swing and volume controls. Buttons
and selectors keep their usual actions. Enter now edits a focused step. A held Space press triggers only one transport action.

| Meter | Groove sources and emphasis |
| --- | --- |
| 2/4 | Marches, polka, samba and baião. [Edú Ribeiro on Brazilian rhythms](https://podcasts.apple.com/ch/podcast/exploring-brazilian-rhythms-edu-ribeiro-2-minute-jazz/id307243677?i=1000446938179) |
| 3/4 | Ballroom, country and jazz waltzes, with rock and soul variations. [Learn Jazz Standards on waltz time](https://www.learnjazzstandards.com/blog/time-signatures/) |
| 4/4 | Pop, rock, soul, funk, house, techno, hip-hop, drum and bass, reggae, metal, jazz and more. [Drumeo beat families](https://www.drumeo.com/beat/?p=24956) |
| 5/4 and 7/4 | Odd-meter jazz, fusion, progressive rock and metal, with several ways to group the quarter notes. [Library of Congress on jazz in 5/4](https://blogs.loc.gov/nls-music-notes/2020/05/song-stories-time-out-for-take-five/), [Premier Guitar on odd meters in prog](https://www.premierguitar.com/obsessive-progressive-get-a-grip-on-odd-meter-time-signatures) |
| 3/8 | Quick triple dance, chamber and folk percussion, with jazz and electronic variations. [Würzburg University of Music on 3/8 dances](https://hfm-wuerzburg.de/admin/VAM/Tempi-barocktaenze.pdf#page=2) |
| 5/8 and 7/8 | Additive Balkan and Anatolian dance feels, plus prog and fusion. [Cedille's Balkan Project notes](https://www.cedillerecords.org/albums/the-balkan-project/), [Premier Guitar on prog](https://www.premierguitar.com/obsessive-progressive-get-a-grip-on-odd-meter-time-signatures) |
| 6/8 | Blues, R&B, gospel, jazz, jig and Afro-Cuban feels. Slow blues puts kick on eighth note 1 and snare on eighth note 4. [LANDR on the 6/8 backbeat](https://blog.landr.com/backbeat/), [Irish music research on jigs](https://link.springer.com/article/10.1007/s00799-019-00267-2) |
| 9/8 | Irish slip-jig feel in 3+3+3 and additive Balkan feels such as 2+2+2+3. [Irish music research on slip jigs](https://link.springer.com/article/10.1007/s00799-019-00267-2), [Cedille's Balkan Project notes](https://www.cedillerecords.org/albums/the-balkan-project/) |
| 12/8 | Blues and R&B shuffles, gospel, jazz, compound Afro-Cuban feels and a folk slide feel. [Drumeo on 12/8](https://www.drumeo.com/beat/?p=24956) |

## 2. Browser evidence

Chromium on 320×568 showed all six eighth-note steps of the slow blues bar,
with the kick at 1 and snare at 4. At 1280×900, the default 1/16 grid showed
the same two hits at steps 1 and 7. Both renders showed the loaded name and
fit within the viewport. Local QA captures are `slow-blues-320.png` and
`slow-blues-1280.png`.

## 3. Verification

- Reproduced both regressions against the original website in Chromium.
- The mobile browser suite drew the full pool in every meter. It checked
  distinct patterns on the default eight lanes at 1/8, shuffle boundaries, the 6/8
  backbeat, Undo, and Space activation with focus, sliders, hover and key repeat.
  All eight viewport sizes passed, including the 1/16 phone fit regression.
- The effects suite passed. Axe found no new WCAG A/AA violations on the
  homepage or manual at desktop and mobile widths. It reported nine known
  desktop pad-name exceptions.
- JavaScript syntax, site DSP fixtures, 92 script unit tests, source layout,
  license compliance and whitespace checks passed.
- Native inputs match the base. At local verification, two other suites
  held or were queued for the shared native lock. The storage gate then rose
  above 70 GB. Native workspace, Clippy and release tests remain for hosted
  checks on this website-only revision.

## 4. Limits

The patterns are original drum-kit sketches informed by each style's meter
and accents. They use the rack's existing grid, tempo, swing and kit.
Physical phone and owner listening acceptance are open.

## 5. Next priorities

Check the reviewed draft PR's hosted browser and Rust jobs. Verify the
public pattern count and keyboard behavior after the authorized Pages deploy.

## 6. Git state and deliverables

Branch `codex/web-groove-library` starts from `651561c9c2acc17b3577b7059b74dd543a13f403`.
The patch includes the groove data, sequencer UI and keyboard handling,
browser coverage and changelog. It adds no sample, new dependency or
private account or workspace data.

## 7. Resume handoff

Open the website rack at `/#play`. Select 6/8 and press Groove through one
shuffle to find slow blues. Check the kick at 1 and snare at 4 in 1/8, then
switch to 1/16 and check the same snare at step 7. Focus a step and toggle
playback with Space. Edit the same step with Enter. Repeat on the tested
commit using `scripts/test-site-mobile.py` and follow the private-review
gate before any branch push.
