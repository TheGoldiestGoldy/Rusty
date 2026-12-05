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

    pub fn stop(&self) {
        self.state.fetch_or(STOPPED, Ordering::AcqRel);
    }

    /// The WAV writer can finish once the bounded write in progress (if any)
    /// has published its last frame. A stopped stream needs no further callback.
    pub fn producer_stopped(&self) -> bool {
        self.state.load(Ordering::Acquire) == STOPPED
    }
}

pub struct TrackCapture {
    node: u32,
    master: bool,
    queue: Producer<StereoFrame>,
    status: Arc<TrackCaptureStatus>,
    start: Option<u64>,
    next: Option<u64>,
    latency: Option<u64>,
}

impl TrackCapture {
    pub fn new(
        node: u32,
        master: bool,
        capacity: usize,
    ) -> (Self, Consumer<StereoFrame>, Arc<TrackCaptureStatus>) {
        let (queue, consumer) = RingBuffer::new(capacity);
        let status = Arc::new(TrackCaptureStatus::default());
        let capture = Self {
            node,
            master,
            queue,
            status: Arc::clone(&status),
            start: None,
            next: None,
            latency: None,
        };
        (capture, consumer, status)
    }

    pub(crate) fn stopped(&self) -> bool {
        self.status.producer_stopped()
    }

    fn interrupt(&self) {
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
        if self.latency.is_some_and(|expected| expected != latency) {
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
        let position = frame + offset - latency;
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
        self.status.state.fetch_and(!WRITING, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
