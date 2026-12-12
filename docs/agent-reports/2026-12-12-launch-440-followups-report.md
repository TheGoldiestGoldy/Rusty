# Launch 440 follow-ups: slot take length, occupied slots, recoverable MIDI takes

Follow-ups from the independent post-merge audit of PR #127 (APPROVE-WITH-NITS).

## What I implemented
- **M1** `studio_session_recording.rs::session_record_plan`: a stopped take now starts on the next bar line at or after the playhead (was the raw playhead). The fixed-length end is `start + frames(tick span)`, so the WAV length equals the frame span of the clip's own tick duration. Running takes use the same end rule.
- **M2** `toggle_session_take`: recording on an occupied slot now says why ("this slot already has a clip. clear the slot to record audio here." / "...turn on overdub or clear the slot to record here."). The slot is untouched.
- **M4** `finish_session_midi_take`: when a MIDI take cannot be published (clip limit, scene removed, overdub target changed) the notes are written as `Take-<ms>-<track>.mid` in `~/Music/Rusty Recordings` (next to audio takes). Status shows the path; the error says to import it. No schema change.
- **Nits**: the two `.expect("Session takes always use a plan")` calls are now error paths; the audio slot test uses a unique temp dir with Drop cleanup; the rt_no_alloc test now runs a block inside the count-in (reaches the click path); `begin_session_recording` reports a stale ticket through `session_recording_rejected` (`fetch_max`).

## Rounding (M1)
Tick-to-frame conversion rounds, so at non-integer bar lengths the WAV differs from the real-valued length by under one frame, and never by an offset from an unaligned start. The test asserts the WAV equals `frame(T0+dur) - frame(T0)` exactly and is within 1 frame of the real length.

## Verification
See the PR description for exact counts. New tests: `session_record_fixed_take_matches_its_clip_span_at_every_rate_tempo_and_playhead` (3 rates x 4 tempos x 4 bar counts x 2 playheads), `session_record_occupied_slot_says_why_and_stays_untouched`, `session_record_unpublishable_midi_take_is_saved_as_a_midi_file` (removed scene and 8192-slot limit), `session_record_stale_begin_ticket_is_reported_as_rejected`.
Mutation checks (each made the named test fail, then reverted): raw playhead start; no occupied-slot message; recovery disabled; stale-ticket report disabled (stale test fails); `Vec::with_capacity` in `mix_count_in` (rt_no_alloc aborts with allocation failure).
Not tested: physical audio, GUI click-through.

## Known limits
Running takes with a non-bar launch grid still start off the bar line (tick-consistent length only). Recovered MIDI is not auto-placed. Debug daw-ui tests need `RUST_MIN_STACK=16777216` locally (pre-existing).

## Git
Branch `claude/launch-440-followups-9155c7`, rebased on origin/main. Nothing merged or installed.
