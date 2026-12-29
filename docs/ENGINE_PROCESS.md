# The audio engine process

Rusty plays and records audio in a separate process. When that process crashes, hangs or is killed, the sound stops. The app and the open project carry on, and the next Play starts a new one.

The code is in `crates/daw-engine/src/process/`, `crates/daw-engine/src/driver_process.rs` and `crates/daw-ui/src/studio_capture_process.rs`.

## What runs where

| Process | Holds |
| --- | --- |
| **App** (`rusty`) | The project, undo, autosave and every window. Graph building, plug-in connections, disk readers, clip stretching, the writers that save takes, MIDI input, export and the browser's preview player |
| **Engine** (`rusty-engine`) | The sound card: output and recording streams, the audio callback, the render workers and the state of every instrument and effect that is playing |
| **Helper** (`rusty-helper`) | Nothing. It starts engine processes |

Plug-ins have their own processes, as before. They are connected to the app and outlive the engine process long enough for the app to store their state.

```mermaid
flowchart LR
  App[App: project, graphs, writers] -->|graphs, commands, live MIDI| Shared[(Shared memory)]
  Shared --> Engine[Engine: callback, workers]
  Engine -->|meters, takes, played graphs| Shared
  Shared --> App
  App -->|open, close| Engine
  Helper -->|fork| Engine
  App -->|start, kill| Helper
  Engine --- Card[Sound card]
```

## How it works

**Same program, same addresses.** `main` calls `prepare` before starting any other threads. It maps one large block of shared memory and forks the helper. An engine process is a fork of the helper. All three have the same code at the same addresses, and the shared block at the same address. PostgreSQL shares memory between its processes in the same way.

**The engine code did not change.** The app builds a graph and hands it over by pointer through the same lock-free queues as before. The callback renders the same objects with the same code, so the output is the same, bit for bit. Knobs and meters are the same atomics.

**The project is out of reach.** Only what is built inside `process::shared` lies in shared memory. The project, and everything else in the app, stays in memory that the engine process does not have. So does the bookkeeping of the shared block.

The app keeps its allocation ledger private. Each shared block carries a fresh number after its data, including after a resize. The engine returns the address, size, alignment and number together. The app checks all four before reclaiming a block, so a delayed duplicate cannot free a new allocation at the same address. This protects against damaged returns, not deliberate changes to arbitrary shared memory.

**Real-time priority.** RealtimeKit requires a limit on how long a real-time thread can run without a pause. The kernel can kill the entire process when it reaches that limit. Only the engine accepts it, never the app with your unsaved work. The engine sets a warning at 100 ms and a hard limit at 200 ms, or less if the system already imposes a lower limit. On a warning the engine gives up real-time priority for a second.

If RealtimeKit refuses a thread, at startup or after a warning, the engine asks again for about half a minute, with longer and longer pauses. A separate thread tries the audio callback first, then every waiting worker. A slow reply cannot hold up a request to stop or close a stream. Each live worker checks its own priority before taking a node, because RealtimeKit can revoke priority independently. The callback renders the song with the remaining workers, or alone if none qualify. A worker that regains priority can help again without reopening the device.

On the system tested, RealtimeKit answers 25 requests in 20 seconds for all programs of an account together. Without direct real-time permission, playback normally makes up to four initial requests: one for the output callback and up to three for render workers. Recording inputs and retries can add requests. `RUSTIE_RENDER_THREADS` can request 0–7 workers instead. Three workers cost much less processor time than seven and shorten the slowest blocks almost as much.

Ordinary priority pauses the kernel's count. The count starts from zero again only when a real-time thread sleeps. A thread that never sleeps would come closer to the kill with every try, so after four warnings in a row right after priority came back, threads stay at ordinary priority until the stream is opened again.

## When something goes wrong

| What happens | What Rusty does |
| --- | --- |
| The engine process ends | Playback stops with a message. A take keeps every frame that arrived. The next stream starts a new process |
| It does not answer when a stream opens or closes | It is killed, and then as above |
| A callback does not let go of a closed stream | The engine process ends itself, because the app is about to reuse that memory |
| Four engine starts are attempted within a minute, including failed launches | Rusty waits until the oldest attempt is a minute old before allowing another. It does not play in the app instead: what ends the engine would end the app too |
| Isolation cannot be prepared at startup | Audio runs in the app, as it did before there was an engine process. The reason is printed |
| The prepared helper cannot start a child | Rusty reports why audio could not start. It does not move playback into the app |
| The helper ends | Its engine ends with it, and nothing can start another. Rusty asks the user to save the project and restart |
| The app ends | The helper and the engine end with it |

After a crash, the app leaves the memory that the engine was using alone for good. It may have stopped in the middle of a change. That costs the size of the playing graph until Rusty is closed. What the app runs for that graph ends in two steps (`AppWork` in `graph/shared.rs`). Takes that are recorded from another track end at once, because the window may be waiting for them. Plug-in processes, disk readers and stretched clips end when the app closes the output.

Before closing an output the app asks the running plug-ins for their state (`keep_plugin_states`). Only the plug-in may know about a preset loaded in its window. The bridges finish the requests in the background, with a common 1.2 s deadline for replies. A recording can end without waiting for them. The next playback waits for the settings; Save and Close ask you to try again if a reply is pending. A new project or a newer preset takes precedence over a late reply.

If a request fails, Rusty names the plug-in and keeps the previous state. If a plug-in did not report a change and is already gone or under Session automation, Rusty keeps the previous settings without asking. This avoids saving a temporary automation value as a preset. For reported changes under Session automation a separate worker restores manual values in the background.

After that, Rusty waits for the user (`process::waits_for_user`). Play and Record start the next engine process. So does what asks for sound or a running plug-in: arming a track, listening to an input, playing notes on the screen or the computer keyboard, opening or reloading a plug-in, loading its parameters, measuring the input latency, and RESTART AUDIO. In two cases Rusty goes on by itself, once: when a change of the buffer size ended the engine, with the size before it, and when PulseAudio changed its sample rate during playback and the old stream did not close. Nothing else starts one: a selected audio track does not open its input, and edits do not reopen the output. Otherwise whatever ended the last engine could end the next ones too, and use up the four starts.

When an engine cannot be started, the first one included, Rusty shows why and waits for the user in the same way. An armed track does not keep trying.

If the engine ends after it counted a recorded frame and before it handed the frame over, the take gets one silent frame in its place. All tracks of a take then have the same length.

`RUSTY_ENGINE_PROCESS=0` keeps audio in the app, for comparing the two.

## Rules for code

1. **Build what the callback reads inside `process::shared`,** or `process::shared_scope` for the rest of a function. Constructors of engine data do it themselves. The graph build in `studio.rs` does it for everything it creates.
2. **Never build project data in there.**
3. **Nothing the callback reaches may be a file, a thread or a lock that the app takes too.** A standard lock wakes waiters only in its own process, so the app would wait forever.
4. **A table the callback reads does not belong in a `static`.** The two processes have their own copies. Put a pointer to shared memory in the static.
5. **What a stream handler in the engine process allocates belongs to that process.** It must not end up in anything the app reads. Reply with bytes.
6. **What the app runs for a graph until the graph is dropped** needs an `AppWork`, because the graph of a lost engine never is.
7. **Streams are opened with `EngineProcess::open`.** The handler is a plain function. It gets its arguments as bytes and one pointer to data in shared memory.

Tests check rules 1 and 4 by rehearsing. With `RUSTY_SHARED_AUDIT=1`, a renderer that was just given something plays its next blocks first in copies of the test program. In one copy, the app's own memory cannot be read, blocks it has freed included, and statics are as they were at the start, as in an engine process. The test fails when that copy crashes or sounds different, and the message shows the calls that led there and the block of memory. `RUSTY_SHARED_AUDIT_SIZE=<bytes>` also prints where a block of that size was allocated. CI runs the app's tests a second time this way, in a job of their own.

The copies start from one frozen state of the shared memory, and a mistake has to show three times in a row, so what other threads do meanwhile does not count. When something is handed over while the memory is copied, the copy may hold only half of it. It does not play then, and the rehearsal starts over.

A rehearsal holds up the callback: some 40 ms on a fast computer, 100 ms and sometimes 700 in CI. After a renderer has spent a second rehearsing, it starts no further rehearsals. That budget does not interrupt one in progress: each player has a 30-second timeout, and the parent allows the supervising copy 90 seconds in total before killing it.

A test should wait until the song plays instead of for a fixed time, and must not rehearse where it measures how long the window is held up. Tests that measure time themselves cannot run this way. CI leaves them to the ordinary job, so what they are the only ones to reach needs a test of its own, as in `crates/daw-engine/tests/engine_process.rs`.

A rehearsal covers nine blocks after each kind of hand-over. Data that is first read later needs a test that plays that far, such as `the_engine_process_can_read_what_the_app_plays`.

`crates/daw-engine/tests/engine_process.rs` plays songs in both processes and compares them, then kills, crashes, hangs and overloads the engine process. It kills 36 engines while they open a stream, in the middle of blocks and while new graphs go in. Two cases run only by hand, on an account without real-time permission of its own:

```bash
prlimit --rtprio=0:0 -- <test program> --one measure_cores   # block and processor times with and without render workers, in a release build
prlimit --rtprio=0:0 -- <test program> --one a_refused_thread_is_asked_for_again
```

## Limits

- A bug that writes to random memory in the engine process can damage other engine data in the shared block. The in-memory project is not mapped there. This is crash isolation, not a security sandbox: both processes run as the same user.
- Exports and freezes render in the app.
- The bridge threads of plug-ins run in the app. On an ordinary account they have ordinary priority, as before.
- Native PipeWire (`native-pipewire`, off by default) still runs in the app.
