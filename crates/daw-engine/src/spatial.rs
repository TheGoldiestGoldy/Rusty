// SPDX-License-Identifier: GPL-3.0-or-later
//! Prepared native spatial effects. WAV reading, resampling, normalization,
//! IR generation and FFT planning are confined to control/loader threads.
mod convolution;
mod fdn;
mod predelay;

use std::fmt;
use std::path::Path;

use crate::{StereoFrame, audio_file::resample_band_limited, params::AutomatedLinear};
use convolution::Convolution;
pub use fdn::{FdnVoice, PlateHall};
use predelay::Predelay;

pub const MAX_IR_FRAMES: usize = 192_000;
pub const MAX_IR_SOURCE_FRAMES: u32 = 1_536_000;
pub const MAX_PREDELAY_MS: f32 = 500.0;

/// Bound the steady callback cost by the measured aggregate IR workload.
pub fn live_spatial_render_budget(rate: u32, frames: u32) -> u64 {
    let at_32 = if rate <= 48_000 { 384_000 } else { 192_000 };
    (at_32 * u64::from(frames.clamp(1, 128)) / 32).min(384_000)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FactoryIr {
    Room,
    Chamber,
    #[default]
    Plate,
    Hall,
    Spring,
}

pub enum IrSource<'a> {
    Factory(FactoryIr),
    Wav(&'a Path),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConvolutionControls {
    pub mix: f32,
    pub damping: f32,
    pub width: f32,
    pub predelay_ms: f32,
}

impl Default for ConvolutionControls {
    fn default() -> Self {
        Self {
            mix: 0.3,
            damping: 0.25,
            width: 1.0,
            predelay_ms: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrError {
    Empty,
    UnsupportedWav,
    TooLong { frames: u64 },
    SourceTooLong { frames: u32 },
    InvalidSample,
    Decode(String),
}

impl fmt::Display for IrError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(out, "impulse response is empty or silent"),
            Self::UnsupportedWav => write!(out, "choose a mono or stereo WAV at 8–192 kHz"),
            Self::TooLong { frames } => write!(
                out,
                "impulse response needs {frames} frames at this size and sample rate. reduce size to fit {MAX_IR_FRAMES} frames"
            ),
            Self::SourceTooLong { frames } => write!(
                out,
                "wav has {frames} source frames. choose one with at most {MAX_IR_SOURCE_FRAMES} frames"
            ),
            Self::InvalidSample => write!(out, "impulse response contains a nonfinite sample"),
            Self::Decode(reason) => write!(out, "could not read impulse response. {reason}"),
        }
    }
}
impl std::error::Error for IrError {}

#[derive(Debug)]
pub struct PreparedIr {
    frames: Vec<StereoFrame>,
    mono: bool,
}

/// Conservative control-side reservation. Resident memory persists with the
/// graph, while at most one IR's transient loader reservation is in use.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpatialMemory {
    pub resident: usize,
    pub transient: usize,
}

pub fn convolution_memory(
    source: IrSource<'_>,
    rate: u32,
    size: f32,
    trim: f32,
) -> Result<SpatialMemory, IrError> {
    let source_rate = effective_ir_rate(rate, size);
    let (source_frames, resampled, mono, transient) = match source {
        IrSource::Factory(kind) => (0, factory_ir_frames(kind, source_rate), false, 0),
        IrSource::Wav(path) => {
            let wav =
                hound::WavReader::open(path).map_err(|error| IrError::Decode(error.to_string()))?;
            let spec = wav.spec();
            let frames = checked_wav_frames(spec, wav.duration(), source_rate)?;
            // Rubato chooses an FFT size aligned to integer source/target
            // ratios, with four planar buffers plus returned staging.
            let scratch = 64 * spec.sample_rate.max(source_rate).max(4096) as usize;
            (wav.duration() as usize, frames, spec.channels == 1, scratch)
        }
    };
    let prepared = trimmed_ir_frames(resampled, trim);
    let spectrum_bytes = (convolution::P + 1) * 2 * std::mem::size_of::<f32>();
    let partitions = prepared.div_ceil(convolution::P).saturating_sub(1);
    let spectra = partitions * spectrum_bytes * if mono { 3 } else { 4 };
    let predelay = (rate as usize / 2 + 2).max(258) * std::mem::size_of::<StereoFrame>();
    Ok(SpatialMemory {
        resident: spectra + predelay + 128 * 1024,
        transient: transient + 2 * (source_frames + resampled) * std::mem::size_of::<StereoFrame>(),
    })
}

fn effective_ir_rate(rate: u32, size: f32) -> u32 {
    (rate as f64 * f64::from(finite(size, 1.0).clamp(0.5, 2.0))).round() as u32
}

fn trimmed_ir_frames(frames: usize, trim: f32) -> usize {
    (frames as f32 * finite(trim, 1.0).clamp(0.1, 1.0)).ceil() as usize
}

pub(crate) fn convolution_workload_bound(
    source: IrSource<'_>,
    rate: u32,
    size: f32,
    trim: f32,
) -> u64 {
    let frames = match source {
        IrSource::Factory(kind) => factory_ir_frames(kind, effective_ir_rate(rate, size)),
        // A custom WAV could be replaced between inspection and preparation.
        // Budget its maximum accepted length before changing the live graph.
        IrSource::Wav(_) => MAX_IR_FRAMES,
    };
    trimmed_ir_frames(frames, trim) as u64
}

fn factory_ir_frames(kind: FactoryIr, effective_rate: u32) -> usize {
    let seconds = match kind {
        FactoryIr::Room => 0.46_f32,
        FactoryIr::Chamber => 0.85,
        FactoryIr::Plate => 1.45,
        FactoryIr::Hall => 2.45,
        FactoryIr::Spring => 0.96,
    };
    ((seconds * effective_rate.max(1) as f32).ceil() as usize).clamp(1, MAX_IR_FRAMES)
}

fn checked_wav_frames(
    spec: hound::WavSpec,
    source_frames: u32,
    effective_rate: u32,
) -> Result<usize, IrError> {
    if !(1..=2).contains(&spec.channels) || !(8_000..=192_000).contains(&spec.sample_rate) {
        return Err(IrError::UnsupportedWav);
    }
    if source_frames > MAX_IR_SOURCE_FRAMES {
        return Err(IrError::SourceTooLong {
            frames: source_frames,
        });
    }
    let frames = (u64::from(source_frames) * u64::from(effective_rate))
        .div_ceil(u64::from(spec.sample_rate));
    if frames > MAX_IR_FRAMES as u64 {
        return Err(IrError::TooLong { frames });
    }
    Ok(frames as usize)
}

impl PreparedIr {
    pub fn load(source: IrSource<'_>, rate: u32, size: f32, trim: f32) -> Result<Self, IrError> {
        let effective_rate = effective_ir_rate(rate, size);
        let (mut frames, mono) = match source {
            IrSource::Factory(kind) => (factory_ir(kind, effective_rate), false),
            IrSource::Wav(path) => load_wav(path, effective_rate)?,
        };
        let len = trimmed_ir_frames(frames.len(), trim);
        if len < frames.len() {
            frames.truncate(len);
            let fade = len.saturating_sub(1).min((rate / 200).max(1) as usize);
            for (index, frame) in frames[len - fade..].iter_mut().enumerate() {
                *frame = frame.scaled(1.0 - (index + 1) as f32 / fade as f32);
            }
        }
        let mut energy = [0.0_f64; 2];
        for frame in &frames {
            if !frame.left.is_finite() || !frame.right.is_finite() {
                return Err(IrError::InvalidSample);
            }
            energy[0] += f64::from(frame.left).powi(2);
            energy[1] += f64::from(frame.right).powi(2);
        }
        let max_energy = energy[0].max(energy[1]);
        if max_energy <= f64::EPSILON {
            return Err(IrError::Empty);
        }
        let normalization = max_energy.sqrt().recip() as f32;
        for frame in &mut frames {
            *frame = frame.scaled(normalization);
        }
        Ok(Self { frames, mono })
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

fn load_wav(path: &Path, effective_rate: u32) -> Result<(Vec<StereoFrame>, bool), IrError> {
    let mut wav =
        hound::WavReader::open(path).map_err(|error| IrError::Decode(error.to_string()))?;
    let spec = wav.spec();
    let source_frames = wav.duration();
    checked_wav_frames(spec, source_frames, effective_rate)?;
    let mono = spec.channels == 1;
    let read = |sample: Result<f32, hound::Error>| {
        sample.map_err(|error| IrError::Decode(error.to_string()))
    };
    let mut raw = Vec::with_capacity(source_frames as usize);
    fn unpack(
        mut samples: impl Iterator<Item = Result<f32, IrError>>,
        raw: &mut Vec<StereoFrame>,
        mono: bool,
    ) -> Result<(), IrError> {
        while let Some(left) = samples.next() {
            let left = left?;
            let right = if mono {
                left
            } else {
                samples.next().ok_or(IrError::UnsupportedWav)??
            };
            if !left.is_finite() || !right.is_finite() {
                return Err(IrError::InvalidSample);
            }
            raw.push(StereoFrame { left, right });
        }
        Ok(())
    }
    match spec.sample_format {
        hound::SampleFormat::Float => unpack(wav.samples::<f32>().map(read), &mut raw, mono)?,
        hound::SampleFormat::Int => {
            let divisor = (1_u64 << spec.bits_per_sample.saturating_sub(1).min(31)) as f32;
            unpack(
                wav.samples::<i32>()
                    .map(|sample| read(sample.map(|value| value as f32 / divisor))),
                &mut raw,
                mono,
            )?;
        }
    }
    let output = resample_band_limited(&raw, spec.sample_rate, effective_rate)
        .map_err(|error| IrError::Decode(error.to_string()))?;
    Ok((output, mono))
}

/// Deterministic factory IR recipes. Short reflected taps feed a diffuse,
/// exponentially decaying seeded stereo noise tail. The spring uses
/// dispersive descending chirps in evenly spaced returns.
fn factory_ir(kind: FactoryIr, effective_rate: u32) -> Vec<StereoFrame> {
    let (onset, color, taps, mut seed): (f32, f32, &[(f32, f32)], u32) = match kind {
        FactoryIr::Room => (
            0.009,
            0.48,
            &[(0.004, 0.6), (0.011, -0.5), (0.021, 0.35)],
            0x9186_3af1,
        ),
        FactoryIr::Chamber => (
            0.016,
            0.35,
            &[(0.008, 0.55), (0.021, 0.5), (0.033, -0.33)],
            0x13d2_aaef,
        ),
        FactoryIr::Plate => (
            0.004,
            0.65,
            &[(0.002, 0.4), (0.009, -0.24), (0.015, 0.17)],
            0x27ec_9b6b,
        ),
        FactoryIr::Hall => (
            0.061,
            0.24,
            &[(0.018, 0.52), (0.036, 0.34), (0.052, -0.31)],
            0x9acc_278d,
        ),
        FactoryIr::Spring => (
            0.031,
            0.68,
            &[(0.006, -0.3), (0.037, 0.4), (0.067, -0.26)],
            0x4251_b81b,
        ),
    };
    let rate = effective_rate.max(1) as f32;
    let len = factory_ir_frames(kind, effective_rate);
    let mut left = 0.0;
    let mut right = 0.0;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 8) as f32 / 8_388_608.0 - 1.0
    };
    let mut frames: Vec<_> = (0..len)
        .map(|index| {
            let time = index as f32 / rate;
            let density = (time / onset).clamp(0.0, 1.0);
            let level = (-7.0 * index as f32 / len as f32).exp() * density * 0.065;
            left += color * (noise() - left);
            right += color * (noise() - right);
            let spring = if kind == FactoryIr::Spring {
                let t = time % 0.032;
                (std::f32::consts::TAU * (3200.0 * t - 35_000.0 * t * t)).sin() * (-90.0 * t).exp()
            } else {
                0.0
            };
            StereoFrame {
                left: level * (left + spring * 2.0),
                right: level * (right + spring),
            }
        })
        .collect();
    frames[0] = StereoFrame {
        left: 0.15,
        right: 0.15,
    };
    for &(time, gain) in taps {
        let at = (time * rate).round() as usize;
        if let Some(frame) = frames.get_mut(at) {
            frame.left += gain;
        }
        if let Some(frame) = frames.get_mut(at + (0.0017 * rate).round() as usize) {
            frame.right += gain * 0.82;
        }
    }
    frames
}

#[derive(Clone, Copy)]
pub enum ReverbControl {
    Mix,
    Damping,
    Width,
    Predelay,
    Decay,
}

pub struct ConvolutionReverb {
    left: Convolution,
    right: Convolution,
    frames: usize,
    rate: u32,
    delay: Predelay,
    damping_state: StereoFrame,
    mix: AutomatedLinear,
    damping: AutomatedLinear,
    width: AutomatedLinear,
    predelay: AutomatedLinear,
}

impl fmt::Debug for ConvolutionReverb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConvolutionReverb")
            .field("frames", &self.frames)
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}

impl ConvolutionReverb {
    pub fn new(ir: &PreparedIr, rate: u32, controls: ConvolutionControls) -> Self {
        let _shared = crate::process::shared_scope();
        let left_samples: Vec<_> = ir.frames.iter().map(|frame| frame.left).collect();
        let right_samples: Vec<_> = ir.frames.iter().map(|frame| frame.right).collect();
        let left = Convolution::new(&left_samples);
        let mut right = Convolution::new(&right_samples);
        if ir.mono {
            right.share_coefficients_with(&left);
        }
        let rate = rate.max(1);
        let max_delay = (MAX_PREDELAY_MS * rate as f32 / 1000.0).ceil() as usize + 2;
        let defaults = ConvolutionControls::default();
        Self {
            left,
            right,
            frames: ir.frames.len(),
            rate,
            delay: Predelay::new(max_delay),
            damping_state: StereoFrame::ZERO,
            mix: AutomatedLinear::new(finite(controls.mix, defaults.mix).clamp(0.0, 1.0)),
            damping: AutomatedLinear::new(
                finite(controls.damping, defaults.damping).clamp(0.0, 1.0),
            ),
            width: AutomatedLinear::new(finite(controls.width, defaults.width).clamp(0.0, 2.0)),
            predelay: AutomatedLinear::new(
                finite(controls.predelay_ms, defaults.predelay_ms).clamp(0.0, MAX_PREDELAY_MS),
            ),
        }
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn tail_frames(&self) -> u64 {
        // Max automatable predelay plus one-pole decay to a negligible level.
        self.frames as u64 + u64::from(self.rate) * 55 / 100
    }

    pub fn set_control(
        &mut self,
        control: ReverbControl,
        value: f32,
        frames: u32,
        automation: bool,
    ) {
        let (target, min, max) = match control {
            ReverbControl::Mix => (&mut self.mix, 0.0, 1.0),
            ReverbControl::Damping => (&mut self.damping, 0.0, 1.0),
            ReverbControl::Width => (&mut self.width, 0.0, 2.0),
            ReverbControl::Predelay => (&mut self.predelay, 0.0, MAX_PREDELAY_MS),
            ReverbControl::Decay => return,
        };
        let value = finite(value, min).clamp(min, max);
        if automation {
            target.automate(value, frames);
        } else {
            target.set_manual(value, frames);
        }
    }

    pub fn clear_automation(&mut self) {
        self.mix.clear((self.rate / 100).max(1));
        self.damping.clear((self.rate / 100).max(1));
        self.width.clear((self.rate / 100).max(1));
        self.predelay.clear((self.rate / 100).max(1));
    }

    pub fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
        self.delay.reset();
        self.damping_state = StereoFrame::ZERO;
    }

    pub fn adopt(&mut self, old: &mut Self) -> bool {
        if self.rate != old.rate
            || !self.left.same_impulse(&old.left)
            || !self.right.same_impulse(&old.right)
        {
            return false;
        }
        if self.left.adopt(&mut old.left) && self.right.adopt(&mut old.right) {
            self.damping_state = old.damping_state;
            self.mix.copy_manual_from(&old.mix);
            self.damping.copy_manual_from(&old.damping);
            self.width.copy_manual_from(&old.width);
            self.predelay.copy_manual_from(&old.predelay);
            self.delay.adopt(&mut old.delay);
            true
        } else {
            false
        }
    }

    pub fn finish_overlap(&mut self, old: &mut Self) {
        self.left.finish_overlap(&mut old.left);
        self.right.finish_overlap(&mut old.right);
        self.delay.finish_overlap(&mut old.delay);
    }

    pub fn process(&mut self, input: StereoFrame) -> StereoFrame {
        let delay = self.predelay.next() * self.rate as f32 / 1000.0;
        let delayed = self.delay.process(input, delay);
        let left = self.left.frame(delayed.left);
        let right = self.right.frame(delayed.right);
        let damp = self.damping.next();
        let coefficient = 1.0 - damp * (1.0 - 2500.0 / self.rate.max(2500) as f32);
        self.damping_state.left =
            flush(self.damping_state.left + coefficient * (left - self.damping_state.left));
        self.damping_state.right =
            flush(self.damping_state.right + coefficient * (right - self.damping_state.right));
        let mid = 0.5 * (self.damping_state.left + self.damping_state.right);
        let side = 0.5 * (self.damping_state.left - self.damping_state.right) * self.width.next();
        mix(
            input,
            StereoFrame {
                left: mid + side,
                right: mid - side,
            },
            self.mix.next(),
        )
    }
}

pub(super) fn mix(dry: StereoFrame, wet: StereoFrame, amount: f32) -> StereoFrame {
    if amount == 0.0 {
        return dry;
    }
    StereoFrame {
        left: dry.left * (1.0 - amount) + wet.left * amount,
        right: dry.right * (1.0 - amount) + wet.right * amount,
    }
}

pub(super) fn flush(value: f32) -> f32 {
    if value.abs() >= 1e-20 && value.is_finite() {
        value
    } else {
        0.0
    }
}

pub(super) fn finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_no_alloc::assert_no_alloc;
    use std::fs;

    #[test]
    fn custom_wav_is_bounded_after_size_and_preserved_on_rejection() {
        let path = std::env::temp_dir().join(format!("rusty-380-ir-{}.wav", std::process::id()));
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(30_000_i16).unwrap();
        for _ in 1..96_001 {
            writer.write_sample(0_i16).unwrap();
        }
        writer.finalize().unwrap();
        let data = fs::read(&path).unwrap();
        let loaded = PreparedIr::load(IrSource::Wav(&path), 48_000, 1.0, 0.1).unwrap();
        assert_eq!(loaded.len(), 9601);
        assert!(loaded.mono);
        let error = PreparedIr::load(IrSource::Wav(&path), 48_000, 2.0, 1.0).unwrap_err();
        assert_eq!(error, IrError::TooLong { frames: 192_002 });
        assert_eq!(data, fs::read(&path).unwrap());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn convolution_dry_mix_and_effect_predelay_are_exact() {
        let ir = PreparedIr {
            frames: vec![StereoFrame {
                left: 1.0,
                right: 1.0,
            }],
            mono: true,
        };
        let mut reverb = ConvolutionReverb::new(
            &ir,
            48_000,
            ConvolutionControls {
                mix: 1.0,
                damping: 0.0,
                width: 1.0,
                predelay_ms: 3.0,
            },
        );
        let impulse = StereoFrame {
            left: 0.5,
            right: -0.5,
        };
        assert_no_alloc(|| {
            assert_eq!(reverb.process(impulse), StereoFrame::ZERO);
            for _ in 1..144 {
                assert_eq!(reverb.process(StereoFrame::ZERO), StereoFrame::ZERO);
            }
            assert_eq!(reverb.process(StereoFrame::ZERO), impulse);
            reverb.set_control(ReverbControl::Mix, 0.0, 0, true);
            assert_eq!(reverb.process(impulse), impulse);
        });
    }

    #[test]
    fn generated_factory_responses_are_distinct_reproducible_and_bounded() {
        let mut previous = Vec::new();
        for recipe in [
            FactoryIr::Room,
            FactoryIr::Chamber,
            FactoryIr::Plate,
            FactoryIr::Hall,
            FactoryIr::Spring,
        ] {
            let first = PreparedIr::load(IrSource::Factory(recipe), 192_000, 2.0, 1.0).unwrap();
            let repeated = PreparedIr::load(IrSource::Factory(recipe), 192_000, 2.0, 1.0).unwrap();
            assert!(first.len() <= MAX_IR_FRAMES);
            assert_eq!(first.frames, repeated.frames);
            assert_ne!(previous, first.frames);
            previous = first.frames;
        }
    }
    #[test]
    fn nonfinite_reverb_controls_cannot_poison_convolution_output() {
        let ir = PreparedIr::load(IrSource::Factory(FactoryIr::Room), 48_000, 1.0, 1.0).unwrap();
        let mut actual = ConvolutionReverb::new(
            &ir,
            48_000,
            ConvolutionControls {
                mix: f32::NAN,
                damping: f32::INFINITY,
                width: f32::NAN,
                predelay_ms: f32::NEG_INFINITY,
            },
        );
        let mut expected = ConvolutionReverb::new(&ir, 48_000, ConvolutionControls::default());
        assert_no_alloc(|| {
            for i in 0..1000 {
                let x = if i == 0 {
                    StereoFrame {
                        left: 0.7,
                        right: -0.5,
                    }
                } else {
                    StereoFrame::ZERO
                };
                assert_eq!(actual.process(x), expected.process(x));
            }
        });
    }
    #[test]
    fn wav_source_frame_budget_is_checked_before_low_rate_decode() {
        let path =
            std::env::temp_dir().join(format!("rusty-380-source-cap-{}.wav", std::process::id()));
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 192_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..=MAX_IR_SOURCE_FRAMES {
            writer.write_sample(0_i16).unwrap();
        }
        writer.finalize().unwrap();
        assert_eq!(
            PreparedIr::load(IrSource::Wav(&path), 8_000, 0.5, 1.0).unwrap_err(),
            IrError::SourceTooLong {
                frames: MAX_IR_SOURCE_FRAMES + 1
            },
        );
        fs::remove_file(path).unwrap();
    }
}
