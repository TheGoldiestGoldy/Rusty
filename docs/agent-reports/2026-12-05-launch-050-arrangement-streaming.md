# Brief 050 · Arrangement disk streaming

**State** · Implementation candidate. Independent review, GitHub CI, merged-main
installation and physical listening are pending.

## What changed

- `crates/daw-ui/src/studio.rs` and the boot loader classify imported and
  reopened audio through the existing media loader. The waveform overview reads
  peak data for streamed sources, and the Arrangement compiler prepares one
  reader voice per streamed clip. Short files and `RUSTIE_STREAMING=0` use
  resident PCM.
- `crates/daw-engine/src/graph/streamed_clip.rs` connects read-ahead to the
  existing clip lane. Trim, source offset, reverse, repitch and envelopes
  share the resident playback calculations. Loop changes travel with the graph
  prepared for the new seam. The renderer returns retired graphs to the
  control thread.
- Session playback, recording finalization and offline export still use resident
  PCM. Overlapping resident consumers share the streamed asset's fallback
  buffer while active. The app drops its strong reference once the consumer
  graphs and jobs retire.

## Verification

| Check | Result |
| --- | --- |
| `cargo +1.97.0 fmt --all -- --check` and `git diff --check` | Passed |
| `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo +1.97.0 test --workspace --locked` under Xvfb with Mesa EGL | 878 passed, 20 ignored |
| `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 46 passed, including streamed lane seek, loop, live swap and retirement |
| `cargo +1.97.0 test -p daw-ui --locked twenty_minute_arrangement_import_full_pcm_parity_and_mid_file_seek -- --ignored --nocapture` | 57,600,000 stereo frames matched resident output bit for bit |

The 48 kHz fixture used the normal app import handler and Arrangement
compiler. Its WAV SHA-256 was
`faf98b3adbe9574cc0fc0c1831dfa982492a9af29dc1756fac6e202e96392fec`.
In the paced full pass, audio PCM retained by the streamed asset was
768,000 bytes and its read-ahead ring reserved 833,744 bytes. The
decoder's classification buffer peaked at 18,874,368 bytes. These counts
measure those audio buffers in the fixture. The largest sample step after
the middle seek was 0.00333738 FS (−49.5 dBFS). The first fully matching
128-frame block began 384 project frames after the seek.

Focused tests cover forward, trimmed, offset, reverse and repitched clips,
loop wrap, Session source identity and the resident Arrangement export
path. This run used compiled PCM and synthetic audio. Desktop smoke,
hardware output and listening are pending.

## Limits and handoff

The app's normal import and File → Open paths still prepare media on the
control thread. A 20-minute load, especially on a cold cache, may leave
the UI busy during preparation. Each live voice allocates a ring before
it enters the callback. Session media, recorded takes, the project-wide
budget, disk-underrun readout and disk-backed export remain downstream.

Started on `manual/050-arrangement-streaming` from
`12f33a2c66513d08a8311bbf052d815531235b64`. Review the exact published
source with attention to loop preparation, source adoption and retirement.
The numbered launch brief records the candidate and integration state.

Try File → Import audio with a long WAV, then play, seek to the middle
and loop a region. Reverse or repitch that clip and listen across the seam.
For resident comparison, launch a separate app process with
`RUSTIE_STREAMING=0` and import the same asset.
