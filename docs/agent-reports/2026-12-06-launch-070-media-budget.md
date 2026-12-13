# Media budget and cached waveforms

## Implementation

`studio_media.rs` measures live candidate storage by allocation. It counts
resident PCM and prepared source windows once, demotes the largest eligible
assets, then passes the prepared voices into the normal Arrangement and
Session compiler. Demotion uses the same validated cache as long imports.
The candidate can drop the previous-rate cache to stay within the budget.

`studio_settings.rs` stores the streaming switch and budget in the app
preferences. The budget applies at the next live graph compile. Settings
shows Audio RAM. The audio footer shows DISK from the engine's read-ahead
episode counter. `RUSTIE_STREAMING=0` takes precedence over the saved switch.

`studio_views.rs`, `studio_session.rs` and `studio_audio_editor.rs` choose a
source mip for the visible waveform and retain a bounded set of read windows.
The existing take index supplies peaks for a newly finalized long WAV.

## Verification

The numbered 070 handoff records the exact source SHA, commands, exit codes
and private desktop screenshot locations. The focused release fixtures measure
resident and streamed PCM, both reopen budgets, the real demotion threshold and
waveform mip selection. The release allocation fixture also exercises one
starvation episode across a graph replacement.

The 60-minute fixture contained 172,800,000 stereo frames at 48 kHz. Streaming
retained 768,000 PCM bytes and resident fallback retained 1,382,400,000. The
full decoded source matched bit for bit. Fresh opens at 2048 MB and 512 MB
made zero decoder calls. The overview used 262,144-frame buckets and the
zoomed region used 256-frame buckets. In the 48-source budget fixture, the
largest file's demotion reduced 541,632,000 PCM bytes to 530,928,000 under the
536,870,912-byte cap. Its path aliases shared one asset.

## Limits and handoff

The limit applies to live media PCM and prepared windows. Rings, peak data,
codec workspaces, effects, offline renders and temporary graph overlap are
outside that total. The private desktop evidence checks controls, waveform
rendering and software playback. Physical listening, timing and sustained
multi-track load qualification are covered by later work.

The branch is `manual/070-media-budget`, based on `ef2bd4d`. Read the 070
handoff before independent review, CI integration and installation from the
merged revision.
