# Rustie Agent Report: 27 December 2026 / Stop clearing a megabyte for every PulseAudio read

> **Status:** Implemented.
> **Workspace:** `Rusty-wt/pulse-idle`
> **Agent and date:** Claude Opus 5.6, 27 December 2026

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| PulseAudio client | `third_party/pulseaudio/src/client/reactor.rs` | The read buffer is cleared once and keeps a count of the bytes in use. Before, 1 MiB was cleared before every read from the server. | Working |
| Vendoring | `third_party/pulseaudio/`, `Cargo.toml`, `Cargo.lock` | A copy of the published 0.3.2 crate, the newest release, with the one change above. The example programs are left out. | Working |
| Notices and licence check | `THIRD_PARTY_NOTICES.md`, `scripts/check-license-compliance.py` | The copy is listed, and the check requires its MIT licence. | Working |

The lock file changes by two lines, the registry source and checksum of `pulseaudio`. No version changes.

## 2. Current state and real screenshots

No interface change. In the audit of the installed build, the idle client made about 1,000 clears a second. Clearing 1 MiB takes about 21 µs on this computer, so that is about 2% of a core. This is a calculation; the app was not measured after the change.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New test against the unchanged client | `test-local.py -p daw-ui -- pulse_client` with upstream's `reactor.rs` | Failed as intended: 400 small packets took 1.45 s of processor time, against 8.5 ms for clearing 1 MiB as often (debug build) |
| New tests with the change | Same command | 2 passed |
| Same data in any split | `recorded_audio_survives_any_split_of_the_byte_stream`: one byte at a time, 64 KiB pieces and a packet of 3 MiB | Passed |
| Copy matches upstream | `diff -r` against the downloaded crate | Under `src/` only `reactor.rs` differs. `Cargo.toml` has no example entries, and the examples, test files and housekeeping files are left out. |
| Locked build | `cargo metadata --locked` | Passed |
| Licences, notices, script tests, source layout | The commands in `AGENTS.md` | Passed |
| Clippy 1.97.0 | `-p daw-ui --all-targets -- -D warnings` | Passed |
| App and plug-in host tests on the merge with `main` | `test-local.py -p daw-ui -p daw-plugin-host -p rusty-test-clap` | 2,203 passed, 0 failed |
| Processor use of the running app | | Not measured after the change |
| Audio output on real hardware | | Not tested |

## 4. Known issues and limitations

- The playback side still clears one packet for each write, about 1 KiB. That is not measurable.

## 5. What remains: next priorities

- P2: offer the change to the `pulseaudio` project, and drop the copy when a release has it.

## 6. Git state and deliverables

- Branch `claude/pulse-idle`, merged with `main` at `b3bee19`. The private review approved the code at `8f30933`. After it only wording and test results changed.
- Secret and privacy checks: read the diff. It has no secrets or private paths.

## 7. Next-agent handoff

`third_party/pulseaudio/RUSTY-PATCH.md` says what differs from upstream and when to remove the copy.
