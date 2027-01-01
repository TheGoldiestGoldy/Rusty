# Rusty Agent Report: 1 January 2027 / JACK and ALSA say what happened

> **Status:** Implemented. Real hardware and listening are not tested.
> **Workspace:** `~/checkouts/n2-outputs`, branch `claude/n2-jack-alsa-words`, base `9a7effa337ec`
> **Agent and date:** N2Writer, 2027-01-01

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| First Play after a cable pull | `studio_output.rs`, `studio_audio_health.rs`, `studio.rs`, `studio_instruments.rs`, `driver.rs` | A stopped JACK stream is reused only if its links still exist. Play already reads the server's graph for the sample rate and passes it on. If the port was replaced, Play opens a new stream and restores the earlier links once. A stream that never had a port is opened again too, because only a new stream links itself. | Working |
| Why JACK stopped | `health.rs`, `driver_devices.rs`, `studio_loss_notice.rs`, `studio_audio_health.rs` | The stream keeps its reason: link lost, rate changed, server stopped. The notice names the program that left and counts losses of the same one within 30 seconds of each other. From the second on it names the ways out. The log line has the reason too. | Working |
| Who has the card | `alsa_reserve.rs`, `driver.rs` | A busy card names the program that plays on it, read from `/proc/asound`. The log also gets how the request for the card ended. | Working |
| Before the click | `studio_views.rs`, `studio_settings.rs`, `studio_audio_health.rs`, `studio_menu.rs` | The OUTPUT menu, the driver keys and the ALSA output list say that other programs go silent. | Working |

Decisions:

- **The line stands in the OUTPUT menu and under the driver keys only when the saved ALSA output is a card.** ALSA's own default goes through the sound server and silences nothing, so the line would be untrue there.
- **"choose pulseaudio in OUTPUT", not "choose PULSE".** The row to click is called "pulseaudio · buffered". PULSE is only on the closed box.
- **No automatic relinking.** A port that keeps closing would give a gap every few seconds and look as if it worked. Only Play opens a new stream.
- **A port that is still away** does not cause a new stream. The stopped one is used, and within half a second Rusty says what is missing.
- **A program is named only if exactly one plays on the card.** Otherwise the message says "another program".

## 2. Current state and real screenshots

Release build `ad7a4b243bee` on a private display with a private PipeWire, PulseAudio and message bus.

![What Rusty says: a link lost once, three times, back again, a stopped server, a changed rate, a busy card](jack-alsa-words/messages.png)

![The OUTPUT menu in a window of 980 x 640](jack-alsa-words/output-menu.png)

![Settings, the driver keys](jack-alsa-words/settings.png)

Design rubric, rows that apply to a status line and a menu: live readout 2, one-frame response 2, shallow navigation 2, at rest 2, no fuzz 2, palette 2, type and copy 2, performance 2. 16 of 16.

## 3. Verification

Every new test was seen failing on the earlier behaviour: 5 in `daw-engine`, 9 in `daw-ui`. Two faults were found only in the running app and then got a check that failed first: the menu cut off its last row, and the refusal of an early Play stayed after the output was back (that one was seen failing in the app).

| Check | Procedure | Observed result |
| --- | --- | --- |
| Cable pull while stopped | Owner's bridge, repaired version; Play once after the return | Plays after 1 press, 2 of 2, 28 s of tone without a gap. Before this change: 2 presses, 2 of 2 |
| Cable pull while playing | Same | Stops, names "M-Audio AIR PulseAudio Output". Plays after 1 press |
| Play pressed too early | Same | Refused with a reason. 1 press after the return, 2 of 2. The red line is gone by then |
| Bridge that loops every 5 s | Owner's earlier bridge, 5 stops | First stop: "left JACK". From the second: "keeps leaving JACK, N times now" with the way out |
| Server stopped and started, rate changed, port replaced, port late | One press each | Plays after 1 press, each |
| 31 s on JACK, then back to PulseAudio | Owner card O21 | No stop, no gap on JACK |
| Direct ALSA, card given up | Owner card O11, make-believe card, real PulseAudio | Rusty gets the card and plays; PulseAudio has it again afterwards |
| Direct ALSA, card kept | PulseAudio holds the card without being registered | "AIR 192 6 is in use by pulseaudio, which did not let go. …" The log says "card request granted, in use by pulseaudio" |
| Whole test run, Clippy, format, layout, licences, script tests, `rt_no_alloc` | The commands in `AGENTS.md` | Results for the exact head are in the pull request |
| Audio output | A real AIR 192\|6, a real cable, hearing | **Not tested** |

## 4. Known issues and limitations

- A real jackd server is not installed here, so it was not tried. Jackd can close a client that is too slow. Rusty then also says "the JACK server stopped", because it gets the same signal.
- If you link Rusty to other ports in a patchbay while the song is stopped, and the old ports still exist, Play puts the earlier links back. Before, it did so at the second press.
- While a card is kept by another program, choosing ALSA says nothing yet. The reason comes with Play.
- Inputs on a busy card keep their earlier words.

## 5. What remains: next priorities

- P1: the owner's two tries, ALSA (O11) and JACK (O21), on his AIR.
- P2: the same words for an input that another program keeps.

## 6. Git state and deliverables

- Branch `claude/n2-jack-alsa-words`. Committed, not pushed when this was written.
- New files: `crates/daw-ui/src/studio_output_tests.rs`, this report and its three pictures.
- No dependency, file format or setting changed. Nothing on the computer's sound setup was changed.
- The pictures show only the app and the make-believe card.

## 7. Next-agent handoff

Rig: a run folder that is used twice opens the recovery window, which swallows the space key. Empty it first. The OUTPUT menu is one row taller when an ALSA card is saved.
