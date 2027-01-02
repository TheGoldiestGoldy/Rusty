# Rusty Agent Report: 1 January 2027 / JACK and ALSA say what happened

> **Status:** Implemented. Real hardware and listening are not tested.
> **Workspace:** `~/checkouts/n2-outputs`, branch `claude/n2-jack-alsa-words`, base `9a7effa337ec`
> **Agent and date:** N2Writer, 2027-01-01

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| First Play after a cable pull | `studio_output.rs`, `studio_audio_health.rs`, `studio.rs`, `studio_instruments.rs`, `driver.rs` | A stopped JACK stream is reused only if its links still exist. Play already reads the server's graph for the sample rate and passes it on. If the port was replaced, Play opens a new stream and restores the earlier links once. A stream that never had a port is opened again too, because only a new stream links itself. Links moved by hand while nothing plays become the route and are kept. Links added beside the route are remembered, so that they do not hide a lost one. | Working |
| Why JACK stopped | `health.rs`, `driver_devices.rs`, `studio_loss_notice.rs`, `studio_audio_health.rs` | The stream keeps its reason: port gone, link cut, rate changed, connection closed. The notice names only programs whose ports are gone and counts losses of the same one within 30 seconds of each other. From the second on it names the ways out, until the port has stayed for 30 seconds. The log line has the reason too. | Working |
| Who has the card | `alsa_reserve.rs`, `driver.rs` | A busy card names the program that plays on it, read from `/proc/asound`. "did not let go" is said only of a program that was asked. The log also gets how the request for the card ended. | Working |
| Before the click | `studio_views.rs`, `studio_settings.rs`, `studio_audio_health.rs`, `studio_menu.rs` | The OUTPUT menu, the driver keys and the ALSA output list say that other programs go silent. While a card is open, the status line says so too (D021). | Working |

Decisions:

- **The line stands in the OUTPUT menu and under the driver keys only when the saved ALSA output is a card.** ALSA's own default goes through the sound server and silences nothing, so the line would be untrue there.
- **"choose pulseaudio in OUTPUT", not "choose PULSE".** The row to click is called "pulseaudio · buffered". PULSE is only on the closed box.
- **No automatic relinking.** A port that keeps closing would give a gap every few seconds and look as if it worked. Only Play opens a new stream.
- **A port that is still away** does not cause a new stream. The stopped one is used, and within half a second Rusty says what is missing.
- **While nothing plays, a cord that is out is not a loss.** Someone who patches takes it out before it goes in elsewhere. Closing the stream then would take Rusty's ports away from under the hand.
- **After a cut link Rusty waits for Play,** also with a MIDI keyboard connected.
- **A program is named only if exactly one plays on the card.** Otherwise the message says "another program".

## 2. Current state and real screenshots

Release build of the last code commit on a private display with a private PipeWire, PulseAudio and message bus.

![What Rusty says: a link cut once and three times, a cord taken out by hand, one of two outputs gone, a closed connection, JACK back again, a changed rate, a busy card](jack-alsa-words/messages.png)

![The OUTPUT menu in a window of 980 x 640](jack-alsa-words/output-menu.png)

![The line at the bottom while ALSA plays on a card, 980 pixels wide](jack-alsa-words/status-line.png)

![Settings, the driver keys](jack-alsa-words/settings.png)

Design rubric, rows that apply to a status line and a menu: live readout 2, one-frame response 2, shallow navigation 2, at rest 2, no fuzz 2, palette 2, type and copy 2, performance 2. 16 of 16.

## 3. Verification

Every new test was seen failing on the earlier behaviour: 5 in `daw-engine`, 9 in `daw-ui`, and 15 more for the findings of two reviews. Two faults were found only in the running app and then got a check that failed first: the menu cut off its last row, and the refusal of an early Play stayed after the output was back (that one was seen failing in the app).

| Check | Procedure | Observed result |
| --- | --- | --- |
| Cable pull while stopped | Owner's bridge, repaired version; Play once after the return | Plays after 1 press, 2 of 2, 28 s of tone without a gap. Before this change: 2 presses, 2 of 2 |
| Cable pull while playing | Same | Stops, names "M-Audio AIR PulseAudio Output". Plays after 1 press |
| Play pressed too early | Same | Refused with a reason. 1 press after the return, 2 of 2. The red line is gone by then |
| Bridge that loops every 5 s | Owner's earlier bridge, 5 stops | The port is replaced so fast that only the link is missing. First stop: "the link to … was cut". From the second: "keeps breaking, N times now" with the way out |
| Cords moved to another output while stopped | Two links moved by hand, one Play | Plays through the new one, the links stay. Before: the old links came back |
| A recorder added by hand, then the output's port replaced while stopped | One Play | Both are linked and play; the status line says so |
| The same, the output still away | One Play | The missing output is named |
| Cord taken out while playing | The port stays | "the link to "AIR" was cut" |
| Two outputs, one leaves | Linked by hand, then Play | Only that one is named |
| Server stopped and started, rate changed, port replaced, port late | One press each | Plays after 1 press, each |
| 31 s on JACK, then back to PulseAudio | Owner card O21 | No stop, no gap on JACK |
| Direct ALSA, card given up | Owner card O11, make-believe card, real PulseAudio | Rusty gets the card and plays; PulseAudio has it again afterwards |
| Direct ALSA, card kept | PulseAudio holds the card without being registered | "AIR 192 6 is in use by pulseaudio, which did not let go. …" The log says "card request granted, in use by pulseaudio" |
| Whole test run, Clippy, format, layout, licences, script tests, `rt_no_alloc` | The commands in `AGENTS.md` | Results for the exact head are in the pull request |
| Audio output | A real AIR 192\|6, a real cable, hearing | **Not tested** |

What Play does and what stands on the screen, for every state of the links. "Known" are the links Rusty plays through. "Added before" are links made by hand beside them, seen while all known ones held. Each row is a case of `every_state_of_the_links_has_one_answer`.

| Known links | Other links | Port of the missing one | Stopped, then Play | Playing |
| --- | --- | --- | --- | --- |
| all there | none, added, or an added one gone | | plays on, the usual status | plays on |
| none there | none | there | links it again, `linked to "A" again.` | stops, `the link to "A" was cut` |
| none there | none | away | stops at once, `"A" left JACK` | stops, the same words |
| none there | added before | there | links both again, `linked to "A" again.` | stops, `the link to "A" was cut`; Play links both |
| none there | added before | away | stops at once, `"A" left JACK` | stops, the same words |
| none there | moved | there or away | stays where it was put, `playing to "R", no longer to "A".` | stops, cut or left; Play needs A back |
| some there | none or added before | there | links all again, `linked to "B" again.` | stops, `the link to "B" was cut` |
| some there | none or added before | away | stops at once, `"B" left JACK` | stops, the same words |
| some there | moved | there or away | stays as it was put, `playing to "A, R", no longer to "B".` | stops, cut or left |

While nothing plays and Rusty looks at the links (Settings open, or a keyboard or input connected), a missing link to a port that is there only changes the status line. A port that left closes the stream and is named.

## 4. Known issues and limitations

- A link made between two looks, while a known one went at the same time, cannot be told from a moved cord. Rusty treats it as moved, and the status line says what it no longer plays to.
- Somebody who adds an output, plays, and then takes the first cord out while stopped gets the first one back at Play. It looks the same as a replaced port. The status line says so.
- A real jackd server is not installed here, so it was not tried.
- A cord only taken out while stopped looks the same as a replaced port. Play puts it back.
- A cord moved while the song plays stops playback, and Play puts the earlier link back.
- With nothing to link to, every Play opens a new silent stream. Record asks the JACK server twice, about 5 ms each.
- While a card is kept by another program, choosing ALSA says nothing yet. The reason comes with Play.
- Inputs on a busy card keep their earlier words.

## 5. What remains: next priorities

- P1: the owner's two tries, ALSA (O11) and JACK (O21), on his AIR.
- P2: the same words for an input that another program keeps.

## 6. Git state and deliverables

- Branch `claude/n2-jack-alsa-words`. Committed, not pushed when this was written.
- New files: `crates/daw-ui/src/studio_output_tests.rs`, this report and its four pictures.
- No dependency, file format or setting changed. Nothing on the computer's sound setup was changed.
- The pictures show only the app and the make-believe card.

## 7. Next-agent handoff

Rig: a run folder that is used twice opens the recovery window, which swallows the space key. Empty it first. The OUTPUT menu is one row taller when an ALSA card is saved.
