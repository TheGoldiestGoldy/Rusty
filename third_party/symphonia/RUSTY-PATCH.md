# Rusty patch for Symphonia 0.5.5

These folders are copies of eight crates.io releases of [Symphonia](https://github.com/pdeljanov/Symphonia) 0.5.5, at upstream revision `6d533f26150953a882a6a111ebd13f0abf7129d5`: `symphonia-core`, `symphonia-metadata`, `symphonia-format-riff`, `symphonia-format-isomp4`, `symphonia-format-caf`, `symphonia-format-mkv`, `symphonia-codec-alac` and `symphonia-codec-vorbis`. They stay under the MPL-2.0 (`LICENSE`), and every file keeps its original header. The other Symphonia crates come unmodified from crates.io.

**Why.** Symphonia 0.5.5 reserves as much memory as a file claims to need, before it reads on. One damaged count in an M4A file asks for 64 GB. On a computer with 31 GB of memory Linux refused that, and Rust then ends the whole program, together with any unsaved work. One damaged byte in the FLAC settings of an MKV file made the reader loop for ever.

**What changed.** Each place is marked `RUSTY` in the source. What a whole file decodes to does not change.

| File | Change |
| --- | --- |
| `core/src/io/mod.rs` | `read_boxed_slice` and `read_boxed_slice_exact` grow with what they read, from 4 MB up |
| `metadata/src/flac.rs`, `metadata/src/vorbis.rs` | Texts of pictures and comments are read that way too |
| `format-riff/src/wave/chunks.rs` | So are the texts in a WAV |
| `format-isomp4/src/atoms/{co64,stco,stsc,stsz,stts}.rs`, `atoms/mod.rs` | A table reserves at most 1,024 entries ahead |
| `format-isomp4/src/atoms/stsd.rs` | More than 1,024 PCM frames per packet are refused. A whole file has 1 |
| `format-caf/src/chunks.rs` | The packet table reserves at most 32,768 entries ahead |
| `format-mkv/src/demuxer.rs` | `flac_extra_data_from_codec_private` reads the next block's header each time round, instead of the first one for ever |
| `codec-alac/src/lib.rs` | A frame of more than 65,536 samples is refused |
| `codec-vorbis/src/codebook.rs` | More than 32 dimensions or 131,072 entries in a codebook are refused |

All but one follow Symphonia 0.6.1. **0.6.1 does not have the limit in `stsd.rs`**, so that one has to be kept when the copies go. `read_boxed_slice` also differs in one case: if a stream ends exactly between two parts, it returns what it read, as 0.5.5 did.

**Why not 0.6.1 itself.** Compared on 28 December 2026 with 141 generated files, it decodes some of them differently. It leaves out the encoder's delay at the start of an MP3, so every MP3 in an existing song would play about 25 ms earlier. With that turned off, Ogg Vorbis starts 128 frames later instead. It also refuses a 96 kHz A-law WAV that 0.5.5 plays. Moving to it needs a way to keep existing songs in time.

Remove the copies and their `[patch.crates-io]` entries once Rusty uses a release with these changes. `crates/daw-engine/tests/hostile_audio.rs` has a case for each of them.
