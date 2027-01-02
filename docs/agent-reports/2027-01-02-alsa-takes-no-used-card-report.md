# Rustie Agent Report: 2027-01-02 / ALSA takes no used card

> **Status:** Implemented. Not tried on a real sound card.
> **Workspace:** `~/checkouts/n2-alsa-safe`
> **Agent and date:** AlsaWriter, 2 January 2027

## 1. What I implemented

Decision D044: Rusty never asks a sound server for a card and never takes one that a sound server uses, also not while it is idle.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| The rule | `crates/daw-engine/src/alsa_reserve.rs` | Left alone: a side open in another program, the server lists the card (`alsa.card`), the server does not answer within 1 s, or another program has the claim. Otherwise claim with "do not queue", look again, open. No `RequestRelease` | Working |
| Names that do not say their card | `alsa_reserve.rs` | Every card in `/proc/asound` has to pass and is claimed. `pulse`, `pipewire`, `jack`, `null` are free; `default` is free while a sound server answers, and with none listening as long as no sound server holds or claims a card, because it can fall back to a card. The sample audition follows the same rule | Working |
| Outputs nobody chose | `driver.rs` | Each ALSA card passes the rule before it is queried or opened | Working |
| Input list and recording | `studio_recording.rs` | A card left alone is not opened to count its inputs | Working |
| Words | `studio_audio_health.rs`, `studio.rs`, `studio_settings.rs`, `studio_views.rs` | The sentences of the advisor's table; used cards greyed in the ALSA list | Working |
| Loading window | `studio_boot.rs` | Grows to show a whole failure reason | Working |

Choices: a refused connection or no socket counts as "no sound server"; any other failure to answer counts as "not known". A program that is not a sound server is named without "for all programs", and without "choose pulseaudio" when no server is there. Rusty and its engine process count each other's claim and streams as their own.

## 2. Current state and real screenshots

Replay rig with a real private PulseAudio and a make-believe card: `~/.local/state/rusty-launch-run/n2b-20270102/o11/` (`logs/`, `runs/*/shots/`).

## 3. Verification

The gate results are in `~/.local/state/rusty-launch-run/n2b-20270102/gates/final/`. They ran on `a516d21` crate by crate, because a program of the owner's held the shared build folder and a 6 GB run did not fit; commits after it change this report only.

The replay with `lavrate` picked ran on `f47bb82` (20 times, all as required). No release build was made after it, for lack of room. Since then: `default` with no sound server (`alsa_reserve.rs`, `default_takes_no_card`), its test, its sentences in the changelog and `AUDIO_ENGINE.md`, and `test-local.py` hiding the card list. The path the replay takes, `lavrate` while a server answers, did not change. `private_name_default_shares_with_programs_and_not_with_a_server` covers `default` without a server for a card held by a program and by a sound server. No test covers a card that is only claimed without a server, or `default` with a server that does not answer.

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rule on a private bus and server | `reservation.sh` (body of `scripts/test-alsa-reservation.sh`) | Passed. Seen failing first: never asked, output nobody chose, input list, loading window, a name without a card. Not seen failing: server lists an idle card, server does not answer, free card, greyed row, and looking claims nothing (its one failure was a clash between two tests) |
| 20 times ALSA and back | `go.sh twenty o11_new.py twenty` | Rusty opened nothing of the card, server never suspended, no stop in the call, no gap over 0.11 s |
| Card in use: second Rusty, cable, server restart, Rusty killed | `o11_new.py used` | All as required |
| No server, and a card set to Off | `o11_new.py free`, `off` | ALSA plays; card and claim are let go |
| PulseAudio hung or gone at start | `o11_new.py fail` | Rusty did not open the card |
| Audio output | real device | Not tested |

## 4. Known issues and limitations

- If the sound server is completely gone, socket included, when Rusty looks, Rusty takes the card and the returning server waits until Rusty lets go. Seen on the rig (`free`, step 4). Cure: answer the server's `RequestRelease` (second step of the decision).
- A name without `CARD=` is refused while any card is in use, also when it would have opened a free one. With a sound server running that is `lavrate`, `samplerate`, `speexrate`, `speex`, `upmix`, `vdownmix`, `oss`, a bare `sysdefault`, `hw:0` and names of your own. With no sound server and every card free they all open.
- With PipeWire but no `pipewire-pulse`, `default` counts as such a name, because no PulseAudio socket answers and PipeWire claims the cards; `pipewire` still opens.
- `scripts/test-local.py` now hides the card list as it hides the devices: with the real cards visible and no server in the sandbox, Rusty rightly leaves `default` alone.
- Where `default` is not routed to the sound server although one answers (a hand-made ALSA configuration), it can still take an idle card.
- The same result as a server that is gone also comes from: a server on a socket Rusty does not look for (system-wide, `client.conf`, or an earlier candidate path that does not exist), and a card just plugged in that the server has not listed yet, which the 2 s retry of an armed ALSA input can claim first. The first does not apply to a socket-activated PulseAudio.
- With a hung PulseAudio chosen as driver, startup ends in "AUDIO ENGINE did not finish within 12 s". Not compared with main.
- The cable pull is imitated in the rig by a card that returns "no such device".

## 5. What remains: next priorities

P0: the owner's check with music in the browser. P1: give the card back when a returning server asks.

## 6. Git state and deliverables

- Branch `claude/n2-alsa-takes-no-used-card`, base `3ec9823`, with `main` at `db86959` merged in. Committed: yes. Pushed: no.
- Removed: `tools/reserve-holder.py`, which stood in for a server that hands a card over.
- Secret/privacy checks: no credentials or user files in the change.

## 7. Next-agent handoff

Read `run/handoffs/N2.md`. Before any rig run, check that the owner's Rusty is closed.
