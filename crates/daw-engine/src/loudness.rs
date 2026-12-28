// SPDX-License-Identifier: GPL-3.0-or-later
//! ITU-R BS.1770 loudness and true-peak measurement for export (maturity 2).
//!
//! The K-weighting and block gating follow BS.1770-4/5: a high-shelf
//! pre-filter, a RLB high-pass, 400 ms blocks overlapping by 75 %, an
//! absolute −70 LUFS gate and a −10 LU relative gate. True peak is the
//! sample peak of the 4× oversampled signal, estimated with the same
//! band-limited FFT resampling used for imported audio (rubato).
//!
//! Everything here runs either on the offline export thread or, for
//! [`LiveLoudness`] and [`LiveTruePeak`], inside the realtime callback with
//! buffers allocated up front.

use crate::graph::{MAX_BLOCK, StereoFrame};
use rubato::Resampler;

/// One biquad section in transposed-direct-form-2-free state (keep the
/// classic direct form II transposed; it is stable under streaming).
#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    /// BS.1770 stage 1: a +4 dB high shelf at `1681.9744509555319` Hz with
    /// Q `0.7071752369554196`, bilinear-transformed for `rate`.
    fn high_shelf(rate: u32) -> Self {
        let f0 = 1_681.974_450_955_532_f64;
        let gain_db = 3.999_843_853_973_347_f64;
        let q = 0.707_175_236_955_419_6_f64;
        let k = (std::f64::consts::PI * f0 / f64::from(rate)).tan();
        let vh = 10_f64.powf(gain_db / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let denominator = 1.0 + k / q + k * k;
        Self {
            b0: (vh + vb * k / q + k * k) / denominator,
            b1: 2.0 * (k * k - vh) / denominator,
            b2: (vh - vb * k / q + k * k) / denominator,
            a1: 2.0 * (k * k - 1.0) / denominator,
            a2: (1.0 - k / q + k * k) / denominator,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// BS.1770 stage 2: the RLB (revision of low-frequency-B) high-pass at
    /// `38.13547087602444` Hz with Q `0.5003270373238773`.
    fn rlb_high_pass(rate: u32) -> Self {
        let f0 = 38.135_470_876_024_44_f64;
        let q = 0.500_327_037_323_877_3_f64;
        let k = (std::f64::consts::PI * f0 / f64::from(rate)).tan();
        let denominator = 1.0 + k / q + k * k;
        Self {
            b0: 1.0 / denominator,
            b1: -2.0 / denominator,
            b2: 1.0 / denominator,
            a1: 2.0 * (k * k - 1.0) / denominator,
            a2: (1.0 - k / q + k * k) / denominator,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, input: f64) -> f64 {
        let output = self.b0 * input + self.z1;
        self.z1 = self.b1 * input - self.a1 * output + self.z2;
        self.z2 = self.b2 * input - self.a2 * output;
        output
    }
}

/// K-weighted level of the loudest 100 ms of a one-shot, in LUFS. The gated
/// 400 ms blocks of [`LoudnessMeter`] are longer than most drum hits, so they
/// would rate a short hat far below what the ear hears.
pub fn hit_loudness(frames: &[StereoFrame], sample_rate: u32) -> f32 {
    let window = (sample_rate as usize / 10).max(1);
    let mut shelf = [Biquad::high_shelf(sample_rate); 2];
    let mut high_pass = [Biquad::rlb_high_pass(sample_rate); 2];
    let energy: Vec<f64> = frames
        .iter()
        .map(|frame| {
            [frame.left, frame.right]
                .into_iter()
                .enumerate()
                .map(|(channel, sample)| {
                    let shelved = shelf[channel].process(f64::from(sample));
                    high_pass[channel].process(shelved).powi(2)
                })
                .sum()
        })
        .collect();
    let mut sum = 0.0;
    let mut loudest = 0.0_f64;
    for (at, value) in energy.iter().enumerate() {
        sum += value;
        if at >= window {
            sum -= energy[at - window];
        }
        loudest = loudest.max(sum);
    }
    (-0.691 + 10.0 * (loudest / window as f64).max(1.0e-12).log10()) as f32
}

/// Streaming integrated-loudness meter over one stereo signal.
///
/// Feed the whole signal with [`Self::push`]; [`Self::integrated_lufs`]
/// applies both gates. Channel weights are 1.0/1.0 (stereo, BS.1770).
#[derive(Debug)]
pub struct LoudnessMeter {
    sample_rate: u32,
    /// One K-weighting pair per channel: filter state never crosses
    /// between left and right.
    shelf: [Biquad; 2],
    high_pass: [Biquad; 2],
    /// Hop length in samples (100 ms); a block is four hops (400 ms).
    hop: usize,
    /// Mean-square energy accumulated within the current, unfinished hop.
    hop_squares: [f64; 2],
    filled: usize,
    /// The last four completed hops; the oldest is dropped when a block
    /// closes, giving the spec's 75 % block overlap exactly.
    hops: std::collections::VecDeque<[f64; 2]>,
    total: usize,
    /// Block loudness values above the −70 LUFS absolute gate.
    blocks: Vec<f64>,
}

impl LoudnessMeter {
    pub fn new(sample_rate: u32) -> Self {
        let hop = (f64::from(sample_rate) * 0.1).round() as usize;
        Self {
            sample_rate,
            shelf: [
                Biquad::high_shelf(sample_rate),
                Biquad::high_shelf(sample_rate),
            ],
            high_pass: [
                Biquad::rlb_high_pass(sample_rate),
                Biquad::rlb_high_pass(sample_rate),
            ],
            hop: hop.max(1),
            hop_squares: [0.0; 2],
            filled: 0,
            hops: std::collections::VecDeque::with_capacity(4),
            total: 0,
            blocks: Vec::new(),
        }
    }

    /// Feed interleaved stereo samples.
    pub fn push(&mut self, chunk: &[f32]) {
        let mut iter = chunk.chunks_exact(2);
        for frame in &mut iter {
            for (channel, &sample) in frame.iter().enumerate() {
                let weighted = self.shelf[channel].process(f64::from(sample));
                let weighted = self.high_pass[channel].process(weighted);
                self.hop_squares[channel] += weighted * weighted;
            }
            self.filled += 1;
            self.total += 1;
            if self.filled >= self.hop {
                self.hops.push_back(self.hop_squares);
                self.hop_squares = [0.0; 2];
                self.filled = 0;
                if self.hops.len() == 4 {
                    self.close_block();
                    self.hops.pop_front();
                }
            }
        }
    }

    fn close_block(&mut self) {
        let block_frames = (self.hops.len() * self.hop + self.filled).max(1) as f64;
        let mut sum = 0.0;
        for channel in 0..2 {
            let energy: f64 = self.hops.iter().map(|hops| hops[channel]).sum();
            sum += energy / block_frames;
        }
        if sum > 0.0 {
            let loudness = -0.691 + 10.0 * sum.log10();
            if loudness > -70.0 {
                self.blocks.push(loudness);
            }
        }
    }

    /// Integrated programme loudness in LUFS, or `None` when nothing
    /// survived the absolute gate (silence, or a signal under 400 ms).
    pub fn integrated_lufs(&mut self) -> Option<f64> {
        if self.blocks.is_empty() {
            return None;
        }
        let power = |loudness: f64| 10_f64.powf((loudness - -0.691) / 10.0);
        let mean_power: f64 =
            self.blocks.iter().map(|&l| power(l)).sum::<f64>() / self.blocks.len() as f64;
        let relative = -0.691 + 10.0 * mean_power.log10() - 10.0;
        let kept: Vec<f64> = self
            .blocks
            .iter()
            .copied()
            .filter(|&l| l > relative)
            .collect();
        let pool = if kept.is_empty() { &self.blocks } else { &kept };
        let total: f64 = pool.iter().map(|&l| power(l)).sum();
        Some(-0.691 + 10.0 * (total / pool.len() as f64).log10())
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn frames_seen(&self) -> u64 {
        self.total as u64
    }
}

/// Streaming true-peak estimator: 4× oversampled sample peak, plus the
/// plain sample peak (which can exceed it never, and matches it for DC).
pub struct TruePeakMeter {
    sample_rate: u32,
    resampler: rubato::FftFixedInOut<f32>,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    position: usize,
    sample_peak: f32,
    true_peak: f32,
    emitted: u64,
}

impl TruePeakMeter {
    pub fn new(sample_rate: u32) -> Self {
        let resampler =
            rubato::FftFixedInOut::new(sample_rate as usize, sample_rate as usize * 4, 1024, 2)
                .expect("4× oversampling is supported for audio rates");
        let input = vec![vec![0.0_f32; resampler.input_frames_next()]; 2];
        let output = vec![vec![0.0_f32; resampler.output_frames_next()]; 2];
        Self {
            sample_rate,
            resampler,
            input,
            output,
            position: 0,
            sample_peak: 0.0,
            true_peak: 0.0,
            emitted: 0,
        }
    }

    pub fn push(&mut self, chunk: &[StereoFrame]) {
        self.push_observed(chunk, &mut |_, _| {});
    }

    /// `push`, also reporting each oversampled peak against the input frame
    /// it belongs to, with the resampler delay removed.
    pub(super) fn push_observed(
        &mut self,
        chunk: &[StereoFrame],
        observe: &mut impl FnMut(u64, f32),
    ) {
        for &StereoFrame { left, right } in chunk {
            self.sample_peak = self.sample_peak.max(left.abs()).max(right.abs());
            let index = self.position;
            self.input[0][index] = left;
            self.input[1][index] = right;
            self.position += 1;
            if self.position == self.resampler.input_frames_next() {
                self.flush(observe);
            }
        }
    }

    fn flush(&mut self, observe: &mut impl FnMut(u64, f32)) {
        self.position = 0;
        self.resampler
            .process_into_buffer(&self.input, &mut self.output, None)
            .expect("buffers match the fixed resampler dimensions");
        let delay = self.resampler.output_delay() as u64;
        for (&left, &right) in self.output[0].iter().zip(&self.output[1]) {
            let peak = left.abs().max(right.abs());
            self.true_peak = self.true_peak.max(peak);
            observe(self.emitted.saturating_sub(delay) / 4, peak);
            self.emitted += 1;
        }
    }

    /// Finish the signal and return (true peak, sample peak).
    pub fn peaks(self) -> (f32, f32) {
        self.peaks_observed(&mut |_, _| {})
    }

    /// `peaks`, reporting the flushed tail as `push_observed` does. Tail
    /// frames can lie past the end of the signal.
    pub(super) fn peaks_observed(mut self, observe: &mut impl FnMut(u64, f32)) -> (f32, f32) {
        if self.position > 0 {
            for channel in &mut self.input {
                channel[self.position..].fill(0.0);
            }
            self.flush(observe);
        }
        // FftFixedInOut retains an overlap from its last input block, even
        // when the signal ended exactly at a block boundary.
        for channel in &mut self.input {
            channel.fill(0.0);
        }
        self.flush(observe);
        (self.true_peak.max(self.sample_peak), self.sample_peak)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

/// One realtime loudness reading. `None` means the gate has no signal yet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveLoudnessSnapshot {
    pub momentary: Option<f32>,
    pub short_term: Option<f32>,
    pub integrated: Option<f32>,
}

/// Realtime EBU R128 meter fed from the audio callback. It keeps the same
/// K-weighting, 400 ms blocks and 75 % overlap
/// as [`LoudnessMeter`], but every buffer is allocated up front, so the
/// callback never allocates. Momentary and short-term values update every
/// 100 ms hop; integrated is recomputed when a block closes.
pub struct LiveLoudness {
    shelf: [Biquad; 2],
    high_pass: [Biquad; 2],
    hop: usize,
    hop_squares: [f64; 2],
    filled: usize,
    /// The last 30 hop energies (3 s), oldest at `hop_pos`. Boxed so the
    /// engine value stays small on the stack.
    hops: Box<[[f64; 2]; SHORT_HOPS]>,
    hop_pos: usize,
    hop_len: usize,
    /// The last four hops since the current take started, for the integrated
    /// 400 ms block. It is separate from `hops` so Play can reset the take
    /// without wiping the still-live momentary and short-term windows.
    reset_hops: [[f64; 2]; MOMENTARY_HOPS],
    reset_pos: usize,
    hops_since_reset: usize,
    /// Absolute-gated block histogram, 0.1 LU bins from -70 to +6 LUFS, and
    /// the exact power of the blocks in each bin. Updating is O(1) and the
    /// gated readout is O(760), so a long session never walks the programme
    /// history on the audio thread.
    bins: Box<[u32]>,
    powers: Box<[f64]>,
    block_count: usize,
    total_power: f64,
    snapshot: LiveLoudnessSnapshot,
}

const SHORT_HOPS: usize = 30;
const MOMENTARY_HOPS: usize = 4;
const LUFS_FLOOR: f32 = -70.0;
const LUFS_BIN: f32 = 0.1;
const LUFS_BINS: usize = 760;

impl LiveLoudness {
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1);
        let hop = (f64::from(sample_rate) * 0.1).round() as usize;
        Self {
            shelf: [
                Biquad::high_shelf(sample_rate),
                Biquad::high_shelf(sample_rate),
            ],
            high_pass: [
                Biquad::rlb_high_pass(sample_rate),
                Biquad::rlb_high_pass(sample_rate),
            ],
            hop: hop.max(1),
            hop_squares: [0.0; 2],
            filled: 0,
            hops: Box::new([[0.0; 2]; SHORT_HOPS]),
            hop_pos: 0,
            hop_len: 0,
            reset_hops: [[0.0; 2]; MOMENTARY_HOPS],
            reset_pos: 0,
            hops_since_reset: 0,
            bins: Box::new([0; LUFS_BINS]),
            powers: Box::new([0.0; LUFS_BINS]),
            block_count: 0,
            total_power: 0.0,
            snapshot: LiveLoudnessSnapshot::default(),
        }
    }

    /// Feed one master frame. Realtime-safe: no allocation, locks or I/O.
    #[inline]
    pub fn push_frame(&mut self, left: f32, right: f32) {
        if !(left == 0.0 && right == 0.0 && self.settle_weighting()) {
            self.accumulate(left, right);
        }
        self.advance_hop(1);
    }

    /// Keep the per-channel sum order, but check for a completed hop once
    /// per contiguous run instead of once per sample.
    pub(crate) fn push_block(&mut self, mut frames: &[StereoFrame]) {
        let resting =
            frames.iter().all(|&frame| frame == StereoFrame::ZERO) && self.settle_weighting();
        while !frames.is_empty() {
            let count = frames.len().min(self.hop - self.filled);
            let (run, rest) = frames.split_at(count);
            if !resting {
                for &frame in run {
                    self.accumulate(finite_sample(frame.left), finite_sample(frame.right));
                }
            }
            self.advance_hop(count);
            frames = rest;
        }
    }

    /// Only call on exact silence. Stop the K-weighting well below any
    /// meaningful reading and before squaring its tail creates subnormals.
    fn settle_weighting(&mut self) -> bool {
        const FLOOR: f64 = 1e-100;
        if !self
            .shelf
            .iter()
            .chain(&self.high_pass)
            .all(|b| b.z1.abs() < FLOOR && b.z2.abs() < FLOOR)
        {
            return false;
        }
        for b in self.shelf.iter_mut().chain(&mut self.high_pass) {
            b.z1 = 0.0;
            b.z2 = 0.0;
        }
        true
    }

    #[inline]
    fn accumulate(&mut self, left: f32, right: f32) {
        for (channel, sample) in [left, right].into_iter().enumerate() {
            let weighted = self.shelf[channel].process(f64::from(sample));
            let weighted = self.high_pass[channel].process(weighted);
            self.hop_squares[channel] += weighted * weighted;
        }
    }

    #[inline]
    fn advance_hop(&mut self, count: usize) {
        self.filled += count;
        if self.filled == self.hop {
            let energy = self.hop_squares;
            self.hops[self.hop_pos] = energy;
            self.hop_pos = (self.hop_pos + 1) % SHORT_HOPS;
            self.hop_len = (self.hop_len + 1).min(SHORT_HOPS);
            self.hop_squares = [0.0; 2];
            self.filled = 0;
            self.reset_hops[self.reset_pos] = energy;
            self.reset_pos = (self.reset_pos + 1) % MOMENTARY_HOPS;
            self.hops_since_reset += 1;
            self.close_hop();
        }
    }

    fn close_hop(&mut self) {
        if self.hop_len >= MOMENTARY_HOPS {
            self.snapshot.momentary = self.window_loudness(MOMENTARY_HOPS);
        }
        if self.hops_since_reset >= MOMENTARY_HOPS {
            let frames = (MOMENTARY_HOPS * self.hop) as f64;
            let energy: f64 = self.reset_hops.iter().map(|hop| hop[0] + hop[1]).sum();
            let block = loudness_of(energy / frames);
            if let Some(block) = block {
                self.add_block(block);
            }
        }
        if self.hop_len == SHORT_HOPS {
            self.snapshot.short_term = self.window_loudness(SHORT_HOPS);
        }
    }

    fn add_block(&mut self, loudness: f32) {
        // BS.1770 absolute gate: blocks below -70 LUFS never enter the pool.
        if !loudness.is_finite() || loudness <= LUFS_FLOOR {
            return;
        }
        let bin = (((loudness - LUFS_FLOOR) / LUFS_BIN).floor() as usize).min(LUFS_BINS - 1);
        let power = 10_f64.powf((f64::from(loudness) + 0.691) / 10.0);
        self.bins[bin] += 1;
        self.powers[bin] += power;
        self.block_count += 1;
        self.total_power += power;
        self.snapshot.integrated = self.gated_integrated();
    }

    fn window_loudness(&self, hops: usize) -> Option<f32> {
        let mut sum = 0.0;
        for step in 1..=hops {
            let index = (self.hop_pos + SHORT_HOPS - step) % SHORT_HOPS;
            sum += self.hops[index][0] + self.hops[index][1];
        }
        loudness_of(sum / (hops * self.hop) as f64)
    }

    fn gated_integrated(&self) -> Option<f32> {
        if self.block_count == 0 || self.total_power <= 0.0 {
            return None;
        }
        let mean = self.total_power / self.block_count as f64;
        let relative = -0.691 + 10.0 * mean.log10() - 10.0;
        let mut kept = 0_usize;
        let mut kept_power = 0.0;
        for (index, &count) in self.bins.iter().enumerate() {
            if count == 0 {
                continue;
            }
            let center = f64::from(LUFS_FLOOR) + (index as f64 + 0.5) * f64::from(LUFS_BIN);
            if center > relative {
                kept += count as usize;
                kept_power += self.powers[index];
            }
        }
        let (count, sum) = if kept == 0 {
            (self.block_count, self.total_power)
        } else {
            (kept, kept_power)
        };
        Some((-0.691 + 10.0 * (sum / count as f64).log10()) as f32)
    }

    pub fn snapshot(&self) -> LiveLoudnessSnapshot {
        self.snapshot
    }

    /// Clear the integrated take (Play from stop). Momentary and short-term
    /// keep their completed hops; the partial hop restarts so no pre-Play
    /// audio can enter the first post-Play block.
    pub fn reset_integration(&mut self) {
        self.bins.fill(0);
        self.powers.fill(0.0);
        self.block_count = 0;
        self.total_power = 0.0;
        self.reset_hops = [[0.0; 2]; MOMENTARY_HOPS];
        self.reset_pos = 0;
        self.hops_since_reset = 0;
        self.hop_squares = [0.0; 2];
        self.filled = 0;
        self.snapshot.integrated = None;
    }
}

#[inline]
fn loudness_of(mean_square: f64) -> Option<f32> {
    (mean_square > 0.0).then(|| (-0.691 + 10.0 * mean_square.log10()) as f32)
}

#[inline]
fn finite_sample(sample: f32) -> f32 {
    if sample.is_finite() { sample } else { 0.0 }
}

const PEAK_TAPS: usize = 12;
const PEAK_HISTORY: usize = PEAK_TAPS - 1;

/// Realtime 4x true-peak estimator: a 12-tap-per-phase windowed-sinc
/// interpolator over the last samples. Cheap enough for the callback and
/// accurate enough to show inter-sample overs on the master meter; the
/// offline export keeps the FFT-based [`TruePeakMeter`] for the final
/// number.
pub struct LiveTruePeak {
    /// Phase coefficients, `[phase][tap]`.
    coefficients: [[f32; PEAK_TAPS]; 4],
    delay: [StereoFrame; PEAK_HISTORY],
    block_peak: f32,
}

impl LiveTruePeak {
    pub fn new() -> Self {
        let center = 5.5_f32;
        let mut coefficients = [[0.0_f32; PEAK_TAPS]; 4];
        for (phase, row) in coefficients.iter_mut().enumerate() {
            let fraction = phase as f32 / 4.0;
            let mut sum = 0.0;
            for (tap, coefficient) in row.iter_mut().enumerate() {
                let distance = center - tap as f32 + fraction;
                let sinc = if distance.abs() < 1e-6 {
                    1.0
                } else {
                    (std::f32::consts::PI * distance).sin() / (std::f32::consts::PI * distance)
                };
                let window = 0.42
                    + 0.5 * (std::f32::consts::PI * distance / 6.0).cos()
                    + 0.08 * (2.0 * std::f32::consts::PI * distance / 6.0).cos();
                *coefficient = sinc * window;
                sum += *coefficient;
            }
            // Unity DC gain per phase keeps the sample-peak floor exact.
            for coefficient in row.iter_mut() {
                *coefficient /= sum;
            }
        }
        Self {
            coefficients,
            delay: [StereoFrame::ZERO; PEAK_HISTORY],
            block_peak: 0.0,
        }
    }

    #[inline]
    pub fn push_frame(&mut self, left: f32, right: f32) {
        let mut window = [StereoFrame::ZERO; PEAK_TAPS];
        window[..PEAK_HISTORY].copy_from_slice(&self.delay);
        window[PEAK_HISTORY] = StereoFrame { left, right };
        self.measure_window(&window);
        self.delay.copy_from_slice(&window[1..]);
    }

    /// Move the FIR history once per chunk, using the same sample and
    /// coefficient order as the frame path.
    pub(crate) fn push_block(&mut self, frames: &[StereoFrame]) {
        let mut work = [StereoFrame::ZERO; MAX_BLOCK + PEAK_HISTORY];
        for chunk in frames.chunks(MAX_BLOCK) {
            let work = &mut work[..chunk.len() + PEAK_HISTORY];
            work[..PEAK_HISTORY].copy_from_slice(&self.delay);
            for (out, frame) in work[PEAK_HISTORY..].iter_mut().zip(chunk) {
                *out = StereoFrame {
                    left: finite_sample(frame.left),
                    right: finite_sample(frame.right),
                };
            }
            if work.iter().any(|&frame| frame != StereoFrame::ZERO) {
                for window in work.windows(PEAK_TAPS) {
                    self.measure_window(window);
                }
            }
            self.delay.copy_from_slice(&work[chunk.len()..]);
        }
    }

    #[inline]
    fn measure_window(&mut self, window: &[StereoFrame]) {
        let current = window[PEAK_HISTORY];
        self.block_peak = self
            .block_peak
            .max(current.left.abs())
            .max(current.right.abs());
        for phase in &self.coefficients {
            let mut l = 0.0_f32;
            let mut r = 0.0_f32;
            for (coefficient, frame) in phase.iter().zip(window.iter().rev()) {
                l += coefficient * frame.left;
                r += coefficient * frame.right;
            }
            self.block_peak = self.block_peak.max(l.abs()).max(r.abs());
        }
    }

    /// Peak of the block since the last call, including the sample peak.
    pub fn take_block_peak(&mut self) -> f32 {
        core::mem::take(&mut self.block_peak)
    }
}

impl Default for LiveTruePeak {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod loudness_tests {
    use super::*;

    fn sine_peak_amplitude(measured_lufs: f64, target_lufs: f64, amplitude: f64) -> f64 {
        amplitude * 10_f64.powf((target_lufs - measured_lufs) / 20.0)
    }

    /// A continuous stereo sine: the reference signal of the standard.
    /// Peak amplitude `amplitude`; left is +value, right is −value.
    fn sine_chunk(
        rate: u32,
        amplitude: f64,
        hz: f64,
        frames: usize,
        offset: &mut u64,
        phase: f64,
    ) -> Vec<f32> {
        let mut chunk = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            let t = *offset as f64 / f64::from(rate);
            let value = amplitude * (std::f64::consts::TAU * hz * t + phase).sin();
            *offset += 1;
            chunk.push(value as f32);
            chunk.push((-value) as f32);
        }
        chunk
    }

    const RATE: u32 = 48_000;

    fn measure_lufs(amplitude: f64, hz: f64, phase: f64) -> f64 {
        let mut meter = LoudnessMeter::new(RATE);
        let mut offset = 0_u64;
        for _ in 0..40 {
            meter.push(&sine_chunk(
                RATE,
                amplitude,
                hz,
                RATE as usize / 8,
                &mut offset,
                phase,
            ));
        }
        meter.integrated_lufs().expect("audible signal")
    }

    /// A −20 dBFS peak 1 kHz sine in both channels reads about −20.0 LUFS:
    /// per-channel mean square 0.005, −0.691 + 10·log10(0.01) = −20.69 raw,
    /// plus the K-weighting's +0.65 dB at 1 kHz.
    #[test]
    fn a_minus_20_dbfs_kiloherz_sine_reads_about_minus_20_lufs() {
        let lufs = measure_lufs(0.1, 1000.0, 0.0);
        assert!(
            (lufs - -20.04).abs() < 0.15,
            "expected about -20 LUFS, measured {lufs:.3}"
        );
    }

    #[test]
    fn k_weighting_boosts_highs_and_rejects_rumble() {
        let mid = measure_lufs(0.1, 1000.0, 0.0);
        let high = measure_lufs(0.1, 5000.0, 0.0);
        let low = measure_lufs(0.1, 40.0, 0.0);
        assert!(
            high > mid + 2.0,
            "K-weighting must lift 5 kHz above 1 kHz (mid {mid:.2}, high {high:.2})"
        );
        assert!(
            low < mid - 4.0,
            "the RLB high-pass must reject 40 Hz rumble (mid {mid:.2}, low {low:.2})"
        );
    }

    #[test]
    fn silence_gives_no_loudness() {
        let mut meter = LoudnessMeter::new(RATE);
        meter.push(&vec![0.0_f32; RATE as usize * 2]);
        assert!(meter.integrated_lufs().is_none());
    }

    #[test]
    fn normalize_target_math_round_trips() {
        // The gain the export applies is derived from this exact meter, so a
        // -20 dBFS sine normalized to -14 LUFS must land within 0.2 LU.
        let measured = measure_lufs(0.1, 1000.0, 0.0);
        let amplitude = sine_peak_amplitude(measured, -14.0, 0.1);
        let landed = measure_lufs(amplitude, 1000.0, 0.0);
        assert!(
            (landed - -14.0).abs() <= 0.2,
            "normalized to {landed:.3} LUFS, wanted -14.0 ±0.2"
        );
    }

    #[test]
    fn final_signal_peak_survives_the_resampler_delay() {
        for length in [1024, 1023, 1040] {
            let mut frames = vec![
                StereoFrame {
                    left: 0.0,
                    right: 0.0
                };
                length
            ];
            for (i, frame) in frames[length - 32..].iter_mut().enumerate() {
                frame.right = if i % 4 < 2 { 0.5 } else { -0.5 };
            }
            let mut meter = TruePeakMeter::new(RATE);
            meter.push(&frames);
            let (oversampled, sampled) = meter.peaks();
            assert_eq!(sampled, 0.5);
            assert!(
                oversampled > 0.65,
                "missed final crest at {length} frames: {oversampled}"
            );
        }
    }

    #[test]
    fn true_peak_never_falls_below_sample_peak_and_catches_inter_sample_peaks() {
        let mut meter = TruePeakMeter::new(RATE);
        // A sine at exactly fs/4, shifted a quarter of its sample step: every
        // sample lands at ±0.707 of the crest, so the true peak sits between
        // samples.
        let frames: Vec<StereoFrame> = (0..RATE as usize / 2)
            .map(|n| {
                let value = (std::f64::consts::TAU * 12_000.0 * n as f64 / f64::from(RATE)
                    + std::f64::consts::FRAC_PI_4)
                    .sin()
                    * 0.8;
                StereoFrame {
                    left: value as f32,
                    right: value as f32,
                }
            })
            .collect();
        meter.push(&frames);
        let (true_peak, sample_peak) = meter.peaks();
        assert!(
            true_peak + 1e-4 >= sample_peak,
            "true peak {true_peak:.4} below sample peak {sample_peak:.4}"
        );
        assert!(
            true_peak > sample_peak + 0.1,
            "an inter-sample peak was expected: true {true_peak:.4}, sample {sample_peak:.4}"
        );
        assert!(
            (sample_peak - 0.8 * std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02,
            "samples should sit at ±0.707 of the crest, saw {sample_peak:.4}"
        );
    }
    #[test]
    fn live_loudness_matches_the_offline_meter_and_resets_integration() {
        let mut live = LiveLoudness::new(RATE);
        let mut offline = LoudnessMeter::new(RATE);
        let mut offset = 0_u64;
        for _ in 0..40 {
            let chunk = sine_chunk(RATE, 0.1, 1_000.0, RATE as usize / 8, &mut offset, 0.0);
            offline.push(&chunk);
            for pair in chunk.chunks_exact(2) {
                live.push_frame(pair[0], pair[1]);
                if (offset as usize).is_multiple_of(4_800) && offset >= 48_000 {
                    let expected = offline.integrated_lufs().unwrap() as f32;
                    let measured = live.snapshot().integrated.unwrap();
                    assert!(
                        (measured - expected).abs() < 0.05,
                        "live {measured:.3} vs offline {expected:.3}"
                    );
                }
            }
        }
        let snapshot = live.snapshot();
        let offline_integrated = offline.integrated_lufs().unwrap() as f32;
        assert!((snapshot.integrated.unwrap() - offline_integrated).abs() < 0.05);
        let momentary = snapshot.momentary.unwrap();
        let short = snapshot.short_term.unwrap();
        assert!((momentary - -20.04).abs() < 0.2, "momentary {momentary}");
        assert!((short - -20.04).abs() < 0.2, "short {short}");
        assert!((offline_integrated - -20.04).abs() < 0.2);

        // A stop/play reset clears the take but keeps reading the signal.
        live.reset_integration();
        assert!(live.snapshot().integrated.is_none());
    }

    #[test]
    fn live_loudness_reports_none_for_silence() {
        let mut live = LiveLoudness::new(RATE);
        for _ in 0..RATE {
            live.push_frame(0.0, 0.0);
        }
        let snapshot = live.snapshot();
        assert!(snapshot.momentary.is_none());
        assert!(snapshot.short_term.is_none());
        assert!(snapshot.integrated.is_none());
    }

    #[test]
    fn live_loudness_weighting_rests_after_a_quiet_tail() {
        let mut meter = LiveLoudness::new(RATE);
        meter.push_frame(0.5, -0.5);
        for _ in 1..2 * RATE {
            meter.push_frame(0.0, 0.0);
        }
        // An inaudible tail must not sustain subnormal products throughout
        // a stopped session, or carry old filter memory into a new take.
        assert!(
            meter
                .shelf
                .iter()
                .chain(&meter.high_pass)
                .all(|b| b.z1 == 0.0 && b.z2 == 0.0)
        );
        let mut fresh = LiveLoudness::new(RATE);
        meter.push_frame(0.2, 0.1);
        fresh.push_frame(0.2, 0.1);
        assert_eq!(meter.hop_squares, fresh.hop_squares);
    }

    #[test]
    fn live_integrated_applies_the_minus_70_absolute_gate() {
        let mut live = LiveLoudness::new(RATE);
        // A 1 kHz sine at 1e-4 amplitude is about -80 dBFS: audible to the
        // momentary window, far below the BS.1770 absolute gate, so it must
        // never enter the integrated pool.
        let mut offset = 0_u64;
        for _ in 0..40 {
            let chunk = sine_chunk(RATE, 1.0e-4, 1_000.0, RATE as usize / 8, &mut offset, 0.0);
            for pair in chunk.chunks_exact(2) {
                live.push_frame(pair[0], pair[1]);
            }
        }
        let snapshot = live.snapshot();
        let momentary = snapshot.momentary.expect("momentary still sees the signal");
        assert!(
            (-90.0..-70.0).contains(&momentary),
            "expected a sub-gate momentary reading, got {momentary:.1} LUFS"
        );
        assert!(
            snapshot.integrated.is_none(),
            "the -70 LUFS gate must keep sub-gate blocks out: {:?}",
            snapshot.integrated
        );
    }

    #[test]
    fn live_histogram_matches_the_offline_meter_on_a_varied_program() {
        let mut live = LiveLoudness::new(RATE);
        let mut offline = LoudnessMeter::new(RATE);
        let mut offset = 0_u64;
        for (amplitude, seconds) in [(0.1_f64, 2), (0.01, 2), (0.0, 1)] {
            for _ in 0..seconds * 10 {
                let chunk = sine_chunk(
                    RATE,
                    amplitude,
                    1_000.0,
                    RATE as usize / 10,
                    &mut offset,
                    0.0,
                );
                offline.push(&chunk);
                for pair in chunk.chunks_exact(2) {
                    live.push_frame(pair[0], pair[1]);
                }
            }
        }
        let expected = offline.integrated_lufs().expect("gated programme") as f32;
        let measured = live.snapshot().integrated.expect("gated live programme");
        assert!(
            (measured - expected).abs() < 0.2,
            "live histogram {measured:.3} vs offline {expected:.3}"
        );
    }

    #[test]
    fn live_meter_blocks_keep_the_frame_peaks_and_loudness_hops() {
        let standard = |frame| {
            let angle = std::f32::consts::TAU * frame as f32 * (0.25 + 1.0 / 1000.0);
            let value = 0.8 * (angle + std::f32::consts::FRAC_PI_4).sin();
            StereoFrame {
                left: value,
                right: -0.5 * value,
            }
        };
        let mut peak = LiveTruePeak::new();
        let mut peak_block = LiveTruePeak::new();
        let mut loud = LiveLoudness::new(RATE);
        let mut loud_block = LiveLoudness::new(RATE);
        let mut at = 0;
        for span in (0..1450).map(|i| [1, 37, 113, 127, 263][i % 5]) {
            let mut source = [StereoFrame::ZERO; 263];
            for sample in &mut source[..span] {
                let active = !(29 * RATE / 10..=32 * RATE / 10).contains(&at);
                if active {
                    *sample = standard(at);
                }
                if at == 113 {
                    sample.left = f32::NAN;
                    sample.right = f32::INFINITY;
                }
                let left = if at == 113 { 0.0 } else { sample.left };
                let right = if at == 113 { 0.0 } else { sample.right };
                peak.push_frame(left, right);
                loud.push_frame(left, right);
                at += 1;
            }
            peak_block.push_block(&source[..span]);
            loud_block.push_block(&source[..span]);
            assert_eq!(
                peak_block.take_block_peak().to_bits(),
                peak.take_block_peak().to_bits()
            );
            assert_eq!(loud_block.snapshot(), loud.snapshot());
        }
        assert!(loud_block.snapshot().short_term.is_some());
    }

    #[test]
    fn live_true_peak_catches_inter_sample_peaks_and_takes_the_block_peak() {
        let mut peak = LiveTruePeak::new();
        let mut sample_peak = 0.0_f32;
        for n in 0..RATE as usize / 2 {
            let value = (std::f64::consts::TAU * 12_000.0 * n as f64 / f64::from(RATE)
                + std::f64::consts::FRAC_PI_4)
                .sin()
                * 0.8;
            sample_peak = sample_peak.max(value.abs() as f32);
            peak.push_frame(value as f32, value as f32);
        }
        let measured = peak.take_block_peak();
        assert!(
            measured + 1e-4 >= sample_peak,
            "true peak {measured:.4} below sample peak {sample_peak:.4}"
        );
        assert!(
            measured > sample_peak + 0.05,
            "inter-sample peak missed: true {measured:.4}, sample {sample_peak:.4}"
        );
        assert_eq!(peak.take_block_peak(), 0.0, "the block peak resets");
    }
}
