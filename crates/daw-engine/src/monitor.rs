// SPDX-License-Identifier: GPL-3.0-or-later
// Single-writer, single-reader latest-sample monitor for live input-to-output.
// The recording callback never blocks on the audio engine. Producer and
// consumer share only atomic numbers; they never allocate in callbacks.
use crate::graph::StereoFrame;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MONITOR_FRAMES: usize = 16_384;

/// Reader state belongs to one live graph and is independent of take PCM.
#[derive(Debug, Default)]
pub struct MonitorCursor {
    index: u64,
    output_buffer: u32,
    phase: f32,
    step: f32,
    until_update: u8,
    primed: bool,
}

impl MonitorCursor {
    /// Size the cushion from the block the output device really uses, which
    /// can differ from the requested setting. Unclocked cursors stay so.
    pub(crate) fn cover_callback(&mut self, frames: usize) {
        if self.output_buffer != 0 && frames != 0 {
            self.output_buffer = frames.clamp(32, 2048) as u32;
        }
    }
}

#[derive(Debug)]
pub struct RecordingMonitor {
    frames: Box<[AtomicU64]>,
    next: AtomicU64,
    peak: AtomicU64,
    input_buffer: AtomicU64,
}
impl RecordingMonitor {
    /// A monitor that an input and the graph's callback can both hold.
    pub fn shared() -> std::sync::Arc<Self> {
        crate::process::shared(|| std::sync::Arc::new(Self::new()))
    }

    pub fn new() -> Self {
        let _shared = crate::process::shared_scope();
        Self {
            frames: (0..MONITOR_FRAMES)
                .map(|_| AtomicU64::new(0))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            next: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            input_buffer: AtomicU64::new(0),
        }
    }
    pub fn write(&self, frame: StereoFrame) {
        let at = self.next.load(Ordering::Relaxed);
        let packed = (u64::from(frame.left.to_bits()) << 32) | u64::from(frame.right.to_bits());
        self.frames[at as usize % MONITOR_FRAMES].store(packed, Ordering::Release);
        self.next.store(at.wrapping_add(1), Ordering::Release);
        // The frame counter also serves as a real capture-progress meter.
        // This peak is the latest callback sample, not a calibrated VU.
        let peak = frame.left.abs().max(frame.right.abs()).clamp(0.0, 1.0);
        self.peak
            .store(u64::from(peak.to_bits()), Ordering::Relaxed);
    }
    pub fn next_index(&self) -> u64 {
        self.next.load(Ordering::Acquire)
    }
    pub fn last_peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed) as u32)
    }

    pub fn note_input_buffer(&self, frames: usize) {
        self.input_buffer
            .store(frames.min(2048) as u64, Ordering::Relaxed);
    }

    pub fn clocked_cursor(&self, buffer_frames: u32) -> MonitorCursor {
        MonitorCursor {
            index: self.next_index(),
            output_buffer: buffer_frames.clamp(32, 2048),
            step: 1.0,
            ..MonitorCursor::default()
        }
    }

    /// Smoothly steer the monitor's fractional read rate from ring fill. No
    /// fixed recording offset can correct two independently running clocks.
    pub fn take_clocked(&self, cursor: &mut MonitorCursor) -> StereoFrame {
        if cursor.output_buffer == 0 {
            return self.take(&mut cursor.index);
        }
        let target = self
            .input_buffer
            .load(Ordering::Relaxed)
            .max(u64::from(cursor.output_buffer))
            * 2;
        let newest = self.next_index();
        let fill = newest.saturating_sub(cursor.index);
        if fill < 2 {
            cursor.primed = false;
        }
        if !cursor.primed || fill > target * 3 {
            if fill < target {
                return StereoFrame::ZERO;
            }
            cursor.index = newest.saturating_sub(target);
            cursor.phase = 0.0;
            cursor.step = 1.0;
            cursor.until_update = 0;
            cursor.primed = true;
        }
        if cursor.until_update == 0 {
            let fill = newest.saturating_sub(cursor.index);
            let error = fill as f32 / target as f32 - 0.75;
            let desired = 1.0 + (error * 0.006).clamp(-0.005, 0.005);
            cursor.step += (desired - cursor.step) * 0.0625;
            cursor.until_update = 64;
        }
        cursor.until_update -= 1;

        let a = self.read(cursor.index);
        let b = self.read(cursor.index + 1);
        let fraction = cursor.phase;
        cursor.phase += cursor.step;
        let consumed = cursor.phase as u64;
        cursor.index += consumed;
        cursor.phase -= consumed as f32;
        StereoFrame {
            left: a.left + (b.left - a.left) * fraction,
            right: a.right + (b.right - a.right) * fraction,
        }
    }

    pub fn take(&self, cursor: &mut u64) -> StereoFrame {
        let newest = self.next.load(Ordering::Acquire);
        // Live monitoring should never replay a backlog accumulated while
        // another audio driver was starting/stopped. Catch up conservatively.
        if newest.saturating_sub(*cursor) > MONITOR_FRAMES as u64 / 2 {
            *cursor = newest.saturating_sub(128);
        }
        if *cursor >= newest {
            return StereoFrame::ZERO;
        }
        let frame = self.read(*cursor);
        *cursor = cursor.saturating_add(1);
        frame
    }

    fn read(&self, index: u64) -> StereoFrame {
        self.load_frame(index, Ordering::Relaxed)
    }

    /// Fetch only a published frame still inside the ring's retained window.
    pub fn frame_at(&self, index: u64) -> Option<StereoFrame> {
        let newest = self.next_index();
        if index >= newest || newest - index >= MONITOR_FRAMES as u64 {
            return None;
        }
        // If a racing write reused this slot, acquiring its value makes the
        // preceding cursor publication visible to the second bounds check.
        let frame = self.load_frame(index, Ordering::Acquire);
        if self.next_index().saturating_sub(index) >= MONITOR_FRAMES as u64 {
            return None;
        }
        Some(frame)
    }

    fn load_frame(&self, index: u64, order: Ordering) -> StereoFrame {
        let value = self.frames[index as usize % MONITOR_FRAMES].load(order);
        StereoFrame {
            left: f32::from_bits((value >> 32) as u32),
            right: f32::from_bits(value as u32),
        }
    }
}
impl Default for RecordingMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monitor_moves_forward_and_drops_old_backlog() {
        let ring = RecordingMonitor::new();
        let mut at = 0;
        assert_eq!(ring.take(&mut at), StereoFrame::ZERO);
        ring.write(StereoFrame {
            left: 0.25,
            right: -0.4,
        });
        let output = ring.take(&mut at);
        assert_eq!(output.left, 0.25);
        assert_eq!(output.right, -0.4);
        assert_eq!(ring.next_index(), 1);
        for i in 0..MONITOR_FRAMES * 2 {
            ring.write(StereoFrame {
                left: i as f32,
                right: 0.0,
            });
        }
        let stale = ring.take(&mut at);
        assert!(stale.left > 1000.0);
    }

    #[test]
    fn differing_clocks_keep_the_monitor_primed_and_fill_bounded() {
        for ppm in [-1000_i64, 1000] {
            let ring = RecordingMonitor::new();
            let mut cursor = ring.clocked_cursor(128);
            let mut captured = 0;
            let mut max_fill = 0;
            for block in 0..8000 {
                let expected = 256 + (block + 1) * 128 * (1_000_000 + ppm) / 1_000_000;
                while captured < expected {
                    ring.write(StereoFrame {
                        left: 0.25,
                        right: -0.5,
                    });
                    captured += 1;
                }
                for _ in 0..128 {
                    assert_eq!(ring.take_clocked(&mut cursor).left, 0.25);
                }
                let fill = ring.next_index() - cursor.index;
                max_fill = max_fill.max(fill);
                assert!(fill < 400, "{ppm} ppm: {fill} at block {block}");
            }
            assert_ne!(cursor.phase, 0.0);
            println!(
                "{ppm} ppm: peak end-of-block fill {max_fill} frames after 1024000 output frames"
            );
        }
    }

    /// Without a PipeWire stream, capture runs on its own device clock.
    #[cfg(feature = "native-pipewire")]
    #[test]
    fn pipewire_fallback_follows_the_capture_clock() {
        use crate::{driver_pipewire::PipeWireCapture, graph::Source};
        use std::sync::Arc;

        for ppm in [-1000_i64, 1000] {
            let ring = Arc::new(RecordingMonitor::new());
            let mut source = Source::PipeWireInput {
                capture: Arc::new(PipeWireCapture::default()),
                channels: None,
                cursor: 0,
                fallback_cursor: ring.clocked_cursor(128),
                fallback: Arc::clone(&ring),
            };
            let mut captured = 0;
            for block in 0..8000 {
                let expected = 256 + (block + 1) * 128 * (1_000_000 + ppm) / 1_000_000;
                while captured < expected {
                    captured += 1;
                    // Each sample carries its own capture time.
                    ring.write(StereoFrame {
                        left: captured as f32,
                        right: captured as f32,
                    });
                }
                for _ in 0..128 {
                    let heard = source.sample(0, 48_000).left;
                    assert!(heard > 0.0, "{ppm} ppm: gap at block {block}");
                    let latency = captured as f32 - heard;
                    assert!(latency < 512.0, "{ppm} ppm: {latency} at block {block}");
                }
            }
        }
    }

    /// Half a second of sound that waited in the sound server comes at once.
    #[test]
    fn monitored_sound_catches_up_after_a_hold_up() {
        const BLOCK: usize = 512;
        let ring = RecordingMonitor::new();
        let mut cursor = ring.clocked_cursor(256);
        let mut at = 0_u32;
        let mut feed = |blocks: usize| {
            for _ in 0..blocks {
                ring.note_input_buffer(BLOCK);
                for _ in 0..BLOCK {
                    at += 1;
                    ring.write(StereoFrame {
                        left: at as f32,
                        right: 0.0,
                    });
                }
            }
            at as f32
        };
        let mut delay = 0.0;
        for step in 0..400 {
            let newest = match step {
                100..147 => feed(0),
                147 => feed(48),
                _ => feed(1),
            };
            for _ in 0..BLOCK {
                let heard = ring.take_clocked(&mut cursor).left;
                if heard > 0.0 {
                    delay = newest - heard;
                }
            }
            if !(100..147).contains(&step) && step > 10 {
                assert!(
                    delay <= 3.0 * 2.0 * BLOCK as f32,
                    "step {step}: {delay} frames late"
                );
            }
        }
        assert!(
            delay <= 2.0 * BLOCK as f32,
            "{delay} frames late at the end"
        );
    }
}
