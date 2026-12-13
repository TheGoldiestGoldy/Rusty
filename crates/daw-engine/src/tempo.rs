// SPDX-License-Identifier: GPL-3.0-or-later
//! Loop tempo from the autocorrelation of onset flux. Pure analysis for a
//! background worker, never the audio thread.
//!
//! The estimate describes the whole prepared source at its analysis rate. A
//! clip's trim and the project meter are applied when the estimate is used
//! ([`TempoEstimate::for_loop`]), so one cached analysis serves every clip of
//! the same file. Nothing here changes a clip: the result is a proposal.

use crate::graph::StereoFrame;
use crate::onset_flux::{FluxStream, OnsetFlux, onset_flux};

/// Tempo range searched, in beats per minute.
pub const MIN_BPM: f64 = 60.0;
pub const MAX_BPM: f64 = 200.0;

/// Flux below this is silence (matches transient slicing).
const SILENCE_FLUX: f32 = 1.0e-4;
/// Periodic support below this is not a tempo.
const MIN_SUPPORT: f64 = 0.2;
/// Harmonics of a period that vote for it.
const COMB_HARMONICS: usize = 4;
/// A tempo twice as fast wins when its off-beats are this well supported.
const DOUBLE_TAKEOVER: f64 = 0.95;
/// A whole-bar loop may differ from the measured tempo by this much.
const LOOP_TOLERANCE: f64 = 0.02;
/// A hit's flux must reach this share of the loudest hit to count as an onset.
const ONSET_FLOOR: f32 = 0.1;
const PEAK_RADIUS: usize = 3;

/// A related tempo and how well the source supports it (0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TempoCandidate {
    pub bpm: f64,
    pub score: f32,
}

/// Detected tempo of one analysed source.
#[derive(Clone, Debug, PartialEq)]
pub struct TempoEstimate {
    /// Sample rate of every frame position in this estimate.
    pub rate: u32,
    /// Analysis hop in frames; beat positions are good to about one hop.
    pub hop: usize,
    pub bpm: f64,
    pub period_frames: f64,
    /// Position of one beat. Every `period_frames` before and after it is a
    /// beat too. From [`estimate_tempo`] it lies in `0..period_frames`.
    pub beat_frame: f64,
    /// 0 (a guess) to 1 (every hit on one grid and no competing tempo).
    pub confidence: f32,
    /// Periodic support for `bpm` itself (0 to 1).
    pub score: f32,
    /// Half and double tempo, when they fall inside the searched range.
    pub half: Option<TempoCandidate>,
    pub double: Option<TempoCandidate>,
    /// Set by [`TempoEstimate::for_loop`] when the tempo was refined from a
    /// loop that is this many whole bars long.
    pub whole_bars: Option<u32>,
}

impl TempoEstimate {
    /// The estimate as it applies to the trimmed range `start..end` of the
    /// source in a meter of `beats_per_bar`. When the range is a whole number
    /// of bars at the measured tempo and starts on a measured beat, the tempo
    /// is taken from the length, which is exact. Otherwise it is unchanged.
    pub fn for_loop(&self, start: u64, end: u64, beats_per_bar: f64) -> Self {
        let mut out = self.clone();
        out.whole_bars = None;
        if end <= start || !(beats_per_bar.is_finite() && beats_per_bar > 0.0) {
            return out;
        }
        let length = (end - start) as f64;
        let bars = length / self.period_frames / beats_per_bar;
        let whole = bars.round();
        if whole < 1.0 || (bars - whole).abs() / whole > LOOP_TOLERANCE {
            return out;
        }
        let offset = (self.beat_frame - start as f64).rem_euclid(self.period_frames);
        if offset.min(self.period_frames - offset) > 2.0 * self.hop as f64 {
            return out;
        }
        out.period_frames = length / (whole * beats_per_bar);
        out.bpm = 60.0 * f64::from(self.rate) / out.period_frames;
        out.beat_frame = start as f64;
        out.whole_bars = Some(whole as u32);
        out
    }

    /// Beat positions inside `start..end`, in frames at the analysis rate.
    /// Positions are good to about one hop, so a beat measured just before
    /// `start` is the range's own first beat, and one just before `end`
    /// belongs to whatever follows the range.
    pub fn beat_frames(&self, start: u64, end: u64) -> Vec<u64> {
        if end <= start || !(self.period_frames.is_finite() && self.period_frames >= 1.0) {
            return Vec::new();
        }
        let slack = self.hop as f64;
        let (low, high) = (start as f64 - slack, end as f64 - slack);
        let mut index = ((low - self.beat_frame) / self.period_frames).ceil();
        let mut beats = Vec::new();
        loop {
            let frame = (self.beat_frame + index * self.period_frames).round();
            if frame >= high {
                break;
            }
            if frame >= low {
                beats.push(frame.max(start as f64) as u64);
            }
            index += 1.0;
        }
        beats.dedup();
        beats
    }

    /// Beat positions inside `start..end` (analysis rate), converted to
    /// frames at `rate`, the warp map's source-frame domain.
    pub fn beat_frames_at_rate(&self, start: u64, end: u64, rate: u32) -> Vec<u64> {
        let mut beats: Vec<u64> = self
            .beat_frames(start, end)
            .into_iter()
            .map(|frame| frame_at_rate(frame, self.rate, rate))
            .collect();
        beats.dedup();
        beats
    }
}

/// `frame` at sample rate `from`, expressed at sample rate `to`.
pub fn frame_at_rate(frame: u64, from: u32, to: u32) -> u64 {
    if from == to || from == 0 {
        return frame;
    }
    let scaled = (u128::from(frame) * u128::from(to) + u128::from(from) / 2) / u128::from(from);
    scaled.min(u128::from(u64::MAX)) as u64
}

/// Tempo of a whole decoded buffer. `None` for silence or when the source
/// has no clear pulse between [`MIN_BPM`] and [`MAX_BPM`].
pub fn detect_tempo(frames: &[StereoFrame], rate: u32) -> Option<TempoEstimate> {
    estimate_tempo(&onset_flux(frames, rate))
}

/// Tempo of a source read in bounded chunks, for streamed files.
pub fn detect_tempo_chunked<'a>(
    chunks: impl IntoIterator<Item = &'a [StereoFrame]>,
    rate: u32,
) -> Option<TempoEstimate> {
    let mut stream = FluxStream::new(rate);
    for chunk in chunks {
        stream.push(chunk);
    }
    estimate_tempo(&stream.finish())
}

/// Normalised autocorrelation of the smoothed, mean-free flux.
struct Periodicity {
    r: Vec<f64>,
}

impl Periodicity {
    fn new(flux: &[f32], peak: f32, max_lag: usize) -> Option<Self> {
        let n = flux.len();
        let scaled: Vec<f64> = flux.iter().map(|v| f64::from(*v / peak)).collect();
        let mean = scaled.iter().sum::<f64>() / n as f64;
        // A short triangular blur, so a hit that lands between two hops still
        // lines up with the next one a non-integer number of hops later.
        const KERNEL: [f64; 5] = [1.0, 2.0, 3.0, 2.0, 1.0];
        let smooth: Vec<f64> = (0..n)
            .map(|i| {
                KERNEL
                    .iter()
                    .enumerate()
                    .filter_map(|(k, weight)| {
                        let j = (i + k).checked_sub(2)?;
                        Some(weight * (scaled.get(j)? - mean))
                    })
                    .sum::<f64>()
                    / 9.0
            })
            .collect();
        let energy: f64 = smooth.iter().map(|v| v * v).sum();
        if !(energy.is_finite() && energy > 0.0) {
            return None;
        }
        let r = (0..=max_lag)
            .map(|lag| {
                let sum: f64 = smooth[..n - lag]
                    .iter()
                    .zip(&smooth[lag..])
                    .map(|(a, b)| a * b)
                    .sum();
                // Unbiased: a longer lag has fewer overlapping hops.
                sum / energy * n as f64 / (n - lag) as f64
            })
            .collect();
        Some(Self { r })
    }

    fn max_lag(&self) -> usize {
        self.r.len() - 1
    }

    fn at(&self, lag: f64) -> f64 {
        if lag.is_nan() || lag < 0.0 {
            return 0.0;
        }
        let low = lag.floor() as usize;
        let Some(a) = self.r.get(low) else {
            return 0.0;
        };
        let b = self.r.get(low + 1).copied().unwrap_or(*a);
        a + (b - a) * (lag - low as f64)
    }

    /// Mean support over the first few multiples of `period` (in hops).
    fn comb(&self, period: f64) -> Option<f64> {
        let harmonics = ((self.max_lag() as f64 / period) as usize).min(COMB_HARMONICS);
        if harmonics == 0 {
            return None;
        }
        let sum: f64 = (1..=harmonics)
            .map(|k| self.at(k as f64 * period).max(0.0))
            .sum();
        Some((sum / harmonics as f64).min(1.0))
    }

    /// Support for hits half-way between the beats of `period`: the evidence
    /// for twice the tempo that the tempo itself does not already explain.
    fn offbeat(&self, period: f64) -> Option<f64> {
        let lags: Vec<f64> = [0.5, 1.5]
            .into_iter()
            .map(|multiple| multiple * period)
            .filter(|lag| *lag <= self.max_lag() as f64)
            .collect();
        if lags.is_empty() {
            return None;
        }
        let sum: f64 = lags
            .iter()
            .map(|lag| {
                (-5..=5)
                    .map(|step| self.at(lag + f64::from(step) * 0.1))
                    .fold(0.0_f64, f64::max)
            })
            .sum();
        Some((sum / lags.len() as f64).min(1.0))
    }

    /// The best-supported period within half a hop of `period`.
    fn refine(&self, period: f64) -> (f64, f64) {
        self.refine_in_range(period, 0.0, self.max_lag() as f64)
    }

    fn refine_in_range(&self, period: f64, min: f64, max: f64) -> (f64, f64) {
        (-10..=10)
            .map(|step| (period + f64::from(step) * 0.05).clamp(min, max))
            .filter_map(|p| Some((p, self.comb(p)?)))
            .fold(
                (period, 0.0),
                |best, item| {
                    if item.1 > best.1 { item } else { best }
                },
            )
    }
}

/// Mild preference for moderate tempi when two are equally supported.
fn tempo_prior(bpm: f64) -> f64 {
    let octaves = (bpm / 120.0).log2();
    (-0.5 * octaves * octaves).exp()
}

struct Onset {
    frame: f64,
    weight: f64,
    /// The hit was already sounding in the first window, so its position
    /// inside that window is unknown.
    at_start: bool,
}

/// Leading edges of the hits in `flux`, as frame positions.
fn onsets(of: &OnsetFlux, peak: f32) -> Vec<Onset> {
    let flux = &of.flux;
    let n = flux.len();
    let mut found: Vec<(usize, f32)> = Vec::new();
    for at in 0..n {
        let value = flux[at];
        if value < peak * ONSET_FLOOR {
            continue;
        }
        let low = at.saturating_sub(PEAK_RADIUS);
        let high = (at + PEAK_RADIUS).min(n - 1);
        if !(low..=high).all(|m| m == at || flux[m] < value || (flux[m] == value && m > at)) {
            continue;
        }
        let mut first = at;
        while first > 0 && flux[first - 1] >= value * ONSET_FLOOR {
            first -= 1;
        }
        match found.last_mut() {
            Some(last) if last.0 == first => last.1 = last.1.max(value),
            _ => found.push((first, value)),
        }
    }
    found
        .into_iter()
        .map(|(first, value)| Onset {
            // Window `first` is the first to reach the hit, so the hit lies
            // in the last hop of that window.
            frame: (first * of.hop + of.window) as f64 - of.hop as f64 / 2.0,
            weight: f64::from(value),
            at_start: first == 0,
        })
        .collect()
}

fn circular_distance(a: f64, b: f64, period: f64) -> f64 {
    let d = (a - b).rem_euclid(period);
    d.min(period - d)
}

/// Period, beat phase (both in frames) and the share of onset weight on the
/// beat grid, starting from a `period` guess.
fn fit_grid(onsets: &[Onset], period: f64, hop: f64) -> (f64, f64, f64) {
    // A hit already sounding in the first window may sit anywhere in it.
    let near = |o: &Onset, phase: f64, period: f64| {
        let tolerance = if o.at_start { 2.5 * hop } else { 1.5 * hop };
        circular_distance(o.frame, phase, period) <= tolerance
    };
    let total: f64 = onsets.iter().map(|o| o.weight).sum();
    let votes = |phase: f64, period: f64| -> f64 {
        onsets
            .iter()
            .filter(|o| near(o, phase, period))
            .map(|o| o.weight)
            .sum()
    };
    let mut phase = onsets
        .iter()
        .map(|o| o.frame.rem_euclid(period))
        .map(|phase| (phase, votes(phase, period)))
        .fold(
            (0.0, -1.0),
            |best, item| if item.1 > best.1 { item } else { best },
        )
        .0;
    let mut period = period;
    for _ in 0..2 {
        let members: Vec<(f64, &Onset)> = onsets
            .iter()
            .filter(|o| near(o, phase, period))
            .map(|o| (((o.frame - phase) / period).round(), o))
            .collect();
        // A hit cut off by the start of the file has no measured position.
        let measured = members.iter().filter(|(_, o)| !o.at_start).count();
        let fit: Vec<&(f64, &Onset)> = members
            .iter()
            .filter(|(_, o)| measured < 3 || !o.at_start)
            .collect();
        let weight: f64 = fit.iter().map(|(_, o)| o.weight).sum();
        if fit.len() < 3 || weight <= 0.0 {
            break;
        }
        let mean_k = fit.iter().map(|(k, o)| k * o.weight).sum::<f64>() / weight;
        let mean_t = fit.iter().map(|(_, o)| o.frame * o.weight).sum::<f64>() / weight;
        let spread: f64 = fit
            .iter()
            .map(|(k, o)| o.weight * (k - mean_k).powi(2))
            .sum();
        if spread <= 0.0 {
            break;
        }
        let slope = fit
            .iter()
            .map(|(k, o)| o.weight * (k - mean_k) * (o.frame - mean_t))
            .sum::<f64>()
            / spread;
        if !slope.is_finite() || (slope - period).abs() / period > 0.03 {
            break;
        }
        period = slope;
        phase = (mean_t - slope * mean_k).rem_euclid(period);
    }
    let support = if total > 0.0 {
        votes(phase, period) / total
    } else {
        0.0
    };
    (period, phase, support)
}

/// Tempo from an analysed flux. See [`detect_tempo`].
pub fn estimate_tempo(of: &OnsetFlux) -> Option<TempoEstimate> {
    let n = of.flux.len();
    let peak = of.flux.iter().copied().fold(0.0_f32, f32::max);
    if n < 8 || of.rate == 0 || of.hop == 0 || !(peak.is_finite() && peak >= SILENCE_FLUX) {
        return None;
    }
    let hop = of.hop as f64;
    let hop_rate = f64::from(of.rate) / hop;
    let lag_min = 60.0 / MAX_BPM * hop_rate;
    let lag_max = 60.0 / MIN_BPM * hop_rate;
    let max_lag = (n / 2).min((COMB_HARMONICS as f64 * lag_max).ceil() as usize);
    if (max_lag as f64) < lag_min {
        return None;
    }
    let periodicity = Periodicity::new(&of.flux, peak, max_lag)?;
    let bpm_of = |period: f64| 60.0 * hop_rate / period;

    // Coarse search over the tempo range in quarter hops.
    let top = lag_max.min(max_lag as f64);
    let steps = ((top - lag_min) * 4.0).floor() as usize;
    let (coarse, _) = (0..=steps)
        .map(|step| lag_min + step as f64 * 0.25)
        .chain(std::iter::once(top))
        .filter_map(|p| Some((p, periodicity.comb(p)? * tempo_prior(bpm_of(p)))))
        .fold(
            (lag_min, -1.0),
            |best, item| if item.1 > best.1 { item } else { best },
        );
    let (mut period, mut score) = periodicity.refine_in_range(coarse, lag_min, top);
    if score < MIN_SUPPORT {
        return None;
    }
    // Hits on every half beat as strong as those on the beat: the pulse is
    // really twice as fast.
    // Refinement spans half a hop. Include the boundary when the estimated
    // half-period misses it by less than that resolution.
    while period / 2.0 + 0.5 >= lag_min {
        let offbeat = periodicity.offbeat(period).unwrap_or(0.0);
        let (faster, faster_score) = periodicity.refine_in_range(period / 2.0, lag_min, top);
        if faster >= period || faster_score < MIN_SUPPORT || offbeat < DOUBLE_TAKEOVER * score {
            break;
        }
        (period, score) = (faster, faster_score);
    }

    let onsets = onsets(of, peak);
    if onsets.len() < 3 {
        return None;
    }
    let (period_frames, beat_frame, on_grid) = fit_grid(&onsets, period * hop, hop);
    let bpm = 60.0 * f64::from(of.rate) / period_frames;
    if !(bpm.is_finite() && period_frames >= 1.0) {
        return None;
    }

    let in_range = |bpm: f64| (MIN_BPM..=MAX_BPM).contains(&bpm);
    // Half tempo is supported by every second beat; double tempo only by
    // hits between the beats.
    let half = in_range(bpm / 2.0).then(|| TempoCandidate {
        bpm: bpm / 2.0,
        score: periodicity.refine(period * 2.0).1 as f32,
    });
    let double = in_range(bpm * 2.0).then(|| TempoCandidate {
        bpm: bpm * 2.0,
        score: periodicity.offbeat(period).unwrap_or(0.0) as f32,
    });

    // Competing peaks: the double tempo, and any pulse unrelated to this one.
    const RELATED: [f64; 10] = [0.25, 1.0 / 3.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0];
    let own = periodicity.at(period).max(1.0e-9);
    let unrelated = (lag_min.ceil() as usize..=top.floor() as usize)
        .filter(|lag| {
            let ratio = *lag as f64 / period;
            RELATED.iter().all(|r| (ratio / r - 1.0).abs() > 0.06)
        })
        .map(|lag| periodicity.r[lag])
        .fold(0.0_f64, f64::max);
    let rival = (unrelated / own)
        .max(double.map_or(0.0, |d| f64::from(d.score) / score))
        .clamp(0.0, 1.0);
    let confidence = (score * on_grid * (1.0 - 0.5 * rival)).clamp(0.0, 1.0);

    Some(TempoEstimate {
        rate: of.rate,
        hop: of.hop,
        bpm,
        period_frames,
        beat_frame,
        confidence: confidence as f32,
        score: score as f32,
        half,
        double,
        whole_bars: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `beats` clicks at `bpm` after `lead` silent frames. `level(beat)` is
    /// each click's amplitude. The buffer ends one beat after the last click.
    fn click_loop(
        rate: u32,
        bpm: f64,
        beats: usize,
        lead: usize,
        level: impl Fn(usize) -> f32,
    ) -> Vec<StereoFrame> {
        let beat = 60.0 * f64::from(rate) / bpm;
        let len = lead + (beats as f64 * beat).round() as usize;
        let mut out = vec![StereoFrame::ZERO; len];
        let burst = (0.004 * f64::from(rate)) as usize;
        for index in 0..beats {
            let start = lead + (index as f64 * beat).round() as usize;
            for i in 0..burst {
                let Some(slot) = out.get_mut(start + i) else {
                    break;
                };
                let t = i as f32 / rate as f32;
                let v = (std::f32::consts::TAU * 1_000.0 * t).cos()
                    * (-t * 1_500.0).exp()
                    * level(index);
                slot.left += v;
                slot.right += v;
            }
        }
        out
    }

    fn assert_beat_phase(estimate: &TempoEstimate, expected_frame: f64, context: &str) {
        let off = circular_distance(estimate.beat_frame, expected_frame, estimate.period_frames);
        assert!(
            off <= estimate.hop as f64,
            "{context}: beat at {:.1}, expected {expected_frame:.1} (off {off:.1} frames, hop {})",
            estimate.beat_frame,
            estimate.hop
        );
    }

    #[test]
    fn clean_click_loops_report_tempo_within_one_bpm_and_phase_within_one_hop() {
        for rate in [44_100, 48_000] {
            for bpm in [90.0, 100.0, 120.0] {
                let frames = click_loop(rate, bpm, 8, 0, |_| 0.8);
                let estimate = detect_tempo(&frames, rate)
                    .unwrap_or_else(|| panic!("no tempo at {rate} Hz {bpm} BPM"));
                assert!(
                    (estimate.bpm - bpm).abs() <= 1.0,
                    "{rate} Hz {bpm} BPM measured {:.3}",
                    estimate.bpm
                );
                assert_eq!(estimate.rate, rate);
                assert_beat_phase(&estimate, 0.0, &format!("{rate} Hz {bpm} BPM"));
                assert!(
                    estimate.confidence >= 0.8,
                    "{rate} Hz {bpm} BPM confidence {}",
                    estimate.confidence
                );
            }
        }
    }

    #[test]
    fn even_clicks_at_the_tempo_boundaries_keep_all_beats() {
        for rate in [44_100, 48_000] {
            for bpm in [MIN_BPM, MAX_BPM] {
                let frames = click_loop(rate, bpm, 8, 0, |_| 0.8);
                let estimate = detect_tempo(&frames, rate).unwrap();
                assert!((estimate.bpm - bpm).abs() <= 1.0, "{rate}: {estimate:?}");
                assert_beat_phase(&estimate, 0.0, &format!("{rate} Hz {bpm} BPM"));
                assert_eq!(estimate.beat_frames(0, frames.len() as u64).len(), 8);
            }
        }
    }

    #[test]
    fn a_leading_rest_moves_the_beat_phase_not_the_tempo() {
        for rate in [44_100_u32, 48_000] {
            for bpm in [90.0, 100.0, 120.0] {
                // A rest that is not a whole number of hops or beats.
                let lead = (0.2 * f64::from(rate)) as usize + 77;
                let frames = click_loop(rate, bpm, 8, lead, |_| 0.8);
                let estimate = detect_tempo(&frames, rate).unwrap();
                assert!(
                    (estimate.bpm - bpm).abs() <= 1.0,
                    "{rate} Hz {bpm} BPM measured {:.3}",
                    estimate.bpm
                );
                assert_beat_phase(&estimate, lead as f64, &format!("{rate} Hz {bpm} BPM"));
                let beats = estimate.beat_frames(0, frames.len() as u64);
                assert_eq!(beats.len(), 8, "{beats:?}");
                assert!(beats[0].abs_diff(lead as u64) <= estimate.hop as u64);
            }
        }
    }

    #[test]
    fn a_long_loop_uses_every_beat_not_the_first_sixteen() {
        for rate in [44_100, 48_000] {
            let frames = click_loop(rate, 100.0, 48, 0, |_| 0.8);
            let estimate = detect_tempo(&frames, rate).unwrap();
            assert!(
                (estimate.bpm - 100.0).abs() <= 0.2,
                "measured {:.3}",
                estimate.bpm
            );
            let beats = estimate.beat_frames(0, frames.len() as u64);
            assert_eq!(beats.len(), 48);
            // The last beat is still on the click, 47 beats in.
            let last = (47.0 * 60.0 * f64::from(rate) / 100.0).round() as u64;
            assert!(
                beats[47].abs_diff(last) <= estimate.hop as u64,
                "last beat {} expected {last}",
                beats[47]
            );
        }
    }

    #[test]
    fn silence_and_aperiodic_or_short_material_give_no_estimate() {
        assert_eq!(detect_tempo(&[], 48_000), None);
        assert_eq!(detect_tempo(&vec![StereoFrame::ZERO; 96_000], 48_000), None);
        // One click is not a pulse.
        let one = click_loop(48_000, 120.0, 1, 0, |_| 0.8);
        assert_eq!(detect_tempo(&one, 48_000), None);
        // Two clicks leave no repeat to confirm the gap.
        let two = click_loop(48_000, 120.0, 2, 0, |_| 0.8);
        assert_eq!(detect_tempo(&two, 48_000), None);
        // Too short to hold two beats at the fastest tempo.
        let short = click_loop(48_000, 200.0, 8, 0, |_| 0.8);
        assert_eq!(detect_tempo(&short[..12_000], 48_000), None);
        // Steady noise has energy but no onsets after the first.
        let mut seed = 7_u32;
        let noise: Vec<StereoFrame> = (0..96_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let v = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
                StereoFrame { left: v, right: v }
            })
            .collect();
        assert_eq!(detect_tempo(&noise, 48_000), None);
    }

    #[test]
    fn an_accented_ninety_or_one_eighty_loop_scores_both_tempi() {
        for rate in [44_100, 48_000] {
            // Clicks at 180 BPM with every second one much quieter.
            let accented = click_loop(
                rate,
                180.0,
                16,
                0,
                |beat| {
                    if beat % 2 == 0 { 0.8 } else { 0.3 }
                },
            );
            let estimate = detect_tempo(&accented, rate).unwrap();
            assert!(
                (estimate.bpm - 90.0).abs() <= 1.0,
                "measured {:.3}",
                estimate.bpm
            );
            let double = estimate.double.expect("180 BPM is in range");
            assert!((double.bpm - 180.0).abs() <= 2.0, "{double:?}");
            assert!(
                double.score > 0.3 && double.score < estimate.score,
                "90 scored {} and 180 scored {}",
                estimate.score,
                double.score
            );
            assert_eq!(estimate.half, None, "45 BPM is out of range");

            // The same clicks at one level are simply 180 BPM, and 90 is the
            // recorded half tempo.
            let even = click_loop(rate, 180.0, 16, 0, |_| 0.8);
            let plain = detect_tempo(&even, rate).unwrap();
            assert!(
                (plain.bpm - 180.0).abs() <= 1.0,
                "measured {:.3}",
                plain.bpm
            );
            let half = plain.half.expect("90 BPM is in range");
            assert!((half.bpm - 90.0).abs() <= 1.0, "{half:?}");
            assert!(half.score > 0.8, "{half:?}");

            // The ambiguity costs confidence.
            assert!(
                estimate.confidence < plain.confidence,
                "accented {} plain {}",
                estimate.confidence,
                plain.confidence
            );
            println!(
                "{rate} Hz accented: {:.2} BPM score {:.3}, double {:.2} BPM score {:.3}, \
                 confidence {:.3}; even: {:.2} BPM score {:.3}, half {:.2} BPM score {:.3}, \
                 confidence {:.3}",
                estimate.bpm,
                estimate.score,
                double.bpm,
                double.score,
                estimate.confidence,
                plain.bpm,
                plain.score,
                half.bpm,
                half.score,
                plain.confidence
            );
        }
    }

    #[test]
    fn chunked_reading_gives_the_same_estimate_as_one_buffer() {
        let frames = click_loop(48_000, 100.0, 16, 4_321, |_| 0.8);
        let whole = detect_tempo(&frames, 48_000).unwrap();
        for chunk in [1_000, 4_096, 65_536] {
            let chunked = detect_tempo_chunked(frames.chunks(chunk), 48_000).unwrap();
            assert_eq!(chunked, whole, "chunk {chunk}");
        }
    }

    #[test]
    fn a_whole_bar_loop_takes_its_exact_tempo_from_its_length() {
        // Two bars of 4/4 at 90 BPM, 48 kHz: 256,000 frames.
        let frames = click_loop(48_000, 90.0, 8, 0, |_| 0.8);
        assert_eq!(frames.len(), 256_000);
        let measured = detect_tempo(&frames, 48_000).unwrap();
        let looped = measured.for_loop(0, 256_000, 4.0);
        assert_eq!(looped.whole_bars, Some(2));
        assert_eq!(looped.bpm, 90.0);
        assert_eq!(looped.period_frames, 32_000.0);
        assert_eq!(
            looped.beat_frames(0, 256_000),
            (0..8).map(|beat| beat * 32_000).collect::<Vec<u64>>()
        );
        // The same beats in a 44.1 kHz source-frame domain.
        assert_eq!(
            looped.beat_frames_at_rate(0, 256_000, 44_100)[..3],
            [0, 29_400, 58_800]
        );
        // In 3/4 the same audio is not a whole number of bars.
        assert_eq!(measured.for_loop(0, 256_000, 3.0).whole_bars, None);
        assert_eq!(measured.for_loop(0, 256_000, 3.0).bpm, measured.bpm);
        // A trim that is not whole bars keeps the measured tempo.
        let trimmed = measured.for_loop(0, 200_000, 4.0);
        assert_eq!(trimmed.whole_bars, None);
        assert_eq!(trimmed.bpm, measured.bpm);
        // A whole-bar trim that starts off the beat does too.
        let offbeat = measured.for_loop(10_000, 138_000, 4.0);
        assert_eq!(offbeat.whole_bars, None);
        // A whole-bar trim from the second bar is exact again.
        let second = measured.for_loop(128_000, 256_000, 4.0);
        assert_eq!(second.whole_bars, Some(1));
        assert_eq!(second.bpm, 90.0);
        assert_eq!(
            second.beat_frames(128_000, 256_000),
            [128_000, 160_000, 192_000, 224_000]
        );
        // Empty or nonsense ranges change nothing.
        assert_eq!(measured.for_loop(5, 5, 4.0), measured);
        assert_eq!(measured.for_loop(0, 256_000, 0.0), measured);
    }

    #[test]
    fn frames_convert_between_rates_with_rounding() {
        assert_eq!(frame_at_rate(64_000, 48_000, 44_100), 58_800);
        assert_eq!(frame_at_rate(58_800, 44_100, 48_000), 64_000);
        assert_eq!(frame_at_rate(1, 48_000, 44_100), 1);
        assert_eq!(frame_at_rate(123, 48_000, 48_000), 123);
        assert_eq!(frame_at_rate(123, 0, 48_000), 123);
    }
}
