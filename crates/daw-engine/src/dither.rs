// SPDX-License-Identifier: GPL-3.0-or-later
//! Dither and quantization for integer exports (16/24-bit), maturity 2.
//!
//! TPDF dither (two summed uniforms, 2 LSB peak-to-peak) decorrelates
//! quantization noise from the signal; optional second-order noise shaping
//! moves that noise power out of the low band where hearing is most
//! sensitive. Both run on offline export threads only.
//!
//! The generator is a fixed xorshift64* PRNG: exports are deterministic and
//! no new dependency is needed. Two exports of the same project differ only
//! by the render itself, never by the dither sequence.

/// Feedback leak of the second-order noise shaper. Below 1 the loop is
/// strictly stable and generates no idle tones at any input offset.
const SHAPE_LEAK: f32 = 0.85;

/// Dither choice for an integer export.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DitherMode {
    /// Plain re-quantization: low-level signals below half an LSB vanish.
    Truncation,
    /// TPDF dither, 2 LSB peak-to-peak: decorrelates quantization noise.
    #[default]
    Tpdf,
    /// TPDF dither with second-order noise shaping: the noise power moves
    /// into the high band where hearing is least sensitive.
    TpdfShaped,
}

/// TPDF dither and re-quantization from f32 to an integer bit depth.
#[derive(Clone, Debug)]
pub struct Dither {
    /// Quantization step in full-scale units: 2^-(bits-1).
    step: f32,
    mode: DitherMode,
    /// Feedback state: the last two quantization errors, in LSBs.
    error: [f32; 2],
    state: u64,
}

impl Dither {
    pub fn new(bits: u32, mode: DitherMode) -> Self {
        Self {
            step: 2_f32.powi(-(bits as i32 - 1)),
            mode,
            error: [0.0; 2],
            state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// Uniform in (-0.5, 0.5) LSBs.
    fn uniform(&mut self) -> f32 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let value = self.state.wrapping_mul(0x2545_F491_4F6C_DD1D);
        // Keep full precision of the u64; map to (-0.5, 0.5).
        (value >> 11) as f32 / (1_u64 << 53) as f32 - 0.5
    }

    /// One TPDF sample in LSBs: two uniforms summed, 2 LSB peak-to-peak.
    fn triangular(&mut self) -> f32 {
        self.uniform() + self.uniform()
    }

    /// Quantize one full-scale f32 sample to the target bit depth and
    /// return it still in f32, an exact multiple of the step (callers
    /// multiply by 2^(bits-1) and round to the integer type).
    ///
    /// Noise shaping is second-order error feedback with a leak
    /// (`1 - 0.85·z^-1` twice): the quantizer's own round-off of the last
    /// two samples is fed back negated, so the round-off's noise transfer
    /// has a double zero near DC and its power moves into the high band.
    /// The leak keeps the loop strictly stable and free of input-dependent
    /// idle tones; the TPDF dither itself stays flat, so decorrelation is
    /// preserved.
    pub fn quantize(&mut self, sample: f32) -> f32 {
        if !sample.is_finite() {
            return 0.0;
        }
        let lsbs = sample / self.step;
        let dither = match self.mode {
            DitherMode::Truncation => 0.0,
            DitherMode::Tpdf | DitherMode::TpdfShaped => self.triangular(),
        };
        let feedback = if self.mode == DitherMode::TpdfShaped {
            -2.0 * SHAPE_LEAK * self.error[0] + SHAPE_LEAK * SHAPE_LEAK * self.error[1]
        } else {
            0.0
        };
        let input = lsbs + dither + feedback;
        let quantized = input.round();
        self.error = [quantized - input, self.error[0]];
        quantized * self.step
    }
}

/// Scale a quantized full-scale f32 to a signed 16-bit sample, with the
/// standard [-32768, 32767] range and no further rounding error (the
/// quantizer already snapped to the step grid).
pub fn to_i16(sample: f32) -> i16 {
    (sample * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16
}

/// As [`to_i16`] for 24-bit samples.
pub fn to_i24(sample: f32) -> i32 {
    (sample * 8_388_608.0)
        .round()
        .clamp(-8_388_608.0, 8_388_607.0) as i32
}

#[cfg(test)]
mod dither_tests {
    use super::*;

    fn rms_dbfs(samples: &[f32]) -> f32 {
        let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
        20.0 * power.sqrt().log10()
    }

    fn minus_100_dbfs_sine(frames: usize) -> Vec<f32> {
        let amplitude = 10_f32.powf(-100.0 / 20.0);
        (0..frames)
            .map(|n| amplitude * (std::f32::consts::TAU * 997.0 * n as f32 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn without_dither_a_minus_100_db_sine_truncates_to_silence() {
        let mut dither = Dither::new(16, DitherMode::Truncation);
        let decoded: Vec<i16> = minus_100_dbfs_sine(9_600)
            .into_iter()
            .map(|sample| to_i16(dither.quantize(sample)))
            .collect();
        assert!(
            decoded.iter().all(|&sample| sample == 0),
            "a signal below half an LSB must vanish without dither"
        );
    }

    #[test]
    fn tpdf_dither_keeps_a_minus_100_db_sine_above_the_noise_floor_as_expected() {
        let mut dither = Dither::new(16, DitherMode::Tpdf);
        let decoded: Vec<f32> = minus_100_dbfs_sine(48_000)
            .into_iter()
            .map(|sample| dither.quantize(sample))
            .collect();
        // Expected: TPDF (1/6 LSB^2) plus quantization (1/12 LSB^2) noise
        // for a 16-bit step of 2^-15: RMS 0.5 LSB = 2^-16 = -96.3 dBFS.
        let measured = rms_dbfs(&decoded);
        assert!(
            (measured - -96.3).abs() < 1.5,
            "dithered noise floor {measured:.2} dBFS, expected -96.3 ±1.5"
        );
        assert!(measured > -105.0, "the signal must not be truncated away");
    }

    /// Power of the error sequence below 1 kHz, through a one-pole
    /// low-pass; a robust aggregate that no single idle tone can flip.
    fn low_band_power(error_lsbs: &[f32]) -> f64 {
        let coefficient = 1.0 - (-std::f64::consts::TAU * 1000.0 / 48_000.0).exp();
        let mut filtered = 0.0_f64;
        let mut power = 0.0_f64;
        for &error in error_lsbs {
            filtered += coefficient * (f64::from(error) - filtered);
            power += filtered * filtered;
        }
        power / error_lsbs.len() as f64
    }

    fn total_power(error_lsbs: &[f32]) -> f64 {
        error_lsbs
            .iter()
            .map(|&error| f64::from(error) * f64::from(error))
            .sum::<f64>()
            / error_lsbs.len() as f64
    }

    #[test]
    fn noise_shaping_moves_the_error_power_into_the_high_band() {
        let step = 2_f32.powi(-15);
        let error = |mode: DitherMode| -> Vec<f32> {
            let mut dither = Dither::new(16, mode);
            (0..48_000 * 2)
                .map(|_| {
                    // A constant 0.3 full-scale sits between grid points, so
                    // every sample carries the quantizer's error.
                    let input = 0.3_f32;
                    (dither.quantize(input) - input) / step
                })
                .collect()
        };
        let flat = error(DitherMode::Tpdf);
        let shaped = error(DitherMode::TpdfShaped);
        let flat_low = low_band_power(&flat);
        let flat_high = total_power(&flat) - flat_low;
        let shaped_low = low_band_power(&shaped);
        let shaped_high = total_power(&shaped) - shaped_low;
        assert!(
            shaped_low < flat_low * 0.9,
            "shaping must cut low-band noise (flat {flat_low:.5}, shaped {shaped_low:.5})"
        );
        assert!(
            shaped_high > flat_high * 1.5,
            "shaping must raise high-band noise (flat {flat_high:.5}, shaped {shaped_high:.5})"
        );
    }

    #[test]
    fn quantized_samples_land_exactly_on_the_step_grid() {
        let mut dither = Dither::new(16, DitherMode::Tpdf);
        for sample in [-0.5_f32, -0.123, 0.0, 0.707, 0.999] {
            let quantized = dither.quantize(sample);
            let lsbs = quantized / dither.step;
            assert!((lsbs - lsbs.round()).abs() < 1e-3, "off grid: {quantized}");
        }
        // i16/i24 conversion stays in range for extreme values.
        assert_eq!(to_i16(dither.quantize(2.0)), 32_767);
        assert_eq!(to_i16(dither.quantize(-2.0)), -32_768);
        assert_eq!(to_i24(1.0), 8_388_607);
        assert_eq!(to_i24(-1.0), -8_388_608);
    }
}
