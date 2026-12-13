# Standalone JACK stereo capture

## Implementation

`driver.rs` queries the JACK server's rate without requesting server startup. `studio_boot.rs`, `studio_audio_health.rs` and `studio_output.rs` use the live rate for JACK and retry it on Play when the parked stream was a fallback. `studio_recording.rs` discovers JACK capture and opens it through CPAL with the server's period. The existing monitor, timed capture and WAV writer handle the samples. `studio_settings.rs` and the Devices panel display the server-controlled buffer.

## Desktop evidence

A private standalone JACK2 1.9.22 dummy server at 44,100 Hz and 256 frames exposed named ports. The disposable Rusty profile requested JACK and had a 128-frame ALSA preference plus a 48,000 Hz fallback. The application loaded the standalone client library. An Arrangement fixture played separate 347 Hz and 523 Hz channels. A named JACK client fed 701 Hz and 911 Hz into the corresponding Rusty capture ports. The app saved a stereo WAV with 126,976 frames and zero writer drops. The spectral checks recovered the assigned tone on each channel. The JACK observer reported zero xruns during that run.

With the server absent, the private app could open its null ALSA fallback. After the server appeared, Stop and Play connected both JACK playback channels in the same process.

## Verification

The exact-head verification runs with Rust 1.97.0 and includes `cargo fmt --all -- --check`, strict workspace Clippy, locked workspace tests, release allocation checks, a release desktop and worker build, and the standalone stereo and reconnect fixtures. The 030 launch handoff records commands, revisions, results and the machine-local captures.

## Remaining qualification

The dummy server exercises the Rusty client and JACK graph. The hardware pass uses the standalone server's ALSA driver and AIR 192|6 on an exclusive window. Physical loopback and listening evidence belong to brief 040.

## Git and continuation

The scoped implementation is on `manual/030-standalone-jack`. The numbered 030 handoff records the candidate, review, integration and installed versions separately. Test media, recordings and screenshots are local validation evidence.
