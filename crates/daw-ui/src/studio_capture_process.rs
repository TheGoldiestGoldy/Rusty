// SPDX-License-Identifier: GPL-3.0-or-later
// Recording inputs in the audio engine process (see `daw_engine::process`).
//
// The app builds the sink of an input in shared memory and lends it. The engine
// process opens the device, and its callback fills the sink's queues. The
// writers that save the take stay in the app. They keep every frame that has
// arrived, also when the engine process ends in the middle of a take.

use std::ptr::NonNull;
use std::sync::atomic::AtomicU8;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};

use daw_engine::driver::JackRoute;
use daw_engine::process::{self, EngineProcess, Failure, Kept, Opened, Request};
use serde::{Deserialize, Serialize};

use super::studio_recording::{
    CaptureClock, CaptureReady, CaptureSinkCore, PinnedCaptureStream, open_cpal_capture,
    open_pinned_capture,
};
use super::*;

/// Longest wait for an input to open. A card can be handed over by the sound
/// server first.
const OPEN_LIMIT: Duration = Duration::from_secs(10);
/// Longest wait for a closed input to let go of its callback.
const RETURN_LIMIT: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize)]
struct Order {
    device: String,
    rate: u32,
    buffer_frames: u32,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    alsa: bool,
    route: Option<JackRoute>,
    /// The sound server has not started the stream yet: see [`Start`].
    starting: bool,
}

/// What the engine process is lent for one input.
struct Lent {
    sink: Box<dyn CaptureSinkCore>,
    start: Arc<Start>,
}

/// Whether the sound server started the stream. Written once by the engine
/// process, in memory both can see.
struct Start {
    state: AtomicU32,
    length: AtomicU32,
    reason: [AtomicU8; Self::REASON],
}

impl Start {
    const REASON: usize = 240;
    const WAITING: u32 = 0;
    const STARTED: u32 = 1;
    const FAILED: u32 = 2;

    fn new() -> Self {
        Self {
            state: AtomicU32::new(Self::WAITING),
            length: AtomicU32::new(0),
            reason: [const { AtomicU8::new(0) }; Self::REASON],
        }
    }

    fn write(&self, result: Result<(), String>) {
        let state = match result {
            Ok(()) => Self::STARTED,
            Err(reason) => {
                let bytes = reason.bytes().take(Self::REASON);
                let length = self
                    .reason
                    .iter()
                    .zip(bytes)
                    .map(|(slot, byte)| slot.store(byte, Ordering::Relaxed))
                    .count();
                self.length.store(length as u32, Ordering::Relaxed);
                Self::FAILED
            }
        };
        self.state.store(state, Ordering::Release);
    }

    fn read(&self) -> Option<Result<(), String>> {
        match self.state.load(Ordering::Acquire) {
            Self::WAITING => None,
            Self::STARTED => Some(Ok(())),
            _ => {
                let length = self.length.load(Ordering::Relaxed) as usize;
                let bytes: Vec<u8> = self
                    .reason
                    .iter()
                    .take(length)
                    .map(|slot| slot.load(Ordering::Relaxed))
                    .collect();
                Some(Err(String::from_utf8_lossy(&bytes).into_owned()))
            }
        }
    }
}

/// An input stream that runs in the engine process.
pub(super) struct ProcessCapture {
    /// `None` only while dropping.
    stream: Option<process::Stream>,
    clock: Arc<CaptureClock>,
    lent: NonNull<Lent>,
    pub(super) alsa: bool,
    pub(super) route: Option<JackRoute>,
}

// SAFETY: the app only touches `lent` in `drop`, after the engine process has
// given it back, and everything in it may move between threads.
unsafe impl Send for ProcessCapture {}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        if self.stream.take().is_none_or(process::Stream::close) {
            // SAFETY: came from `Box::into_raw` in `open`, and the engine
            // process does not use it any more.
            drop(unsafe { Box::from_raw(self.lent.as_ptr()) });
        } else {
            // Closing unregisters on_loss. Publish the failed close before
            // the finalizer lets the writers finish draining the lanes.
            self.clock.note_engine_loss();
        }
        // A lost engine may have stopped in the middle of a change, so what it
        // was lent is never touched again.
    }
}

/// Open the input in `process`. `sink` and everything it holds has to lie in
/// shared memory.
pub(super) fn open(
    process: &Arc<EngineProcess>,
    device: &cpal::DeviceId,
    rate: u32,
    buffer_frames: u32,
    sink: impl CaptureSinkCore,
) -> Result<(ProcessCapture, Option<CaptureReady>), String> {
    let clock = Arc::clone(sink.clock());
    let deadline = Instant::now() + OPEN_LIMIT;
    let (lent, start) = process::shared(|| {
        let start = Arc::new(Start::new());
        let lent = Box::new(Lent {
            sink: Box::new(sink),
            start: Arc::clone(&start),
        });
        (lent, start)
    });
    let order = serde_json::to_vec(&Order {
        device: device.to_string(),
        rate,
        buffer_frames,
    })
    .map_err(|error| error.to_string())?;
    // SAFETY: `into_raw` never returns null.
    let lent = unsafe { NonNull::new_unchecked(Box::into_raw(lent)) };
    // SAFETY: `serve` takes a `Lent`, which lies in shared memory. The app
    // leaves it alone until `ProcessCapture` is dropped.
    let opened = unsafe { process.open(serve, &order, lent.as_ptr().cast(), OPEN_LIMIT) };
    let (stream, reply) = opened.map_err(|failure| match failure {
        Failure::Refused(reason) => {
            // SAFETY: from `Box::into_raw` above. The engine process refused,
            // so it does not use it any more.
            drop(unsafe { Box::from_raw(lent.as_ptr()) });
            reason
        }
        Failure::Lost => "the audio engine stopped while opening the input".into(),
    })?;
    // The take ends where the last frame arrived, as when a device is unplugged.
    let lost = Arc::clone(&clock);
    stream.on_loss(move || lost.note_engine_loss());
    let mut capture = ProcessCapture {
        stream: Some(stream),
        clock,
        lent,
        alsa: false,
        route: None,
    };
    let reply: Reply = serde_json::from_slice(&reply).map_err(|error| error.to_string())?;
    capture.alsa = reply.alsa;
    capture.route = reply.route;
    let ready = reply
        .starting
        .then(|| forward(start, deadline))
        .transpose()?;
    Ok((capture, ready))
}

/// Pass on what the engine process writes to `start`.
fn forward(start: Arc<Start>, deadline: Instant) -> Result<CaptureReady, String> {
    let (sender, ready) = sync_channel(1);
    std::thread::Builder::new()
        .name("rusty-input-ready".into())
        .spawn(move || {
            while Instant::now() < deadline {
                if let Some(result) = start.read() {
                    let _ = sender.send(result);
                    return;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
        .map_err(|error| format!("wait for the recording input: {error}"))?;
    Ok(CaptureReady {
        channel: ready,
        deadline,
    })
}

/// Opens the input. Runs in the engine process.
fn serve(request: Request<'_>) -> Result<Opened, String> {
    let order: Order = serde_json::from_slice(request.args).map_err(|error| error.to_string())?;
    let device: cpal::DeviceId = order.device.parse().map_err(|_| "unknown input device")?;
    let lent = NonNull::new(request.shared.cast::<Lent>()).ok_or("no input was lent")?;
    // SAFETY: the app lends a valid `Lent` and does not touch it until this
    // stream is closed.
    let (sink, start) = unsafe {
        let lent = &mut *lent.as_ptr();
        (NonNull::from(&mut *lent.sink), Arc::clone(&lent.start))
    };
    let (done, callback_done) = sync_channel(1);
    let sink = LentSink { sink, done };
    let (stream, callback_done, starting) = match device.host() {
        cpal::HostId::Alsa | cpal::HostId::Jack => {
            match open_cpal_capture(&device, sink, order.rate, order.buffer_frames) {
                Ok(stream) => (stream, Some(callback_done), false),
                Err(error) => {
                    wait_for_return(&callback_done);
                    return Err(error);
                }
            }
        }
        _ => {
            let (stream, ready) = open_pinned_capture(&device, order.rate, sink, callback_done)?;
            std::thread::Builder::new()
                .name("rusty-input-start".into())
                .spawn(move || {
                    let result = ready
                        .channel
                        .recv()
                        .unwrap_or_else(|_| Err("the recording input closed".into()));
                    start.write(result);
                })
                .map_err(|error| format!("start the recording input: {error}"))?;
            // Its own drop waits for the callback.
            (stream, None, true)
        }
    };
    let reply = Reply {
        alsa: stream.holds_alsa(),
        route: stream.jack_route(),
        starting,
    };
    let keep = Box::new(Served {
        stream: Some(stream),
        callback_done,
    });
    Ok(Opened {
        reply: serde_json::to_vec(&reply).map_err(|error| error.to_string())?,
        keep,
    })
}

/// The open input, in the engine process.
struct Served {
    /// `None` only while dropping.
    stream: Option<PinnedCaptureStream>,
    callback_done: Option<Receiver<()>>,
}

impl Kept for Served {}

impl Drop for Served {
    fn drop(&mut self) {
        drop(self.stream.take());
        if let Some(done) = &self.callback_done {
            wait_for_return(done);
        }
    }
}

/// Wait until the callback let go of the sink. One that never does could write
/// into memory the app has taken back, so this process ends instead.
fn wait_for_return(done: &Receiver<()>) {
    if done.recv_timeout(RETURN_LIMIT) == Err(RecvTimeoutError::Timeout) {
        eprintln!("Rusty's audio engine could not stop an input and ends");
        std::process::abort();
    }
}

/// The sink as the callback in the engine process holds it.
struct LentSink {
    sink: NonNull<dyn CaptureSinkCore>,
    done: SyncSender<()>,
}

// SAFETY: the only reference to a sink that itself may move to the callback.
unsafe impl Send for LentSink {}

impl LentSink {
    fn sink(&self) -> &dyn CaptureSinkCore {
        // SAFETY: valid and used by nobody else until `done` says so.
        unsafe { self.sink.as_ref() }
    }

    fn sink_mut(&mut self) -> &mut dyn CaptureSinkCore {
        // SAFETY: as above, and `&mut self` makes this the only access.
        unsafe { self.sink.as_mut() }
    }
}

impl Drop for LentSink {
    fn drop(&mut self) {
        let _ = self.done.try_send(());
    }
}

impl CaptureSinkCore for LentSink {
    fn clock(&self) -> &Arc<CaptureClock> {
        self.sink().clock()
    }

    fn physical_channels(&self) -> usize {
        self.sink().physical_channels()
    }

    fn set_physical_channels(&mut self, channels: usize) {
        self.sink_mut().set_physical_channels(channels);
    }

    fn minimum_channels(&self) -> usize {
        self.sink().minimum_channels()
    }

    fn write_at(&mut self, data: &[u8], callback_ns: u64) {
        self.sink_mut().write_at(data, callback_ns);
    }
}

impl pulseaudio::RecordSink for LentSink {
    fn write(&mut self, data: &[u8]) {
        let now = self.clock().elapsed_ns();
        self.write_at(data, now);
    }
}
