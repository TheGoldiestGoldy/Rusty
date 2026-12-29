// SPDX-License-Identifier: GPL-3.0-or-later
//! The output stream in the engine process (see [`crate::process`]).
//!
//! The app builds the [`RenderEngine`] in shared memory and lends it. The
//! engine process opens the device, and its callback renders with the lent
//! engine. When the stream is closed and the callback can no longer run, the
//! engine goes back to the app, which drops it.

use std::{
    ops::{Deref, DerefMut},
    ptr::NonNull,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{DriverConfig, DriverError, OpenedOutput, OutputNeeds, StartupTiming, open_output};
use crate::{
    engine::{Controller, RenderEngine},
    graph::shared::AppWorkList,
    process::{self, EngineProcess, Failure, Kept, Opened, Request},
};

/// Longest wait for a device to open. A sound server can take seconds.
const OPEN_LIMIT: Duration = Duration::from_secs(20);
/// Longest wait for a closed stream to let go of its callback.
const RETURN_LIMIT: Duration = Duration::from_secs(3);
/// Longest wait for a stream to close that has stopped calling back.
const STALLED_CLOSE_LIMIT: Duration = Duration::from_millis(300);

/// What the engine process is lent for one output stream.
struct Lent {
    engine: RenderEngine,
    startup: Arc<StartupTiming>,
}

#[derive(Serialize, Deserialize)]
struct Order {
    config: DriverConfig,
    needs: OutputNeeds,
    fallback_reason: Option<String>,
}

/// An output stream that runs in the engine process.
pub(super) struct ProcessOutput {
    /// `None` only while dropping.
    stream: Option<process::Stream>,
    lent: NonNull<Lent>,
    app_work: AppWorkList,
    process: u32,
    stalled: AtomicBool,
}

// SAFETY: the app only touches `lent` in `drop`, after the engine process has
// given it back, and everything in it may move between threads.
unsafe impl Send for ProcessOutput {}

impl ProcessOutput {
    /// The period of the open stream, if the backend reports one.
    pub fn buffer_frames(&self) -> Option<u32> {
        self.stream.as_ref()?.ask().filter(|&frames| frames > 0)
    }

    pub fn process(&self) -> u32 {
        self.process
    }

    pub fn set_stalled(&self, stalled: bool) {
        self.stalled.store(stalled, Ordering::Relaxed);
    }
}

impl Drop for ProcessOutput {
    fn drop(&mut self) {
        let stalled = self.stalled.load(Ordering::Relaxed);
        let closed = self.stream.take().is_none_or(|stream| {
            if stalled {
                stream.close_within(STALLED_CLOSE_LIMIT)
            } else {
                stream.close()
            }
        });
        if closed {
            // SAFETY: came from `Box::into_raw` in `open`, and the engine
            // process does not use it any more.
            drop(unsafe { Box::from_raw(self.lent.as_ptr()) });
        } else {
            // The engine process ended in the middle of something. What it was
            // lent may be half changed, so it is never touched again. Plug-ins
            // and stretched clips would otherwise run on for it, also those of
            // a graph that was sent after the loss.
            self.app_work.end();
        }
    }
}

/// Open the output in `process`. Everything in `engine` has to lie in shared
/// memory.
pub(super) fn open(
    process: &Arc<EngineProcess>,
    controller: &Controller,
    engine: RenderEngine,
    startup: Arc<StartupTiming>,
    config: &DriverConfig,
    needs: OutputNeeds,
    fallback_reason: Option<String>,
) -> Result<(ProcessOutput, OpenedOutput<()>), DriverError> {
    let internal = |error: serde_json::Error| DriverError::Cpal(format!("audio engine: {error}"));
    let order = serde_json::to_vec(&Order {
        config: config.clone(),
        needs,
        fallback_reason,
    })
    .map_err(internal)?;
    let lent = process::shared(|| Box::new(Lent { engine, startup }));
    // SAFETY: `into_raw` never returns null. From here the engine process owns
    // it, until `ProcessOutput` or a refusal takes it back.
    let lent = unsafe { NonNull::new_unchecked(Box::into_raw(lent)) };
    // SAFETY: `serve` takes a `Lent`, which lies in shared memory. The app
    // leaves it alone until `ProcessOutput` is dropped.
    let opened = unsafe { process.open(serve, &order, lent.as_ptr().cast(), OPEN_LIMIT) };
    let (stream, reply) = opened.map_err(|failure| match failure {
        Failure::Refused(reason) => {
            // SAFETY: from `Box::into_raw` above. The engine process refused, so
            // it does not use it any more.
            drop(unsafe { Box::from_raw(lent.as_ptr()) });
            serde_json::from_str(&reason).unwrap_or(DriverError::Cpal(reason))
        }
        Failure::Lost => {
            controller.app_work().end();
            DriverError::Cpal("The audio engine stopped while opening the output".into())
        }
    })?;
    let output = ProcessOutput {
        stream: Some(stream),
        lent,
        app_work: controller.app_work(),
        process: process.pid() as u32,
        stalled: AtomicBool::new(false),
    };
    let opened = serde_json::from_slice(&reply).map_err(internal)?;
    let telemetry = Arc::downgrade(controller.telemetry());
    if let Some(stream) = &output.stream {
        let app_work = output.app_work.clone();
        stream.on_loss(move || {
            // At once: the window may be waiting for a take to finish.
            app_work.end();
            if let Some(telemetry) = telemetry.upgrade() {
                telemetry.health.engine_lost.store(true, Ordering::Release);
            }
        });
    }
    Ok((output, opened))
}

/// Opens the output. Runs in the engine process.
fn serve(request: Request<'_>) -> Result<Opened, String> {
    let text = |error: serde_json::Error| error.to_string();
    let order: Order = serde_json::from_slice(request.args).map_err(text)?;
    let lent = NonNull::new(request.shared.cast::<Lent>()).ok_or("no engine was lent")?;
    let returned = Arc::new(Returned::default());
    // SAFETY: the app lends a valid `Lent` and does not touch it until this
    // stream is closed. The engine and the timing are separate fields.
    let (engine, startup) = unsafe {
        let lent = lent.as_ptr();
        (
            NonNull::from(&mut (*lent).engine),
            Arc::clone(&(*lent).startup),
        )
    };
    let engine = LentEngine {
        engine,
        returned: Arc::clone(&returned),
    };
    let result = open_output(
        engine,
        startup,
        &order.config,
        order.needs,
        order.fallback_reason,
    );
    match result {
        Ok(opened) => {
            let (output, opened) = opened.split();
            let reply = serde_json::to_vec(&opened).map_err(text);
            let keep = Box::new(Served {
                output: Some(output),
                returned,
            });
            // On an error `keep` is dropped here, which closes the stream.
            Ok(Opened {
                reply: reply?,
                keep,
            })
        }
        Err(error) => {
            returned.wait();
            Err(serde_json::to_string(&error).unwrap_or_else(|_| error.to_string()))
        }
    }
}

/// The engine as the callback owns it: it goes back when the callback is gone.
struct LentEngine {
    engine: NonNull<RenderEngine>,
    returned: Arc<Returned>,
}

// SAFETY: the only reference to an engine that itself may move to the audio
// thread.
unsafe impl Send for LentEngine {}

impl Deref for LentEngine {
    type Target = RenderEngine;

    fn deref(&self) -> &RenderEngine {
        // SAFETY: valid and used by nobody else until `Returned` says so.
        unsafe { self.engine.as_ref() }
    }
}

impl DerefMut for LentEngine {
    fn deref_mut(&mut self) -> &mut RenderEngine {
        // SAFETY: as above, and `&mut self` makes this the only access.
        unsafe { self.engine.as_mut() }
    }
}

impl Drop for LentEngine {
    fn drop(&mut self) {
        // The workers and their memory belong to this process.
        self.set_render_pool(None);
        *self
            .returned
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
        self.returned.changed.notify_all();
    }
}

#[derive(Default)]
struct Returned {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Returned {
    /// Wait until the callback let go of the engine. A callback that never
    /// does could write into memory the app has taken back, so this process
    /// ends instead.
    fn wait(&self) {
        let done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        let (done, _) = self
            .changed
            .wait_timeout_while(done, RETURN_LIMIT, |done| !*done)
            .unwrap_or_else(PoisonError::into_inner);
        if !*done {
            eprintln!("Rusty's audio engine could not stop its output and ends");
            std::process::abort();
        }
    }
}

/// The open output, in the engine process.
struct Served {
    /// `None` only while dropping.
    output: Option<super::LocalOutput>,
    returned: Arc<Returned>,
}

impl Kept for Served {
    fn ask(&mut self) -> u32 {
        self.output
            .as_ref()
            .and_then(super::LocalOutput::buffer_frames)
            .unwrap_or(0)
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        drop(self.output.take());
        self.returned.wait();
    }
}
