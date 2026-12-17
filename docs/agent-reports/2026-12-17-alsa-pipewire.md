# ALSA and PipeWire playback, 17 December 2026

Base: `origin/main` 0180719. Branch: `fix/alsa-device-reservation`.

## Causes

1. PulseAudio 17 holds every sound card, so opening `hw:`/`plughw:` returned "Device or resource busy". Rusty did not use the `org.freedesktop.ReserveDevice1` protocol.
2. CPAL 0.18.2 calls `snd_pcm_avail_delay` after each wake-up. See `third_party/cpal/RUSTY-PATCH.md`.
3. PipeWire: this computer runs real PulseAudio beside PipeWire (`pipewire-pulse` is not installed), so the PipeWire graph has no sinks or sources and JACK has no playback ports. Rusty cannot fix that; it now says so.

## Measurements

`plughw:CARD=PCH`, 48 kHz, stereo, 2 s, silent, errors reported by the stream.

| Frames | Playback before | Playback after | Capture before (frames received) | Capture after |
| --- | --- | --- | --- | --- |
| 64 | 244 | 241 | 64 | 8,000, 591 errors |
| 128 | 312 | 0 | 128 | 78,848, 58 errors |
| 256 | 65 | 0 | 256 | 95,744, 0 errors |
| 512 | 7 | 0 | 512 | 95,744, 0 errors |

`aplay` at 128 and 256 frames: 0 underruns.

## Not tested

- AIR 192 6 (in use by other programs during the work).
- Listening. All streams were silent.
- A full UI recording take over direct ALSA.

## Known limits

- Rusty refuses when another program asks for a card while a stream has it open.
- A multichannel card that is not USB lists two inputs while the sound server holds it. The USB fallback reads only the card's first stream description.
- The reservation calls run on the UI thread and can take a few seconds if the holder does not answer.
