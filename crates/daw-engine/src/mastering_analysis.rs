// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline streaming measurement for guided mastering. Runs over blocks of a
//! disposable offline mix (never the live graph) with per-block cancellation
//! and bounded memory. Silence never counts as tonal evidence.

use std::sync::atomic::{AtomicBool, Ordering};

use daw_core::mastering_assist::Measurements;

use crate::graph::StereoFrame;
use crate::loudness::{LiveLoudness, LoudnessMeter, TruePeakMeter};

const WINDOW_SECONDS: f64 = 0.4;
pub const AUDITION_SECONDS: u64 = 8;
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
/// Keep scalar summaries per 100 ms hop and per tonal window, never the
/// complete rendered audio. The peak resampler has fixed-size buffers.
pub struct MeasurePass {
    sample_rate: u32,
    song_frames: u64,
    region: bool,
    loudness: LoudnessMeter,
    rolling: LiveLoudness,
    hop_len: usize,
    hop_filled: usize,
    hop_power: [f64; 4],
    crest_blocks: Vec<(f64, f64)>,
    short_values: Vec<f64>,
    window_len: usize,
    window_filled: usize,
    current: Window,
    windows: Vec<Window>,
    lp_low: [OnePole; 2],
    lp_high: [OnePole; 2],
    peaks: TruePeakMeter,
    previous: [f32; 2],
    run: [u32; 2],
    clipped_runs: u32,
    candidate_runs: Vec<(u64, u64)>,
    reduction_frames: u64,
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
            rolling: LiveLoudness::new(sample_rate),
            hop_len: ((rate * 0.1).round() as usize).max(1),
            hop_filled: 0,
            hop_power: [0.0; 4],
            crest_blocks: Vec::new(),
            short_values: Vec::new(),
            window_len: ((rate * WINDOW_SECONDS) as usize).max(1),
            window_filled: 0,
            current: Window::default(),
            windows: Vec::new(),
            lp_low: std::array::from_fn(|_| OnePole::new(200.0, sample_rate)),
            lp_high: std::array::from_fn(|_| OnePole::new(4_000.0, sample_rate)),
            peaks: TruePeakMeter::new(sample_rate.max(1)),
            previous: [0.0; 2],
            run: [0; 2],
            clipped_runs: 0,
            candidate_runs: Vec::new(),
            reduction_frames: 0,
            frames: 0,
        }
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Only the inserted modules can cause candidate back-off. Keep each
    /// run separate so alternating processors cannot fake a sustained event.
    pub fn monitor_candidate(&mut self, ids: Vec<u64>, graph: &mut crate::AudioGraph) {
        for &id in &ids {
            graph.trace_master_reduction(id);
        }
        self.candidate_runs = ids.into_iter().map(|id| (id, 0)).collect();
        self.reduction_frames = 0;
    }

    /// Count consecutive attenuated frames, including releases inside a block.
    /// A synthetic gap interrupts the run. Empty preroll has no duration.
    pub fn push_rendered(
        &mut self,
        chunk: &[f32],
        graph: Option<&crate::AudioGraph>,
    ) -> Result<(), String> {
        if chunk.is_empty() {
            return Ok(());
        }
        for (uid, run) in &mut self.candidate_runs {
            if let Some(graph) = graph {
                graph
                    .master_reduction_trace(*uid)
                    .ok_or_else(|| "candidate gain reduction could not be measured".to_string())?
                    .count_tail(chunk.len() / 2, run, &mut self.reduction_frames)?;
            } else {
                *run = 0;
            }
        }
        // MF02 receives the raw chunk so its validity tap can count broken
        // samples. Keep those values out of the musical meters, which expect
        // finite audio and would otherwise poison every later statistic.
        if chunk.iter().all(|sample| sample.is_finite()) {
            self.push(chunk);
        } else {
            let sanitized = chunk
                .iter()
                .map(|&sample| if sample.is_finite() { sample } else { 0.0 })
                .collect::<Vec<_>>();
            self.push(&sanitized);
        }
        Ok(())
    }

    /// Feed interleaved stereo samples.
    pub fn push(&mut self, chunk: &[f32]) {
        self.loudness.push(chunk);
        for frame in chunk.chunks_exact(2) {
            let (l, r) = (frame[0], frame[1]);
            for (ch, &s) in frame.iter().enumerate() {
                let a = s.abs();
                // Over-range float audio may still have an intact shape.
                // Count a run only on a same-polarity flat top near full scale.
                if a >= CLIP_LEVEL {
                    let previous = self.previous[ch];
                    if (s - previous).abs() <= 1e-6 {
                        if self.run[ch] < 3 {
                            self.run[ch] += 1;
                            if self.run[ch] == 3 {
                                self.clipped_runs = self.clipped_runs.saturating_add(1);
                            }
                        }
                    } else {
                        self.run[ch] = 1;
                    }
                } else {
                    self.run[ch] = 0;
                }
                self.previous[ch] = s;
            }
            self.peaks.push(&[StereoFrame { left: l, right: r }]);
            let w = &mut self.current;
            let power = f64::from(l * l + r * r) * 0.5;
            w.power += power;
            // Keep each channel's band energy even when the stereo sum cancels.
            for (ch, &sample) in frame.iter().enumerate() {
                let low = self.lp_low[ch].low(sample);
                let below_high = self.lp_high[ch].low(sample);
                let (mid, high) = (below_high - low, sample - below_high);
                w.low += f64::from(low * low) * 0.5;
                w.mid += f64::from(mid * mid) * 0.5;
                w.high += f64::from(high * high) * 0.5;
            }
            w.lr += f64::from(l * r);
            w.ll += f64::from(l * l);
            w.rr += f64::from(r * r);
            self.window_filled += 1;
            if self.window_filled == self.window_len {
                self.windows.push(std::mem::take(&mut self.current));
                self.window_filled = 0;
            }
            self.rolling.push_frame(l, r);
            self.hop_power[3] += power;
            self.hop_filled += 1;
            if self.hop_filled == self.hop_len {
                let snapshot = self.rolling.snapshot();
                if let Some(level) = snapshot.short_term {
                    self.short_values.push(f64::from(level));
                }
                // Pair the rolling K-weighted 400 ms gate with the raw stereo
                // power of those same four hops. RMS itself is unweighted.
                if let Some(level) = snapshot
                    .momentary
                    .filter(|v| f64::from(*v) > ABSOLUTE_GATE_DB)
                {
                    let weighted = 10_f64.powf((f64::from(level) + 0.691) / 10.0);
                    let raw = self.hop_power.iter().sum::<f64>() / (4 * self.hop_len) as f64;
                    self.crest_blocks.push((weighted, raw));
                }
                self.hop_power.rotate_left(1);
                self.hop_power[3] = 0.0;
                self.hop_filled = 0;
            }
            self.frames += 1;
        }
    }

    /// Prefer the excerpt with the most meaningful windows. One isolated
    /// transient should not outrank a whole passage. Ties keep the earlier one.
    fn audition_offset(&self, loudest: f64) -> u64 {
        let span = u64::from(self.sample_rate) * AUDITION_SECONDS;
        if self.frames <= span || !loudest.is_finite() {
            return 0;
        }
        let count = (span / self.window_len as u64).max(1) as usize;
        let gate_db = (loudest - TONAL_BELOW_LOUDEST_DB).max(ABSOLUTE_GATE_DB);
        let gate = self.window_len as f64 * 10_f64.powf(gate_db / 10.0);
        let mut best = 0;
        let mut offset = 0;
        for (index, excerpt) in self.windows.windows(count).enumerate() {
            let score = excerpt.iter().filter(|w| w.power >= gate).count();
            if score > best {
                best = score;
                offset = index as u64 * self.window_len as u64;
            }
        }
        offset.min(self.frames - span)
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
        for (w, level) in &levels {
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
        let audition_offset = self.audition_offset(loudest);
        let (true_peak, sample_peak) = self.peaks.peaks();
        let peak_db = db(sample_peak);
        // Same relative gate as integrated loudness, ten dB below mean power.
        let relative = self.crest_blocks.iter().map(|b| b.0).sum::<f64>()
            / self.crest_blocks.len().max(1) as f64
            * 0.1;
        let (count, sum) = self
            .crest_blocks
            .iter()
            .filter(|(weighted, _)| *weighted > relative)
            .fold((0_u64, 0.0), |(n, sum), (_, raw)| (n + 1, sum + raw));
        let crest_db = if count > 0 {
            let rms_db = (10.0 * (sum / count as f64).max(1e-20).log10()) as f32;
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
            true_peak_dbfs: db(true_peak),
            crest_db,
            clipped_runs: self.clipped_runs,
            reduction_frames: self.reduction_frames,
            audition_offset,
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
#[path = "mastering_analysis_tests.rs"]
mod tests;
