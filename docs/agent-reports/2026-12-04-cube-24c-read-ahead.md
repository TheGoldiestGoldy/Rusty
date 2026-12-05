# Cube 24C: per-voice read-ahead transport

## Resume handoff — transport stage, 4 December 2026

**Owner-assigned OpenCode implementation lane.** The owner instructed the
OpenCode session to start 24C after it completed the 24B review, merge and
installation, because the Codex backend was stopped on workspace credits.
Enrollment: queue commit `4f01843` (24C + review24C, product dispatch left
paused while this session owns the `cube-24C` worktree). Worktree
`/home/johnny/Projects/Rustie-wt/cube-24C`, branch `cube/24C`, base merged
main `7aa8161b729b3f57003e20672637f71e6789f04c`.

### 1. Scope (per `tasks/24C-read-ahead.md`)

The bounded stage stays inside `crates/daw-engine/src/media/` and a separate
integration test target, avoiding `driver.rs`, `lib.rs` and
`tests/rt_no_alloc.rs` retained by blocked 25B. No production playback path
calls the transport yet.

- `media/transport.rs` (new): `MediaTransport` owns one normal-priority
  reader thread and a registry of voices. `VoiceReader` is the audio-thread
  consumer; `VoiceControl` retires a voice off the callback; `VoiceProducer`
  is the off-thread producer used by the reader and by deterministic tests;
  `SeamReader` samples a prepared two-second loop-seam window (look-back plus
  post-wrap) without disturbing a live cursor.
- `media/cache.rs`: additive `StreamedAsset::source_frame_count()` accessor.
- `media/mod.rs`: module export list.
- `tests/media_transport.rs` (new): 15 deterministic tests.

### 2. Design decisions the reviewer should check

- **Direction-aware ring ordering.** Forward voices buffer ascending frames;
  reverse voices buffer descending frames so the frames a voice finishes with
  always sit at the FIFO's reclaimable front. Both directions share the same
  fill window (two seconds of source frames), retention boundaries
  (cursor-1 forward, cursor+2 reverse) and segment tagging.
- **Tagged segments.** Each segment carries generation, first frame and
  count. A voice's `seek` bumps the generation and reclaims the partially
  consumed front segment, so an in-flight read that finishes after the seek
  is discarded by tag instead of played. `expected_next` realigns to the
  published boundary whenever the ring has fully drained.
- **Bounded callback work.** Stale discard is capped at 32 segments per call
  (enough to clear a full two-second ring at 96 kHz in one call); segment
  crossing and reclamation are capped at two segment payloads per call; the
  interpolation window is a fixed 16 frames allocated at construction.
- **Fades and episodes.** Intentional silence (outside the source) never
  counts. One episode per transition into starvation; a continuous gap keeps
  the same episode. Recovery fades into the first valid frame: at least 64
  frames, extended to `ceil(peak/0.01)` (max 512) so the adjacent-sample
  step stays within -40 dBFS. Documented residual: a starvation that starts
  exactly at a render-block boundary can still step by the last valid sample,
  because previously returned blocks cannot be revised.
- **Reader thread.** Services the emptiest voice first, reads through the
  checksummed `BlockingReader` in 64 KiB segments (forward on disk, reversed
  in the ring for reverse voices), keeps two seconds filled ahead of the
  published boundary, backs a voice off until it seeks again when its cache
  fails validation, and joins on shutdown from the control thread.
- **Varispeed contract.** `advance_to` publishes and reclaims once per block;
  `frame_at` pulls a bracket window and matches `drum_rack::hermite` and its
  boundary behaviour (verified against a reference mirror in the tests;
  `drum_rack::read_interpolated` stays `pub(crate)`, so the mirror is the
  equivalence proof available to an integration test). Integer positions use
  a direct copy. Positions must advance monotonically within a generation;
  the interpolated path reports `Valid`/`OutOfRange`/`Unavailable` and the
  caller owns its recovery ramp — the transport still counts the episodes.

### 3. Verification

Exact commands, logs and exits are under `target/cube-24c-validation/`.
Everything uses Rust 1.97.0, the worktree's own target and two Cargo jobs.

| Check | Result |
| --- | --- |
| `media --lib` unit tests | pass (cache/peaks/pcm regressions intact) |
| `media_cache` integration (24B) | 17 passed, 1 ignored |
| `media_transport` integration (new) | 15 passed |
| Formatting / strict workspace Clippy | both clean |
| Release `rt_no_alloc` (regression gate, file untouched) | pass |
| Workspace tests under Xvfb + process-local Mesa EGL | pass |
| Explicit 96 kHz decode and 20-minute memory tests | pass |

Deterministic tests cover: a paced full pass with ring exhaustion and refill
(bit-identical to the cached PCM, first-chunk parity), stale-generation
rejection after a seek (late in-flight data never plays), one episode per gap
with the -40 dBFS recovery-step bound on a full-scale constant signal, seek
into an unfilled range with the measured time to the first valid sample,
intentional EOF silence without underruns, a bit-identical reverse pass,
varispeed brackets against the reference at rates 1.0/0.05/0.7/4.0 plus
source-boundary brackets, an armed counting allocator proving the consumer
paths allocate nothing across read, seek, starvation and interpolation, seam
look-back/post-wrap sampling with an undisturbed cursor, independent cursors
on one shared asset, reader-thread forward and reverse parity through a real
cache, graceful starvation after in-place cache corruption (no panics, no
wrong data, backoff until a new generation), and retirement reclaiming voices
while a survivor continues.

### 4. Limits

The transport does not serve from the RAM head or offset windows at seek yet;
that is graph wiring (it needs the clip offset mapping). `EngineTelemetry`
`DISK` counters, the Settings memory budget, recording-finalize streaming,
export's blocking mode and the paced 32-track underrun count remain later
stages. The graph/Session integration must reconcile the merged 25A driver
and realtime-test ownership before touching `driver.rs` or `rt_no_alloc.rs`.

### 5. Git and files

Clean `cube/24C` at implementation commit
`f6fce67325d6fb18b20f4030de3e55381dd0239e` (8 files, 2,291 insertions), pushed
to `origin/cube/24C`; draft PR #68 targets merged main `7aa8161b`. All changed
paths are owned by the 24C queue entry. Independent review via `review24C` is
queued in the coordinator with `tasks/24C-read-ahead-review.md`; the
implementation lane belongs to the owner-assigned OpenCode session, so the
reviewer must be a different session. No merge or installation yet.


## Exact-review repair, 4 December 2026

The earlier sections record the original checkpoint. The independent review of
`e9efaad0851a9bd386ab51d4c88d3d636a2d04cd` rejected that candidate on seek
publication, scheduling fairness, interpolation, declicking, block cleanup
and prepared PCM coverage. The repair reuses the enrolled worktree and PR #68.

- Position and direction are published between sequence markers. The disk
  reader ignores partial requests and rechecks the seek generation after I/O.
- The scheduler skips EOF and full rings, prioritizes the lowest coverage in
  either direction and re-enables a failed reader on a new generation.
- The callback uses one cleanup budget per block, blends from its last emitted
  frame across starvation and seek, and uses the same prepared windows and
  Hermite calculation for forward and reverse interpolation. The graph caller
  must render the fade sample carried by `FrameStatus::Unavailable`.
- Tests compare every expected sample at four rates in both directions. They
  cover mixed prepared-window/ring brackets, a full pass across both stores,
  late writes after consecutive direction changes, unavailable PCM during
  corruption and callback allocation guards.

The rejected-source regression run recorded an approximately 0.99997 FS
cross-block step and failures in reverse interpolation and the aggregate
cleanup test. Focused repaired runs measured a maximum 0.00999993 FS
adjacent-sample change on constant signed PCM, including entry and exit across
blocks. The scripted seek resumed valid PCM at output frame 512 after the
seek. That delay came from the fixture's forced refill schedule. These
measurements are for the isolated transport.

Source-bound command, exit and result files for this candidate are stored
under `target/cube-24c-validation/review-repair/` on the workstation. Review
and integration are separate coordinator gates. Arrangement, Session, offline
export, recording, Settings, waveform drawing, the paced 32-track test and
hardware/listening acceptance remain open.


### Second exact-review repair

Review of `67c513d` blocked integration on an integer-to-fractional ring
boundary, starvation of other ready voices during repeated seeks, duplicate
underruns during one continuous gap, and an off-by-one seam coverage check.
The repair retains the prior interpolation overlap when a segment is retired.
A ready voice waiting a round can outrank a continuously seeking peer, and
invalidated I/O backs off. A seek during a gap preserves its episode and fade.
Seam construction verifies the final in-range bracket sample directly.

The integer/fractional, continuous-gap and seam regressions reproduced on
`67c513d`. The repaired corruption test now ends its previous gap through
intentional EOF before asserting the next episode. The scheduler test checks
the coverage priority before a peer becomes overdue and the ordering after.
Source-bound records are under `target/cube-24c-validation/review-followup/`.


### Boundary and retirement review repair

The review of `80ef4f0` found a recovery tail that could cut at EOF, a
signed-zero difference at integer varispeed positions, and a retirement test
that did not require a disk refill. The new regressions reproduced a
0.8399714 FS EOF step and the signed-zero mismatch. The consumer now renders
an active recovery into intentional silence, uses the shared Hermite
calculation for all varispeed positions, and retains direct copying in
unit-rate block reads. Callers must render the output carried by both
`FrameStatus::Unavailable` and `FrameStatus::OutOfRange`.

The retirement regression verifies that the reader removed the retired slot,
then seeks its surviving peer past both prepared windows and waits for
current-generation disk PCM. Evidence is stored under
`target/cube-24c-validation/review-boundaries/`.


### Seam parity and caller contract repair

Exact review of `4915056` found a separate signed-zero mismatch in the seam
sampler. The new float-WAV regression reproduced it bit for bit. Seams now
expose direct reads for unit-rate playback and explicit Hermite reads for
varispeed, including at integer source positions. The limitations entry
documents the recovery samples the caller must render. The test allocator
documents the safety invariants for its System allocator forwarding.
Evidence is stored in `target/cube-24c-validation/review-seam/`.
