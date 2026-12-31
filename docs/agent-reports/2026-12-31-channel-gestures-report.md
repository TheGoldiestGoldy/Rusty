# Rustie Agent Report: 2026-12-31 / Arrangement channel gestures

> **Status:** Implemented and tested locally; not installed. Separate from the Queue 02 physical checks.
> **Workspace:** `~/checkouts/q02-gestures-current`
> **Agent and date:** Codex, 31 December 2026 UTC

## 1. What I implemented

A right-click on the track header or name offers the track menu. The lane keeps its location-specific actions. Moving across tracks no longer selects them. A single click still targets an edit; a double-click on the same header opens that channel. Existing explicit channel commands still work.

Paths below are relative to `crates/daw-ui/src/`. Braces list file alternatives.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Row input | `studio_{arrange_drag,arrange_row,arrangement,views}.rs` | Share menu target, distinguish two clicks on different rows, forget old gestures on project changes. | Verified locally |
| Actions | `studio.rs`, `studio_{channel,channel_clipboard,device_remove,devices,drum_rack,instruments,library_dnd,lnf1,mastering,native_devices,sends,track_management}.rs` | Keep visible editors on their channel while still targeting explicit edits and imports. Remove hover-dependent Delete and import behavior. | Verified locally |
| Device and import repairs | `studio_{audition_keys,clip_management,june,midi_files,midi_input,sampler,session,steps}.rs` plus the action files above | Give instrument controls an explicit owner, leave incoming MIDI on its performance target, keep the expanded editor attached and move Delete to the imported clip. | Verified locally |
| Tests and release notes | `studio_{arrange_drag,arrange_row,arrangement,audition_keys,device_strip,first_song,june,library_dnd,mastering_ui}_tests.rs`, repository `CHANGELOG.md` | Exercise gesture boundaries and the consequences for visible devices, editing and queued imports. | Passed |

No change to the synth designs, DSP, engine, file format or operating-system settings.

## 2. Current state and real screenshots

The compiled development app ran in Xvfb at 1680 × 1020 with a private home, PipeWire graph and demo song. Captures are local, not part of this commit. Directory: `~/.local/state/rusty-queue-01-19/q02-gestures-xbbiedg0/`.

- `ui-header-menu.png`, `ui-name-menu.png`, `ui-lane-menu.png`, `ui-audio-context.png`, `ui-audio-name-menu.png`: menus on MIDI and audio headers and in the timeline.
- `ui-channel-1.png`, `ui-timeline-hover.png`, `ui-header-hover.png`, `ui-header-click.png`, `ui-lane-click.png`, `ui-clip-click.png`, `ui-channel-2.png`: the channel selector stayed pixel-identical until the double-click on the second header.
- `ui-audio-selected-other.png`, `ui-held-audio-input-2.png`, `ui-fast-across.png`, `ui-two-chords.png`: another row is selected, but the open audio channel accepts input 2. Rapid clicks across rows keep that channel. A double-click switches to the intended instrument.
- Rebuilt after review: `ui-final-{header,name,lane}.png` and `ui-final-gesture-{0,1,2,3,4,5}.png`: two hovers and three single clicks leave Bassline open. Double-clicking Chords switches to Chords.
- `ui-final-june-{selected-bass,expanded,key,release}.png`: expanded JUNE-6 on Chords with Bassline selected, pressed and released C4. `ui-final-native-{held,result,untouched}.png`: while Chords is selected, the Bassline picker loads LDR-3 on Bassline. Reopening Chords shows its original JUNE-6.
- `ui-final-wav-{drop,delete-focused,undo}.png`: selected an audio header, dragged a second synthetic WAV from a separate GTK window onto that lane, gave Rusty keyboard focus, pressed Delete, then Ctrl+Z. The first WAV and lane stayed; the second WAV disappeared and returned.

## 3. Verification

| Check | Command or procedure | Result |
| --- | --- | --- |
| Formatting, layout | `rusty-cargo fmt -p daw-ui -- --check`; `python3 scripts/check-source-layout.py` | Passed |
| Focused UI | `python3 scripts/test-local.py -p daw-ui --bin daw-ui -- <filters> --test-threads=2` | 822 passed, zero failed after repairs. Includes the original Arrangement, channel, device, import, Delete, input, monitoring, recovery, preference and repaint filters plus audition keys, JUNE-6, Tines, ladder, steps, MIDI routing, keyboard, piano, clip edits, track nodes and MIDI files. Supersedes the earlier 615 distinct passes. Not a workspace run. |
| Driver | `rusty-cargo test --locked -p daw-engine --lib --no-run`; run the test executable with two test threads against private ALSA, unavailable backends and a dedicated D-Bus holder | 16 route/health tests and 5 reservation tests passed. Included explicit missing PCM, reopen, refusal and release. |
| App | `rusty-cargo build --locked -p daw-ui`; `daw-ui --demo` | Built; exercised menus, hover, selection and switching with real pointer events. Closed the isolated demo via WM_DELETE_WINDOW and discarded only sandbox edits; exit 0. |
| Timing | Temporary fork, two-track warm `studio_arrangement` draw, 41 samples per condition, debug build, no GPU presentation | Median 1,502 µs normal, 1,448 µs with motion disabled, 1,448 µs with motion disabled and track names blank. The same pointer sequence passed all three. No release or individual stage timing claim. |
| Installed app | `379b88ad55f3 --demo`, private X server and virtual audio only | JACK ran with both links at 12.69 s. Removed one link: stop at 13.44 s; no automatic restart. An initially unpatched graph still advanced at 14.57 s and showed its warning. A named null PCM and a card-only hint matching the saved ID convention opened. A missing pinned PCM was rejected despite an available default. |
| Installed switches | Private PulseAudio to JACK or null ALSA, both stopped and playing | Both transitions played. A private JACK quantum change did not stop playback; a server rate change stopped it with a specific error, and explicit Play restarted it. |

The recovery fixtures distinguished an earlier valid autosave, no recoverable file and a read-only preview with Save As. The muted sidechain detector and dry-scoped monitor tests passed. These checks do not prove physical isolation or listening quality. Whole-workspace Clippy, release build and hosted CI not run.

## 4. Known issues and limitations

The owner reported all six checks passing on installed PulseAudio, including interruption and intentional restart across twelve armed tracks. Twelve tracks are not twelve independent sources. JACK stopping repeatedly and ALSA not playing on the owner's physical setup remain unresolved; the deliberate graph loss produces the same generic log message, not a diagnosis. No hardware controls were changed, and the agent did not listen.

Separate copy issue: after deleting the selected second clip, the lower panel said “empty audio track” while the first clip was still visible on that lane. No data loss observed. The clip editor's empty-state wording is outside this gesture change.

Dense-editor interaction review (not a launch score): rows 1/2/3/6/8/9 each 2, row 10 1 for the existing multiword menu, row 11 unverified for release, row 12 1 for existing feedback. Rows 4/5/7 are not applicable. The debug draw of the whole editor is not a measurement of a device stage. No claim of a design sign-off or a human five-second pass.

## 5. What remains: next priorities

1. Recheck the repaired candidate against the four findings from independent private review of `5e1d58658f54`. Do not release without approval.
2. With the owner, capture the ALSA error and JACK graph at a failed start. Do not disturb the cable again, change the desktop sound server or make a failed pinned route fall back silently.

## 6. Git state and deliverables

- Local branch `codex/q02-explicit-channel-gestures` from `f6968ecd3cc105bff68bbfd2cf82ef4006e9efa4`; initial implementation `293048c55526aa8f131b27275d84713b06235a43`; repaired code `84e7270ba695fbe81e4f7cd6c7fff3368481c60a`. Each debug build predates its code commit; the rebuilt window shows `5e1d58658f54`. Only this report changed after the repaired code commit.
- Not pushed, merged or installed. No PR. Files listed above plus this report. Captures use demo content; no personal projects, footage, host logs or audio committed.

## 7. Next-agent handoff

Read `AGENTS.md`, the design skill and the scoped owner handoff for **Queue 02 · Assign inputs and survive device loss**. Start with a demo song and the channel tab open. Click a different row, target a device on the still-visible channel, then double-click the new row. Confirm the editor, keyboard action and menu each use the intended target. Treat the physical pass, private probes and local UI candidate as separate evidence. Do not transfer a launch score or clear Queue 01 on this evidence alone.
