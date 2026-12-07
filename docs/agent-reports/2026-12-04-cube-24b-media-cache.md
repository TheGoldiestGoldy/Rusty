# Cube 24B media cache

## Resume handoff — source length and retained PCM, 4 December 2026

**Checkpoint blocked on Git metadata.** The repair is in the working tree of
`cube/24B`, based on clean `649e83c03e123a01a614100c91948085ba4d5327`.
The original 24A base is `684762ff0695ea05d9962f42b18935b8c2a5616a`.

### 1. Implementation

- `crates/daw-engine/src/audio_file.rs` checks the total **decoded input**
  against the fixed-block demuxer's frame count or FLAC STREAMINFO's optional
  sample count before completing a chunked load. Symphonia also uses EOF to
  signal a normal end. Duration estimates from other demuxers cannot establish
  truncation. Disabled streaming continues to call the original decoder.
- `crates/daw-engine/src/media/cache.rs` advances the manifest to RMC3.
  A valid RMC2 payload still requires a new decode. Each live `SampleWindow`
  owns its per-asset lookup table, which holds weak links back to the windows.
  An offset can outlive the stream while its unused head is freed.
- `crates/daw-engine/src/media/mod.rs` makes resident registration retain the
  shared handle for the caller's exact frame allocation. Decoded PCM can reuse a
  registration only when the identity and sample bits match. The weak index
  points to the small owner object so it cannot pin an idle PCM slice.
- `crates/daw-engine/tests/media_cache.rs` adds five regressions and extends
  cache-reader parity to Rubato's actual input block in both conversion directions.

### 2. Observable behavior

A mono fixture declared 24,000 frames at 8 kHz and was shortened after complete
packets had crossed the one-second threshold. Two fresh enabled loads failed
and left only the per-key lock. Disabled streaming returned the legacy PCM
prefix bit for bit. A FLAC fixture with no total delivered all 4,096 frames.
Declaring 8,192 in the same fixture produced a frame-count error.

Registering a reloaded resident reused its original allocation. A retained
2,003-frame offset window was still counted and reused after dropping the
stream. A separately retained head was also reused. Cache-reader tests compare
both channels and the output length against the resident decoder at the
4,116-frame 44.1→48 kHz and 4,160-frame 48→44.1 kHz input boundaries.

### 3. Verification

The exact commands, outputs and exit codes for this repair are in
`target/cube-24b-validation/declared-length-and-sharing/`. The source manifest
covers the six Rust source/test files in the original stage diff and Cargo.lock.
Commands use Rust 1.97.0, the worktree target and one Cargo job. Workspace tests
ran under Xvfb with llvmpipe and the Mesa EGL vendor file.

| Check | Result on the edited source |
| --- | --- |
| New regressions | Four failures and one pass before repair (101). All five passed after repair (0). |
| Media unit tests | 7 passed, 1 ignored |
| Media cache integration | 17 passed, 1 ignored |
| Explicit 96 kHz decoder beyond the resident cap | 1 passed |
| Workspace | 728 → 733 passed, 0 failed, 19 ignored |
| Formatting and strict workspace Clippy | Both passed |
| Explicit 20-minute cache and release realtime allocation tests | 1 and 37 passed respectively |
| Source manifest and whitespace | All 7 hashes matched. Base-to-HEAD and base-to-working-tree diffs passed. |

The 57,600,000-frame release fixture retained 1,536,000 PCM bytes including
a 768,000-byte head and a 768,000-byte midpoint window. The classification
buffer reached 18,874,368 bytes of capacity. The peak file used 4,800,044
bytes on disk. Codec, resampler, I/O workspace and allocator overhead are
outside the retained PCM count.

### 4. Limits

Resident reuse across wrapper drops is covered for frames registered in
`ResidentMemory`. Callers that detach a bare frame slice must keep the asset
or its registration to retain that sharing guarantee. Unknown-duration input
has no sample total to check at EOF. These are control-thread loader tests.
Application playback, paced 32-track streaming, Play/seek timing and hardware
listening remain later gates. The repair changes no UI.

### 5. Next priority

Checkpoint this candidate in the existing worktree. Independent review needs
the resulting commit and the matching source manifest.

### 6. Git and files

`git add` exited 128 because the read-only worktree metadata prevented creation
of `/home/johnny/Projects/Rustie/.git/worktrees/cube-24B/index.lock`. The
four Rust paths above, `CHANGELOG.md`, `docs/AUDIO_ENGINE.md`,
`docs/KNOWN_LIMITATIONS.md` and this report are modified. No untracked product
files, commit, push, merge, or installation. PR #67 was open at the starting
revision. The prior failures, review findings and measurement records follow.

### 7. Next-agent handoff

The coordinator recorded 24B attempt `24B-2ab5940241f84174b3b14c7196bddf54`
running and review24B queued at startup. The supervisor can run
`sha256sum -c target/cube-24b-validation/declared-length-and-sharing/source-sha256.txt`,
verify the owned diff, commit it from a writable Git context and bind the
resulting SHA to the retained checks. This owned report carries the resume
entry for the external brief. Session and weekly usage and resets are unknown.

## Previous same-loader repair

## 1. Implementation

The 24B loader builds bounded, session-rate PCM and waveform peaks on disk.
On a same-loader hit it compares the file versions of the manifest, PCM, block
checksums and peaks against the publication used by the retained handle.
Missing or changed files take the ordinary locked validation and rebuild path.

## 2. Observable behavior

On the reviewed predecessor, an in-place PCM edit left the decoder call count
at one and the loader returned the damaged handle. On the repair, the same
case performs a second decode and a full positional read matches the original
source sample for sample. The test also truncates checksums, replaces the peak
file and removes the manifest. An intact reload returns the same shared handle.

## 3. Verification

Source `c02d9e1a1ec604172d7448f4a320958cae7354fa`, Rust 1.97.0.
Exact commands, outputs, exits and hashes are in
`target/cube-24b-validation/same-loader/` in this worktree.
Cargo commands explicitly specify its target and one build job.
The workspace command uses Xvfb, llvmpipe and
`__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json`.

| Gate | Result |
| --- | --- |
| New regression before and after the repair | Reproduced (exit 101), then passed (exit 0) |
| Workspace | 727 → 728 passed, 0 failed, 19 ignored |
| Media unit and cache integration | 7 and 12 passed respectively |
| Explicit 20-minute cache and long 96 kHz decoder cases | Both passed |
| Release realtime allocation suite | 37 passed |
| Format, strict workspace Clippy, whitespace and source hashes | Passed |
| Compliance fixtures, SPDX/content and third-party notices | 25 fixture tests passed and both checks passed |

The 20-minute run measured 1,536,000 retained PCM bytes including its
768,000-byte head and midpoint window. The classification buffer reached
18,874,368 bytes of capacity. These figures exclude codec, resampler, I/O and
allocator overhead.

## 4. Known limitations

The application still uses the resident playback path. Play/seek latency, the
paced 32-track test, recording, export and hardware listening remain open.
The generated disk cache has no eviction policy. See `docs/KNOWN_LIMITATIONS.md`
for its location and cleanup procedure.

## 5. Next priorities

Obtain independent review on the repaired commit and CI on the current-main
merge candidate. The next engineering stage adds per-voice read-ahead.

## 6. Git state and deliverables

Branch `cube/24B`, original base `684762ff0695`, repaired source `c02d9e1a1ec6`.
The repair changes `crates/daw-engine/src/media/cache.rs` and
`crates/daw-engine/tests/media_cache.rs`. This documentation checkpoint updates
the agent report and known limitations. Delivery is tracked in
[PR #67](https://github.com/TheGoldiestGoldy/Rusty/pull/67).

## 7. Next-agent handoff

Verify the exact PR head, clean tree and source hashes. The red regression is
retained separately from passing checks. Use the existing 24B coordinator claim
for review. Before enrolling 24C, verify 24B integration and reconcile the
driver and realtime-test paths with the owner of brief 25.
The launch-plan brief records current review, merge and installation status.

<details>
<summary>Superseded checkpoints and original failure evidence</summary>

## Independent-review repair — 4 December 2026

Review rejected original candidate `3b1a385`. Source commit
`1061a357cb011d43802f035fd9e1c86003569859` resolves its three findings.

- The chunked decoder checks the planned FFT dimensions before asking Rubato
  to allocate. The legacy resident decoder follows its original path. A 1 Hz
  source at a 48 kHz session rate fails the streamed conversion safely.
- The versioned cache marker now binds a per-block SHA-256 checksum file.
  The checked reader rejects same-length corruption and unexpected truncation.
  Readers of an atomic cache replacement retain the original valid file.
- Resident buffers, heads and offset windows share storage across loaders.
  A weak sharing entry keeps only a small handle after the last window owner
  drops the PCM buffer. The concurrent-load test covers one decode and shared
  heads and offsets. The resident test covers sharing across loaders too.

The final source logs, command records, exit files and hashes are in
`target/cube-24b-validation/cache-review-final/`. Rust 1.97.0 formatting,
whitespace and strict workspace Clippy passed. Focused media passed 7 with 1
ignored. Cache integration passed 11 with 1 ignored. The explicit 20-minute
case and 96 kHz case passed. The release realtime suite passed 37. Workspace
tests passed 727 with 0 failures and 19 ignored under process-local Mesa EGL.
An intervening development run compiled a test against the previous window
API and exited 101. The fixed-source rerun above supersedes that log.

The repaired cache retained 768,000 bytes for the head and 768,000 bytes for
the midpoint window on both the 20-minute and one-hour tests. On the one-hour
fixture, the cold build took 13.98 s and the warm load took 7.79 s with zero
decoder invocations. These are isolated loader results. The 1.38 GB resident
baseline, physical audio and later graph stages retain the scope described
below. Fresh review and CI bind to the revised draft PR #67 candidate.

## Cache implementation and validation — 4 December 2026

Source checkpoint `cbbb9f68622857a91411d11e42ede00fcefa60a3` on `cube/24B`
adds a control-thread loader, streamed asset handles, shared prepared windows,
a blocking reader, and persisted waveform peaks. The loader keys session-rate
stereo f32 files on source SHA-256 and sample rate. It checks the source again
after conversion and uses a per-key lock, unique temporary files, digest-bound
metadata and a final marker rename. The cache keeps open descriptors so a
later atomic replacement does not switch the data underneath a reader.

Final source logs, command records, exit codes and SHA-256 manifest are under
`target/cube-24b-validation/cache-candidate/`. Checks used Rust 1.97.0 and this
worktree's Cargo target. Strict Clippy and the release and workspace suites used
one build job. The workspace run used process-local Mesa EGL under Xvfb.

| Check | Result |
| --- | --- |
| `cargo +1.97.0 fmt --all -- --check` and base-to-head whitespace | Passed |
| `cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo +1.97.0 test -p daw-engine --locked media --lib` | 7 passed, 1 ignored |
| `cargo +1.97.0 test -p daw-engine --locked --test media_cache` | 8 passed, 1 ignored |
| Release `media_cache` 20-minute test, explicitly selected with `--ignored` | Passed |
| Chunked 96 kHz decode past the resident frame cap, explicitly selected with `--ignored` | Passed |
| `cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc` | 37 passed |
| `cargo +1.97.0 test --workspace --locked` | 724 passed, 0 failed, 19 ignored. The 24A base had 713 passes. |

For 20 minutes of 48 kHz stereo, the head and midpoint window each retained
768,000 bytes. Peak data on disk used 4,800,044 bytes. The classification
buffer peaked at 18,874,368 bytes of capacity before streaming began. These
figures track PCM buffers and the peak file separately from codec, SRC, I/O
workspaces and allocator overhead.

On the same synthetic 60-minute, 48 kHz stereo WAV, the resident decoder in
`684762ff0695` retained 1,382,400,000 PCM bytes. The cache loader retained
1,536,000 with a two-second head and two-second midpoint window. Both probes
verified known PCM at the beginning, midpoint and end. The resident decode
took 1.74 s, cold cache build 13.44 s and warm load 9.18 s on these runs. The
warm loader invoked the decoder zero times. It still hashes the source, PCM
and peaks to validate reuse. These are isolated loader timings. Playback and
seek latency, the 32-track paced run and physical audio acceptance remain open.

Upstream `af92d2d` contains the separate 25A driver and realtime-test changes.
The synthetic merge with this cache source was conflict-free. Keep the 24B
review commit scoped to its original owned paths, and verify and test the exact
GitHub merge candidate against current main before integrating. The local
source candidate is ready for independent review. There is no 24B pull request
or installation from this branch.

## Historical recovery records

## 1. What I implemented

The first attempt left an off-thread decoder that delivers PCM in chunks and a test that compares every sample bit with the resident decoder. Post-reboot recovery removed a compiler warning and simplified resampler selection. The resident decoder entry point is unchanged.

## 2. Current state / screenshots

The application still decodes imported audio into RAM. The new decoder has no playback caller.

## 3. Verification

The first `media --lib` build exited 101 after `rustc` received SIGKILL while compiling `syn`. Its one-job retry log stops during dependency compilation. The subsequent reboot ended the attempt without a terminal record. Both logs are retained under `target/cube-24b-validation/`.

After recovery, `CARGO_BUILD_JOBS=1 cargo +1.97.0 test -p daw-engine --locked audio_file::tests --lib` ran against the existing worktree target and passed 5 tests with 1 ignored. The chunked decoder test covered mono and stereo at the original rate, both 44.1/48 kHz rate conversions, and short and partial chunks. See `recovery-audio-file-final.log` and `.exit`. `cargo +1.97.0 fmt --all -- --check` and `git diff --check` passed. The focused result covers `audio_file.rs` SHA-256 `8b4c2f033676447febaac45a02bd229a70814816ec01763cd756470ef9591d86` and `Cargo.lock` SHA-256 `fed2453581ad1addbdff46bd8ce8b94677fb62e716ee657b77dc86f9b7517e15`.

## 4. Known issues and honest limitations

The helper still enforces the resident frame cap. At 48 kHz, a 60-minute file reaches that cap exactly. At higher rates the same duration exceeds it. Keep the resident behavior and resolve the streamed limit before completing the cache. Session and weekly usage and resets are unknown.

## 5. What remains and recommended next priorities

Implement the cache, sharing and accounting, blocking reader, head and offset windows, and persistent peaks. Run the required cache and broader validation before exact-commit independent review. The focused decoder tests establish only this checkpoint's parity cases.

## 6. Git and files

`cube/24B` starts at `684762ff0695ea05d9962f42b18935b8c2a5616a`. The local recovery checkpoint contains this report and `crates/daw-engine/src/audio_file.rs`. The cache stage has no pull request.

## 7. Instructions for the next agent / resume handoff

Resume in the existing worktree under coordinator ownership. Follow the bounded 24B brief and preserve 25A's driver and realtime-allocation test ownership. The original 24B attempt and its failure evidence remain in the coordinator history.

## Resume handoff — 4 December 2026, bounded repair continuation

**State: blocked, partial implementation.** Worktree `/home/johnny/Projects/Rustie-wt/cube-24B`, branch `cube/24B`, starting and current HEAD `bd8cc0b8b4c79adc186321cede4ccb2eccb873ee`, original base `684762ff0695ea05d9962f42b18935b8c2a5616a`. Subscription usage and reset readings are unknown. No independent review, push, merge, or installation was performed. The external brief and coordinator state are outside this task's writable paths; the coordinator must copy this handoff there.

### 1. What I implemented

In `crates/daw-engine/src/audio_file.rs`, the chunked decoder now tracks stream lengths with checked `u64` counts and does not apply the resident PCM allocation cap; the existing resident decoder and its cap remain unchanged. A length-arithmetic test and an explicitly run, opt-in long-file test were added. This is only a decoder step: no cache loader or application playback integration exists yet.

### 2. Current state / screenshots

No user-facing UI change; no screenshots. Existing application playback continues using the resident decoder. The long-file test generated a sparse mono 96 kHz WAV with 172,800,001 frames (30 minutes plus one frame), counted each delivered chunk, then removed the test file. It does not measure retained cache PCM or converted long-source parity.

### 3. Verification

Logs and exit codes are in `target/cube-24b-validation/`; previous SIGKILL and interrupted retry logs remain intact. The focused `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-24B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --locked media --lib` passed 6, ignored the new resource-intensive test, and failed 0. Explicit `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-24B/target CARGO_BUILD_JOBS=1 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --locked --lib media_chunked_decodes_past_resident_limit_at_96khz -- --ignored` passed 1, failed 0 in 22.04 seconds. Format check and both working-tree and base-to-HEAD whitespace checks passed. The required cache integration command exited 101: `no test target named media_cache`; this feature and its test have not yet been implemented. These results do not prove audio output, playback, latency, or cache correctness.

### 4. Known issues and honest limitations

The complete cache stage remains unfinished. Git metadata is read-only: `git add -- crates/daw-engine/src/audio_file.rs` exited 128 with `Unable to create '/home/johnny/Projects/Rustie/.git/worktrees/cube-24B/index.lock': Read-only file system`. This run cannot create the required clean commit. The long-file test covers same-rate silence only, not a resampled long file or peak RAM. The original decoder parity test covers the small mono/stereo and rate-conversion cases documented above. An independent exact-commit review remains required.

### 5. What remains and recommended next priorities

Implement the bounded disk cache and source-identity recheck, atomic publication/reuse and corruption/concurrency handling; resident/streamed shared handles and captured kill-switch; deduplicated heads and offset windows and exact retained-buffer accounting; checked non-RT positional reader; persistent validated 256-frame and 4x mip peak pyramids. Add all cache integration, parity, corruption, concurrency, boundary, 20-minute retained-memory and workspace checks required by `tasks/24B-cache.md`. Review long-source resampler parity and bounded decoder allocations. Only then obtain an exact-commit independent review; later work owns the actual realtime reader and graph integration.

### 6. Git and files

Uncommitted owned paths are `crates/daw-engine/src/audio_file.rs` and this report. Retained logs and the source hash manifest are under ignored `target/cube-24b-validation/`. No changes were committed or pushed by this continuation. `driver.rs` and `rt_no_alloc.rs` remain untouched. HEAD and base-to-HEAD diff checks do not include these uncommitted changes.

### 7. Instructions for the next agent

Preserve the current partial diff and original failure logs, then complete the cache brief in this worktree; do not treat this partial checkpoint as complete or independently reviewed. Run the required gates on the final candidate, regenerate the hash manifest, and have the authorized supervisor perform Git bookkeeping when its metadata mount permits it. Preserve 25A ownership and the separate listening/hardware gates.

Additional checks on this partial candidate (all exit 0; logs and `.exit` files in `target/cube-24b-validation/`):

- `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-24B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 clippy --workspace --all-targets --locked -- -D warnings`.
- `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-24B/target CARGO_BUILD_JOBS=2 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe __GLX_VENDOR_LIBRARY_NAME=mesa __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json /usr/bin/xvfb-run -a /home/johnny/.cargo/bin/cargo +1.97.0 test --workspace --locked`: 715 passed, 0 failed, 18 ignored across 24 test-result summaries (including the new opt-in long test).
- `env CARGO_TARGET_DIR=/home/johnny/Projects/Rustie-wt/cube-24B/target CARGO_BUILD_JOBS=2 /home/johnny/.cargo/bin/cargo +1.97.0 test -p daw-engine --release --locked --test rt_no_alloc`: 37 passed, 0 failed, 0 ignored.

These checks apply to the partial source, not a finished cache implementation. `resume-source-sha256.txt` records the changed source SHA-256 `7c945d13098438b013508bc34548908081f7d764483bf9ced7da2494a562b4ed` and Cargo.lock SHA-256 `fed2453581ad1addbdff46bd8ce8b94677fb62e716ee657b77dc86f9b7517e15`.

</details>
