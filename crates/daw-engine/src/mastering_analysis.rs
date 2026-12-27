// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline streaming measurement for guided mastering. Runs over blocks of a
//! disposable offline mix (never the live graph) with per-block cancellation
//! and bounded memory. Silence never counts as tonal evidence.

use std::sync::atomic::{AtomicBool, Ordering};

use daw_core::mastering_assist::Measurements;

use crate::loudness::LoudnessMeter;

const WINDOW_SECONDS: f64 = 0.4;
const SHORT_TERM_SECONDS: f64 = 3.0;
const ABSOLUTE_GATE_DB: f64 = -70.0;
const TONAL_BELOW_LOUDEST_DB: f64 = 20.0;
const CLIP_LEVEL: f32 = 0.999;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

#[derive(Clone, Copy, Default)]
struct Window {
    power: f64,
    low: f64,
    mid: f64,
    high: f64,
    lr: f64,
    ll: f64,
    rr: f64,
}

struct OnePole {
    coeff: f32,
    state: f32,
}

impl OnePole {
    fn new(cutoff: f32, rate: u32) -> Self {
        let coeff = (-2.0 * std::f32::consts::PI * cutoff / rate.max(1) as f32).exp();
        Self { coeff, state: 0.0 }
    }

    fn low(&mut self, x: f32) -> f32 {
        self.state = x + (self.state - x) * self.coeff;
        self.state
    }
}

fn catmull(p: &[f32; 4], t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * (2.0 * p[1]
        + (p[2] - p[0]) * t
        + (2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3]) * t2
        + (3.0 * p[1] - p[0] - 3.0 * p[2] + p[3]) * t3)
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-10).log10()
}

fn ratio_db(a: f64, b: f64) -> f32 {
    (10.0 * (a.max(1e-20) / b.max(1e-20)).log10()) as f32
}

fn percentile(sorted: &[f64], q: f64) -> Option<f32> {
    if sorted.is_empty() {
        return None;
    }
    Some(sorted[((sorted.len() - 1) as f64 * q).round() as usize] as f32)
}

/// Streaming measurement pass over interleaved stereo blocks.
///
/// Memory scales with song length only through one small summary per
/// three-second window and one value per short-term span (tens of bytes each,
/// roughly a few kilobytes per hour). Raw audio is never retained, so peak
/// memory does not grow with the number of rendered blocks.
pub struct MeasurePass {
    sample_rate: u32,
    song_frames: u64,
    region: bool,
    loudness: LoudnessMeter,
    short: LoudnessMeter,
    short_len: usize,
    short_filled: usize,
    short_values: Vec<f64>,
    window_len: usize,
    window_filled: usize,
    current: Window,
    windows: Vec<Window>,
    lp_low: OnePole,
    lp_high: OnePole,
    sample_peak: f32,
    true_peak: f32,
    hist: [[f32; 4]; 2],
    run: [u32; 2],
    clipped_runs: u32,
    frames: u64,
}

impl MeasurePass {
    pub fn new(sample_rate: u32, song_frames: u64, region: bool) -> Self {
        let rate = f64::from(sample_rate.max(1));
        Self {
            sample_rate,
            song_frames,
            region,
            loudness: LoudnessMeter::new(sample_rate),
            short: LoudnessMeter::new(sample_rate),
            short_len: ((rate * SHORT_TERM_SECONDS) as usize).max(1),
            short_filled: 0,
            short_values: Vec::new(),
            window_len: ((rate * WINDOW_SECONDS) as usize).max(1),
            window_filled: 0,
            current: Window::default(),
            windows: Vec::new(),
            lp_low: OnePole::new(200.0, sample_rate),
            lp_high: OnePole::new(4_000.0, sample_rate),
            sample_peak: 0.0,
            true_peak: 0.0,
            hist: [[0.0; 4]; 2],
            run: [0; 2],
            clipped_runs: 0,
            frames: 0,
        }
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Feed interleaved stereo samples.
    pub fn push(&mut self, chunk: &[f32]) {
        self.loudness.push(chunk);
        for frame in chunk.chunks_exact(2) {
            let (l, r) = (frame[0], frame[1]);
            for (ch, &s) in frame.iter().enumerate() {
                let a = s.abs();
                self.sample_peak = self.sample_peak.max(a);
                if a >= CLIP_LEVEL {
                    self.run[ch] += 1;
                    if self.run[ch] == 3 {
                        self.clipped_runs += 1;
                    }
                } else {
                    self.run[ch] = 0;
                }
                let h = {
                    let h = &mut self.hist[ch];
                    h.rotate_left(1);
                    h[3] = s;
                    *h
                };
                for t in [0.25_f32, 0.5, 0.75] {
                    self.true_peak = self.true_peak.max(catmull(&h, t).abs());
                }
            }
            let m = 0.5 * (l + r);
            let low = self.lp_low.low(m);
            let below_high = self.lp_high.low(m);
            let (mid, high) = (below_high - low, m - below_high);
            let w = &mut self.current;
            w.power += f64::from(l * l + r * r) * 0.5;
            w.low += f64::from(low * low);
            w.mid += f64::from(mid * mid);
            w.high += f64::from(high * high);
            w.lr += f64::from(l * r);
            w.ll += f64::from(l * l);
            w.rr += f64::from(r * r);
            self.window_filled += 1;
            if self.window_filled == self.window_len {
                self.windows.push(std::mem::take(&mut self.current));
                self.window_filled = 0;
            }
            self.short.push(frame);
            self.short_filled += 1;
            if self.short_filled == self.short_len {
                if let Some(v) = self.short.integrated_lufs() {
                    self.short_values.push(v);
                }
                self.short = LoudnessMeter::new(self.sample_rate);
                self.short_filled = 0;
            }
            self.frames += 1;
        }
    }

    /// Finish the pass. Silent windows are excluded from tonal, stereo and
    /// crest statistics; too little material yields `integrated_lufs: None`.
    pub fn finish(mut self) -> Measurements {
        let len = self.window_len as f64;
        let levels: Vec<(Window, f64)> = self
            .windows
            .iter()
            .map(|w| (*w, 10.0 * (w.power / len).max(1e-20).log10()))
            .filter(|(_, level)| *level > ABSOLUTE_GATE_DB)
            .collect();
        let loudest = levels
            .iter()
            .map(|(_, l)| *l)
            .fold(f64::NEG_INFINITY, f64::max);
        let mut tonal = Window::default();
        let mut tonal_windows = 0_u32;
        let mut gated_power = 0.0;
        for (w, level) in &levels {
            gated_power += w.power / len;
            if *level >= loudest - TONAL_BELOW_LOUDEST_DB {
                tonal_windows += 1;
                tonal.low += w.low;
                tonal.mid += w.mid;
                tonal.high += w.high;
                tonal.lr += w.lr;
                tonal.ll += w.ll;
                tonal.rr += w.rr;
            }
        }
        let gated_windows = levels.len() as u32;
        let peak_db = db(self.sample_peak);
        let crest_db = if gated_windows > 0 {
            let rms_db =
                (10.0 * (gated_power / f64::from(gated_windows)).max(1e-20).log10()) as f32;
            (peak_db - rms_db).max(0.0)
        } else {
            0.0
        };
        let (low_minus_mid_db, high_minus_mid_db, correlation) = if tonal_windows > 0 {
            let denom = (tonal.ll * tonal.rr).sqrt();
            let corr = if denom > 1e-20 {
                (tonal.lr / denom) as f32
            } else {
                0.0
            };
            (
                ratio_db(tonal.low, tonal.mid),
                ratio_db(tonal.high, tonal.mid),
                corr.clamp(-1.0, 1.0),
            )
        } else {
            (0.0, 0.0, 0.0)
        };
        self.short_values
            .retain(|v| v.is_finite() && *v > ABSOLUTE_GATE_DB);
        self.short_values.sort_by(f64::total_cmp);
        let integrated = self.loudness.integrated_lufs().filter(|v| v.is_finite());
        Measurements {
            sample_rate: self.sample_rate,
            analysed_frames: self.frames,
            song_frames: self.song_frames.max(self.frames),
            region: self.region,
            integrated_lufs: if gated_windows > 0 { integrated } else { None },
            short_term_high_lufs: percentile(&self.short_values, 0.95),
            short_term_low_lufs: percentile(&self.short_values, 0.10),
            sample_peak_dbfs: peak_db,
            true_peak_dbfs: db(self.true_peak.max(self.sample_peak)),
            crest_db,
            clipped_runs: self.clipped_runs,
            low_minus_mid_db,
            high_minus_mid_db,
            correlation,
            gated_windows,
            tonal_windows,
        }
    }
}

/// Measure a sequence of interleaved stereo blocks from an offline render.
/// Cancellation is checked before every block; a cancelled run returns
/// `Err(Cancelled)` and no partial result.
pub fn measure_blocks<'a, I>(
    blocks: I,
    sample_rate: u32,
    song_frames: u64,
    region: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<Measurements, Cancelled>
where
    I: IntoIterator<Item = &'a [f32]>,
{
    let mut pass = MeasurePass::new(sample_rate, song_frames, region);
    for block in blocks {
        if cancel.load(Ordering::Relaxed) {
            return Err(Cancelled);
        }
        pass.push(block);
        let fraction = if song_frames == 0 {
            1.0
        } else {
            (pass.frames() as f64 / song_frames as f64).min(1.0) as f32
        };
        progress(fraction);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled);
    }
    Ok(pass.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::mastering_assist::{MasterContext, SuggestionKind, analyse, match_trims_db};

    const RATE: u32 = 48_000;

    fn tones(seconds: f64, parts: &[(f64, f32)]) -> Vec<f32> {
        let frames = (seconds * f64::from(RATE)) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f64 / f64::from(RATE);
            let s: f32 = parts
                .iter()
                .map(|(f, a)| *a * (2.0 * std::f64::consts::PI * f * t).sin() as f32)
                .sum();
            out.push(s);
            out.push(s);
        }
        out
    }

    fn measure(samples: &[f32], cancel: &AtomicBool) -> Result<Measurements, Cancelled> {
        let frames = (samples.len() / 2) as u64;
        measure_blocks(
            samples.chunks(4096),
            RATE,
            frames,
            false,
            cancel,
            &mut |_| {},
        )
    }

    #[test]
    fn adv_q39_engine_silence_is_never_tonal_evidence() {
        let silent = vec![0.0_f32; RATE as usize * 2 * 10];
        let m = measure(&silent, &AtomicBool::new(false)).expect("not cancelled");
        assert_eq!(m.integrated_lufs, None);
        assert_eq!(m.gated_windows, 0);
        assert_eq!(m.tonal_windows, 0);
        let proposal = analyse(&m, MasterContext::default());
        assert!(proposal.untouched_only());
        assert!(proposal.suggestions.is_empty());
    }

    #[test]
    fn adv_q39_engine_cancel_mid_run_returns_no_result_and_retry_succeeds() {
        let mix = tones(12.0, &[(440.0, 0.3)]);
        let cancel = AtomicBool::new(false);
        let mut calls = 0_u32;
        let frames = (mix.len() / 2) as u64;
        let result = measure_blocks(mix.chunks(4096), RATE, frames, false, &cancel, &mut |_| {
            calls += 1;
            if calls == 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(result, Err(Cancelled));
        assert_eq!(calls, 3);
        cancel.store(false, Ordering::Relaxed);
        let first = measure(&mix, &cancel).expect("retry");
        let second = measure(&mix, &cancel).expect("repeat");
        assert_eq!(first, second);
        assert!(first.integrated_lufs.is_some());
        assert!((first.coverage() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn adv_q39_engine_gain_shifted_reference_matches_attenuation_only() {
        let mix = tones(12.0, &[(220.0, 0.25), (1_500.0, 0.1)]);
        let reference: Vec<f32> = mix.iter().map(|s| s * 0.5).collect();
        let cancel = AtomicBool::new(false);
        let a = measure(&mix, &cancel).expect("mix");
        let b = measure(&reference, &cancel).expect("reference");
        let (mix_trim, ref_trim) =
            match_trims_db(a.integrated_lufs.unwrap(), b.integrated_lufs.unwrap());
        assert_eq!(ref_trim, 0.0);
        assert!(mix_trim <= 0.0);
        assert!((mix_trim + 6.02).abs() < 0.02, "trim {mix_trim}");
        let matched = a.integrated_lufs.unwrap() + f64::from(mix_trim);
        assert!((matched - b.integrated_lufs.unwrap()).abs() < 0.2);
    }

    #[test]
    fn adv_q39_engine_low_heavy_mix_gets_bounded_low_suggestion() {
        let heavy = tones(20.0, &[(60.0, 0.5), (1_000.0, 0.05)]);
        let balanced = tones(20.0, &[(60.0, 0.1), (1_000.0, 0.2), (6_000.0, 0.05)]);
        let cancel = AtomicBool::new(false);
        let h = measure(&heavy, &cancel).expect("heavy");
        let b = measure(&balanced, &cancel).expect("balanced");
        assert!(h.low_minus_mid_db > b.low_minus_mid_db);
        let proposal = analyse(&h, MasterContext::default());
        assert!(
            proposal
                .suggestions
                .iter()
                .any(|s| s.kind == SuggestionKind::LowExcess)
        );
        assert!(proposal.suggestions.len() <= 3);
        let other = analyse(&b, MasterContext::default());
        assert!(
            !other
                .suggestions
                .iter()
                .any(|s| s.kind == SuggestionKind::LowExcess)
        );
    }
}
