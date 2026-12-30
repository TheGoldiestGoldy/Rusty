// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded analysis capture and off-callback FFT/YIN. Spectrum and EQ can use
//! the same reader and render different views of its current measured bins.
use crate::StereoFrame;
use realfft::{RealFftPlanner, RealToComplex, num_complex::Complex32};
use rtrb::{Consumer, Producer, RingBuffer};
use std::f32::consts::TAU;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub const N: usize = 4096;
pub const TUNER_MIN_HZ: f32 = 50.0;
pub const TUNER_MAX_HZ: f32 = 2_000.0;
const BINS: usize = N / 2 + 1;
struct Yin {
    factor: usize,
    rate: f32,
    coarse: Vec<f32>,
    cmnd: Vec<f64>,
}

/// Fundamental of `frames` at `rate`, using the tuner's YIN detector.
///
/// `frames` is mono f32 and should hold at least a few thousand samples.
/// This allocates its scratch buffers, so call it off the audio callback.
pub fn detect_pitch_hz(frames: &[f32], rate: u32) -> Option<f32> {
    if frames.len() < 1024 || rate == 0 {
        return None;
    }
    Yin::new(rate).frequency(&frames[..frames.len().min(N)])
}

impl Yin {
    fn new(rate: u32) -> Self {
        let factor = (rate / 12_000).clamp(1, 16) as usize;
        let analysis_rate = rate as f32 / factor as f32;
        let max_lag = ((analysis_rate / 40.0).ceil() as usize).min(N / factor - 16);
        Self {
            factor,
            rate: rate as f32,
            coarse: vec![0.0; N / factor],
            cmnd: vec![1.0; max_lag + 1],
        }
    }

    fn frequency(&mut self, input: &[f32]) -> Option<f32> {
        let mean = input.iter().sum::<f32>() / input.len() as f32;
        let power = input.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / input.len() as f32;
        if !power.is_finite() || power < 1e-8 || self.has_high_fundamental(input) {
            return None;
        }
        for (sample, chunk) in self.coarse.iter_mut().zip(input.chunks_exact(self.factor)) {
            *sample = chunk.iter().sum::<f32>() / self.factor as f32;
        }
        let max_lag = self.cmnd.len() - 1;
        let window = self.coarse.len() - max_lag;
        let mut acc = 0.0_f64;
        for lag in 1..=max_lag {
            let square_difference = self.coarse[..window]
                .iter()
                .zip(&self.coarse[lag..lag + window])
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum::<f64>();
            acc += square_difference;
            self.cmnd[lag] = if acc > 0.0 {
                square_difference * lag as f64 / acc
            } else {
                1.0
            };
        }
        let min_lag = 2;
        let mut peak = (min_lag..max_lag).find(|&lag| self.cmnd[lag] < 0.10)?;
        while peak + 1 < max_lag && self.cmnd[peak + 1] < self.cmnd[peak] {
            peak += 1;
        }
        // Refine from full-rate samples near the coarse period. Only a
        // narrow band of lags is needed after locating the first YIN dip.
        let low = peak.saturating_sub(2).max(1) * self.factor;
        let high = ((peak + 2) * self.factor).min(input.len() - 3);
        let window = input.len() - high - 1;
        let difference = |lag: usize| {
            input[..window]
                .iter()
                .zip(&input[lag..lag + window])
                .map(|(x, y)| f64::from(x - y).powi(2))
                .sum::<f64>()
        };
        let (period, center) = (low..=high)
            .map(|p| (p, difference(p)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))?;
        let early = difference(period - 1);
        let late = difference(period + 1);
        let curve = 2.0 * (early - 2.0 * center + late);
        let refined = period as f64
            + if curve.abs() > f64::EPSILON {
                ((early - late) / curve).clamp(-0.5, 0.5)
            } else {
                0.0
            };
        let hz = (f64::from(self.rate) / refined) as f32;
        (TUNER_MIN_HZ..=TUNER_MAX_HZ).contains(&hz).then_some(hz)
    }

    /// Reject a strong first periodic match above the tuner band before
    /// downsampling can alias it or a later multiple can pass as an octave.
    fn has_high_fundamental(&self, input: &[f32]) -> bool {
        let last = (self.rate / TUNER_MAX_HZ).ceil() as usize + 2;
        let window = 384;
        let mut total = 0.0_f64;
        let mut previous_difference = 0.0;
        let mut previous_ratio = 1.0;
        let mut previous_previous_difference = 0.0;
        for lag in 1..=last {
            let square_difference = input[..window]
                .iter()
                .zip(&input[lag..lag + window])
                .map(|(x, y)| f64::from(x - y).powi(2))
                .sum::<f64>();
            if lag > 2
                && previous_ratio < 0.16
                && previous_difference < previous_previous_difference
                && previous_difference <= square_difference
            {
                let curvature = 2.0
                    * (previous_previous_difference - 2.0 * previous_difference
                        + square_difference);
                let peak = (lag - 1) as f64
                    + ((previous_previous_difference - square_difference) / curvature)
                        .clamp(-0.5, 0.5);
                return f64::from(self.rate) / peak > f64::from(TUNER_MAX_HZ);
            }
            total += square_difference;
            previous_ratio = if total > 0.0 {
                square_difference * lag as f64 / total
            } else {
                1.0
            };
            previous_previous_difference = previous_difference;
            previous_difference = square_difference;
        }
        false
    }
}

#[derive(Clone, Copy)]
struct Captured {
    sequence: u32,
    sample: StereoFrame,
}

pub struct AnalysisTap {
    producer: Producer<Captured>,
    active: Arc<AtomicBool>,
    sequence: u32,
}

impl std::fmt::Debug for AnalysisTap {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("AnalysisTap").finish_non_exhaustive()
    }
}

impl AnalysisTap {
    pub fn capture(&mut self, sample: StereoFrame) {
        self.sequence = self.sequence.wrapping_add(1);
        if self.active.load(Ordering::Relaxed) {
            let _ = self.producer.push(Captured {
                sequence: self.sequence,
                sample,
            });
        }
    }

    pub fn discontinuity(&mut self) {
        self.sequence = self.sequence.wrapping_add(1);
    }
}

struct Spectrum {
    fft: Arc<dyn RealToComplex<f32>>,
    hann: Box<[f32]>,
    work: Vec<f32>,
    left_bins: Vec<Complex32>,
    right_bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
    averages: Box<[f32]>,
    display: Box<[f32]>,
    peaks: Box<[f32]>,
    initialized: bool,
}

impl Spectrum {
    fn new() -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
        Self {
            hann: (0..N)
                .map(|i| 0.5 * (1.0 - (i as f32 * TAU / N as f32).cos()))
                .collect(),
            work: fft.make_input_vec(),
            left_bins: fft.make_output_vec(),
            right_bins: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            averages: vec![0.0; BINS].into_boxed_slice(),
            display: vec![-120.0; BINS].into_boxed_slice(),
            peaks: vec![-120.0; BINS].into_boxed_slice(),
            initialized: false,
        }
    }

    fn update(
        &mut self,
        input: &[StereoFrame],
        oldest: usize,
        rate: u32,
        slope: f32,
        average: f32,
        peak_hold: bool,
    ) {
        let window = input[oldest..].iter().chain(&input[..oldest]);
        for ((work, frame), &weight) in self.work.iter_mut().zip(window.clone()).zip(&self.hann) {
            *work = frame.left * weight;
        }
        let _ =
            self.fft
                .process_with_scratch(&mut self.work, &mut self.left_bins, &mut self.scratch);
        for ((work, frame), &weight) in self.work.iter_mut().zip(window).zip(&self.hann) {
            *work = frame.right * weight;
        }
        let _ =
            self.fft
                .process_with_scratch(&mut self.work, &mut self.right_bins, &mut self.scratch);
        let average = if self.initialized {
            average.clamp(0.0, 0.97)
        } else {
            0.0
        };
        let norm = (4.0 / N as f32).powi(2) * 0.5;
        for i in 0..BINS {
            let power = norm * (self.left_bins[i].norm_sqr() + self.right_bins[i].norm_sqr());
            self.averages[i] = self.averages[i] * average + power * (1.0 - average);
            let hz = (i.max(1) as f32 * rate as f32 / N as f32).max(1.0);
            let db = 10.0 * self.averages[i].max(1e-12).log10()
                + slope.clamp(-6.0, 6.0) * (hz / 1000.0).log2();
            self.display[i] = db;
            self.peaks[i] = if peak_hold { self.peaks[i].max(db) } else { db };
        }
        self.initialized = true;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pitch {
    pub hz: f32,
    pub note: i32,
    pub cents: f32,
}

struct Tune {
    yin: Yin,
    work: Vec<f32>,
    last: Option<Pitch>,
}

pub struct AnalysisReader {
    consumer: Consumer<Captured>,
    active: Arc<AtomicBool>,
    samples: Box<[StereoFrame]>,
    filled: usize,
    write: usize,
    last: Option<u32>,
    rate: u32,
    spectrum_dirty: bool,
    pitch_dirty: bool,
    spectrum: Option<Spectrum>,
    tuner: Option<Tune>,
}

impl std::fmt::Debug for AnalysisReader {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("AnalysisReader")
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}

pub fn analysis_tap(sample_rate: u32) -> (AnalysisTap, AnalysisReader) {
    let _shared = crate::process::shared_scope();
    let (producer, consumer) = RingBuffer::new(2 * N);
    let active = Arc::new(AtomicBool::new(false));
    (
        AnalysisTap {
            producer,
            active: Arc::clone(&active),
            sequence: 0,
        },
        AnalysisReader {
            consumer,
            active,
            samples: vec![StereoFrame::ZERO; N].into_boxed_slice(),
            filled: 0,
            write: 0,
            last: None,
            rate: sample_rate.clamp(8_000, 192_000),
            spectrum_dirty: false,
            pitch_dirty: false,
            spectrum: None,
            tuner: None,
        },
    )
}

impl AnalysisReader {
    pub fn set_active(&mut self, active: bool) {
        if self.active.swap(active, Ordering::Relaxed) != active {
            for _ in 0..2 * N {
                if self.consumer.pop().is_err() {
                    break;
                }
            }
            self.last = None;
            self.filled = 0;
            self.spectrum_dirty = false;
            self.pitch_dirty = false;
            if let Some(spectrum) = &mut self.spectrum {
                spectrum.initialized = false;
                spectrum.peaks.fill(-120.0);
            }
            if let Some(tuner) = &mut self.tuner {
                tuner.last = None;
            }
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn pull(&mut self) {
        // Bound each poll even if the producer continues working faster than
        // the UI. A gap (overflow or seek) primes a fresh contiguous window.
        for _ in 0..2 * N {
            let Ok(capture) = self.consumer.pop() else {
                break;
            };
            if self
                .last
                .is_none_or(|last| capture.sequence != last.wrapping_add(1))
            {
                self.filled = 0;
                self.write = 0;
                if let Some(spectrum) = &mut self.spectrum {
                    spectrum.initialized = false;
                    spectrum.peaks.fill(-120.0);
                }
                if let Some(tuner) = &mut self.tuner {
                    tuner.last = None;
                }
            }
            self.last = Some(capture.sequence);
            self.samples[self.write] = capture.sample;
            self.write = (self.write + 1) % N;
            self.filled = (self.filled + 1).min(N);
            self.spectrum_dirty = true;
            self.pitch_dirty = true;
        }
    }

    pub fn spectrum(
        &mut self,
        slope: f32,
        average: f32,
        peak_hold: bool,
    ) -> Option<(&[f32], &[f32])> {
        self.pull();
        if self.filled != N {
            return None;
        }
        let state = self.spectrum.get_or_insert_with(Spectrum::new);
        if self.spectrum_dirty || !state.initialized {
            state.update(
                &self.samples,
                self.write,
                self.rate,
                slope,
                average,
                peak_hold,
            );
            self.spectrum_dirty = false;
        }
        Some((&state.display, &state.peaks))
    }

    pub fn pitch(&mut self) -> Option<Pitch> {
        self.pull();
        if self.filled != N {
            return None;
        }
        let state = self.tuner.get_or_insert_with(|| Tune {
            yin: Yin::new(self.rate),
            work: vec![0.0; N],
            last: None,
        });
        if self.pitch_dirty {
            let (left, right) =
                self.samples
                    .iter()
                    .fold((0.0_f32, 0.0_f32), |(left, right), sample| {
                        (
                            left + sample.left * sample.left,
                            right + sample.right * sample.right,
                        )
                    });
            let window = self.samples[self.write..]
                .iter()
                .chain(&self.samples[..self.write]);
            for (output, sample) in state.work.iter_mut().zip(window) {
                *output = if left >= right {
                    sample.left
                } else {
                    sample.right
                };
            }
            state.last = state.yin.frequency(&state.work).map(|hz| {
                let semitones = 69.0 + 12.0 * (hz / 440.0).log2();
                let note = semitones.round() as i32;
                Pitch {
                    hz,
                    note,
                    cents: (semitones - note as f32) * 100.0,
                }
            });
            self.pitch_dirty = false;
        }
        state.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_no_alloc::assert_no_alloc;

    #[test]
    fn spectrum_one_khz_peak_and_tuner_a4_within_one_cent() {
        for rate in [44_100, 48_000, 96_000] {
            let (mut spectrum_tap, mut spectrum) = analysis_tap(rate);
            let (mut tuner_tap, mut tuner) = analysis_tap(rate);
            spectrum.set_active(true);
            tuner.set_active(true);
            assert_no_alloc(|| {
                for frame in 0..N {
                    let time = frame as f32 * TAU / rate as f32;
                    let spectral = (1000.0 * time).sin();
                    spectrum_tap.capture(StereoFrame {
                        left: spectral,
                        right: -spectral,
                    });
                    let pitch = (440.0 * time).sin();
                    tuner_tap.capture(StereoFrame {
                        left: pitch,
                        right: -pitch,
                    });
                }
            });
            let (spectrum, _) = spectrum.spectrum(0.0, 0.0, false).unwrap();
            let peak = spectrum
                .iter()
                .enumerate()
                .skip(1)
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0;
            assert_eq!(peak, (1000.0 * N as f32 / rate as f32).round() as usize);
            let pitch = tuner.pitch().unwrap();
            assert_eq!(pitch.note, 69);
            assert!(pitch.cents.abs() <= 1.0);
        }
    }
    #[test]
    fn interleaved_spectrum_and_pitch_readers_each_observe_fresh_capture() {
        let (mut tap, mut reader) = analysis_tap(48_000);
        reader.set_active(true);
        let write = |tap: &mut AnalysisTap, hz: f32| {
            for frame in 0..N {
                let v = (frame as f32 * TAU * hz / 48_000.0).sin();
                tap.capture(StereoFrame { left: v, right: -v });
            }
        };
        let bin = |power: &[f32]| {
            power
                .iter()
                .enumerate()
                .skip(1)
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0
        };
        write(&mut tap, 440.0);
        assert_eq!(bin(reader.spectrum(0.0, 0.0, false).unwrap().0), 38);
        assert_eq!(reader.pitch().unwrap().note, 69);
        write(&mut tap, 880.0);
        assert_eq!(reader.pitch().unwrap().note, 81);
        assert_eq!(bin(reader.spectrum(0.0, 0.0, false).unwrap().0), 75);
    }
    #[test]
    fn tuner_tracks_guitar_and_harmonic_rich_notes_and_rejects_out_of_range_tones() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let mut tuner = Yin::new(rate);
            let mut input = [0.0; N];
            let mut fixture = |frequency: f32, overtone: f32| {
                for (i, sample) in input.iter_mut().enumerate() {
                    let phase = 0.47_f32 + i as f32 * TAU * frequency / rate as f32;
                    *sample = 0.25 * phase.sin() + overtone * (phase * 2.0 + 0.85).sin();
                }
                tuner.frequency(&input)
            };
            for (note, hz, overtone) in [
                ("E2", 82.40689, 0.0),
                ("A4", 440.0, 0.0),
                ("C3", 130.81278, 0.32),
            ] {
                let actual = fixture(hz, overtone).unwrap_or_else(|| panic!("{note} at {rate} Hz"));
                assert!(
                    (1200.0 * (actual / hz).log2()).abs() <= 1.0,
                    "{note} at {rate}: {actual}"
                );
            }
            assert_eq!(fixture(48.0, 0.0), None, "low tone at {rate} Hz");
            assert_eq!(fixture(2200.0, 0.0), None, "high tone at {rate} Hz");
            assert_eq!(fixture(3000.0, 0.0), None, "very high tone at {rate} Hz");
        }
    }
}
