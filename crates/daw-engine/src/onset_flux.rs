// SPDX-License-Identifier: GPL-3.0-or-later
//! Energy-flux onset strength, shared by transient slicing and loop tempo
//! detection. Pure analysis for the control thread or a background worker,
//! never the audio thread.
//!
//! The stream takes decoded frames in chunks of any size and keeps only the
//! unfinished window between calls, so a streamed file is analysed in bounded
//! memory and a window that straddles two chunks is measured exactly as it
//! would be from one buffer.

use crate::graph::StereoFrame;

/// Analysis window and hop, in seconds.
const WINDOW_S: f64 = 0.0107;
const HOP_S: f64 = 0.0053;
/// A rise is measured over the quietest of this many earlier hops, so a slow
/// swell is not a hit.
const FLOOR_HOPS: usize = 4;

pub(crate) fn mono(frame: StereoFrame) -> f32 {
    (frame.left + frame.right) * 0.5
}

/// Half-wave-rectified energy flux of one source, one value per hop.
#[derive(Clone, Debug, PartialEq)]
pub struct OnsetFlux {
    /// Sample rate the frames were analysed at.
    pub rate: u32,
    /// Window and hop length in frames at `rate`.
    pub window: usize,
    pub hop: usize,
    /// Total frames pushed.
    pub frames: u64,
    /// Window `n` covers frames `n * hop .. n * hop + window`.
    pub flux: Vec<f32>,
}

/// Incremental energy-flux analysis over chunks of decoded frames.
#[derive(Clone, Debug)]
pub struct FluxStream {
    rate: u32,
    window: usize,
    hop: usize,
    frames: u64,
    /// Mono samples not yet consumed by a finished hop.
    pending: Vec<f32>,
    /// Energy of the last few hops, oldest first.
    recent: [f32; FLOOR_HOPS],
    flux: Vec<f32>,
}

impl FluxStream {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(1);
        let window = ((WINDOW_S * f64::from(rate)) as usize).max(16);
        let hop = ((HOP_S * f64::from(rate)) as usize).max(8);
        Self {
            rate,
            window,
            hop,
            frames: 0,
            pending: Vec::with_capacity(window * 2),
            recent: [f32::MAX; FLOOR_HOPS],
            flux: Vec::new(),
        }
    }

    pub fn window(&self) -> usize {
        self.window
    }

    pub fn hop(&self) -> usize {
        self.hop
    }

    /// Analyse the next chunk. Chunks may be any length, including shorter
    /// than one window.
    pub fn push(&mut self, chunk: &[StereoFrame]) {
        self.frames += chunk.len() as u64;
        for block in chunk.chunks(self.window) {
            self.pending.extend(block.iter().map(|frame| mono(*frame)));
            self.consume_windows();
        }
    }

    fn consume_windows(&mut self) {
        let mut at = 0;
        while self.pending.len() - at >= self.window {
            let block = &self.pending[at..at + self.window];
            let energy = (block.iter().map(|s| s.powi(2)).sum::<f32>() / self.window as f32).sqrt();
            let value = if self.flux.is_empty() {
                energy
            } else {
                let floor = self.recent.iter().copied().fold(f32::MAX, f32::min);
                (energy - floor).max(0.0)
            };
            self.flux.push(value);
            self.recent.rotate_left(1);
            self.recent[FLOOR_HOPS - 1] = energy;
            at += self.hop;
        }
        self.pending.drain(..at);
    }

    pub fn finish(self) -> OnsetFlux {
        OnsetFlux {
            rate: self.rate,
            window: self.window,
            hop: self.hop,
            frames: self.frames,
            flux: self.flux,
        }
    }
}

/// Flux of a whole decoded buffer.
pub fn onset_flux(frames: &[StereoFrame], rate: u32) -> OnsetFlux {
    let mut stream = FluxStream::new(rate);
    stream.push(frames);
    stream.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise_bursts(len: usize) -> Vec<StereoFrame> {
        let mut seed = 0x9e37_79b9_u32;
        (0..len)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let n = (seed >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0;
                let gate = if (i / 3_000) % 3 == 0 { 0.7 } else { 0.02 };
                StereoFrame {
                    left: n * gate,
                    right: n * gate * 0.5,
                }
            })
            .collect()
    }

    #[test]
    fn chunked_analysis_matches_one_buffer_across_every_boundary() {
        for rate in [44_100, 48_000] {
            let frames = noise_bursts(40_000);
            let whole = onset_flux(&frames, rate);
            assert_eq!(
                whole.flux.len(),
                (frames.len() - whole.window) / whole.hop + 1
            );
            for chunk in [1, 7, 233, 254, 255, 512, 4_096, 39_999] {
                let mut stream = FluxStream::new(rate);
                for part in frames.chunks(chunk) {
                    stream.push(part);
                }
                assert_eq!(stream.finish(), whole, "rate {rate} chunk {chunk}");
            }
        }
    }

    #[test]
    fn a_large_input_preserves_bounded_mono_scratch() {
        let mut stream = FluxStream::new(48_000);
        let initial_capacity = stream.pending.capacity();
        stream.push(&noise_bursts(40_000));
        assert_eq!(stream.pending.capacity(), initial_capacity);
        assert!(stream.pending.len() < stream.window());
    }

    #[test]
    fn a_source_shorter_than_one_window_has_no_flux() {
        let flux = onset_flux(&[StereoFrame::ZERO; 100], 48_000);
        assert!(flux.flux.is_empty());
        assert_eq!(flux.frames, 100);
    }
}
