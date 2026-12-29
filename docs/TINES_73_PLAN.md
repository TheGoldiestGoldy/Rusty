# Rusty Tines 73 implementation plan

Base `058508d`. Preserve EPN-1 and existing bank IDs. Add one device using the native path through the Library, rack, track editor, preview, automation and export. No new project fields.

1. Test registration and controls first. Check round trips, preset reset values, and saved invalid data through the project loader. Exercise real PCM, zone boundaries, pressure from repeated notes, pedal and reset, automated parameters, timing, pitch, and callback allocation.
2. Pin Jeff Learman's jRhodes3d at 4508215a0ec6613a2af19d6f4dc7b329e0e7bba0. Bundle the unmodified stereo FLAC set. Decode once at build time to interleaved little-endian 16-bit frames, shared between instances. No network, runtime decoding, paths or sound pack installation. Retain the source licence, credit Jeffrey Learman in the face and release notices, identify the conversion and the CC0 mapping, record the source in CONTENT_SOURCES.json.
3. Register rusty-tines-73 in daw-core and daw-engine. Use 32 voices with two velocity zones per strike at most, the source's 15 key ranges and five velocity bands, resampling, damper, deterministic key noise, pickup shaping, amp, tone and spring. Use NativeParamStore and ParamFeed for MIDI programs, manual edits and automation. Keep buffers fixed during render. Check output levels on chords.
4. Implement six factory presets in stable order. 1977 Original is the neutral reference, Midnight Jazz softer and slower, Warm Soul rounded and driven, Suitcase Stereo wide and pulsing, Funk Bark hard and short, Dreamy Rhodes long and spacious.
5. Reuse the strip frame, knob painter, help, gesture writer and keyboard. Inspect the running Linux app in an isolated virtual display. Verify all pages at strip size and reduced motion. Check workspace tests, licence audit, clippy, release callback guard, then record evidence and remaining owner checks.

## Device spec

Device tines, TN-73. Job: play a sampled electric piano.
A cutaway piano runs from hammer to pickup to cabinet. Each page keeps cobalt, amber, bone and ember in that order. Drag a knob to move the matching part immediately. Shift for fine adjustment and double-click to return to the preset.

| Page | Cobalt | Amber | Bone | Ember |
| --- | --- | --- | --- | --- |
| strike | 0 velocity, hammer lift | 1 bark, impact marks | 2 bell, tine tip | 3 pickup, magnet gap |
| action | 4 decay, tine length | 5 release, damper lift | 6 noise, key return marks | 7 tone, filter slope |
| amp | 8 bass, woofer | 9 treble, tweeter | 10 drive, clipped trace | 11 level, output bars |
| space | 12 tremolo, speaker throw | 13 speed, wave count | 14 width, stereo gap | 15 spring, coil height |

Signal comes from keyboard state only. Press a key to light it immediately. One small face blinks on a four-second clock while visible and active. Stop idle after 60 seconds or with reduced motion. Since 28 December 2026 the face blinks only while a song plays or a meter moves. No independent physics, invented meters or background animation. Use host collapse and swap behaviour. No missing pack state because missing samples fail the build. Help follows each control. No hidden action.
