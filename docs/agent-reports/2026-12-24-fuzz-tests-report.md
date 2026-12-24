# Rustie Agent Report: 2026-12-24 / fuzz tests for untrusted inputs

> **Status:** Partial. Tests and fixes are written and the focused tests passed, but the storage gate stopped Clippy before it ran.
> **Workspace:** `/home/johnny/Projects/Rusty-wt/fuzz-tests`
> **Agent and date:** Claude Code writer, 24 December 2026 UTC

## 1. What I implemented

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Shared generator | `crates/daw-core/tests/support/hostile.rs` | Moved out of `hostile_files.rs`, included with `#[path]`. Adds `RUSTY_HOSTILE_BASE_SEED` | Working |
| Tests | `crates/*/**/*hostile*`, `library_index_tests.rs`, `studio_factory_tests.rs` | Seeded tests for the inputs below | Working, see section 3 |
| Audio files | `audio_file.rs`, `multisample.rs`, `studio_factory.rs` | Four fixes, below | Working |
| Reply reader | `studio_live_plugins.rs` | Generic over its pipe so tests can feed it; audio decode moved to one function | Working |
| Deeper runs | `.github/workflows/hostile-inputs.yml` | Weekly and manual, release, 20 minute limit, not required | Not tested (never run) |

Cases are per base file or loader. "Deep" is a local debug run from base seed 1000.

| Input | Parser | Cases run | Bugs found |
| --- | --- | --- | --- |
| Worker handshake, parameter list and report, notices | `decode_worker_ready`, `decode_param_list`, `decode_param_report`, `read_notices` | 1,500; deep 40,000 | None |
| Worker reply trailers, state reply, timing | `read_reply_trailers`, `deliver_shm_state`, `read_live_worker_ready`, `read_plugin_timing` | 375 | None |
| Shared memory, both directions | `ChildShm::begin`, `HostShm::wait_done` | 375 | None |
| App to worker packets | `PluginTransport`, `LiveParamEvent`, `LiveMidiEvent`, `EditorCommand`, `stream_params::read_events` | 375 to 1,500; engine ones deep 10,000 to 40,000 | None |
| Saved plug-in state | `PluginStateBlob::decode`, `lv2_state::decode` | 1,500 | None |
| WAV, AIFF, FLAC, MP3, Ogg | `decode_to_source`, `decode_to_chunks`, `decode_zone_sample`, `PreparedIr::load` | 75 for each of 8 files; deep 2,000 | 1 to 4 below |
| Plain WAV preview | `decode_plain_wav_preview` | 1 named case | 1 below |
| SFZ instrument with damaged samples | `load_multisample`, then render | 75; deep 2,000 | None |
| Media cache files, damaged and forged | `MediaLoader::load`, `PeakFile::read` | 75 each; deep 2,000 | None |
| Library audio headers | `probe_audio` | 375 for each of 3 formats | None |

Bugs, each with a named test that failed before the fix:

1. NaN or infinity in a float WAV reached decoded audio, and the preview fallback reader passed it too.
2. A tiny WAV claiming 1 Hz made `decode_to_source` ask for about 1.5 GB.
3. A damaged AIFF with a sample rate of zero panicked inside Symphonia 0.5.5.
4. Symphonia counts AIFF's 8-byte sound header as audio, so the chunked decoder refused every whole AIFF as truncated.

## 2. Current state and real screenshots

No visual change, so no screenshots.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Rust format | `cargo fmt --all -- --check` | Passed |
| Source layout, licences, script tests | the three `scripts/` checks | Passed (45 script tests) |
| `daw-core` | `rusty-cargo test -p daw-core --test hostile_files`; `--lib -- damaged` | 7 passed in 4.76 s; 2 passed |
| `daw-engine` | `--test hostile_worker_messages --test hostile_audio`; `--lib -- hostile_tests` | 6 and 8 passed (audio 6.88 s); 1 passed |
| `daw-plugin-host` | `scripts/test-local.py`, hostile filter | 2 passed |
| `daw-ui` | `scripts/test-local.py -p daw-ui -- hostile_tests a_plain_wav_preview studio_live_plugins` | 11 passed. Two unused-code tidies in the hostile test file came after and were not recompiled |
| Clippy | `rusty-cargo clippy -p daw-core -p daw-engine -p daw-plugin-host -p daw-ui ...` | **Not run**: storage 70.40 of 70 GB |
| Workspace tests, release build | not asked of a writer | Not run |
| App launch, audio output | none | Not tested |

`test-local.py` reported a failure for some programs whose tests all passed or matched nothing, next to `xvfb-run: line 185: kill: No such process`. The plugin-host run through `rusty-cargo` with a 170 s limit timed out without a result.

The whole ordinary run of the new tests was not timed as one. The slowest measured program was audio at 6.9 s; `daw-ui` was not timed.

## 4. Known issues and limitations

- The CLAP, VST3 and LV2 stream loops need a loaded plug-in, so only the parsers they call are tested.
- From reading the code, not tested: an SFZ and its `#include` files are read whole before the parser's size limits apply.
- From reading the code, not tested: a plug-in claiming more than 262,144 samples of latency makes the graph build return `ExcessiveLatency`.
- Inferred: the non-streaming decoder may still read up to 8 bytes of a chunk that follows AIFF audio.
- Inferred: a media cache built earlier from a file holding NaN keeps it, since the cache is keyed by the file's contents.
- Samples beyond plus or minus 1,000,000 are now limited to it.

## 5. What remains: next priorities

- P0: when storage is under 70 GB, run Clippy with `-D warnings` for the four crates, then the gates.
- P1: run the new workflow once by hand and check it finishes within 20 minutes.
- P2: bound SFZ file reads.

## 6. Git state and deliverables

- Branch `claude/fuzz-tests`, from `7907700`. Code commit `d873f42`; this report follows it.
- Committed and pushed; draft pull request only.
- New fixtures: `crates/daw-engine/tests/fixtures/audio/`, a generated sine, registered in `CONTENT_SOURCES.json`.
- Privacy: fixtures made with metadata stripped; the diff holds no personal data or secrets.
- Storage: 67.91 GB at start, 70.40 GB at hand-off, shared build folder. Nothing was deleted.

## 7. Next-agent handoff

Repeat a failure with `RUSTY_HOSTILE_SEED=<seed>` and the same test. Start with Clippy.
