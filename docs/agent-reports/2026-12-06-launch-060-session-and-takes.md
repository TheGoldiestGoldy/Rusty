# 6 December 2026 · Session clips and recorded takes

## Implementation

- The normal realtime graph compiler prepares streamed Session voices in `studio.rs`, `session.rs` and `session/streamed.rs`. Each voice uses the shared media worker. Quantized launch preparation and loop/relaunch generations keep old PCM out of the new pass. Graph adoption carries unchanged readers and cursors to the replacement lane.
- `studio_recording.rs` gives each writer exclusive ownership of its partial path. A finalized take replaces no existing file. Studio validates the loaded asset's frame count against the writer result before attaching the clip to the project. The direct-WAV follow-up records block checksums and base peaks on the writer thread. `media/recording.rs`, `media/pcm.rs` and `media/peaks.rs` prepare a reader from the writer-owned file on Stop.

## Verification

- `cargo +1.97.0 test --workspace --locked` under Xvfb and private null audio passed 881 tests with 21 ignored. Coverage includes count-in, the exact punch boundaries, storage collisions and full-disk behavior.
- `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` passed 47 tests, including the streamed Session launch, switch, stop, relaunch and graph adoption fixture.
- A 31-second source played past its 96,000-frame prepared head through the normal Session compiler. The test matched resident output across a live graph adoption, a reversed and repitched slot switch, stop and relaunch.
- `cargo +1.97.0 test -p daw-ui --release --locked thirty_minute_take_finalizes_and_reopens_without_resident_decode -- --ignored --nocapture` passed on the converted-cache checkpoint and the direct-WAV follow-up. The writer produced 86,400,000 stereo frames at 48 kHz. Stop-to-ready fell from 9.111 seconds to 11 milliseconds. First playback matched a resident reference. The direct asset retained 768,000 PCM bytes with zero decoder calls and no cache creation at Stop.
- The first cold reopen built the canonical cache in 8.470 seconds with a classification PCM high-water of 18,874,368 bytes and one decoder call. The second reopen made zero decoder calls. The reopened asset matched the first rendered block and samples at four positions. Its whole-file SHA-256 differed from the live backing's format-and-PCM identity.
- Strict Clippy, formatting, diff, source compliance, notices and release app/worker compilation passed. The verification directory `target/validation` is local and ignored.

## Remaining acceptance and handoff

The capture fixture used software sources. Physical output and listening remain pending. The cold reopen still scans and validates the whole WAV through the existing loader. The candidate is on `manual/060-session-recording-streaming` based on `b6d2d71`. Independent review, merge and installation follow exact-head verification.
