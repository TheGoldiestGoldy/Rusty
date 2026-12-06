# 6 December 2026 · Session clips and recorded takes

## Implementation

- The normal realtime graph compiler prepares streamed Session voices in `studio.rs`, `session.rs` and `session/streamed.rs`. Each voice uses the shared media worker. Quantized launch preparation and loop/relaunch generations keep old PCM out of the new pass. Graph adoption carries unchanged readers and cursors to the replacement lane.
- `studio_recording.rs` gives each writer exclusive ownership of its partial path. A finalized take replaces no existing file. Studio validates the loaded asset's frame count against the writer result before attaching the clip to the project.

## Verification

- `cargo +1.97.0 test --workspace --locked` under Xvfb and private null audio passed 881 tests with 21 ignored. Coverage includes count-in, the exact punch boundaries, storage collisions and full-disk behavior.
- `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` passed 47 tests, including the streamed Session launch, switch, stop, relaunch and graph adoption fixture.
- A 31-second source played past its 96,000-frame prepared head through the normal Session compiler. The test matched resident output across a live graph adoption, a reversed and repitched slot switch, stop and relaunch.
- `cargo +1.97.0 test -p daw-ui --release --locked thirty_minute_take_finalizes_and_reopens_without_resident_decode -- --ignored --nocapture` passed. The writer produced 86,400,000 stereo frames at 48 kHz. First playback matched a resident reference. The warmed reopen used zero decoder calls and matched samples at four offsets. Classification peaked at 18,874,368 PCM bytes and the asset retained 768,000 PCM bytes.
- Strict Clippy, formatting, diff, source compliance, notices and release app/worker compilation passed. The verification directory `target/validation` is local and ignored.

## Remaining acceptance and handoff

The first checkpoint's stop-to-ready time was 9.111 seconds for the 30-minute take. It needs a bounded direct-WAV pass to make the take ready promptly after Stop. The capture fixture used software sources. Physical output and listening remain pending. The checkpoint is on `manual/060-session-recording-streaming` based on `b6d2d71`. Independent review, merge and installation follow the direct-WAV pass.
