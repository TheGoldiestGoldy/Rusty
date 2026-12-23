# Rusty patch for cpal 0.18.2

This copy comes from the crates.io `cpal` 0.18.2 release, at upstream revision `e1612d5d98152f8dc2a62e1b51ef7cbf4f7f26b7`. The original Apache-2.0 terms are in `LICENSE`. Examples and project housekeeping files were removed.

The first source change is in `poll_for_period` (`src/host/alsa/mod.rs`). Upstream calls `snd_pcm_avail_delay` after every wake-up. Rusty calls `snd_pcm_avail_update` and takes the delay from the PCM status, which the same function already reads.

Why: on 2026-12-17, on an HD Audio card (`plughw:CARD=PCH`, alsa-lib 1.2.16, kernel 7.3.8), a silent 48 kHz stream underran about 310 times in two seconds at 128-frame periods and about 70 times at 256. With only this call changed, it underran zero times at both. `aplay` with the same hardware and software parameters never underran. 64-frame periods still underrun on that card with or without the patch. Why `snd_pcm_avail_delay` has this effect is not established.

The second is in `Host::new` (`src/host/pulseaudio/mod.rs`). Upstream connects with `pulseaudio::Client::from_env`, which does not look in `$XDG_CONFIG_HOME/pulse/cookie`. With that variable set, PulseAudio 17 refused the client. Rusty looks there when the crate's own lookup finds no cookie.

Remove the copy and the `[patch.crates-io]` entry once an upstream release behaves the same in both places, after repeating the probe:

```bash
cargo run --release -p daw-engine --bin daw-audio-probe -- --silent 48000 alsa alsa:plughw:CARD=PCH,DEV=0 128
```
