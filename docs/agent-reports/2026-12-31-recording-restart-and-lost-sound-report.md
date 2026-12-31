# Rusty agent report: 31 December 2026 / Queue 01, lost sound and refused restarts

> **Status:** Implemented. Hosted checks and the merge are recorded in the pull request.
> **Workspace:** branch `claude/q01-closeout`, from `956b1d708`
> **Agent and date:** launch-run writer for Queue 01, 31 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Lost sound | `studio_recording.rs` | Rusty asked PulseAudio for a recording queue of one 512-frame piece. The server drops what does not fit and tells nobody. Rusty now takes the server's largest queue. The piece size, and so the latency, stays the same. | Working |
| Late sound | `studio_sound_arrival.rs`, `studio_recording.rs` | After a hold-up, waiting sound arrives all at once. Its place in the song now comes from the sound received so far, not from the moment it arrives. A timing reply with more than one piece waiting no longer counts as the input's age. | Working |
| Overflow | `studio_recording.rs` | When sound is as late as three quarters of the queue the server granted, the take ends with what came before, through the existing discontinuity message. | Unit-tested |
| Record at once | `studio_recording.rs`, `studio_input_open.rs`, `studio_live_edit.rs` | A press while a meter opens the input is kept as the existing queued take. One at most; Stop and Escape cancel it. After two seconds without the input Rusty says so and drops it. | Working |
| Documents | `CHANGELOG.md`, `docs/KNOWN_LIMITATIONS.md` | User-visible changes and one limit. | Done |

Not built: a detector for sound lost inside the server, based on its timing replies. A review of the draft found that it would miss small losses and could stop a good take.

## 2. Current state and real measurements

The release build ran on a private display with a private PulseAudio 17 server. In the test source every sample names its own position, so a take can be compared sample by sample. A second program listened to the same source the whole time and heard no break.

| Exercise | Before (`956b1d708`) | After |
| --- | --- | --- |
| Two-track takes with samples missing | 6 of 15, 36 to 394 frames each | 0 of 40, and 0 of 11,527,435 frames in a four-minute take with all processors busy |
| Input reader held up 0.1, 0.5 or 1 s across Record, one track | take moved by 103, 499 and 1,000 ms, starting with old sound | moved by less than 2 ms |
| The same around Record, the end of a count-in and a punch-in, and in mid-take, one and two tracks | 5 of 13 cases wrong for Record with one track, others not run | 78 of 78 right, largest move 9.7 ms, no gap |
| Record within 0.2 s after Stop, twelve armed tracks | refused in 5 of 12 presses, up to 0.25 s after Stop | started every time |
| Record pressed twice while a take is being saved | the queued take was refused | one take, 5 of 5 in each of two runs |

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Rust tests | `python3 scripts/test-local.py` | 3,992 passed, 0 failed |
| Clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| Audio thread | `cargo test -p daw-engine --release --locked --test rt_no_alloc` | 101 passed, 1 ignored. It covers the engine crate. The input callback is covered by the recording rehearsal in `studio_record_start_tests.rs`. |
| Scripts, layout, licences | the three commands in `AGENTS.md` | 101 passed; both checks passed |
| App launch and use | Release build on a private display: the exercises in section 2, a late write error on one of two tracks, undo, redo, save, close, cold reopen | Verified |
| Audio output | Private null output only. Playback before closing and after reopening equalled the sum of the takes with no difference. | Not heard by a person |
| Regression | New tests failed first: 11,520 frames lost, a take 23,042 frames off, two refused presses | Verified |

## 4. Known issues and limitations

- Sound lost inside the sound server or its driver may still go unreported.
- Not tested: pipewire-pulse, a real interface, listening.
- A take started without a count-in can begin with up to about 5 ms of silence, as before: the first input piece is already under way when the song starts.
- If the song is rolling, a queued take restarts from where Record was pressed, as it already did while a take was being saved.
- Recording into a Session slot still refuses a press while the input opens.

## 5. What remains: next priorities

P1: record through pipewire-pulse with the same hold-ups. P2: let Session slots keep the press too.

## 6. Git state and deliverables

- Branch `claude/q01-closeout`. The commit and the pull request are recorded in the launch handoff.
- No screenshots, recordings, private paths or secrets are included.

## 7. Next-agent handoff

`studio_record_start_tests.rs` holds the tests for this change. Keep the queue at the server's maximum together with `SoundArrival`: the large queue alone would shift a take by as long as the input was held up.
