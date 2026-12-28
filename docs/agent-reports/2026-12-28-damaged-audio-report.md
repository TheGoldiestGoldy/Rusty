# Rustie Agent Report: 28 December 2026 / Damaged audio files

> **Status:** Implemented and tested without a sound device.
> **Workspace:** `checkouts/flac-limits`, branch `claude/flac-limits`
> **Agent and date:** omp coding assistant, 28 December 2026

## 1. What I implemented

The first scheduled run of "Deep hostile-input tests" [failed on 28 December](https://github.com/TheGoldiestGoldy/Rusty/actions/runs/52289228028): a damaged FLAC made Rusty ask for 4 GB at once. The cause is in Symphonia 0.5.5, which reads all imported audio. It reserves what a file claims to need before it reads on.

FLAC was the mild case. One damaged count in an **M4A** or **CAF** file asks for 64 GB or more. On a computer with 31 GB of memory Linux refused that, and Rust then ended the whole test program (exit 134). In Rusty that would take unsaved work with it. Looking further, one damaged byte in an **MKV** made the reader loop for ever.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Reader | `third_party/symphonia/` (eight crates), `Cargo.toml`, `Cargo.lock` | Copies of the published 0.5.5 crates with small changes: memory grows with what is read, tables and codec settings have limits, and the MKV loop ends. `RUSTY-PATCH.md` lists each change | Working |
| Tests | `crates/daw-engine/tests/hostile_audio.rs`, `tests/fixtures/audio/` | A case for each change in the copies. The random damage now also covers M4A, CAF, MKV, MOV and tagged FLAC and MP3 files, and reaches 1,024 bytes into those that keep their tables or texts there | Working |
| Licences | `scripts/check-license-compliance.py` and its test, `THIRD_PARTY_NOTICES.md`, `CONTENT_SOURCES.json` | The copies need their MPL-2.0 text and headers | Working |
| Security scan | `scripts/filter-devskim-sarif.py` and its test | DevSkim reported 48 uses of MD5 in the copies. It is the checksum a FLAC file holds of its own samples, so four files are listed as reviewed for two rules | Working |

**Why copies and not a newer Symphonia.** Version 0.6.1 has these limits, but it decodes some files differently: every MP3 in an existing song would play about 25 ms earlier. Details are in `RUSTY-PATCH.md`.

## 2. Current state and measurements

No interface change, so no screenshots. A damaged file now gives the usual message that it cannot be read, or loads up to the damage.

**Whole files sound the same.** I decoded 38,642 audio files with the original crates and with the copies: 160 generated files of every format, all sounds in this repository and the installed sound packs. Every file gave the same samples, or the same refusal, bit for bit. The limit on MOV files was tightened after that, so I repeated it for 171 files, 14 of them MOV or M4A: again no difference.

## 3. Verification

| Check | Exact command or procedure | Observed result |
| --- | --- | --- |
| Every change is needed | Each of the 17 changed places set back to the original, one at a time, and `hostile_audio` run | It failed each time: 15 by asking for 2 GB to 32 TB, the Vorbis dimensions by an arithmetic panic, and the MKV loop by never ending. The first round missed the WAV text, because that test file was refused too early; it was corrected and run again |
| The tests with the copies | `cargo test -p daw-engine --test hostile_audio` | 13 passed. One more case, a packet length in a CAF, came after the runs below, which use the same decoders |
| The scheduled test | Every command of `.github/workflows/hostile-inputs.yml` with `RUSTY_HOSTILE_CASES=100000` and `RUSTY_HOSTILE_BASE_SEED=1000000`, the range that had failed, in release and a private home folder | 10, 2, 19, 1, 2 and 7 passed, 0 failed. Profile unchanged |
| Two more ranges | `hostile_audio` with base seeds 7000000 and 23000000, release build | 13 passed each |
| A huge number at every place | Temporary test, before the MOV limit was tightened: five values at each of the first 2,500 bytes of 15 small files, three loaders | No request above 64 MB, none slower than 1 s. The temporary test is not kept |
| Engine suite | `cargo test -p daw-engine --features test-gates` in a private home folder | 1,058 passed, 0 failed. Profile unchanged |
| The other crates | `cargo test -p daw-ui -p daw-core -p daw-plugin-host -p rusty-test-clap` in a private home folder, before the review changes and the merge of `main` | 2,780 passed, 0 failed |
| Format, Clippy, layout, licences, notices, script tests | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `check-source-layout.py`, `check-license-compliance.py`, `generate-third-party-notices.py --check`, `unittest discover -s scripts/tests` | Passed |
| App window, audio output | – | Not tested |

## 4. Known issues and limitations

- A file may still make Symphonia use memory in proportion to its own size.
- Symphonia still panics on some damaged files. Rusty catches that, as before, and refuses the file.
- A Vorbis codebook may still take up to 16 MB, and a file can hold 256 of them.
- A crafted file, which random damage hardly produces, can still make a load very long: a fragmented MP4 with billions of empty samples, or an MKV that lists one large element many times.
- The copies add about 29,000 lines of third-party source to the repository. Nothing in them is formatted or linted by Rusty.

## 5. What remains: next priorities

**P2:** Move to Symphonia 0.6. Files that are already in songs must keep their timing, so the encoder delay of MP3 and the first block of Ogg Vorbis need a decision per clip, not a global switch. Accept when the comparison in section 2 shows no difference for clips of existing projects.

## 6. Git state and deliverables

- Branch `claude/flac-limits` from `main` at `2dd8f896`, with `main` at `0896e555` merged. The first commit copies the crates unchanged, so the diff of the second is the patch.
- New fixtures are a generated 440 Hz sine; the picture in two of them is a generated black square.
- Privacy: the changed files were searched for home folders, addresses and keys; none are included.

## 7. Next-agent handoff

- Do not edit `third_party/symphonia` beyond fixes of this kind. Mark every change `RUSTY` and list it in `RUSTY-PATCH.md`.
- `diff -r` against the published crates shows the whole patch.
- The limit in `format-isomp4/src/atoms/stsd.rs` is not in Symphonia 0.6.1. Keep it when the copies go.
