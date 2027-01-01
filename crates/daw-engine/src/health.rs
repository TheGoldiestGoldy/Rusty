// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio stream health: xrun counting, device loss and the panic guard.
//!
//! Everything here is called from the audio callback and only touches
//! atomics and plain integers: no allocation, locks, logging or I/O. The UI
//! reads the counters and does the logging.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::engine::RenderEngine;

/// Why an output stream ended, as far as JACK tells. Other backends report
/// the same errors for other things, so only the words for JACK may use it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum OutputLoss {
    #[default]
    Unknown,
    /// The server closed the connection: it ended, or threw only Rusty out.
    /// JACK reports both the same way.
    ConnectionClosed,
    RateChanged,
    /// The stream runs, but a port it was linked to went away.
    LinkLost,
    /// The stream runs and the port is there, but the link is gone.
    LinkCut,
}

/// Shared between the audio callback, the cpal error callback and the UI.
#[derive(Debug, Default)]
pub struct StreamHealth {
    /// Underruns and overruns from every source below, since the last reset.
    pub xruns: AtomicU64,
    /// XRUN events explicitly reported by the backend, excluding timing inference.
    pub backend_xruns: AtomicU64,
    /// Estimated missed periods from callback timing.
    pub timing_gaps: AtomicU64,
    /// Errors cpal reported for the stream (ALSA -EPIPE, JACK xruns, ...).
    pub stream_errors: AtomicU64,
    /// The output device disappeared (unplugged, server gone).
    pub device_lost: AtomicBool,
    /// The [`OutputLoss`] behind `device_lost`, stored before it.
    loss: AtomicU8,
    /// A panic was caught inside the render callback; the stream now
    /// outputs silence until it is restarted.
    pub panicked: AtomicBool,
    /// The engine process that ran this stream ended (see [`crate::process`]).
    /// Set by the app.
    pub engine_lost: AtomicBool,
    /// Frames in the most recent callback, for the xrun log.
    pub last_buffer_frames: AtomicU32,
    /// Smallest callback frames seen on this stream; zero = none yet.
    pub callback_frames_min: AtomicU32,
    /// Largest callback frames seen on this stream; zero = none yet.
    pub callback_frames_max: AtomicU32,
}

impl StreamHealth {
    /// Whether this stream will play nothing any more, for whatever reason.
    pub fn stopped(&self) -> bool {
        self.panicked.load(Ordering::Acquire)
            || self.device_lost.load(Ordering::Acquire)
            || self.engine_lost.load(Ordering::Acquire)
    }

    /// Mark the output as gone. The first reason stays: a server that stops
    /// also takes the links with it.
    pub fn lose_output(&self, reason: OutputLoss) {
        let _ = self.loss.compare_exchange(
            OutputLoss::Unknown as u8,
            reason as u8,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        self.device_lost.store(true, Ordering::Release);
    }

    pub fn output_loss(&self) -> OutputLoss {
        let loss = self.loss.load(Ordering::Relaxed);
        [
            OutputLoss::ConnectionClosed,
            OutputLoss::RateChanged,
            OutputLoss::LinkLost,
            OutputLoss::LinkCut,
        ]
        .into_iter()
        .find(|known| *known as u8 == loss)
        .unwrap_or_default()
    }

    fn record_xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
        self.backend_xruns.fetch_add(1, Ordering::Relaxed);
    }

    /// Called from cpal's error callback (not the render callback).
    pub fn record_cpal_error(&self, error: &cpal::Error) {
        self.stream_errors.fetch_add(1, Ordering::Relaxed);
        if is_device_lost(error) {
            self.lose_output(match error.kind() {
                cpal::ErrorKind::DeviceNotAvailable => OutputLoss::ConnectionClosed,
                cpal::ErrorKind::StreamInvalidated => OutputLoss::RateChanged,
                _ => OutputLoss::Unknown,
            });
        } else if error.kind() == cpal::ErrorKind::Xrun {
            self.record_xrun();
        }
    }

    /// Called by the native PipeWire loop, which has no cpal error to inspect.
    pub fn record_stream_error(&self, device_lost: bool) {
        self.stream_errors.fetch_add(1, Ordering::Relaxed);
        if device_lost {
            self.device_lost.store(true, Ordering::Release);
        } else {
            self.record_xrun();
        }
    }

    pub fn reset_xruns(&self) {
        self.xruns.store(0, Ordering::Relaxed);
        self.backend_xruns.store(0, Ordering::Relaxed);
        self.timing_gaps.store(0, Ordering::Relaxed);
    }

    /// Record one callback's frame count. Atomics only: this runs inside the
    /// render callback. The range is a measurement, not a request.
    pub fn observe_callback_frames(&self, frames: u32) {
        if frames == 0 {
            return;
        }
        self.callback_frames_max
            .fetch_max(frames, Ordering::Relaxed);
        let mut min = self.callback_frames_min.load(Ordering::Relaxed);
        while min == 0 || frames < min {
            match self.callback_frames_min.compare_exchange_weak(
                min,
                frames,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => min = actual,
            }
        }
    }

    /// Render one callback, catching any panic. After a panic the stream
    /// keeps running but outputs silence, so the process stays alive and
    /// the UI can offer a restart.
    pub fn guarded_process(&self, processor: &mut RenderEngine, data: &mut [f32], channels: usize) {
        let frames = (data.len() / channels.max(1)) as u32;
        self.last_buffer_frames.store(frames, Ordering::Relaxed);
        self.observe_callback_frames(frames);
        if self.panicked.load(Ordering::Relaxed) {
            data.fill(0.0);
            return;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            // Stamps the callback on the live clock, which capture and live
            // MIDI share. `monotonic_ns` here has a different origin.
            processor.note_device_callback(data.len() / channels.max(1));
            processor.process_interleaved(data, channels);
        }));
        if let Err(payload) = result {
            data.fill(0.0);
            self.panicked.store(true, Ordering::Release);
            // The payload was allocated by `panic!` itself. Dropping it here
            // would free on the audio thread; keep it alive instead (one
            // small leak per engine failure, which also ends the stream).
            std::mem::forget(payload);
        }
    }
}

/// Estimates missed periods from callback timestamps. Backends can buffer
/// audio independently of callback delivery, so this is separate from XRUN
/// events reported by the backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct XrunDetector {
    last_ns: Option<u64>,
    last_frames: u32,
    minimum_frames: u32,
    pulse_prefill_pending: bool,
}

impl XrunDetector {
    pub(crate) fn for_pulse() -> Self {
        Self {
            pulse_prefill_pending: true,
            ..Self::default()
        }
    }

    pub(crate) fn set_minimum_frames(&mut self, frames: u32) {
        self.minimum_frames = frames;
    }

    /// A callback for `frames` frames started at `now_ns`. Returns how many
    /// buffers were missed since the previous callback (0 when on time).
    pub fn on_callback(&mut self, now_ns: u64, frames: u32, sample_rate: u32) -> u64 {
        if frames == 0 {
            return 0;
        }
        // CPAL fills the initial PulseAudio request while the stream is
        // corked. That write precedes playback and cannot anchor its cadence.
        if std::mem::take(&mut self.pulse_prefill_pending) {
            return 0;
        }
        let missed = match self.last_ns {
            Some(last) if self.last_frames > 0 && sample_rate > 0 => {
                let buffer_ns =
                    u64::from(self.last_frames) * 1_000_000_000 / u64::from(sample_rate);
                let interval = now_ns.saturating_sub(last);
                // Callbacks jitter; a gap counts only past 1.5 buffers plus
                // 2 ms of scheduler slack, then one xrun per buffer missed.
                let allowed = buffer_ns + buffer_ns / 2 + 2_000_000;
                if interval > allowed {
                    ((interval - buffer_ns) / buffer_ns.max(1)).max(1)
                } else {
                    0
                }
            }
            _ => 0,
        };
        self.last_ns = Some(now_ns);
        // Pulse may issue a tiny supplemental request after a rewind. Its
        // size is not a new stream period.
        self.last_frames = frames.max(self.minimum_frames);
        missed
    }

    /// Forget the previous callback (stream restarted or paused).
    pub fn reset(&mut self) {
        self.last_ns = None;
        self.last_frames = 0;
    }
}

/// Monotonic nanoseconds for the detector. `CLOCK_MONOTONIC` through the
/// vDSO: no allocation, no syscall on Linux in practice.
pub fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec and CLOCK_MONOTONIC is
    // always available on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64) * 1_000_000_000 + ts.tv_nsec as u64
}

/// Whether a cpal stream error means the device is gone rather than a
/// glitch.
pub fn is_device_lost(error: &cpal::Error) -> bool {
    matches!(
        error.kind(),
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::HostUnavailable
            | cpal::ErrorKind::StreamInvalidated
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_time_callbacks_are_not_xruns_and_skipped_ones_are_counted() {
        let mut detector = XrunDetector::default();
        let rate = 48_000;
        let buffer_ns = 128 * 1_000_000_000 / 48_000; // 2.67 ms
        let mut now = 1_000_000;
        assert_eq!(detector.on_callback(now, 128, rate), 0, "first callback");
        for _ in 0..100 {
            now += buffer_ns + 300_000; // jitter
            assert_eq!(detector.on_callback(now, 128, rate), 0);
        }
        // The fake driver skips 3 callbacks.
        now += 4 * buffer_ns;
        assert_eq!(detector.on_callback(now, 128, rate), 3);
        now += buffer_ns;
        assert_eq!(detector.on_callback(now, 128, rate), 0);
        detector.reset();
        assert_eq!(
            detector.on_callback(now + 10 * buffer_ns, 128, rate),
            0,
            "after a restart"
        );
    }

    #[test]
    fn pulse_prefill_and_short_requests_do_not_inflate_playback_gaps() {
        let mut detector = XrunDetector::for_pulse();
        let rate = 48_000;
        let period = 264 * 1_000_000_000 / u64::from(rate);
        assert_eq!(detector.on_callback(0, 0, rate), 0);
        assert_eq!(detector.on_callback(1, 512, rate), 0);
        detector.set_minimum_frames(264);
        let started = 1_600_000_000;
        assert_eq!(detector.on_callback(started, 272, rate), 0);
        assert_eq!(detector.on_callback(started + period, 1, rate), 0);
        assert_eq!(detector.on_callback(started + 2 * period, 272, rate), 0);
        assert_eq!(detector.on_callback(started + 5 * period, 272, rate), 1);
    }

    #[test]
    fn callback_frame_range_is_measured_independently_of_the_request() {
        let health = StreamHealth::default();
        assert_eq!(
            health.callback_frames_min.load(Ordering::Relaxed),
            0,
            "none yet"
        );
        assert_eq!(health.callback_frames_max.load(Ordering::Relaxed), 0);
        for frames in [128, 64, 256, 64, 0] {
            health.observe_callback_frames(frames);
        }
        assert_eq!(health.callback_frames_min.load(Ordering::Relaxed), 64);
        assert_eq!(health.callback_frames_max.load(Ordering::Relaxed), 256);
    }

    #[test]
    fn only_backend_xrun_errors_increment_the_backend_counter() {
        let health = StreamHealth::default();
        health.record_cpal_error(&cpal::ErrorKind::Xrun.into());
        assert_eq!(health.xruns.load(Ordering::Relaxed), 1);
        assert_eq!(health.backend_xruns.load(Ordering::Relaxed), 1);
        health.record_cpal_error(&cpal::ErrorKind::DeviceNotAvailable.into());
        assert!(health.device_lost.load(Ordering::Relaxed));
        assert_eq!(health.xruns.load(Ordering::Relaxed), 1);
        health.timing_gaps.store(2, Ordering::Relaxed);
        assert_eq!(health.backend_xruns.load(Ordering::Relaxed), 1);
        health.reset_xruns();
        assert_eq!(health.xruns.load(Ordering::Relaxed), 0);
        assert_eq!(health.backend_xruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_reason_for_a_lost_stream_is_kept() {
        let after = |kind: cpal::ErrorKind| {
            let health = StreamHealth::default();
            health.record_cpal_error(&kind.into());
            health
        };
        let health = after(cpal::ErrorKind::StreamInvalidated);
        assert_eq!(health.output_loss(), OutputLoss::RateChanged);
        assert!(health.stopped());
        // The links go with the rate. That is not what happened first.
        health.lose_output(OutputLoss::LinkLost);
        assert_eq!(health.output_loss(), OutputLoss::RateChanged);

        let health = after(cpal::ErrorKind::DeviceNotAvailable);
        assert_eq!(health.output_loss(), OutputLoss::ConnectionClosed);
        assert!(health.stopped());

        let health = after(cpal::ErrorKind::Xrun);
        assert_eq!(health.output_loss(), OutputLoss::Unknown);
        assert!(!health.stopped());
        health.lose_output(OutputLoss::LinkCut);
        assert_eq!(health.output_loss(), OutputLoss::LinkCut);
        assert!(health.stopped());
    }

    /// Capture and live MIDI are stamped with `live_clock_ns`, so the clock the
    /// driver's render callback publishes has to be on that same timeline.
    #[test]
    fn the_rendered_clock_is_on_the_live_stamp_timeline() {
        let (controller, mut processor) = crate::create_engine({
            let mut graph = crate::GraphBuilder::new(48_000);
            graph.add_node(crate::NodeSpec::master(1));
            graph.build().unwrap()
        });
        let telemetry = controller.telemetry();
        let health = &telemetry.health;
        health.guarded_process(&mut processor, &mut [0.0; 128], 2);
        let published = telemetry.live_clock().unwrap().clock.ref_ns;
        let now = crate::live_clock_ns() as f64;
        assert!(
            (now - published).abs() < 1e9,
            "published {published} but stamps are near {now}"
        );
    }
}
