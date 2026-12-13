# Vendored third-party source (brief 240 slice 1)

Unmodified copies, MIT licensed, bundled here so the build needs no network, no
bindgen and no extra crates.

| File | Upstream | Commit |
| --- | --- | --- |
| `signalsmith-stretch.h` (Stretch 1.3.2) and `LICENSE-signalsmith-stretch.txt` | https://github.com/Signalsmith-Audio/signalsmith-stretch (Geraint Luff / Signalsmith Audio Ltd, MIT) | `88061fd4eda56a2353c5d65c74aa3f4ccf76f9da` |
| `signalsmith-linear/{linear,fft,stft}.h` (Linear 0.6.6) and `LICENSE-signalsmith-linear.txt` | https://github.com/Signalsmith-Audio/linear (Signalsmith Audio, MIT) | `7bb1c8f36794d6980080ce817c91f8da8fe56a66` |

`SHA256SUMS` records the digests; verify with `cd crates/daw-stretch/vendor && sha256sum -c SHA256SUMS`.
These are the registry's pinned upstream commits, not the older headers bundled
inside the `signalsmith-stretch` 0.1.3 crate (which differ byte for byte; both
behaved identically in the qualification probes).

Do not edit these files. A change of algorithm code is a new engine revision:
update the pins and digests here, regenerate the golden hashes in
`tests/golden.rs` on purpose, and bump the saved `engine_rev` (brief 240 plan).

Own code in this crate (`src/shim.cpp`, `src/lib.rs`, `build.rs`) is
GPL-3.0-or-later like the rest of Rusty.

## Static analysis note

GitHub CodeQL (cpp/integer-multiplication-cast-to-long) flags four integer or
float multiplications in these unmodified headers (`signalsmith-stretch.h`
lines 81, 87, 93 and `signalsmith-linear/stft.h` line 688). They cannot overflow
through this crate: the shim accepts at most 2 channels and a 384 kHz sample
rate, so `bands` is at most about 23,000 and `bands * channels` about 46,000,
and the float product is of window values no larger than 1. The files are kept
byte-identical to upstream on purpose, so the alerts are handled by dismissal
with this reason rather than by editing vendored code.
