// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic gates for tests that need to hold a media read-ahead thread.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

struct GateState {
    armed: bool,
    entered: bool,
    released: bool,
}

struct Gate {
    state: Mutex<GateState>,
    cvar: Condvar,
}

static ACTIVE: Mutex<Option<Arc<Gate>>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

pub struct ReadAheadGateGuard {
    gate: Arc<Gate>,
    previous: Option<Arc<Gate>>,
    _serial: MutexGuard<'static, ()>,
}

impl ReadAheadGateGuard {
    pub fn wait_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while !state.entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .gate
                .cvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = next;
        }
        true
    }

    pub fn release(&self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.released = true;
        self.gate.cvar.notify_all();
    }
}

impl Drop for ReadAheadGateGuard {
    fn drop(&mut self) {
        self.release();
        *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) = self.previous.take();
    }
}

/// Arm a gate that blocks the next media read-ahead thread in its first read.
pub fn arm_read_ahead_gate() -> ReadAheadGateGuard {
    let serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let gate = Arc::new(Gate {
        state: Mutex::new(GateState {
            armed: true,
            entered: false,
            released: false,
        }),
        cvar: Condvar::new(),
    });
    let previous = ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .replace(Arc::clone(&gate));
    ReadAheadGateGuard {
        gate,
        previous,
        _serial: serial,
    }
}

pub(crate) fn maybe_block_read_ahead() {
    let gate = ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .map(Arc::clone);
    let Some(gate) = gate else {
        return;
    };
    let mut state = gate.state.lock().unwrap_or_else(|error| error.into_inner());
    if !state.armed {
        return;
    }
    state.armed = false;
    state.entered = true;
    gate.cvar.notify_all();
    while !state.released {
        state = gate
            .cvar
            .wait(state)
            .unwrap_or_else(|error| error.into_inner());
    }
}

/// Which output blocks a capture keeps.
#[derive(Clone, Copy)]
enum Keep {
    Everything,
    FromPlay,
    Handover { samples_per_second: u32 },
}

pub struct OutputState {
    keep: Keep,
    /// Total warp underruns after each captured block, with its end sample.
    pub(crate) underruns: Mutex<Vec<(usize, u32)>>,
    pub(crate) samples: Mutex<Vec<f32>>,
    pub(crate) ready: Condvar,
    pub(crate) capacity: usize,
    pub(crate) telemetry: Mutex<Option<Weak<crate::engine::EngineTelemetry>>>,
}

thread_local! {
    static PENDING_CAPTURE: std::cell::RefCell<Option<Arc<OutputState>>> =
        const { std::cell::RefCell::new(None) };
}

pub struct OutputCaptureGuard {
    state: Arc<OutputState>,
}

impl OutputCaptureGuard {
    pub fn wait_samples(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut samples = self
            .state
            .samples
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while samples.len() < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .state
                .ready
                .wait_timeout(samples, remaining)
                .unwrap_or_else(|error| error.into_inner());
            samples = next;
        }
        true
    }

    /// Warp underruns counted by the time the first `samples` were rendered.
    pub fn warp_underruns_within(&self, samples: usize) -> u32 {
        self.state
            .underruns
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .find(|(end, _)| *end >= samples)
            .map_or_else(warp_underrun_total, |(_, total)| *total)
    }

    pub fn samples(&self) -> Vec<f32> {
        self.state
            .samples
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl Drop for OutputCaptureGuard {
    fn drop(&mut self) {
        if let Some(telemetry) = self
            .state
            .telemetry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
        {
            let mut slot = telemetry
                .test_output_capture
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if slot
                .as_ref()
                .is_some_and(|state| Arc::ptr_eq(state, &self.state))
            {
                *slot = None;
            }
        }
        PENDING_CAPTURE.with(|slot| {
            let mut pending = slot.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|state| Arc::ptr_eq(state, &self.state))
            {
                *pending = None;
            }
        });
    }
}

/// Arm output capture for the next driver stream or graph replacement.
/// Only that newly installed playback path records samples.
pub fn arm_next_restart_output_capture(max_samples: usize) -> OutputCaptureGuard {
    arm_capture(max_samples, Keep::Everything)
}

/// Like [`arm_next_restart_output_capture`], but records nothing until the
/// engine plays. A new stream renders silence until the Play command arrives,
/// and on a busy computer an unpaced output renders any amount of it.
pub fn arm_next_restart_playing_capture(max_samples: usize) -> OutputCaptureGuard {
    arm_capture(max_samples, Keep::FromPlay)
}

/// Like [`arm_next_restart_playing_capture`], for a handover between two
/// sides of one stream. It also leaves out silent blocks while the engine is
/// stopped, because the stream idles for as long as the next side takes to
/// prepare; a fade after Stop is sound, so it is kept. And it holds the output
/// to at most `samples_per_second`, as a sound card would: an unpaced output
/// outruns the streaming reader on a busy computer, leaving holes, and runs
/// past the end of the clip.
pub fn arm_next_restart_handover_capture(
    max_samples: usize,
    samples_per_second: u32,
) -> OutputCaptureGuard {
    let keep = Keep::Handover { samples_per_second };
    arm_capture(max_samples, keep)
}

fn arm_capture(max_samples: usize, keep: Keep) -> OutputCaptureGuard {
    let state = Arc::new(OutputState {
        keep,
        underruns: Mutex::new(Vec::new()),
        samples: Mutex::new(Vec::with_capacity(max_samples)),
        ready: Condvar::new(),
        capacity: max_samples,
        telemetry: Mutex::new(None),
    });
    PENDING_CAPTURE.with(|slot| {
        slot.borrow_mut().replace(Arc::clone(&state));
    });
    OutputCaptureGuard { state }
}

pub(crate) fn install_pending_output_capture(telemetry: &Arc<crate::engine::EngineTelemetry>) {
    let state = PENDING_CAPTURE.with(|slot| slot.borrow_mut().take());
    let Some(state) = state else {
        return;
    };
    *state
        .telemetry
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(Arc::downgrade(telemetry));
    *telemetry
        .test_output_capture
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(state);
}

pub(crate) fn maybe_capture_output(
    telemetry: &crate::engine::EngineTelemetry,
    data: &[f32],
    playing: bool,
) {
    let state = telemetry
        .test_output_capture
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let Some(state) = state else {
        return;
    };
    let mut samples = state
        .samples
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let skip = match state.keep {
        Keep::Everything => false,
        Keep::FromPlay => !playing && samples.is_empty(),
        Keep::Handover { .. } => {
            !playing && (samples.is_empty() || data.iter().all(|sample| *sample == 0.0))
        }
    };
    // Test capture only: the sleep stands in for the sound card's clock.
    let pace = || {
        if let Keep::Handover { samples_per_second } = state.keep {
            let seconds = data.len() as f64 / f64::from(samples_per_second);
            std::thread::sleep(Duration::from_secs_f64(seconds));
        }
    };
    if skip {
        drop(samples);
        pace();
        return;
    }
    let remaining = state.capacity.saturating_sub(samples.len());
    let take = data.len().min(remaining);
    if take > 0 {
        samples.extend_from_slice(&data[..take]);
        state
            .underruns
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((samples.len(), warp_underrun_total()));
    }
    state.ready.notify_all();
    let full = samples.len() >= state.capacity;
    drop(samples);
    pace();
    if full {
        let mut slot = telemetry
            .test_output_capture
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &state))
        {
            *slot = None;
        }
    }
}

static WARP_UNDERRUNS: Mutex<Vec<Arc<AtomicU32>>> = Mutex::new(Vec::new());

pub(crate) fn register_warp_underruns(counter: Arc<AtomicU32>) {
    WARP_UNDERRUNS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(counter);
}

pub fn clear_warp_underruns() {
    WARP_UNDERRUNS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

pub fn warp_underrun_total() -> u32 {
    WARP_UNDERRUNS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .map(|counter| counter.load(Ordering::Relaxed))
        .sum()
}

thread_local! {
    static TEST_JACK_SAMPLE_RATES: std::cell::RefCell<std::collections::VecDeque<u32>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
    static TEST_JACK_SAMPLE_RATE_QUERIES: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

pub fn push_test_jack_sample_rates(rates: impl IntoIterator<Item = u32>) {
    TEST_JACK_SAMPLE_RATE_QUERIES.with(|queries| queries.set(0));
    TEST_JACK_SAMPLE_RATES.with(|queue| {
        let mut queue = queue.borrow_mut();
        queue.clear();
        queue.extend(rates);
    });
}

pub fn test_jack_sample_rate_queries() -> u64 {
    TEST_JACK_SAMPLE_RATE_QUERIES.with(|queries| queries.get())
}

pub(crate) fn next_test_jack_sample_rate() -> Option<u32> {
    TEST_JACK_SAMPLE_RATE_QUERIES.with(|queries| queries.set(queries.get().saturating_add(1)));
    TEST_JACK_SAMPLE_RATES.with(|queue| queue.borrow_mut().pop_front())
}
