// SPDX-License-Identifier: GPL-3.0-or-later
//! One stereo resampling take from the active graph. The callback owns the
//! producer; the WAV writer owns the consumer. Neither can free the other's
//! queue on the audio thread, and storage is reclaimed by the controller.

use crate::graph::{AudioGraph, StereoFrame};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};

const WRITING: u8 = 1;
const STOPPED: u8 = 2;

#[derive(Default)]
pub struct TrackCaptureStatus {
    state: AtomicU8,
    first_frame_plus_one: AtomicU64,
    frames: AtomicU64,
    interrupted: AtomicBool,
    latency_changed: AtomicBool,
}

impl TrackCaptureStatus {
    pub fn first_frame(&self) -> Option<u64> {
        self.first_frame_plus_one
            .load(Ordering::Acquire)
            .checked_sub(1)
    }

    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Acquire)
    }

    pub fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Acquire)
    }

    pub fn latency_changed(&self) -> bool {
        self.latency_changed.load(Ordering::Acquire)
    }

    pub fn stop(&self) {
        self.state.fetch_or(STOPPED, Ordering::AcqRel);
    }

    /// The WAV writer can finish once the bounded write in progress (if any)
    /// has published its last frame. A stopped stream needs no further callback.
    pub fn producer_stopped(&self) -> bool {
        self.state.load(Ordering::Acquire) == STOPPED
    }
}

/// A block that a lost engine process was writing is never finished. Without
/// this the writer of the take, and the window that waits for it, would wait on.
impl crate::graph::shared::AppWork for TrackCaptureStatus {
    fn end(&self) {
        if !self.producer_stopped() {
            self.interrupted.store(true, Ordering::Release);
            self.state.store(STOPPED, Ordering::Release);
        }
    }

    fn awaited(&self) -> bool {
        true
    }
}

pub struct TrackCapture {
    node: u32,
    master: bool,
    queue: Producer<StereoFrame>,
    status: Arc<TrackCaptureStatus>,
    start: Option<u64>,
    end: Option<u64>,
    next: Option<u64>,
    latency: Option<u64>,
    /// Loop recording: the project range whose wrap continues the take.
    wrap: Option<(u64, u64)>,
    /// Project frame after the last block this tap saw, recorded or not.
    rendered_end: Option<u64>,
    /// Loop length times the wraps seen so far: project frame + shift is the
    /// monotonic position of the take.
    shift: u64,
}

impl TrackCapture {
    pub fn new(
        node: u32,
        master: bool,
        capacity: usize,
    ) -> (Self, Consumer<StereoFrame>, Arc<TrackCaptureStatus>) {
        let _shared = crate::process::shared_scope();
        let (queue, consumer) = RingBuffer::new(capacity);
        let status = Arc::new(TrackCaptureStatus::default());
        let capture = Self {
            node,
            master,
            queue,
            status: Arc::clone(&status),
            start: None,
            end: None,
            next: None,
            latency: None,
            wrap: None,
            rendered_end: None,
            shift: 0,
        };
        (capture, consumer, status)
    }

    /// Bound capture on the PDC-compensated project timeline, with an exclusive end.
    pub fn set_range(&mut self, start: u64, end: Option<u64>) {
        self.start = Some(start);
        self.end = end;
    }

    /// Keep recording when playback wraps from `end` back to `start`. The
    /// take stays one monotonic stream; the writer splits it into passes.
    pub fn set_loop(&mut self, start: u64, end: u64) {
        self.wrap = (start < end).then_some((start, end));
    }

    pub(crate) fn app_work(&self) -> crate::graph::shared::AppWorkItem {
        let status: std::sync::Weak<TrackCaptureStatus> = Arc::downgrade(&self.status);
        status
    }

    pub(crate) fn stopped(&self) -> bool {
        self.status.producer_stopped()
    }

    pub(crate) fn cancel(&self) {
        self.status.stop();
    }

    pub(super) fn interrupt(&self) {
        self.status.interrupted.store(true, Ordering::Release);
        self.status.stop();
    }

    pub(crate) fn block(&mut self, graph: &AudioGraph, start: u64, output: &[StereoFrame]) {
        if self.stopped() {
            return;
        }
        let Some((index, latency)) = graph.capture_node(self.node) else {
            self.interrupt();
            return;
        };
        let samples = if self.master {
            output
        } else {
            graph.capture_block(index, output.len())
        };
        self.capture(start, latency, samples);
    }

    pub(crate) fn frame(&mut self, graph: &AudioGraph, frame: u64, output: StereoFrame) {
        if self.stopped() {
            return;
        }
        let Some((index, latency)) = graph.capture_node(self.node) else {
            self.interrupt();
            return;
        };
        let sample = if self.master {
            output
        } else {
            graph.capture_frame(index)
        };
        self.capture(frame, latency, &[sample]);
    }

    fn capture(&mut self, frame: u64, latency: u64, samples: &[StereoFrame]) {
        if let Some((start, end)) = self.wrap
            && self.rendered_end == Some(end.saturating_add(self.shift))
            && frame == start
        {
            self.shift = self.shift.saturating_add(end - start);
        }
        let frame = frame.saturating_add(self.shift);
        self.rendered_end = Some(frame.saturating_add(samples.len() as u64));
        if self.latency.is_some_and(|expected| expected != latency) {
            self.status.latency_changed.store(true, Ordering::Release);
            self.interrupt();
            return;
        }
        self.latency = Some(latency);
        let start = *self.start.get_or_insert(frame);
        let offset = start.saturating_add(latency).saturating_sub(frame);
        let Some(samples) = samples.get(offset as usize..) else {
            return;
        };
        if samples.is_empty() {
            return;
        }
        let position = frame.saturating_add(offset).saturating_sub(latency);
        let length = self.end.map_or(samples.len(), |end| {
            samples.len().min(end.saturating_sub(position) as usize)
        });
        if length == 0 {
            self.status.stop();
            return;
        }
        let samples = &samples[..length];
        if self.next.is_some_and(|next| next != position) {
            self.interrupt();
            return;
        }
        if self
            .status
            .state
            .compare_exchange(0, WRITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let mut written = 0;
        for &sample in samples {
            let sample = if self.master {
                StereoFrame {
                    left: crate::engine::sanitize(sample.left),
                    right: crate::engine::sanitize(sample.right),
                }
            } else {
                sample
            };
            if self.queue.push(sample).is_err() {
                self.interrupt();
                break;
            }
            written += 1;
        }
        if written > 0 {
            self.status
                .first_frame_plus_one
                .compare_exchange(
                    0,
                    position.saturating_add(1),
                    Ordering::Release,
                    Ordering::Relaxed,
                )
                .ok();
            self.next = Some(position.saturating_add(written));
            self.status.frames.fetch_add(written, Ordering::Release);
        }
        if self
            .end
            .is_some_and(|end| position.saturating_add(written) >= end)
        {
            self.status.stop();
        }
        self.status.state.fetch_and(!WRITING, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_can_finish_when_its_engine_was_lost_in_the_middle_of_a_block() {
        let (capture, _consumer, status) = TrackCapture::new(1, false, 64);
        let work = crate::graph::shared::AppWorkList::default();
        work.add(vec![capture.app_work()]);
        status.state.store(WRITING, Ordering::Release);
        // What the engine process had is never dropped.
        std::mem::forget(capture);
        status.stop();
        assert!(!status.producer_stopped());
        work.end_awaited();
        assert!(status.producer_stopped());
    }

    use crate::effects::EffectRack;
    use crate::{EngineCommand, GraphBuilder, NodeSpec, Source, create_engine};
    use daw_core::{BuiltinEffect, BuiltinEffectKind};

    #[test]
    fn tap_stage_latency_excludes_inserts_only_for_pre_fx() {
        let mut builder = GraphBuilder::new(48_000);
        let mut source = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        );
        source.effects =
            EffectRack::prepare(&[BuiltinEffect::new(BuiltinEffectKind::Limiter)], 48_000);
        let delay = source.effects.latency_samples() as u64;
        source.gain = 0.25;
        source.pan = -0.5;
        builder
            .add_node(source)
            .add_node(NodeSpec::returns(2))
            .add_node(NodeSpec::returns(3))
            .add_node(NodeSpec::returns(4))
            .add_node(NodeSpec::master(5));
        builder
            .route_pre_fx(1, 2)
            .route_pre_fader(1, 3, 1.0)
            .route(1, 4, 1.0)
            .route(1, 5, 1.0);
        let mut graph = builder.build().unwrap();
        assert!(delay > 0);
        assert_eq!(graph.node_output_latency(2), Some(0));
        assert_eq!(graph.node_output_latency(3), Some(delay));
        assert_eq!(graph.node_output_latency(4), Some(delay));
        let mut peak_pre = 0.0_f32;
        let mut peak_post = 0.0_f32;
        for start in (0..4096).step_by(128) {
            let mut out = [StereoFrame::ZERO; 128];
            graph.render_block(start, &mut out);
            let (pre, _) = graph.capture_node(2).unwrap();
            let (post, _) = graph.capture_node(3).unwrap();
            let (mixer, _) = graph.capture_node(4).unwrap();
            for ((pre, post), mixer) in graph
                .capture_block(pre, 128)
                .iter()
                .zip(graph.capture_block(post, 128))
                .zip(graph.capture_block(mixer, 128))
            {
                peak_pre = peak_pre.max(pre.left.abs());
                peak_post = peak_post.max(post.left.abs());
                assert_eq!(mixer.left, post.left * 0.25);
                assert_eq!(mixer.right, post.right * 0.125);
            }
            assert_eq!(out.as_slice(), graph.capture_block(mixer, 128));
        }
        assert!(peak_pre > 0.1 && peak_post > 0.1);
    }

    #[test]
    fn engine_loss_marks_the_unfinished_take_before_releasing_the_writer() {
        use crate::graph::shared::AppWork;
        let status = TrackCaptureStatus::default();
        status.state.store(WRITING, Ordering::Release);
        status.stop();
        assert!(!status.producer_stopped());
        status.end();
        assert!(status.producer_stopped() && status.interrupted());
        let finished = TrackCaptureStatus::default();
        finished.stop();
        finished.end();
        assert!(!finished.interrupted());
    }
    #[test]
    fn tap_preserves_contiguous_samples_and_reports_latency_change() {
        let (mut capture, mut queue, status) = TrackCapture::new(1, false, 16);
        let sample = StereoFrame {
            left: 0.25,
            right: -0.5,
        };
        capture.capture(100, 0, &[sample; 4]);
        capture.capture(104, 2, &[StereoFrame::default(); 4]);

        assert!(status.interrupted());
        assert!(status.latency_changed());
        assert_eq!(status.first_frame(), Some(100));
        assert_eq!(status.frames(), 4);
        for _ in 0..4 {
            let frame = queue.pop().unwrap();
            assert_eq!((frame.left, frame.right), (sample.left, sample.right));
        }
        assert!(queue.pop().is_err());
    }

    #[test]
    fn master_recording_clamps_like_output_and_stops_before_wrap() {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 10.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        let (capture, mut recorded, status) = TrackCapture::new(2, true, 512);
        controller.start_track_capture(capture).unwrap();
        controller
            .immediate(EngineCommand::SetArrangementLoop {
                start: 0,
                end: 193,
                enabled: true,
            })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 512];
        engine.process_interleaved(&mut output, 2);
        assert!(status.interrupted());
        assert_eq!(status.first_frame(), Some(0));
        assert_eq!(status.frames(), 193);
        assert!(output[..386].contains(&1.0));
        for sample in output[..386].chunks_exact(2) {
            let frame = recorded.pop().unwrap();
            assert_eq!([frame.left, frame.right], sample);
        }
        assert!(recorded.pop().is_err());
    }
}

#[cfg(test)]
mod punch_tests {
    use super::*;

    #[test]
    fn punch_excludes_both_sides_of_window_after_compensating_latency() {
        let (mut capture, mut input, status) = TrackCapture::new(1, false, 32);
        capture.set_range(8, Some(13));
        let samples = (0..24)
            .map(|frame| StereoFrame {
                left: frame as f32,
                right: 0.0,
            })
            .collect::<Vec<_>>();
        // At render frame 11 the tap contains project frame 8 (3 frames of PDC).
        for (frame, block) in samples.chunks(4).enumerate() {
            if !capture.stopped() {
                capture.capture((frame * 4) as u64, 3, block);
            }
        }
        let written = std::iter::from_fn(|| input.pop().ok())
            .map(|frame| frame.left)
            .collect::<Vec<_>>();
        assert_eq!(written, [11.0, 12.0, 13.0, 14.0, 15.0]);
        assert_eq!(status.first_frame(), Some(8));
        assert_eq!(status.frames(), 5);
        assert!(status.producer_stopped());
        assert!(!status.interrupted());
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;
    use crate::{EngineCommand, GraphBuilder, NodeSpec, Source, create_engine};

    /// Brief 210: a loop-recorded tap keeps one monotonic stream across
    /// every wrap. Pass k is frames k*L..(k+1)*L, where pass content is
    /// the delayed source exactly as heard (no dropped or repeated frame).
    #[test]
    fn loop_capture_stays_contiguous_across_three_wraps_with_latency() {
        let (mut capture, mut input, status) = TrackCapture::new(1, false, 64);
        capture.set_range(10, None);
        capture.set_loop(10, 18);
        // Render frames on the project timeline, wrapping 18 -> 10. The
        // tap carries `monotonic - 3` (3 frames of PDC).
        let mut monotonic = 0_u64;
        let mut project = 6_u64;
        while monotonic < 40 {
            let len = 4.min(18 - project) as usize;
            let block = (0..len)
                .map(|i| StereoFrame {
                    left: (monotonic + i as u64) as f32 - 3.0,
                    right: 0.0,
                })
                .collect::<Vec<_>>();
            capture.capture(project, 3, &block);
            monotonic += len as u64;
            project += len as u64;
            if project == 18 {
                project = 10;
            }
        }
        assert!(!status.interrupted());
        assert_eq!(status.first_frame(), Some(10));
        let written = std::iter::from_fn(|| input.pop().ok())
            .map(|frame| frame.left)
            .collect::<Vec<_>>();
        // The first written sample is the source at project frame 10
        // (monotonic 4 after the 6-frame pre-roll). Every later sample is
        // the next monotonic one.
        let first = written[0];
        assert_eq!(first, 4.0);
        assert!(
            written.windows(2).all(|pair| pair[1] == pair[0] + 1.0),
            "{written:?}"
        );
        assert!(
            written.len() >= 3 * 8,
            "three full passes: {}",
            written.len()
        );
    }

    #[test]
    fn engine_keeps_the_loop_and_capture_running_through_wraps() {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        let (mut capture, mut recorded, status) = TrackCapture::new(2, true, 2048);
        capture.set_range(0, None);
        capture.set_loop(0, 193);
        controller.start_track_capture(capture).unwrap();
        controller
            .immediate(EngineCommand::SetArrangementLoop {
                start: 0,
                end: 193,
                enabled: true,
            })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 1024];
        engine.process_interleaved(&mut output, 2);
        assert!(!status.interrupted());
        assert_eq!(status.first_frame(), Some(0));
        assert_eq!(status.frames(), 512);
        for sample in output.chunks_exact(2) {
            let frame = recorded.pop().unwrap();
            assert_eq!([frame.left, frame.right], sample);
        }
    }
}
