# Launch 080 · Streaming qualification

## 1. Implementation

The normal Arrangement WAV compiler now uses checked disk reads for streamed
media. It retains two fixed PCM windows per clip to cover playback and distant
loop seams. Resident clips keep their existing render path. Clip timing,
resampling, fades and effects use the same coordinates and processing. The WAV
writer stops on a source error and its cleanup removes the failed output.

`crates/daw-engine/src/graph/offline_clip.rs`, `graph.rs`, `graph/streamed_clip.rs`
and `media/pcm.rs` implement the bounded reader. `offline.rs` returns reader or
writer errors to the caller. `engine.rs`, `driver.rs` and `session.rs` keep
blocking sources out of realtime entry points and Session voices.
`crates/daw-ui/src/studio.rs` and `studio_export.rs` connect the reader to normal
mixdown. `studio_streaming_tests.rs` exercises the application paths and
`docs/AUDIO_ENGINE.md` defines the warp requalification checks.

## 2. Current state

There is no layout change. The normal WAV regression compares file bytes for
forward, reverse and varispeed playback using trim, clip fades and a filter.
The engine test also checks an active loop and verifies that a read failure
reaches the caller before handing out a corrupted render chunk.
An independent review identified repeated refills when varispeed taps crossed
an aligned boundary. The reader now refills once for the full valid tap span
and extends the window in the playback direction. A half-speed regression
checks forward and reverse PCM and bounds refills over three cache blocks.

## 3. Verification

The numbered 080 handoff contains the exact tested source and the captured
results for formatting, strict workspace Clippy, workspace tests, release
allocation and media fixture tests, and the release binary build. Run the
release workloads from an existing disk-backed directory set in
`RUSTY_STREAMING_TEST_DIR`:

```bash
cargo +1.97.0 test --release --locked -p daw-engine varispeed_crosses_windows -- --nocapture
cargo +1.97.0 test --release --locked -p daw-ui paced_32_streamed_arrangement_tracks_for_sixty_seconds -- --ignored --nocapture
cargo +1.97.0 test --release --locked -p daw-ui twenty_minute_arrangement_import_full_pcm_parity_and_mid_file_seek -- --ignored --nocapture
cargo +1.97.0 test --release --locked -p daw-ui private_pulse_32_streamed_tracks_separates_driver_xruns -- --ignored --nocapture
```

The third workload expects a private PulseAudio Unix socket in `PULSE_SERVER`
and a null sink named `rustyqa`. It measures that driver's idle and streaming
XRUN counters separately from streaming starvation. The portable paced
workload uses 32 unique 60-second assets at 48 kHz with 256-frame callbacks,
then performs a seek outside the prepared heads. Its seek comparison renders
the reference after the callback capture, in the engine's 128-frame blocks.

## 4. Limits

Memory figures cover decoded PCM storage only. Retained heads, live ring
storage, import classification and offline scratch have separate counters.
Allocated offline scratch scales with clip count. Normal filesystem caching
applies to the NVMe test. The timer-based run measures software PCM timing,
while the null sink measures software-driver callback behavior. AIR 192|6
analogue playback and acoustic latency require the hardware session.

## 5. Next priorities

Review the candidate and rerun the normal export action in a private desktop
session. Requalify edited clips, seeks, loop seams, the paced workload and the
allocation guard when warp changes their sampling or timing.

## 6. Git and evidence

Branch `manual/080-streaming-qualification`, starting from `7c25047`. The
numbered 080 handoff records the candidate, PR and independent review or
integration state. Local raw output is in the 080 worktree's ignored
`target/validation-080/` directory. The fixtures are synthetic.

## 7. Handoff

Use the numbered 080 handoff for exact evidence and the first integration
action. The separate export work under PR #70 remains owned by brief 200.
