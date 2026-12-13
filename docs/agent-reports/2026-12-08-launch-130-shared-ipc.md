<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Manual 130: shared-memory live audio for both formats

The candidate starts from merged 120 (`885c117d81ac`). Product commit `be25262`
extends the existing CLAP ring to live VST3 effects and instruments through normal
application preparation. Offline export and failed region creation/configuration
retain pipe audio. No dependency or project-format change was needed.

## Contract and safety

The negotiated version-2 header retains stereo f32, 128 frames, three slots,
selected sample rate and fixed slot size. Each slot carries the 80-byte
block-start transport, PCM, MIDI and parameters. The child validates transport,
MIDI/event counts and parameter records before either format calls plug-in code.
Invalid payloads are skipped and the slot is released; the regression verifies
recovery on the next valid sequence. Existing tests cover bad geometry, busy
slots, skipped sequences, unanswered deadlines and dropped jobs.

VST3 uses the scoped processor/controller ownership from 110 and dynamic timing
from 120. It publishes PCM before control trailers; shared trailers retain the
same order as CLAP, while pipe replies retain their original framing. Editor
commands and all variable-length state/parameter payloads remain on the pipe.
No shared-memory operations, locks, syscalls or waits were added to the engine
callback. Stop/death still leaves the callback taking latency-matched fallback,
and worker cleanup happens on the bridge thread.

## Observed qualification

- Rust 1.97.0 locked Xvfb workspace: **948 passed, 0 failed, 33 ignored**
  (prior main: 947 passed, 31 ignored). The two new optional application tests
  are run explicitly locally and in CI after the VST3 fixture is built.
- Strict locked workspace Clippy, formatting, source compliance, notices and
  diff checks passed. Release `rt_no_alloc`: **49 passed**.
- Shared VST3: both component layouts, effects and instruments, 80 editor
  cycles; final measured run **691 blocks, 0 late, 0 substituted**, maximum
  measured reply **0.67 ms** against 512 frames / 48 kHz. Earlier run measured
  694 blocks, zero late/substituted, maximum 0.52 ms. Includes held attach,
  formatting and state callbacks, restore, crash/reopen, transport and dynamic
  0 → 256 → 0 latency/PCM checks with the same worker.
- Pipe compatibility: the same matrix passed **779 blocks**, zero late or
  substituted, maximum reply **0.24 ms**.
- The application compiled and swapped its live graph through 20 structural
  edits while retaining VST3 PID **155719**. The unchanged CLAP adoption test
  also passed in the full workspace. Both verify the actual child's memfd map.
- Production-entry fault test: SIGSTOP, SIGCONT and SIGKILL on CLAP and VST3;
  substitutions occurred, callbacks remained responsive, and both children were
  reaped after bridge join. Initial worst 128-frame callbacks were **72.145 µs**
  and **90.49 µs**, respectively. The follow-up assertion checks exact dry
  samples after the killed effect's queued wet blocks have expired.

The first corruption test used a masked flag byte and did not corrupt the
transport. The corrected test uses an invalid zero meter numerator and passes;
no validation was weakened. Logs are retained under
`/home/johnny/.cache/rusty-build/brief130-*`. PR #95 carries exact-head CI and
independent automated code-review evidence; the numbered brief records final
review/integration/install state after those gates complete.

## Practical limits and following work

Bridge delay remains **512 frames**. Manual 140 owns minimum stable delay,
16-instance ten-minute soak and baseline CPU/capacity comparison; this report
makes no capacity or ≤256-frame claim. A slow control-pipe transfer may still
delay later bridge exchanges, although it cannot block the callback. These
fixtures do not establish hardware listening or compatibility with every
release-target plug-in. No 090/040 hardware measurement was performed here.

Storage stayed under the owner budget after reclaiming verified inactive
compiler caches. Source patches, Git worktrees, reports, installed versions and
archives were preserved. Build target: `/home/johnny/.cache/rusty-build/target`,
incremental disabled. The numbered brief records before/after totals and the
cleanup inventory; nothing unique needed archiving.
