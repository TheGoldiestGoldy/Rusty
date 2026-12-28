# Rustie Agent Report: 28 December 2026 / Damaged audio files

> **Status:** Implemented and tested without a sound device.
> **Workspace:** `checkouts/flac-limits`, branch `claude/flac-limits`
> **Agent and date:** omp coding assistant, 28 December 2026

## 1. What I implemented

The first scheduled run of "Deep hostile-input tests" [failed on 28 December](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/52289228028): a damaged FLAC made Rusty ask for 4 GB at once. The cause is in Symphonia 0.5.5, which reads all imported audio. It reserves what a file claims to need before it reads on.

FLAC was the mild case. One damaged count in an **M4A** or **CAF** file asks for 64 GB or more. Linux refuses that, and Rust then ends the whole program, unsaved work included. I reproduced this on a computer with 31 GB of memory. Looking further, one damaged byte in an **MKV** made the reader loop for ever.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Reader | `third_party/symphonia/` (eight crates), `Cargo.toml`, `Cargo.lock` | Copies of the published 0.5.5 crates with small changes: memory grows with what is read, tables and codec settings have limits, and the MKV loop ends. `RUSTY-PATCH.md` lists each change | Working |
| Tests | `crates/daw-engine/tests/hostile_audio.rs`, `tests/fixtures/audio/` | One test per kind of lie, the MKV loop, damaged decoder settings. The random damage now also covers M4A, CAF, MKV and tagged FLAC and MP3 files, and reaches further into a file | Working |
| Licences | `scripts/check-license-compliance.py` and its test, `THIRD_PARTY_NOTICES.md`, `CONTENT_SOURCES.json` | The copies need their MPL-2.0 text and headers | Working |

**Why copies and not a newer Symphonia.** Version 0.6.1 has these limits, but it decodes some files differently: every MP3 in an existing song would play about 25 ms earlier. Details are in `RUSTY-PATCH.md`.

## 2. Current state and measurements

No interface change, so no screenshots. A damaged file now gives the usual message that it cannot be read.

**Whole files sound the same.** I decoded 38,642 audio files with the original crates and with the copies: 160 generated files of every format, all sounds in this repository and the installed sound packs. Every file gave the same samples, or the same refusal, bit for bit.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| New tests against the original crates | The two tests of lies, with the `[patch.crates-io]` lines removed | Both ended the program: "memory allocation of 34359738240 bytes failed". The MKV file never finished loading |
| The same with the copies | `cargo test -p daw-engine --test hostile_audio` | 13 passed |
| The scheduled test's range, and two more | `RUSTY_HOSTILE_CASES=100000` with `RUSTY_HOSTILE_BASE_SEED` 1000000, 7000000 and 23000000, release build | 13 passed each time, 195,000 damaged files in all. No request above 64 MB, none slower than 5 s |
| A huge number at every place | Temporary test: five values at each of the first 2,500 bytes of 15 small files, three loaders | No request above 64 MB, none slower than 1 s |
| Other parts of the scheduled test | The other commands of `.github/workflows/hostile-inputs.yml` with base seed 1000000, in release and a private home folder: `hostile_files` and `damaged` in `daw-core`, `hostile_worker_messages` and `hostile_tests` in `daw-engine` | 32 passed, 0 failed |
| Engine suite | `cargo test -p daw-engine --features test-gates` in a private home folder | 1,057 passed, 0 failed |
| The other crates | `cargo test -p daw-ui -p daw-core -p daw-plugin-host -p rusty-test-clap` in a private home folder | 2,780 passed, 0 failed |
| Format, Clippy, layout, licences, notices, script tests | The commands in `AGENTS.md`, Clippy for the whole workspace, `generate-third-party-notices.py --check` | Passed |
| App window, audio output | – | Not tested |

## 4. Known issues and limitations

- A file may still make Symphonia use memory in proportion to its own size.
- Symphonia still panics on some damaged files. Rusty catches that, as before, and refuses the file.
- A Vorbis codebook may still take up to 16 MB, and a file can hold 256 of them.
- The copies add about 29,000 lines of third-party source to the repository. Nothing in them is formatted or linted by Rusty.

## 5. What remains: next priorities

**P2:** Move to Symphonia 0.6. Files that are already in songs must keep their timing, so the encoder delay of MP3 and the first block of Ogg Vorbis need a decision per clip, not a global switch. Accept when the comparison in section 2 shows no difference for clips of existing projects.

## 6. Git state and deliverables

- Branch `claude/flac-limits` from `main` at `2dd8f896`.
- New fixtures are a generated 440 Hz sine; the picture in two of them is a generated black square.
- Privacy: the changed files were searched for home folders, addresses and keys; none are included.

## 7. Next-agent handoff

- Do not edit `third_party/symphonia` beyond fixes of this kind. Mark every change `RUSTY` and list it in `RUSTY-PATCH.md`.
- `diff -r` against the published crates shows the whole patch.
