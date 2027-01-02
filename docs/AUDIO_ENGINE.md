> Historical design/implementation notes. For current capabilities and gates, see [project status](PROJECT_STATUS.md), [architecture](ARCHITECTURE.md) and the [audio engine process](ENGINE_PROCESS.md).

# Audio engine, native backends and timing notes

**Snapshot:** `f578b9a`, 2026-11-17. Refer to source and current measurements before asserting improvements.

## Audio flow

```text
UI / control thread
  Project model -> graph compile -> prepare resident PCM or read-ahead voices
     -> rtrb SPSC Controller -> ScheduledCommand{absolute engine_frame}
                                    |
                                    v
                         RenderEngine (audio callback)
                     fixed staging, MIDI voices, routing/PDC
                                    |
                                    v
                        CPAL native f32 stream
                   ALSA / PulseAudio / JACK
                                    |
                                    v
                       device graph -> hardware output
```

`daw-core` stores musical time at 960 ticks per quarter note (PPQ). Engine scheduling uses a monotonic **hardware engine-frame clock**, distinct from project-relative play position. Track/clip edits affect the model and can require rebuilding the graph off the real-time thread.

## Implemented foundations

- Launch 24B adds a control-thread media loader. Sources shorter than 30 s
  use resident PCM. Sources of at least 30 s convert in bounded chunks to session-rate
  stereo f32 in the Rusty media cache. The key is the source SHA-256 and session
  rate. A per-key file lock serializes validation and immutable-file replacement.
  The manifest is published last and binds the PCM block checksums and peak
  digest. Warm loads check the files without invoking the decoder.
  The RMC3 manifest requires a decode on first use of an older cache.
  Before publication the chunked decoder checks the input frame count for
  fixed-block sources such as WAV and for FLAC with a count in STREAMINFO.
  Sources with unknown duration can end at EOF.
- Streamed handles across loaders share a two-second head and live offset
  windows. A clip holding a window can release its stream and reuse the same
  allocation on reload. Resident accounting keeps the registered allocation
  available for reuse until removal. Streamed handles offer checksummed blocking PCM reads and on-disk waveform
  peaks at 256 frames per bucket with fourfold mip levels. These APIs run off
  the audio callback.
  The app uses this loader for Arrangement, Session and waveform overviews.
  Finalized session-rate WAVs also support direct playback. Offline export
  still materializes PCM.

- Launch 24C adds one normal-priority disk reader and one SPSC ring per
  playback voice. Each ring covers two seconds of source frames plus segment
  overhead. The callback publishes position, direction and seek generation
  coherently, and drops PCM from older generations within a shared per-block
  cleanup budget. The reader prioritizes low coverage, advances a waiting
  voice ahead of repeatedly seeking peers, skips full rings and EOF, and
  retries a failed voice on a new seek. Shared heads and prepared offset
  windows feed integer and interpolated playback. Hermite brackets retain
  their overlap across ring segments, including an integer-to-fractional
  read. A separate seam reader requires both the look-back and post-wrap
  bracket and leaves the live cursor in place.
- The transport counts one underrun per starvation episode, including any
  in-range seeks before PCM or an intentional boundary returns. It carries a
  declick envelope across blocks and finishes an active recovery at EOF
  without counting a new underrun. Tests
  measured the recovery contribution at or below -40 dBFS for normalized
  constant PCM. Source transients keep their own sample differences.
  Graph retirement will reclaim rings and windows on the control thread.
  Playback wiring, Settings, recording, export and paced 32-track verification
  are later stages.
- Lock-free `rtrb` single producer/single consumer command queue capacity **1,024**.
- Fixed pending staging capacity **1,024** commands (UI actions, live MIDI and Session events; Arrangement events use the sequencer instead), **64** simultaneous linear gain ramps. Overflow of either queue shows as DROPPED in the status bar.
- Node routing graph with up to **64** nodes and declared latency delay buffers; calculated PDC does **not** prove correct external plugin latency handling.
- Simple built-in 16-voice sine synth; not a production sample/synthesis engine.
- PCM output through CPAL 0.18.2; enumerates native **ALSA**, **PulseAudio**, **JACK** hosts where present.
- Driver validates 44.1, 48, 88.2 and 96 kHz requests. For ALSA and PulseAudio, Audio Settings offers a buffer preference from 32 to 2048 frames, saved in `~/.config/rustie/audio-buffer-frames`. PulseAudio output requests at least 256 frames at 44.1 and 48 kHz. This leaves the saved preference intact and does not apply to capture. When JACK is selected, Rusty follows the server's sample rate and period. The server must already be running. The audio panels show the saved setting, the request, the period the backend accepted and the callback frame range separately, because a backend may round or override the request. A buffer change is a trial until a stream opens with it (`studio_buffer_change.rs`). If there was a working stream before and the new one does not open, falls back to another driver or does not offer the size, the last working setting and stream return and the user is told. A later output, driver or rate choice ends the trial. A rounded period is not a failure.
- JACK capture uses two named CPAL input ports, initially connected to the server's system capture pair when present. Choose **JACK capture (stereo)** in Devices, then select stereo or a single channel. A saved input from another backend needs to be changed explicitly. JACK connections can also be inspected and patched in the server's routing tools.
- Direct ALSA and JACK streams can expose more than one stereo pair. The capture selector offers each verified mono channel and complete pair. Mixer output choices route the master mix, individual tracks or returns to a physical pair. Direct paths honor mixer gains and processing, and the engine aligns the physical terminal buses with the master. An unmatched odd output channel remains silent.
- Physical outputs and higher input assignments apply to the current project session. The versioned project keeps existing stereo and first-pair input fields and offline export still renders the normal stereo mix. To measure or apply an input offset, use the first master output pair.
- Audio Settings shows the selected driver and actual output. An explicit ALSA PCM selection is stored in app preferences and opens only that route. ALSA card IDs and PCM numbers keep a pinned device distinct from another card occupying the old numeric slot. A configured default may still refer to a changing route.
- ALSA boot uses the saved rate before opening the PCM. Rusty never takes a sound card away from another program (`alsa_reserve`). Before any ALSA card is opened for output, input or a listing, it is left alone if the PulseAudio socket's server lists it (PipeWire's replacement too), if another program has one of its PCMs open or owns its `ReserveDevice1` name, or if the server does not answer within a second. Otherwise Rusty takes the free name, without queueing or replacing, looks again and opens. It never calls `RequestRelease`. A refusal names who uses the card. A PCM name without `CARD=` may open any card, so it is opened only while every card passes the same rule. `pulse`, `pipewire`, `jack` and `null` need no claim, and `default` needs none while a sound server answers, or when none listens and no sound server holds or claims a card. If a pinned raw PCM rejects float audio, Continue opens the project without a stream. Settings → Audio → Use plughw explicitly saves the matching conversion profile for that card and device. An unpinned discovery fallback keeps the selected driver visible and identifies the effective backend in the footer.
- If JACK starts with two unpatched outputs, stop playback and open Settings → Audio. Connect offers a single physical stereo pair with matching playback_FL and playback_FR names. The isolated JACK helper rechecks availability and existing links before connecting. The background probe learns the peers for loss recovery. Ambiguous or partly connected graphs stay under manual control.
- Rusty queries JACK connections through a short-lived control process. Isolating the probe keeps JACK2 client cleanup during shutdown separate from the live CPAL streams. A missing known connection stops the affected recording or playback and finalizes audio already queued. When the endpoints return, start a new take or press Play to restore the previous connections once. That also holds for a stream that was stopped while its port was replaced: Play compares the links with the server's graph and opens a new stream when they are gone. If Rusty's ports lead somewhere new by then, somebody moved the links by hand, and they become the route; the status line says where the sound goes. Links added beside a route that holds are remembered apart. Playback does not stop when one of them goes, they do not count as moved links, and a new stream gets them too if their ports are there. While nothing plays, a missing link to a port that is still there closes no stream. Playback never restarts by itself. With a MIDI keyboard connected, the silent monitoring stream reopens when a port that left is back, but not after a link was cut. Rusty names the clients whose ports are gone, or else says that the link was cut, and after a second loss of the same client within 30 seconds it names other ways to play. A changed sample rate and a closed connection have words of their own. If a peer is gone for good, choose **Use JACK default connections** in Audio Settings. A JACK graph without system auto-connections can be patched manually. Rusty displays the first observed peers once they connect.
- Build with `cargo build --release --locked -p daw-ui --features native-pipewire` to enable **PIPEWIRE (new)** in Settings > AUDIO after the background connection check. The stereo route follows the server's default endpoints. Set `RUSTY_PIPEWIRE_OUTPUT` or `RUSTY_PIPEWIRE_INPUT` to an exact PipeWire `node.name` to pin an endpoint for that launch. The native graph rate must match the app rate. AUTO starts at 48 kHz on a cold native launch.
- For a native input take, use a track with Auto input or a saved input matching the explicit native input name. The stereo pair feeds monitoring and WAV capture. Count-in and punch use the renderer's sample boundaries. Rusty places the take at the first accepted sample and saves the contiguous portion if capture is interrupted. Playback continues when the source is missing. If the native output cannot start, the app displays the fallback driver and reason and tries PulseAudio, ALSA and JACK in that order. Restart Audio retries the saved choice.
- Atomic callback count, rendered/project frames, command overflows, generated peak, block peak, *predicted callback-to-output delay*.
- Linux real-time scheduling negotiation outside the callback, using existing scheduling permissions/RTKit fallback.

## Reversed and repitched clips (launch 09)

`Source::ClipLane` (`LaneClip`), `TrimmedSamples` and the Session `LoopedSamples` carry a `ClipPlayback { reversed, rate }` (`rate` = source frames per output frame, 2^((st + cents/100)/12) from the clip). Plain clips (`!reversed && rate == 1`) take the old integer-index path unchanged. Otherwise `read_clip_frame` works out the visible region, `min(timeline_length x rate, frames left after the source offset)` source frames, and reads it backwards (`region - 1 - n x rate`) or forwards (`n x rate`); at rate 1 that is an exact index (the reversed render is the time-reversed source bit for bit), otherwise it calls the drum rack's `read_interpolated` (4-point Hermite). Fades and gain run on the timeline position, so a reversed clip fades in at its left edge. It is index maths on an immutable `Arc` buffer: no allocation, lock or branch on anything but the clip's own fields. `ClipPlayback` is part of `NodeSpec::state_key`, so toggling Reverse or pitch replaces the lane in a live swap. `tests/rt_no_alloc.rs` covers reversed + pitched lanes (with seeks) and a reversed Session loop; `tests/clip_playback_parity.rs` checks export == playback.

Slice points come from `daw_engine::slicing` (control thread): equal, grid, or an energy-flux onset detector (10.7 ms window, 5.3 ms hop, rise over the quietest of the last four hops, peak picking, 50 ms minimum gap, at most 16, attack walked back to 4% of its peak plus a 48-frame pre-roll).

## Sends, returns and master chain (launch 06)

Project format v3 adds up to eight clipless Return channels (`TrackKind::Return`), per-channel `sends` and one `Project.master` channel. `Studio::compiled_graph_with_live` compiles each Return like a group bus: a `NodeSpec::returns` node with the channel's volume, pan, built-in effects and live plug-in inserts, routed to the master. A Return's node id is derived from its track id (the group id range; track ids are unique), so its reverb tail survives Returns being added, removed or reordered. The master node applies `Project.master.volume` and its built-in effects before the engine's output clamp; master effect knobs use the live parameter banks under a reserved owner key. Arrangement playback, Session playback and offline export use this one compiler.

A group can route through another group using its existing `group_id`. Each bus runs its own effects, gain and pan before sending its output to its parent. Project validation rejects cycles. Soloing a child keeps its upstream buses open and mutes siblings, while soloing a group admits its descendants. Muting an outer group also gates pre-fader sends from its subtree. WAV export accounts for plug-in latency and tails along the full group path.

### Stereo track input taps

An Audio track can select another channel's Pre FX, Post FX or Post Mixer
signal. Pre FX is after source generation and upstream alignment. For a MIDI
plug-in instrument it is the instrument's audio output. Post FX includes
inserts before the fader and pan. With MON on, the destination returns the
tap through its own channel; live input inside a tapped track is included only
while that track's own MON is on, while recording reads the raw stereo tap. The
Master choice captures the clamped mix and uses its existing audible output.

The graph orders tap edges alongside audio routes and compressor keys and
aligns mixed tap sources to the slowest selected stage. Pre FX excludes the
source's insert delay, but includes an external instrument's own latency.
The engine captures from the running graph into a bounded SPSC queue. The
WAV writer runs off the callback. A take starts at the engine's project
frame, skips the selected tap's PDC latency, and stores the first sample at
that project position. A transport discontinuity or full queue ends the take
and preserves its contiguous prefix. In particular, a loop wrap ends the
current track-input take.

Every Audio, MIDI and group channel gets a route to every Return, silent (gain 0) until its send is turned up. A send knob therefore never changes the graph's shape: `Studio::push_mixer_routes` sends `EngineCommand::SetRouteGain` only for routes whose gain changed, and `AudioGraph::set_route_gain` sets a target that each route glides to by at most `ROUTE_RAMP_DB_PER_SAMPLE` (0.1 dB) per sample, snapping below -80 dB, identically in the frame and block render paths. A post-fader send reads the source's fader output. A pre-fader send (`GraphBuilder::route_pre_fader`) reads the post-effects, pre-fader signal: the same `key_out` block the sidechain tap fills, now also allocated for nodes with a pre-fader route. Switching a send between post and pre changes the route's kind and goes through the normal state-preserving graph swap. Pre-fader gains carry mute and solo (`Project::send_gain`), and an audio track's input monitor only feeds a pre-fader send while armed.

Solo: Returns are solo-safe (`Project::track_audible`). When only a Return is soloed (`Project::direct_outputs_cut`) the channels' direct routes into the master are set to 0, live, while their sends keep feeding the Return.

Return routes are ordinary graph edges, so render levels and per-edge latency compensation apply: a group that sends renders before the Return, and senders with different latency arrive aligned (512-sample test). Because the silent routes exist too, a Return's input is aligned to its slowest possible sender. Tests cover -6 dB send = half amplitude, post-fader following and pre-fader ignoring the fader, the 1 dB/sample glide, block/frame bit identity, group order, PDC, a continuing reverb tail, a master LIMITER ceiling, solo semantics, no recompile during a send drag, and export/playback sample parity with pre-fader and group sends and a master chain. `rt_no_alloc` sweeps post- and pre-fader send gains alongside fader ramps.

## Ramps inside blocks (marathon 04b)

Gain and pan ramps (fader moves, volume and pan automation, Session launch ramps, arming) no longer push the engine onto the per-frame path. At the start of each block, every running ramp writes its value for each frame of the block into a per-node curve (`AudioGraph::fill_ramp_curve`, `MAX_BLOCK` floats per node for gain and for pan, sized at build), with the same f32 steps, finiteness check and clamp as the old per-frame `set_gain` / `set_pan`; a ramp that ends inside the block holds its target. The node's block render multiplies by the curve instead of the scalar, on the audio thread or a render worker, so multi-core stays on. Output is bit-identical to the per-frame path (`tests/block_ramps.rs` compares bit patterns against one-frame callbacks, with and without workers). Only the live-swap crossfade still renders one frame at a time. The block path also plays armed live inputs while stopped, as the frame path always did.

128 tracks with 64 automation lanes (`stress big-automation`, 60 s): p50 124% -> 34% and p99 213% -> 94% of the deadline at 3 workers; 125% -> 107% p50 single-threaded.

## Stress harness (marathon 04)

`examples/stress.rs` renders beat-making projects headless through `process_interleaved_at` in 128-frame callbacks and prints each callback's time as a share of the 2.667 ms deadline: `beat` (16 tracks: DRUM RACK, SAMPLER, native synths, audio loops, EQ8 + COMP everywhere, two reverbs, bass keyed from the kick), `big` (128 tracks), `churn` (`beat` plus a live graph swap every 100 ms, a sequencer swap every 250 ms and 200 live notes/s, compared with an untouched render), `session` (48 clips relaunching every 1/16) and `automation` / `big-automation`. `--threads 0,1,3` picks the render workers. `AudioGraph::render_block_profiled` gives per-node render time for the profile table; it is a diagnostic, never called by the callback. Re-run it after merges that touch the engine.

Measured on 1 December: a 16-track beat costs about 14% of one core; 128 tracks about 110% (fits only with workers); gain and pan ramps used to send the whole graph down the single-threaded per-frame path (fixed in 04b, below).

## Multi-core rendering (maturity 1, fourth stage)

Blocks render level by level. A node's level is one more than the deepest node it reads (audio routes and sidechain keys), so the nodes of a level are independent: typically every track is level 0, groups and returns level 1, and the master last. Block rendering pulls inputs (each node sums its incoming routes and keys from earlier nodes' output blocks), so two nodes of one level never write the same memory. Each route's delay line belongs to its destination.

`parallel::RenderPool` runs worker threads at real-time priority (`SCHED_FIFO` or RTKit). For a level with at least two nodes, the audio thread publishes it with one atomic store and an unpark, renders nodes itself alongside the workers (each node is claimed by a compare-exchange on a generation-tagged counter), and spins until the level is done. The callback counts as one renderer, so a level wakes at most one fewer worker than it has nodes. A worker granted priority after this scan can help on the next parallel level; no node waits for a new grant. After it, workers that a later level of the same block can still use spin for up to 60 µs, so that it finds them awake. The others park at once. This follows from the graph alone and never from how long blocks took, so a block that is suddenly heavy gets the same help as any other. In an export, workers also stay awake between blocks. Nothing on the audio thread allocates or locks (`rt_no_alloc.rs`). Results are bit-identical to single-core rendering (`tests/parallel_render.rs`).

By default Rusty starts one fewer worker than there are CPU cores, at most 7, none on dual-cores. Playback defaults to at most 3 workers when the account has no real-time permission of its own, because each has to ask RealtimeKit (see [Audio engine process](ENGINE_PROCESS.md)). `RUSTIE_RENDER_THREADS=N` overrides these defaults (0 = single-core, 7 maximum). Only workers with real-time priority render live audio, because a preempted worker would stall the audio thread. Refused workers sleep while the engine asks again. Without any grants the audio thread renders alone. `DriverInfo::render_workers` reports the count at stream open; `RenderEngine::render_workers()` reports the current count.

## Block rendering (maturity 1, third stage)

`RenderEngine::process_interleaved` renders blocks of up to `MAX_BLOCK` (128) frames, cut at queued commands, Arrangement loop boundaries and worker transport boundaries. Each render level finishes before the next reads it. Inside a node, clip and instrument spans, effects, faders and meters process batches separately. Session launches and MIDI events cut instrument spans at the affected samples; arpeggiator ticks, active MIDI ramps and MIDI sent to live inserts keep their per-frame order.

Idle samplers keep their clocks without scanning silent voices. The mixer skips a route only if its gain, signal and delay history guarantee that it contributes no audio. Resting EQ8 and unkeyed COMP can skip exact silence; feedback tails, sidechains, automation and observations still run if they can change the result. Tiny recursive UTILITY and reverb states settle during exact silence without changing the thread's floating-point mode.

During a native live-swap fade, the new graph finishes its span before the old graph reads the sources it lent, and the same frame-by-frame blend applies to master, dry and auxiliary signals. Fades while stopped or involving a live plug-in keep the frame path. `tests/block_render.rs` and `tests/live_swap.rs` compare block-sized and one-frame callbacks.

## Tracks as nodes (maturity 1, second stage)

In the Arrangement, each audio track compiles to one engine node whose source is a `Source::ClipLane`: the track's clips sorted by start, with a running maximum of clip ends so finished clips are skipped in amortised constant time and overlapping clips are summed. The track's effects run once per track instead of once per clip, so a clip no longer costs a node or an effect chain. MIDI tracks were already one node per track. Session works the same way (2026-12-01, `session.rs::SessionLane`): one lane node per Session track holds every slot clip as prepared `SessionVoice` data, sorted by clip id, and plays at most one of them. A launch switches the active clip at the grid line inside the node: MIDI clips get all-notes-off and their controller resets, then the next clip's events, on the track's one instrument; audio clips crossfade over 128 frames (outgoing falls, incoming rises from the grid frame). Track start and stop ramp the post-effects gate over 128 frames as before. MIDI tracks keep their separate live-MIDI monitor node. A 64-track by 100-scene set compiles to 64 lane nodes, not 6,400.

Limits: 128 tracks and 4,096 Arrangement clips per project (`daw_core::session::MAX_TRACKS`, `MAX_ARRANGEMENT_CLIPS`), 1,024 scenes and 8,192 Session clips (`MAX_SCENES`, `MAX_SESSION_SLOTS`), and 512 graph nodes (`MAX_NODES`, equal to `NodePeaks::CAPACITY`).

## Live edits (maturity 1, first stage)

While the Arrangement plays, an edit no longer stops the transport. The UI compiles a new graph and sends it with `Controller::replace_graph_live(graph, revision)`. The callback adopts it without stopping, crossfades from the old graph over `LIVE_SWAP_FADE_FRAMES` (256 frames, about 5 ms), keeps play state, position, loop and queued commands (same epoch, node ids keep their meaning), drops queued arrangement events, and rebases the arrangement clock at the swap frame (`EngineTelemetry::live_swap_frame`, revision published as the arrangement seek revision). The new graph carries its own arrangement sequencer (below), which chases held notes and automation at that frame. The old graph returns through the `retired` ring after the fade. No allocation on the audio thread (`rt_no_alloc.rs`).

Session playback, recording, and backend changes keep the full restart (`Studio::restart_stream`).

**Live plug-in worker adoption (launch 04 PR A).** An isolated worker is respawned only when its insert identity changes. Every realtime compile stamps each live effect with an adoption key — `ClapLiveInsert::runtime_key` (track, chain place, bundle, class) plus the node it renders in and the sample rate — and keeps the running worker registry (`live_plugin_runtimes`) across compiles. A live-swap compile whose insert keeps the key builds a silent placeholder instead of a child; at adoption (`AudioGraph::adopt_state_from` → `EffectRack::adopt_live_from`) the old graph's running effect moves into the new graph by pointer swap (no allocation), so the worker process, bridge thread, dry ring and block epoch continue exactly where they were: a held synth note keeps sounding through add/remove/rename edits. A changed bundle, class or chain place respawns the worker as before. Restarts (stopped edits, Session, recording) keep today's full respawn. If a planned adoption misses (the swap could not happen), the UI detects the dead bridge once the swap lands and rebuilds once so the insert respawns instead of staying dry.

**CLAP shared-memory checkpoint (launch 04 PR B).** The realtime CLAP worker
uses a fixed-size sealed memory file for stereo audio, MIDI, and parameter
event blocks. Two event descriptors signal work and completion. The Rusty
audio callback continues to use the existing bounded bridge queues. The
child signals completion before writing state or parameter responses to its
control pipe, which lets the bridge drain a state larger than the pipe buffer.
The bridge keeps the original playback block sequence through the exchange.
An unrecoverable deadline or control-frame error ends the child stream and
uses the existing aligned dry path. VST3 and offline rendering use the existing
pipe transport. Both live worker formats receive transport at each 128-frame
worker block start. CLAP gets the transport event and VST3 gets the
corresponding process context, including bar, loop, and record state.

Playback waits for the bridge thread and for the worker's audio thread, so
both need real-time priority. Every live bridge asks for it, on shared memory
and on pipes. A CLAP or VST3 worker asks for its own audio thread when it
serves playback. On pipes, which also carry exports, the bridge says so with
`RUSTY_LIVE_WORKER`. An LV2 worker plays on its main thread and can't tell playback from an
export, so the live bridge asks for that thread. It asks with the kernel's
no-inherit flag, so threads the plug-in starts later keep normal priority. Raising only one of the two
doesn't help. The bridge of an export keeps normal priority.

A worker can report changed latency and tail with its audio reply. The
engine takes latency from the reply it actually plays and adjusts preallocated
compensation on parallel audio, sends, sidechains, and hardware outputs.
The DAW transport keeps running while the worker handles a plug-in lifecycle
change. The bridge still has a fixed 512-frame delay. Changes beyond the
graph's reserved history can lose alignment and cause export to fail.
Compensated export writes project frames in order and preserves dry audio
where a latency decrease causes the wet path to skip a position. Export
length still uses the tail measured when its fresh workers start.


## Live parameters and state-preserving swaps (marathon 05)

**Live parameters.** Every built-in effect has a stable `uid` (`daw_core::BuiltinEffect`, assigned on load when missing or duplicated) and a lock-free parameter bank (`daw_engine::EffectParams`, `params.rs`): 20 `f32` atomics in the fixed `daw_core::EffectParam` layout plus a generation. The UI keeps one bank per `(track, uid)` and shares it with every rack compiled for that effect (`EffectRack::prepare_shared`). A knob, or Undo of a knob gesture, stores into the bank; nothing compiles. `EffectRack::begin_block` (once per block, once per frame on the frame path) reloads a unit only when its generation moved and retargets glides: gains glide per sample in equal dB steps over 20 ms (EQ3 bands, COMP makeup, key gain), mix, threshold and ratio glide linearly, EQ8 bands glide over 40 ms with coefficients recomputed every 32 frames while moving, and reverb decay/damping reshape the combs every 32 frames. Attack, release, key HPF and LISTEN apply at once. Unchanged parameters leave the output bit-identical. Offline exports use private banks. `daw_core::params` defines `ParamId { track, device, index }` (device = effect uid, 0 = instrument, `u64::MAX` = mixer) and `track_params` lists each track's automatable parameters for later automation work.

**State-preserving swaps.** Each `NodeSpec` carries a `state_key`: a hash of what builds its source (clip list with buffer identities, monitor ring, tone, sine synth bend range; for MIDI tracks the UI hashes device, sample buffers and bend range; SoundFont presets and Session voices never match). It excludes parameters, gain, pan and the effect chain. `Controller` remembers the last graph's `(id, state_key)` list; `AudioGraph::set_previous` marks nodes with the same id and key. At adoption (`AudioGraph::adopt_state_from`, audio thread, no allocation): effect units whose uid survived copy their state (reverb lines, filter memories, compressor detector, glides) into preallocated buffers, incoming route and key delay lines copy theirs, and matching sources move into the new graph with `mem::swap`. During the 256-frame fade the new graph renders first and the old graph plays the moved sources' frames from it (`render_frame_lent`), so both graphs compute the same signal for unchanged nodes; the crossfade is written `old + (new - old)·(1 - t)` so equal signals pass bit-exactly. The new sequencer hands notes over (`ArrangementSequencer::hand_over`): notes already held by an inherited voice are not struck again. A changed effect chain on a track keeps its instrument voices and the surviving units; a new effect starts fresh. Tests: `tests/live_state.rs` (tail bit-identical across an edit elsewhere, held SAMPLER note not re-attacked, EQ insert keeps synth voice and reverb tail, removing a track fades only that track, 1,000 random structural edits without allocation).

## Arrangement sequencer (maturity 2)

Arrangement notes, controller lanes and automation play from inside the engine. The UI compiles an `ArrangementSchedule` (every event at its project frame, plus the automation curves and setup commands) and wraps it in an `ArrangementSequencer` (`crates/daw-engine/src/sequencer.rs`), which travels inside the `AudioGraph` it plays (`AudioGraph::set_sequencer`). The callback dispatches each event at its exact frame: before every block it dispatches what is due, and it cuts the block at the next event. There is no lookahead window, the UI thread's frame rate no longer affects timing, and arrangement events never pass through the 1,024-slot pending store.

Chase (seek, play from stop, loop wrap, graph adoption) restores controller and note state from the nearest checkpoint (one every 1,024 events, built on the control thread) and replays at most 1,024 events, then sends setup commands, each moved controller's value, each automation curve's value plus a ramp to its next point, and NoteOn for held notes. At a loop wrap the sequencer first releases the notes it started. Everything on the audio thread is allocation-free (`rt_no_alloc.rs`).

An edit that changes only the schedule (automation, groove) sends a new sequencer with `Controller::replace_sequencer` instead of a new graph. The callback hands over note by note (`ArrangementSequencer::take_over`): notes held in both keep sounding, others are released or struck. Sequencers carry a revision, and the engine never trades one for an older one, so a live graph swap compiled before an automation edit cannot bring back the old schedule. Old sequencers come back to the control thread through their own retire ring.

## MIDI effects (brief 170)

Every MIDI track node has a fixed-capacity `MidiFxChain` immediately before its instrument. The chain accepts exact-frame MIDI input, drains generated events before the instrument is sampled in both frame and worker-block rendering, and uses the same graph compiler for Arrangement, live input, Session clips and offline export. Its seven bounded devices are ARP, CHORD, SCALE, NOTE LEN, RANDOM, VELOCITY and PITCH; generated/pending events live in stack-owned buffers (`MIDI_FX_MAX_OUTPUT = 64`, `MIDI_FX_MAX_PENDING = 256`, seven devices) and the dense-chain release `rt_no_alloc` guard passes.

MIDI-FX UIDs participate in the existing stable automation identity and channel-copy repair. Device parameters are physical-range metadata in `daw_core::params`, so Arrangement DeviceParam lanes address the same values as the cards, including Hold and Curve segments. A compatible rebuild keeps the voices and pending events, including gates and strums queued directly for the instrument. CHORD keeps the pitches of each held input so an interval edit only affects new strikes. An order/add/remove/bypass change starts a fresh source; an adopted plug-in bridge receives all-notes-off before the sequencer restores held input. Stop also clears MIDI FX in a fading graph. Arrangement loop wrap releases voices on MIDI-FX nodes and clears their held and pending events before chasing the loop start. Session clip events are routed through the chain before instrument/effect delivery, including clip-switch controller resets.

`tests/midi_fx_lifecycle.rs` exercises stop, loop wrap, live edits and device removal through allocation-guarded render callbacks. `studio_export.rs` compares seeded RANDOM and NOTE LEN with authored automation through independent playback and WAV export compiles, sample for sample.

## Offline export (maturity 2, second stage)

`daw_engine::render_offline` (`crates/daw-engine/src/offline.rs`) renders a graph through a fresh `RenderEngine` with the same block path as playback: its sequencer, automation ramps, controller lanes, loop seam and the output clamp. It plays from frame 0, applies setup commands first (export mutes the metronome), and hands the caller interleaved chunks of at most `OFFLINE_BLOCK` (1,024) frames, so `render_mix_to_wav` streams to the WAV writer and memory stays bounded. Worker threads come from `RenderPool::start_offline`: normal priority, never real-time, so an export cannot starve live playback. The output is bit-identical to a playback capture whatever the buffer sizes (test `export_is_sample_identical_to_playback_and_carries_automation`). `examples/export_bench.rs` times a 5-minute 40-track song.

Launch 02A adds plug-in parameters to the same bridge. After readiness each worker sends its parameter list (CLAP `clap.params`; VST3 `IEditController`), and every value that crosses the process boundary is normalized 0..1; the worker maps it to the plug-in's range. A UI knob pushes `(id, value)` into the insert's own lock-free SPSC ring (`rtrb`, 256 deep); the callback drains it at the first frame of the next 128-frame block, and `LivePluginEffect::param` stamps an engine-side change at the current frame's offset. Each block carries at most 64 sample-stamped parameter events next to its MIDI (`LiveAudioBlock::params`); a block refused by a full queue carries its changes to frame 0 of the next one, and a seek keeps them at the new block start. The worker applies them inside that block (`CLAP_EVENT_PARAM_VALUE` at the offset; VST3 `IParameterChanges` via `set_parameter_at`) and answers with the plug-in's own value text, plus anything the plug-in moved itself (CLAP output events, VST3 output parameter changes and `performEdit`). The callback never touches the parameter table; the bridge thread and the UI share it behind a mutex. `saturated_live_plugin_parameter_events_are_allocation_free` guards the callback side.

Launch 02B automates those parameters from the arrangement sequencer. A `PluginParam { insert_uid, param_id }` lane compiles to an `AutomationCurve` with `AutomationParam::Plugin` on the node that carries the track's plug-ins; the sequencer emits `SetPluginParam`/`RampPluginParam` like gain and pan, and the graph routes them to the live bridge whose key is the insert's uid. `LivePluginEffect::automate` runs up to 8 ramps per insert: a value every 32 frames and the exact end value on the end frame, so a step reaches the plug-in at its own sample offset. A segment that starts where another ends finishes the old one first. Seek drops running ramps; the chase sets each lane's value and restarts its ramp. `plugin_parameter_automation_lane_plays_chases_and_wraps_without_allocating` guards it.

Launch 03A adds separate worker main and audio threads, X11/XWayland native editors, timer/fd support and stopped-transport control packets. CLAP uses `gui`; VST3 uses `IPlugView`/`IRunLoop`. The DAW callback remains isolated. The VST3 worker uses a scoped processing handle alongside an owner-thread controller and view. The owner joins the audio worker before stopping processing and tearing down the instance and module.

State capture and parameter formatting run on the VST3 owner thread. The audio thread queues work after processing and includes completed results in later replies. The parent forwards PCM before reading VST3 reply trailers and correlates snapshots across idle polls and timed-out saves. A completed control payload still shares the pipe and can delay subsequent blocks. The Xvfb fixture checks wet PCM and counts late blocks and substitutions separately through 20 attach/close cycles for each dual- and single-component effect/instrument layout.

CLAP pipe and shared-memory workers also collect completed control results without waiting. The bridge forwards PCM before reading trailers. A shared audio slot announces attached editor, state and parameter trailers so active playback does not depend on an idle control poll.

A stopped stream is parked and sends its workers control packets only. Many plug-ins take a value from their own window only in a block, so a plug-in that asks gets one on the worker's audio thread: a CLAP plug-in that called `request_process`, and a VST3 plug-in whose editor reported edits. The block is silent, holds no events, says that the transport is stopped, and its output is thrown away. A VST3 block without samples would not do: some plug-ins read parameters only inside their sample loop, and the edits would be lost with it. `idle_block.rs` holds the limit: one block for each state request, otherwise one per 100 ms, and none while the stream plays (a block of it in the last 250 ms), because a silent block between two playing ones would be heard. A state asked for while a plug-in is still owed its block is saved after that block, which the stream or, at the latest 250 ms after Stop, the worker itself gives. The limit for a save, 1.2 s, covers that. A quick turn, a click or the wheel can begin and end between two such blocks, and some CLAP plug-ins then report the value without a gesture. No automation runs there, so a knob that moved alone counts as turned by hand, unless another one is still held (`clap_feedback.rs`). A plug-in that plays gets no such guess. A save of a parked plug-in keeps beside its state only the values it never got, since an older one could undo a preset in the state. The bridge allows a control packet 2.5 s, as it allows a first block. Play starts new plug-ins, so nothing such a block moves on is heard.

Play, Record, a Session take and the monitor replace every worker, so they ask the running ones first (`studio_plugin_ask.rs`). Asked is a plug-in that said its state changed, one that moved a value which neither a touch, nor Rusty's own knob, nor automation explains (`plugin_moves.rs` in the engine), and one whose window was open since its state was last stored. An open window alone does not count after undo, redo or a preset of Rusty's own has replaced the state, because the running worker still has the sound from before. The new workers start at the same time from the song. An answer that differs is stored, and that worker starts once more. The request runs when all new workers are ready, but not before a question is 33 ms old; then unanswered questions are dropped. A worker started from an older state never counts as one started from a newer state, unless only automation or values set by hand, which it is given, lie between them. A publication job (`publication_plugins_ready`) does not ask, because it is valid only for the song it was made from.

Stage 03c compiles enabled CLAP/VST3 inserts into that same Arrangement graph with fresh isolated worker processes. Before compilation the UI captures the running instances' current opaque state; each fresh worker restores the matching saved class/state. Unlike the callback, an offline bridge waits for each 128-frame response with a five-second deadline. Node latency remains the sum of every 512-frame bridge and plug-in-reported latency, so normal graph PDC aligns parallel audio and sidechain routes. The WAV writer renders and discards the longest latency path, then writes the song plus the longest summed finite track-to-group tail. CLAP tail length comes from `clap.tail`; VST3 uses its host report. Infinite tails, activation/state errors and any offline fallback fail the export and delete its partial file. The realtime callback keeps the lock-free behavior and release allocation guards it had before this stage.

Launch 13 adds a streamed export pipeline. The default 32-bit float mix runs through the playback clamp. Stems and track prints use the offline unclamped path so individual channel files can retain headroom. Stem renders retain group, send and sidechain routes, then select which output feeds the master, so the top-level group/direct/return partition stays time-aligned. Each file is rendered with fresh worker state. With unity master gain, no master effects and no mix clipping, the undithered float stems sum to the mix.

Bounce and freeze run an isolated gain-neutral track or group graph. Frozen Arrangement playback compiles a sample source for the saved WAV and uses the track's fader, pan and sends. Session compiles its normal devices. Float staging feeds Rubato resampling, BS.1770 loudness estimation, estimated true-peak measurement, optional TPDF dither and WAV/FLAC/LAME encoding off the audio callback. The export job decodes the final files for its measurement summary before publishing them.

Offline Arrangement WAV export reads long clips from their checked disk
backing through `render_offline_checked`. Each clip keeps two bounded PCM
windows and one reader scratch block. The second window covers distant
loop-seam look-back without displacing the current playback window. Reverse,
varispeed, trim, fades and clip overlap share the resident sample coordinates
and envelope. Source read errors stop the WAV export and remove the failed
output. Device startup and graph-swap entry points reject graphs containing
blocking sources. Export still renders the full Arrangement independently
of the live transport's current playhead and loop toggle.

Changes to warp timing or sampling must re-run the streamed/resident WAV
comparison on modified clips at several speeds, seek and loop-seam parity,
the 20-minute PCM accounting fixture, the paced 32-track test, and the release
allocation guard. A software pace test reports disk misses and scheduler gaps
independently. Physical XRUN and acoustic timing remain device measurements.

## Arrangement, Session and take streaming

The app loads audio through `MediaLoader`. Sources at or above the 30-second
threshold use a validated session-rate PCM cache on disk. Arrangement, Session
and the clip editor choose a peak mip from the displayed source span and cache
bounded windows of its buckets for repaint and scroll. Resident sources use
an overview calculated at load. The Arrangement compiler prepares per-clip
voices for disk assets and keeps the track's clips in a single `ClipLane`.

A reader thread fills each voice's ring in playback order. The callback
uses prepared windows at clip starts and loop starts, publishes a seek
generation after a discontinuity, and uses the voice's recovery envelope when
PCM is temporarily unavailable. Trim, offset, reverse and varispeed share the
resident clip position and gain calculations. A live graph replacement carries
any changed loop bracket together with its prepared windows. Unchanged lanes
adopt their running source and retire through the existing graph return queue.

The Session compiler uses the same worker and gives each long slot a prepared
voice. A queued launch publishes the upcoming source position for read-ahead.
Launch, relaunch and cycle wrap start a fresh read generation. Existing clip
edge fades and lane ramps govern those transitions. Unchanged Session lanes
adopt their running voices during engine graph replacement. App-side Session
structural edits still use the existing restart workflow.

A WAV take is promoted from its exclusive partial path after its writer drains
and finalizes the header. Both the atomic rename and its hard-link fallback
reject a destination collision. The
writer indexes exact mono or stereo float blocks and base peaks during
capture. Studio verifies the writer-owned descriptor against the published
path and header before adding the clip. Long takes at the session rate serve
PCM directly from that WAV, using the existing per-read version and block hash
checks. The live identity binds the PCM blocks and format and is scoped to
that backing. Short takes and the disabled streaming path stay resident.

The first cold reopen converts the WAV in bounded chunks into the canonical
whole-file SHA-256 cache. Later opens reuse the verified cache. Offline export
keeps its bounded resident fallback.

Disk streaming is automatic: long files stream from disk, files under 30
seconds stay resident, and Settings > AUDIO stores only the media budget,
which defaults to 2048 MB. An older saved resident preference
(`media-streaming` = 0) is still honoured; run with `RUSTIE_STREAMING=1` or
remove that preference to return to automatic streaming.
`RUSTIE_STREAMING=0` keeps everything resident for one run. Before a live
graph is published, preparation counts unique
resident PCM and the exact shared head, offset and seam windows. It demotes
the longest resident assets when the budget is exceeded, prepares their
validated cache if needed, and replaces every path alias of each asset
together. Earlier demotions can reuse the cached PCM when reopened at a
different budget. If the candidate still exceeds the limit, playback reports
the required space. A prior-rate cache is released if keeping it would exceed
the budget. A saved resident preference or `RUSTIE_STREAMING=0` uses the
resident decoder and disables demotion.

Audio RAM reports retained resident PCM and prepared windows. The budget and
readout use binary MB. Read-ahead rings, cached peaks, plug-ins, decoding and
offline render buffers are outside this accounting. A live swap can temporarily
hold the old graph's storage. `DISK` counts streaming starvation episodes
from the media reader and is published with the engine's callback telemetry.

## Loop seam (maturity 2, second stage)

With an arrangement loop set, every clip lane gets a `LoopSeam` (`graph.rs`): over the last `frames` before the loop end it crossfades linearly from the clip's own audio into the audio that leads up to the loop start, so at the wrap the output already matches what follows. The default is `LOOP_SEAM_MS` (5 ms); `EngineCommand::SetLoopCrossfade { frames }` changes it and 0 restores the hard cut. Lanes outside the window are unchanged. Instruments and effect tails are not crossfaded.

## Sidechain latency compensation (maturity 2, second stage)

A node's input latency is the latest arrival among its audio inputs and its key routes. Audio inputs that arrive earlier go through the existing edge delays; when a key is the latest, the node's own source is delayed too (`source_delays`). Each key route has its own delay line (`key_delays`, parallel to `key_incoming`) padded to the destination's input latency, so a key behind a 512-sample plug-in ducks on the same frame of the mix as with no latency, and a fast key waits for a slow destination. Both the per-frame and block paths use the same lines.

## External plug-in sidechains (brief 280)

The same acyclic key routes that feed a native COMP can now terminate on an
external effect. `ClapLiveInsert.sidechain` persists the source track; the UI
KEY row reuses the cycle check and compiles a graph key edge into slot 8..16 of
`KeyInputs` (native COMP slots stay 0..8). The edge feeds the rack node that
owns the insert, so it inherits the node's PDC exactly like a native key.
`EffectRack::process_tapped` passes the key frame to `LivePluginEffect` without
mixing it into primary audio.

The 128-frame key block travels beside the main input through the isolated
worker. Shared memory version 3 adds a separate input region tagged per block
by `FLAG_HAS_SIDECHAIN`; the pipe path appends a second audio block tagged by
`OPCODE_SIDECHAIN`. An unkeyed block carries silence. CLAP workers query the
audio-ports extension and use input port 1 when it is stereo; VST3 workers
activate audio input bus 1 before `start_processing` and feed it as the next
two flat input channels. A plug-in without a stereo second input keeps working
with a silent key rather than being miswired. Fixtures prove distinguishable
main/key signals on both transports, feedback rejection, reload/graph swaps
and export sample alignment.

## Live MIDI timestamps (maturity 2, third stage)

The MIDI input thread stamps every message with `live_clock_ns` (monotonic), routes it to the selected MIDI track (`LiveMidiRouter` in `studio_midi_input.rs`: NoteOff to the node holding the note, sustain-off to the node that got sustain-on) and pushes it through `Controller::live_midi_sender` into a 1,024-slot ring, bypassing the UI. Each callback updates a smoothed clock (`LiveClock`, `live_midi.rs`: weight 1/128 per callback, reset when more than two buffers off) and places each event at its stamp plus one buffer, through the pending store, so it plays on its exact frame. The clock is published to the UI under a sequence lock (`EngineTelemetry::live_clock`); recordings store `project_frame_at(stamp)`. A full ring counts as a queue overflow (DROPPED). The on-screen keyboard still uses `immediate`.

Count-in and punch share a recording start stamped on the engine clock. Count-in renders the existing click envelope and can fill the portion before frame zero while live monitors keep running. When the arrangement reaches the recording window, the engine tap intersects each block with the requested start and exclusive end after PDC. Physical input maps its first-buffer timestamp onto the same engine clock using the reported playback delay, then counts samples until punch-out. A short gap before the first physical buffer is filled with silence in the WAV writer to retain the selected start. MIDI uses stamped engine-frame offsets and closes held notes at punch-out.

Retrospective MIDI Capture also copies hardware events on the MIDI input thread into `MidiCaptureHistory`. Each event has one record shared by the selected and armed MIDI tracks, independent of delivery to the callback queue. The ring retains up to 60 seconds and 65,536 events. During playback the input thread reads the published clock at arrival, maps the event through the loop bracket, and records the clock origin so the capture command can recover the latest continuous passage across later seeks. With the transport stopped, Capture uses relative arrival times at the playhead. A regular pulse can set the initial tempo of an empty project with a single tempo point. Undo restores the clip and any tempo change together.

## Stream health (maturity 4)

- **Xruns.** `XRUN` counts explicit playback backend reports. `INPUT XRUN` shows explicit capture reports during a take, on backends that supply them. `GAPS` counts inferred intervals above 1.5 buffers + 2 ms (one count per missed buffer). Click the playback counters to reset them. The diagnostic log records the two sources separately.
- **Panic guard.** The callback body runs inside `catch_unwind`. After a panic the stream outputs silence, the flag is set, and the status bar shows RESTART AUDIO. The two known non-test panics on the audio path (`SoundFontInstrument` retirement push, live MIDI kind decode) were removed. The panic payload is leaked rather than freed on the audio thread; the default panic hook still formats its message on that thread.
- **Device loss.** cpal `DeviceNotAvailable`, `HostUnavailable` and `StreamInvalidated` errors mark the device as lost. The UI stops playback at once (no 2 s stall), keeps any take recorded so far, and probes the device list every 2 s off the UI thread; when the device returns, the message clears (and the MIDI monitor stream reopens). Input loss during a take was already handled by the capture clock.
- **Sample rate.** Play no longer runs `pactl`. A background probe reads the server rate every 2 s while stopped (PulseAudio backend), and the loading screen's reading seeds it. The stall watchdog still asks directly.
- **Resampling.** Imported files whose rate differs from the session are converted with rubato's FFT resampler (THD+N of a 1 kHz sine 44.1 → 48 kHz: −134.7 dB; the old linear interpolation measured −62.4 dB). Decoded media at the previous rate is kept, so switching 44.1 ↔ 48 kHz and back does not decode again.
- **Allocation guard.** `tests/rt_no_alloc.rs` runs in debug and release (`assert_no_alloc` without `disable_release`); CI runs `cargo test -p daw-engine --release --test rt_no_alloc`. `cargo run -p daw-ui --features rt-guard` installs the guard in the app and prints a warning when the callback allocates.

## Non-RT / unsafe operations

Do **not** perform these inside the audio callback: memory allocation, I/O, lock acquisition, printing/logging, D-Bus, graph recompilation, large sort, file decode, sample resampling, plugin discovery, or UI work. Graphs/media and delay buffers must be prepared before starting the stream. Check `tests/rt_no_alloc.rs` whenever modifying the render path.

Tests cover our code paths, not internal behavior of all CPAL/platform dependencies. No tested live plugin worker exists.

## What audio latency numbers actually mean

- **Requested buffer:** nominal stream block request. `128 / 48000 = 2.67 ms` of samples per buffer, **not** round-trip or end-to-end latency.
- **Backend period and callback size:** the period the backend reports after negotiation and the frame range actually delivered to the callback. They are shown apart from the request because they can differ (PulseAudio rounds and can deliver more than one period per callback; JACK's period is the server quantum). Neither is a latency measurement.
- **Callback-to-output prediction:** supplied by the native backend's callback timestamps, subject to backend implementation.
- **Audible onset latency:** time from user pressing Play (or scheduled MIDI onset) to the physical output. Needs direct loopback/mic measurement.
- **Measured recording correction:** on a returned line signal, the frame distance between the test signal's render position and its arrival on the backend's capture clock. The capture timestamp accounts for the backend's input buffer age. This replaces the output-only estimate when placing physical takes and is separate from audible monitor delay. A known ALSA negotiated period is part of the recording-offset route identity, even when it equals the saved request; legacy entries that lacked that period remain stored but are not automatically used for the newly identified route. Native PipeWire offsets distinguish fixed/server-managed mode and the live graph quantum. A buffer request change calls for checking or measuring the current route's correction rather than treating an old measurement as current.
- **XRuns:** underrun/overrun deadlines reported by the playback backend, plus timing gaps inferred from late callbacks. Both are counters, not latency measurements.

## Reported device issues

A previous test showed rendered MIDI audio and GUI transport ahead of actual audible output by multiple notes. Switching to a lower-latency native path is a plausible mitigation but is **not proof that the fault is resolved**. See [KNOWN_ISSUES](KNOWN_ISSUES.md).

On the originally tested PC, an M-Audio AIR 192|6 was at one point configured to **Digital Stereo (IEC958)** rather than the analog hardware outputs. A JACK/PipeWire graph can render perfectly while having no connected physical playback sinks. Later docs state analog stereo was selected. These describe a single host snapshot; do not hardcode or modify another user's profile.

**Never automatically change the OS-wide card profile, default sink, sample clock, or realtime limits.** Ask for informed control before any disruption to recordings/calls.

## Safe diagnosis commands

```bash
cargo run -p daw-engine --bin daw-audio-probe
cargo run -p daw-engine --bin daw-audio-probe -- --silent 48000 pulse
cargo run -p daw-engine --bin daw-audio-probe -- --tone 48000 pulse
cargo run -p daw-engine --bin daw-audio-probe -- --lr-test 44100 alsa
cargo run -p daw-engine --bin daw-audio-probe -- --silent 48000 alsa
PIPEWIRE_LATENCY=128/48000 cargo run -p daw-engine --bin daw-audio-probe -- --silent 48000 jack
```

The tone is intentionally low-volume. `--lr-test` is opt-in and emits a
two-second generated signal with left-only 440 Hz for the first half and
right-only 440 Hz for the second half, then stops. Its reported peaks prove
generated channel separation and callback delivery, not physical speaker
routing or a server-monitor capture. The probe prints the requested buffer,
selection mode, backend-reported buffer, callback range and opened output
route so a fixed request, a server-managed default and the observed callback
are not conflated. Its channel peaks are lifetime maxima from the callbacks,
so a fast software PCM cannot hide one half between UI polls. Disable/stop
other sound sources if you need isolation and monitor speaker volume sensibly.

## Required next diagnostic experiments

1. Record exact OS/backend/device/config, cold vs warm stream, project tempo and notes.
2. On Play: monotonic timestamp, first scheduled NoteOn engine frame, callback frame, generated nonzero sample frame, backend predicted playback delay.
3. Record physical loopback output timestamp when feasible; compare against transport screen capture timestamp.
4. Test PulseAudio vs native ALSA vs JACK with *actual connected physical ports*.
5. Repeat after each UI/scheduler change; quantify median / p95 onset and audio/UI skew. Log queue and staging overflows.
6. Add tests for seek, rapid play-stop, MIDI event loss and clip changes during playback.
7. Verify continuous playback while browsing samples, loading assets and moving windows.

Avoid attributing all delays to buffer size without measuring the real signal path.

## Beat effects pack (marathon 06)

`daw-engine/src/beat_effects.rs` adds DELAY, FILTER, SATURATOR, LIMITER and BITCRUSH as `EffectRack` units. Their knobs live in the same lock-free parameter bank as EQ/COMP/reverb (`EFFECT_PARAM_COUNT` grew to 42; slots 19-41, WET and RELEASE are shared slots), so turning them never recompiles. Settings persist in `BuiltinEffect::beat` (`daw-core/src/beat_fx.rs`), written only when not default.

- Tempo: racks are built with `RackTempo` (opening tempo, quarters per bar). A tempo change rebuilds the graph. The delay buffer is allocated at prepare for max(2 s, 1 bar at 40 BPM).
- Song position: `EffectRack::begin_block_at(frame)` sets the position; every processed frame advances it. The synced FILTER LFO reads its phase from it, so loops repeat identically and export matches playback.
- Latency: `EffectRack::latency_samples()` (LIMITER 1.5 ms lookahead, SATURATOR 11 frames) is added to the node's latency in `GraphBuilder::add_node`, so PDC aligns it like plug-in latency.
- LIMITER gain reduction feeds the COMP's gain-reduction telemetry (`take_gain_reduction_db`).

### Send automation

The Arrangement sequencer addresses the graph edges compiled for each send. A chase sets the edge's gain immediately, and each segment advances a fixed-duration linear ramp in the edge itself. Manual send moves retain their existing dB glide. Pre-fader routes keep a separate mute/solo/monitor gate, so closing the gate does not stop the automation ramp. Arrangement export compiles its own routing endpoints and runs the same sequencer.

### FILTER cutoff automation

The Arrangement sequencer addresses a native effect by graph node, saved device UID and parameter ID. FILTER cutoff has one graph-local ramp in log-frequency space, matching the saved normalized taper. Each rendered frame feeds the current ramp value into the existing cutoff smoother. Manual cutoff and the other controls still use the base UI bank. Replacing the sequencer clears the old overlays before chasing the new curves; a removed lane returns to the manual cutoff.

### Native linear overlays

FILTER resonance and BITCRUSHER wet have graph-local linear ramps layered over independently updated manual glides. Clearing a lane glides back to the manual target. Live graph swaps copy effect state while the new sequencer chases its own overlay; regression coverage compares the post-fade PCM with an uninterrupted render. Other native fields remain unsupported.

### Stereo capture through an ALSA PCM

With ALSA selected in Settings, an audio track's input menu includes **ALSA default PCM (stereo)** and ALSA PCMs advertised by the system. Choose a stereo pair or one input channel. Both capture and playback request the project sample rate and the configured period. ALSA controls the negotiated hardware settings. Existing PulseAudio source selections keep their own identity.

The ALSA default can itself forward to PulseAudio. For direct I/O, point the process's ALSA default PCM at the hardware, using a plug PCM for float-to-device sample conversion if needed. On the tested AIR, the plug's slave was the USB hardware PCM with S32_LE samples. A per-process ALSA_CONFIG_PATH lets the desktop keep its existing configuration. The physical PCM must be free. During a take, the Rusty process should hold both playback and capture descriptors under /dev/snd, with both PCM substreams showing RUNNING in /proc/asound.

One track at a time can own the ALSA capture PCM. To move it, finish the active take, disarm its track, then select the new track. Rusty identifies the owning track if another track requests the input.

### Recording latency and monitor clocks

While stopped, disarm audio tracks and select the recording track's hardware input in Devices. In Audio Settings, **Measure latency** plays three short test bursts through a private playback graph with monitoring disconnected. Return the signal to the selected line input. Rusty checks that the same signal comes back at a consistent delay before saving a correction. The backend output estimate appears separately. A signed manual value can override the measurement, with positive offsets placing samples earlier.

The app stores settings by input, channel selection, output, rate and period. ALSA and JACK expose default route aliases through the current device API. Confirm the same connection to apply a saved offset after restarting or changing drivers. Re-measure after rewiring either default route. Physical input takes use the correction at the punch boundary or at final placement, preserving sub-tick timing on reopen. A take that begins before zero keeps its full WAV and trims only the clip's leading portion. Internal taps and MIDI keep their own timing.

The live monitor targets a small amount of queued input relative to the larger stream buffer. Its fractional reader adjusts gradually to actual ring fill and re-primes after a stall. This clock correction affects the monitored signal. The WAV writer continues to receive the original capture samples.


### Both-format shared-memory audio (manual 130)

Normal live CLAP and VST3 effects/instruments select the same version-2 memfd
exchange: 48/44.1 kHz (or the selected supported rate), stereo f32, 128 frames,
three fixed slots, and an 80-byte block-start transport header. Two eventfds
announce ready/done. The region geometry and rate are checked at attachment;
slot sequences, flags, transport, MIDI and parameter records are checked before
processing. Invalid payloads publish a skipped result and release the slot.
The parent translates ring sequences back to engine sequences.

Editor commands, parameter lists/reports, timing changes and state blobs retain
the existing control-pipe framing, separate from the shared PCM. VST3 publishes
PCM before variable-length control payloads. Control-pipe backpressure can still
delay later bridge exchanges; the audio callback always uses its lock-free
queue and latency-matched fallback. This change does not claim independent
control-transfer throughput or reduce the fixed 512-frame bridge delay. Offline
export retains the bounded pipe protocol. Manual 140 owns delay tuning and the
16-instance ten-minute capacity measurements.

Both component layouts use the scoped VST3 processor/controller split from 110
and the timing/PDC contract from 120. CI exercises shared and pipe editor/state,
transport and dynamic-latency fixtures, and production graph worker retention,
SIGSTOP/SIGCONT/SIGKILL, callback fallback and child reaping. Physical listening
and release-target plug-in compatibility remain separate acceptance evidence.


### Measured shared-memory padding (manual 140)

After the shared-memory child completes startup, the live graph uses two
128-frame blocks of bridge padding. Pipe fallback and offline export use four
blocks. The selected padding follows the running worker across graph changes.
The delay-compensation and fallback calculations use the same per-insert
padding, plus the plug-in's reported latency.

At 48 kHz, separate 16-instance CLAP and VST3 runs each exchanged audio for ten
minutes at 256 frames without plug-in block misses. The 128-frame CLAP trial
missed after 10.75 seconds, ruling out 128 frames as a common default. The
paced host measured one CLAP and two VST3 render-period overruns even at
256 frames. Physical callback and hardware listening remain separate checks.

## Realtime master metering and the UTILITY device (manual 270)

The callback now publishes a per-node RMS beside the existing per-node peak,
and latches a per-node and master clip flag that only
`EngineCommand::ResetClipMeters` clears. The graph's pre-clamp master output
feeds two preallocated analysers: `loudness::LiveLoudness` keeps the BS.1770 K-weighting,
100 ms hops, 400 ms momentary blocks, 3 s short-term window and the
absolute/relative-gated integrated pool (one 0.1 LU histogram, so a long
session costs O(760) per 100 ms hop instead of walking every block);
`loudness::LiveTruePeak` runs a 12-tap-per-phase windowed-sinc 4x
interpolator. Both process the callback's render spans without allocating.
Integrated loudness resets when
playback starts from stop; momentary and short-term keep reading the signal.
The offline export path keeps its FFT-based analyser, so the live meter is a
display and the export summary remains the final measurement. `rt_no_alloc`
sweeps the full native device chain, including UTILITY and its live bank,
while these meters are active.

`BuiltinEffectKind::Utility` is a normal native insert with the shared
lock-free parameter bank. Gain, balance, width, bass-mono cutoff and the
mono/phase/swap/DC switches ride the same automation and glide paths as the
other devices. The DSP is one-pole (24 dB/oct side high-pass for bass mono and
a 10 Hz DC blocker); width uses the mid/side pair, phase and swap run before
the final gain/balance. Settings live in `BuiltinEffect::utility` and are
written only when they differ from the defaults, so older projects still
load.

## Monitoring-only master comparison and correlation (UX18-05, 19 Dec 2026)

`AudioGraph` also delays a pre-master-effects tap by the master chain's
intrinsic latency (`EffectRack::latency_samples`, currently LIMITER lookahead,
SATURATOR halfband and GATE lookahead), then applies the master fader and pan
for the output frame, as the wet path does. The block and frame paths fill the
same aligned dry block, so `Before` and `After` line up sample for sample, with
master automation, even with a transparent lookahead limiter present. The normal master
output and export graphs are unchanged; the dry tap costs one delay line and
one block buffer allocated at graph build.

`RenderEngine::process_interleaved_impl` feeds a second preallocated
`LiveLoudness` from that dry tap and publishes its momentary/short-term/
integrated values beside the wet master meter. `EngineTelemetry::
master_dry_loudness()` exposes them for Match level; the UI attenuates whichever
audition is louder (integrated loudness first, short-term/momentary fallback),
clamped to 0..-24 dB. It never boosts. `EngineCommand::SetMasterMonitor {
before, gain_db, mono }` drives a 12 ms one-pole monitor stage applied after the
master node and before the hardware write. `process_interleaved_at` applies the
stage; `process_interleaved_unclamped` and `process_export_interleaved` (and
offline renderers) never do. During a live graph-swap crossfade the same monitoring settings apply to both
graphs. Wet and dry loudness, true peak and correlation use pre-monitor mix
signals and exclude the separately mixed count-in click. Output peak telemetry
and the clip latch still include the count-in. Callback work is fixed-size and
covered by `rt_no_alloc`. The same callback computes a per-callback stereo
correlation (clamped -1..+1) into `EngineTelemetry::master_correlation_bits`,
used for the Stereo Check / Clear Centre warning and master readout. It is a
display/audition aid, not an offline certification.
