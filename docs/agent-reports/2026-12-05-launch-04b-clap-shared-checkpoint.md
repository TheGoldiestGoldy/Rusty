# Launch 04B shared-memory checkpoint

## What changed

The retained shared-memory primitives now carry live CLAP audio, MIDI, and
parameter events to an explicitly selected worker. The worker and parent
bridge keep independent descriptor ownership. The mapping is sealed against
size changes and the child stops waiting when the parent's control pipe closes.
A dropped block publishes a missed result so the slot can be reused.

The bridge preserves the engine's block sequence after the ring exchange. The
child signals audio completion before sending pipe-based parameter and state
replies. This ordering allows a saved state larger than a pipe buffer to
complete. Incomplete control replies end the stream and leave the existing dry
fallback in place. Offline CLAP and VST3 keep their existing pipe path and
the application still uses the existing 512-frame bridge delay.

## Verification

- Rust 1.97.0 engine ring tests passed 8/8. Child-process parameter tests passed 3/3.
- The in-tree CLAP instrument and effect returned sample-stamped audio, a
  parameter report and a 128 KiB state reply on the same connection. The next
  block continued correctly.
- The Rusty graph fixture verifies that the shared worker's PCM arrives at the
  original bridge delay, with the same block sequence and no missed fixture
  blocks.
- The locked workspace suite passed 852 tests, with 19 ignored. The release
  allocation suite passed 43/43. Formatting, strict Clippy, dependency notices
  and all 25 compliance fixtures passed.

## Remaining for 04B

Agent 03's plug-in transport/controller contract is still unmerged. VST3
shared-memory support, transport headers, and the per-insert delay reduction
require qualification on that contract. The 16-instance, ten-minute soak and
owner hardware acceptance remain open. This checkpoint does not satisfy the
Agent 05 dependency on a reviewed and merged shared-memory plug-in host.
