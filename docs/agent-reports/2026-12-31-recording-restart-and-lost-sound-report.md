# Rusty agent report: 31 December 2026 / Queue 01, lost sound and refused restarts

> **Status:** Implemented. Hosted checks and the merge are recorded in the pull request.
> **Workspace:** branch `claude/q01-closeout`, from `956b1d708`, with main at `6a860d237` merged
> **Agent and date:** launch-run writer for Queue 01, 31 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Lost sound | `studio_recording.rs` | Rusty asked PulseAudio for a recording queue of one 512-frame piece. The server drops what does not fit and tells nobody. Rusty now takes the server's largest queue. The piece size, and so the latency, stays the same. | Working |
| Late sound | `studio_sound_arrival.rs`, `studio_recording.rs` | After a hold-up, waiting sound arrives all at once. Its place in the song now comes from the sound received so far, not from the moment it arrives, also when a second hold-up follows. A timing reply with more than one piece waiting no longer counts as the input's age. | Working |
| Overflow | `studio_recording.rs` | When sound is as late as three quarters of the queue the server granted, the take ends with what came before, through the existing discontinuity message. | Unit-tested |
| Record at once | `studio_recording.rs`, `studio_input_open.rs`, `studio_live_edit.rs` | A press while a meter opens the input is kept as the existing queued take. One at most; Stop and Escape cancel it. After two seconds without the input Rusty says so and drops it. | Working |
| Documents | `CHANGELOG.md`, `docs/KNOWN_LIMITATIONS.md` | User-visible changes and one limit. | Done |

Not built: a detector for sound lost inside the server, based on its timing replies. A review of the draft found that it would miss small losses and could stop a good take.

## 2. Current state and real measurements

The release build ran on a private display with a private PulseAudio 17 server. In the test source every sample names its own position, so a take can be compared sample by sample. A second program listened to the same source the whole time and heard no break.

| Exercise | Before (`956b1d708`) | After |
| --- | --- | --- |
| Two-track takes with samples missing | 6 of 15, 36 to 394 frames each | 0 of 40 |
| A four-minute take on two tracks, with 32 busy loops on 16 processors | not run | all 11,527,811 frames right |
| Input reader held up once for 0.1, 0.5 or 1 s across Record, one track | take moved by 103, 499 and 1,000 ms, starting with old sound | moved by 10.2 ms at most |
| Held up once: across Record, the end of a count-in and a punch-in, just before each, and in mid-take; one and two tracks | 5 of 9 cases wrong for Record with one track, others not run | 54 of 54 right, and 24 of 24 takes without a hold-up |
| Held up twice, 5 to 80 ms apart, across the same three starts; one and two tracks | the first version of this change: 2 of 9 wrong, by 99 and 499 ms | 54 of 54 right, and 18 of 18 without a hold-up |
| Record within 0.2 s after Stop, twelve armed tracks | refused in 5 of 12 presses, up to 0.25 s after Stop | started every time |
| Record pressed twice while a take is being saved | the queued take was refused | one take, 5 of 5 in each of two runs |

"Right" means: every sample there, no older sound, both tracks alike, and the start within 20 ms of a take without a hold-up. Ordinary takes differ by up to 7 ms from run to run. The table is from the version before the last repair. On the repaired version all 108 hold-up cases ran once more, while other work loaded the computer: every sample there, both tracks alike, 107 starts within 16 ms and one 22.4 ms off. Twenty repeats of that case stayed within 12 ms, the same as with the version before. In two sets the test's song listener dropped out or the song itself stuttered in a take. Those sets were run again or judged from the clean takes; two moves, of 21 and 55 ms, were the playback stuttering, not the recording. One set, two tracks at the punch-in with two hold-ups, stopped after two takes without a hold-up because the test's own listener ended. Those takes were right, and the whole set was run again.

In three of the test runs the song file missed a Ctrl+S, in one of them four in a row. Two older faults can do that, and neither comes from this change:

- Rusty ignores Ctrl+S while an earlier save still waits for the disk. It shows "still saving", the song stays marked unsaved, and closing asks.
- When the window was busy for a moment while the keys arrived, Rusty took Ctrl+S as S. It did not save and split the selected clip at the playhead. This is what happened in the second run. Pull request 440, now merged into this branch, fixes it.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `python3 scripts/test-local.py`, after merging main at `6a860d237` | All passed. The number is in the pull request. `discarded_prepared_work_keeps_admission_until_destruction_finishes` needs its automatic second run, with and without this change. |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 101 passed, 1 ignored. It covers the engine crate. The input callback is covered by the recording rehearsal in `studio_record_start_tests.rs`. |
| Scripts, layout, licences | the three commands in `AGENTS.md` | 101 passed; both checks passed |
| App launch and use | Release build on a private display: the exercises in section 2, a late write error on one of two tracks, undo, redo, save, close, cold reopen | Verified |
| Audio output | Private null output only. Playback before closing and after reopening equalled the sum of the takes with no difference. | Not heard by a person |
| Private sound servers | The ignored backend tests, by name, in a sandbox: PulseAudio (input switching and disconnect, hardware panel, 32 streamed tracks for 60 s), ALSA null, named and five-channel devices, JACK with 5 and 2 channels | 11 of 11 passed. The 32-track run had no disk underrun and 1 and 9 driver xruns in two runs of the unoptimised test build. |
| Regression | New tests failed first: 11,520 frames lost, takes 23,042 frames and 490 ms off, small delays adding up to 898 ms, a full queue not noticed, presses refused | Verified |

## 4. Known issues and limitations

- Sound lost inside the sound server or its driver may still go unreported.
- Not tested: pipewire-pulse (being followed up separately), a real interface, listening.
- If the sound card itself pauses just before a start, the take can start early by that pause, or with up to a tenth of a second of silence.
- Sound still on its way from the sound server at Stop is not in the take. This is as before and is being followed up separately.
- On interfaces with many channels the queue is shorter. A hold-up of 0.91 s with 18 channels at 48 kHz ends the take, even if nothing was lost.
- A take started without a count-in can begin with up to about 5 ms of silence, as before: the first input piece is already under way when the song starts.
- If the song is rolling, a queued take restarts from where Record was pressed, as it already did while a take was being saved.
- Recording into a Session slot still refuses a press while the input opens. This is being followed up separately.
- The two-second limit for a waiting press covers only the input. If the song or a plug-in is still being prepared, the take can start later.
- A source that loses time in small steps is followed, but a start near a hold-up can then be off by more: in a simulation with a pause of up to 8 ms in one of a hundred pieces, 21 of 4,000 starts were more than 20 ms off, the worst 35 ms.

## 5. What remains: next priorities

P1: record through pipewire-pulse with the same hold-ups. P2: let Session slots keep the press too.

## 6. Git state and deliverables

- Branch `claude/q01-closeout`. The commit and the pull request are recorded in the launch handoff.
- No screenshots, recordings, private paths or secrets are included.

## 7. Next-agent handoff

`studio_record_start_tests.rs` holds the tests for this change. Keep the queue at the server's maximum together with `SoundArrival`: the large queue alone would shift a take by as long as the input was held up.
