// SPDX-License-Identifier: GPL-3.0-or-later
//! The canonical-grid adapter (slice 2 of brief 240).
//!
//! The qualification showed that Signalsmith's raw `process()` output depends on
//! how the host slices its calls. The adapter removes that dependence: the
//! algorithm is always driven in fixed [`QUANTUM`]-frame output quanta, the
//! number of source frames each quantum consumes comes only from the quantum
//! index and the (fixed) speed, and the host's callback size merely decides how
//! many frames it pulls from a small FIFO. Output is therefore bit-identical
//! for any host block size on one build.
//!
//! `QUANTUM` is part of the saved format (`engine_rev 1`): 64 and 128 give
//! different bits.
//!
//! Speed and pitch are fixed per [`GridStretcher::start`]. Changing them
//! mid-clip must be scheduled by quantum index (slice 5), never by host callback
//! boundary, or the host block size would leak back into the output.
//!
//! Realtime rules: [`GridStretcher::render`] never allocates, locks or blocks.
//! `new` and `start` allocate nothing after construction but read pre-roll from
//! the source, so call them off the audio thread.

use crate::{Preset, StretchError, Stretcher};

/// Output frames per algorithm call. Frozen by `engine_rev 1`.
pub const QUANTUM: usize = 64;
/// Slowest and fastest source speed (source frames per output frame) accepted.
/// The qualification covered 0.4 to 1.5; anything outside is clamped here.
pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 4.0;

const MAX_CHANNELS: usize = crate::MAX_CHANNELS;
/// Source frames one quantum can need at `MAX_SPEED`, plus one for rounding.
const MAX_TAKE: usize = (QUANTUM as f64 * MAX_SPEED) as usize + 1;
const RING: usize = 2 * QUANTUM;
/// Output magnitude treated as a poisoned algorithm state (+120 dBFS).
const OUTPUT_LIMIT: f32 = 1.0e6;

/// A stretcher whose output does not depend on the host callback size.
pub struct GridStretcher {
    stretcher: Stretcher,
    channels: usize,
    speed: f64,
    semitones: f32,
    /// Tonal content above this is not pitch-shifted; 0 shifts everything.
    tonality_hz: f32,
    carry: f64,
    /// Next source frame (clip-relative) the grid will consume.
    position: u64,
    quanta: u64,
    resets: u32,
    sanitised: u32,
    preroll: [Vec<f32>; MAX_CHANNELS],
    input: [Vec<f32>; MAX_CHANNELS],
    quantum_out: [Vec<f32>; MAX_CHANNELS],
    ring: [Vec<f32>; MAX_CHANNELS],
    head: usize,
    len: usize,
}

impl GridStretcher {
    /// Allocates everything (not realtime safe). `seed` must be a pure function
    /// of saved project data.
    pub fn new(channels: usize, sample_rate: u32, seed: u32) -> Result<Self, StretchError> {
        Self::with_preset(channels, sample_rate, seed, Preset::DefaultSplit)
    }

    /// Allocates the adapter with the split-computation preset chosen by its caller.
    pub fn with_preset(
        channels: usize,
        sample_rate: u32,
        seed: u32,
        preset: Preset,
    ) -> Result<Self, StretchError> {
        let stretcher = Stretcher::new(channels, sample_rate, preset, seed)?;
        let preroll = stretcher.preroll_frames();
        let make = |n: usize| [vec![0.0f32; n], vec![0.0f32; n]];
        Ok(Self {
            stretcher,
            channels,
            speed: 1.0,
            semitones: 0.0,
            tonality_hz: 0.0,
            carry: 0.0,
            position: 0,
            quanta: 0,
            resets: 0,
            sanitised: 0,
            preroll: make(preroll),
            input: make(MAX_TAKE),
            quantum_out: make(QUANTUM),
            ring: make(RING),
            head: 0,
            len: 0,
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Source frames between the analysis centre and the newest input frame.
    pub fn input_latency(&self) -> usize {
        self.stretcher.input_latency()
    }

    /// Output frames between the analysis centre and the emitted audio.
    pub fn output_latency(&self) -> usize {
        self.stretcher.output_latency()
    }

    /// Next clip-relative source frame the grid will read.
    pub fn source_position(&self) -> u64 {
        self.position
    }

    /// Buffered algorithm output frames which precede the next quantum.
    pub fn pending_output_frames(&self) -> usize {
        self.len
    }

    /// Algorithm quanta produced since the last `start`.
    pub fn quantum_index(&self) -> u64 {
        self.quanta
    }

    /// How often non-finite algorithm output forced a reset since `new`.
    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// How many non-finite source samples were replaced by silence since `new`.
    pub fn sanitised_samples(&self) -> u32 {
        self.sanitised
    }

    /// Sets the tonality limit (Hz) used by later `start` calls. 0 is the plain
    /// shift; non-finite or negative values count as 0.
    pub fn set_tonality_hz(&mut self, hz: f32) {
        self.tonality_hz = if hz.is_finite() && hz > 0.0 { hz } else { 0.0 };
    }

    /// Positions the grid at clip-relative `source_frame` with a fixed `speed`
    /// (clamped to [`MIN_SPEED`], [`MAX_SPEED`]) and pitch `semitones` (clamped
    /// by [`Stretcher::set_transpose_semitones`]), feeding pre-roll from
    /// `read`. Not realtime safe: it reads the source.
    ///
    /// `read(start, out)` must fill `out` (one slice per channel, zeroed
    /// beforehand) with source frames `start..start + out[0].len()`; frames it
    /// cannot supply, such as those past the clip end, stay silent.
    ///
    /// Restarting reproduces a fresh adapter's output exactly (the algorithm is
    /// rebuilt with its seed), at every speed including beyond a 2x slow-down.
    /// Returns an error only if that rebuild could not allocate; the adapter
    /// then keeps its previous state and must not be rendered from.
    pub fn start<R>(
        &mut self,
        source_frame: u64,
        speed: f64,
        semitones: f32,
        mut read: R,
    ) -> Result<(), StretchError>
    where
        R: FnMut(u64, &mut [&mut [f32]]),
    {
        self.stretcher.restart()?;
        // NaN has no direction, so it plays at 1x; infinities clamp.
        self.speed = if speed.is_nan() {
            1.0
        } else {
            speed.clamp(MIN_SPEED, MAX_SPEED)
        };
        self.semitones = semitones;
        self.stretcher
            .set_transpose_tonal(semitones, self.tonality_hz);
        self.carry = 0.0;
        self.position = source_frame;
        self.quanta = 0;
        self.head = 0;
        self.len = 0;
        let want = self.preroll[0].len();
        let have = usize::try_from(source_frame).map_or(want, |f| f.min(want));
        for channel in &mut self.preroll {
            channel.fill(0.0);
        }
        if have > 0 {
            let [left, right] = &mut self.preroll;
            let tail = want - have;
            let mut slices = [&mut left[tail..], &mut right[tail..]];
            read(source_frame - have as u64, &mut slices[..self.channels]);
        }
        for channel in &mut self.preroll {
            sanitise(channel, &mut self.sanitised);
        }
        let [left, right] = &self.preroll;
        let mut seek_input: [&[f32]; MAX_CHANNELS] = [left, right];
        let seek_input = &mut seek_input[..self.channels];
        // Shapes are fixed at construction, so this cannot fail.
        let _ = self.stretcher.seek(seek_input, self.speed);
        Ok(())
    }

    /// Fills `out` (one slice per channel, equal lengths) with the next frames
    /// of the stretched clip. Realtime safe.
    pub fn render<R>(&mut self, out: &mut [&mut [f32]], mut read: R) -> Result<(), StretchError>
    where
        R: FnMut(u64, &mut [&mut [f32]]),
    {
        if out.len() != self.channels {
            return Err(StretchError::Shape);
        }
        let frames = out.first().map_or(0, |c| c.len());
        if out.iter().any(|c| c.len() != frames) {
            return Err(StretchError::Shape);
        }
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(QUANTUM);
            while self.len < n {
                self.run_quantum(&mut read);
            }
            for (channel, target) in out.iter_mut().enumerate() {
                for (i, sample) in target[done..done + n].iter_mut().enumerate() {
                    *sample = self.ring[channel][(self.head + i) % RING];
                }
            }
            self.head = (self.head + n) % RING;
            self.len -= n;
            done += n;
        }
        Ok(())
    }

    /// Pulls audio with a speed chosen on the canonical output-quantum grid.
    /// `speed_at_quantum` receives the zero-based quantum index since `start`;
    /// its changes are independent of host render block boundaries, and the
    /// fractional source-frame carry is retained across speed changes.
    pub fn render_scheduled<R, S>(
        &mut self,
        out: &mut [&mut [f32]],
        mut speed_at_quantum: S,
        mut read: R,
    ) -> Result<(), StretchError>
    where
        R: FnMut(u64, &mut [&mut [f32]]),
        S: FnMut(u64) -> f64,
    {
        if out.len() != self.channels {
            return Err(StretchError::Shape);
        }
        let frames = out.first().map_or(0, |channel| channel.len());
        if out.iter().any(|channel| channel.len() != frames) {
            return Err(StretchError::Shape);
        }
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(QUANTUM);
            while self.len < n {
                let speed = speed_at_quantum(self.quanta);
                self.run_quantum_with_speed(speed, &mut read);
            }
            for (channel, target) in out.iter_mut().enumerate() {
                for (i, sample) in target[done..done + n].iter_mut().enumerate() {
                    *sample = self.ring[channel][(self.head + i) % RING];
                }
            }
            self.head = (self.head + n) % RING;
            self.len -= n;
            done += n;
        }
        Ok(())
    }

    fn run_quantum<R>(&mut self, read: &mut R)
    where
        R: FnMut(u64, &mut [&mut [f32]]),
    {
        self.run_quantum_with_speed(self.speed, read);
    }

    fn run_quantum_with_speed<R>(&mut self, speed: f64, read: &mut R)
    where
        R: FnMut(u64, &mut [&mut [f32]]),
    {
        self.speed = if speed.is_nan() {
            1.0
        } else {
            speed.clamp(crate::MIN_SPEED, crate::MAX_SPEED)
        };
        self.carry += self.speed * QUANTUM as f64;
        let take = (self.carry.floor() as usize).min(MAX_TAKE);
        self.carry -= take as f64;
        let channels = self.channels;
        for channel in &mut self.input {
            channel[..take].fill(0.0);
        }
        {
            let [left, right] = &mut self.input;
            let mut slices = [&mut left[..take], &mut right[..take]];
            read(self.position, &mut slices[..channels]);
        }
        for channel in &mut self.input {
            sanitise(&mut channel[..take], &mut self.sanitised);
        }
        self.position = self.position.saturating_add(take as u64);
        self.quanta += 1;

        let [in_l, in_r] = &self.input;
        let [out_l, out_r] = &mut self.quantum_out;
        let inputs: [&[f32]; MAX_CHANNELS] = [&in_l[..take], &in_r[..take]];
        let mut outputs: [&mut [f32]; MAX_CHANNELS] = [&mut out_l[..], &mut out_r[..]];
        // Shapes are built to match the channel count, so this cannot fail.
        let _ = self
            .stretcher
            .process(&inputs[..channels], &mut outputs[..channels]);

        // Poisoned state shows as NaN/inf or as absurd amplitude (a finite
        // overflow such as 1e30 would otherwise reach the mix).
        let finite = self.quantum_out[..channels]
            .iter()
            .all(|c| c.iter().all(|v| v.is_finite() && v.abs() <= OUTPUT_LIMIT));
        if !finite {
            // The algorithm state is poisoned: restart it cold. The pre-roll is
            // not re-read (that needs the source off the audio thread), so this
            // quantum and the following ones until the analysis window refills
            // come out as silence, a dropout of roughly 0.13 to 0.17 s at 48
            // kHz, not a seamless restart. `resets()` counts it so the caller
            // can schedule a proper off-callback `start` at `source_position()`.
            self.stretcher.reset();
            self.stretcher
                .set_transpose_tonal(self.semitones, self.tonality_hz);
            for channel in &mut self.quantum_out {
                channel.fill(0.0);
            }
            self.resets = self.resets.saturating_add(1);
        }
        for channel in 0..channels {
            for i in 0..QUANTUM {
                self.ring[channel][(self.head + self.len + i) % RING] =
                    self.quantum_out[channel][i];
            }
        }
        self.len += QUANTUM;
    }
}

fn sanitise(samples: &mut [f32], counter: &mut u32) {
    for sample in samples {
        if !sample.is_finite() {
            *sample = 0.0;
            *counter = counter.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scheduled(block: usize) -> (Vec<f32>, u64) {
        let mut stretcher = GridStretcher::new(2, 48_000, 71).unwrap();
        let source: Vec<f32> = (0..32_000)
            .map(|frame| (frame as f32 * 0.017).sin() * 0.4)
            .collect();
        let read = |start: u64, out: &mut [&mut [f32]]| {
            for (index, sample) in out[0].iter_mut().enumerate() {
                *sample = source.get(start as usize + index).copied().unwrap_or(0.0);
            }
            for (index, sample) in out[1].iter_mut().enumerate() {
                *sample = source.get(start as usize + index).copied().unwrap_or(0.0) * 0.75;
            }
        };
        stretcher.start(0, 1.0, 0.0, read).unwrap();
        let mut rendered = Vec::new();
        let total = 64 * QUANTUM;
        let mut position = 0;
        while position < total {
            let n = block.min(total - position);
            let mut left = vec![0.0; n];
            let mut right = vec![0.0; n];
            stretcher
                .render_scheduled(
                    &mut [&mut left, &mut right],
                    |quantum| match quantum % 32 {
                        0..=7 => 0.9,
                        8..=15 => 1.1,
                        16..=23 => 1.25,
                        _ => 0.75,
                    },
                    read,
                )
                .unwrap();
            for (l, r) in left.into_iter().zip(right) {
                rendered.extend([l, r]);
            }
            position += n;
        }
        (rendered, stretcher.source_position())
    }

    #[test]
    fn scheduled_speed_changes_keep_fractional_carry_and_ignore_host_blocks() {
        let (reference, position) = scheduled(QUANTUM);
        assert_eq!(position, 64 * QUANTUM as u64);
        for block in [1, 63, 127, 257] {
            let (candidate, actual_position) = scheduled(block);
            assert_eq!(candidate, reference, "host block {block}");
            assert_eq!(
                actual_position, position,
                "host block {block} source position"
            );
        }
    }
}
