// SPDX-License-Identifier: GPL-3.0-or-later
//! Where to cut an audio clip into drum-rack pads. Pure analysis on decoded
//! frames, run on the control thread (never the audio thread).
//!
//! Every method returns ascending slice start frames. The first is always 0,
//! so slices tile the whole source: slice `i` covers `starts[i]..starts[i+1]`
//! (the last runs to the end) and playing them back to back is the original.

use crate::graph::StereoFrame;
use crate::onset_flux::{FluxStream, mono, onset_flux};

/// A drum rack has 16 pads, so a clip never splits into more.
pub const MAX_SLICES: usize = daw_core::DRUM_PADS;
/// Transient slices closer than this are merged (milliseconds).
pub const MIN_SLICE_GAP_MS: f64 = 50.0;
/// Peak must beat its neighbours within this many hops to count as an onset.
const PEAK_RADIUS: usize = 3;
/// Frames kept before a detected attack so its first samples are not cut.
const PRE_ROLL_FRAMES: u64 = 48;

/// How to choose slice points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SliceMode {
    /// `n` equal slices (4, 8 or 16).
    Equal(usize),
    /// One slice per grid step of `step_frames` (1/8 or 1/16 at the tempo).
    Grid { step_frames: f64 },
    /// Energy-flux onset detection. `sensitivity` runs 0 (only the loudest
    /// hits) to 1 (every small bump).
    Transients { sensitivity: f32 },
}

/// Slice start frames for `frames` at `rate` Hz.
pub fn slice_starts(frames: &[StereoFrame], rate: u32, mode: SliceMode) -> Vec<u64> {
    let len = frames.len() as u64;
    if len == 0 {
        return Vec::new();
    }
    let mut starts = match mode {
        SliceMode::Equal(count) => {
            let count = count.clamp(1, MAX_SLICES) as u64;
            (0..count).map(|i| len * i / count).collect()
        }
        SliceMode::Grid { step_frames } => {
            if !step_frames.is_finite() || step_frames < 1.0 {
                vec![0]
            } else {
                (0..MAX_SLICES as u64)
                    .map(|i| (step_frames * i as f64).round() as u64)
                    .take_while(|start| *start < len)
                    .collect()
            }
        }
        SliceMode::Transients { sensitivity } => detect_onsets(frames, rate, sensitivity),
    };
    starts.sort_unstable();
    starts.dedup();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    starts.truncate(MAX_SLICES);
    starts
}

/// Onset frames by half-wave-rectified energy flux, merged to at least
/// [`MIN_SLICE_GAP_MS`] apart and capped at [`MAX_SLICES`].
fn detect_onsets(frames: &[StereoFrame], rate: u32, sensitivity: f32) -> Vec<u64> {
    let stream = FluxStream::new(rate);
    let (window, hop) = (stream.window(), stream.hop());
    if frames.len() < window * 2 {
        return vec![0];
    }
    // The flux stage is shared with loop tempo detection.
    let flux = onset_flux(frames, rate).flux;
    let hops = flux.len();
    let rate = f64::from(rate.max(1));
    let max_flux = flux.iter().copied().fold(0.0_f32, f32::max);
    if max_flux < 1.0e-4 {
        return vec![0];
    }
    let sensitivity = if sensitivity.is_finite() {
        sensitivity.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let threshold = max_flux * (0.6 - 0.55 * sensitivity);
    let mut peaks: Vec<(usize, f32)> = (0..hops)
        .filter(|&n| flux[n] >= threshold && flux[n] > 0.0)
        .filter(|&n| {
            let lo = n.saturating_sub(PEAK_RADIUS);
            let hi = (n + PEAK_RADIUS).min(hops - 1);
            (lo..=hi).all(|m| m == n || flux[m] < flux[n] || (flux[m] == flux[n] && m > n))
        })
        .map(|n| (n, flux[n]))
        .collect();
    // Merge peaks closer than the minimum gap, keeping the stronger.
    let min_gap = (MIN_SLICE_GAP_MS / 1000.0 * rate) as usize;
    peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut kept: Vec<(usize, f32)> = Vec::new();
    for peak in peaks {
        if kept
            .iter()
            .all(|other| (other.0 * hop).abs_diff(peak.0 * hop) >= min_gap)
        {
            kept.push(peak);
        }
        if kept.len() >= MAX_SLICES {
            break;
        }
    }
    kept.into_iter()
        .map(|(n, _)| refine_attack(frames, n * hop, window))
        .collect()
}

/// Where the attack that peaked in the window at `window_start` really began:
/// walk back from the loudest sample until the local envelope drops under a
/// few percent of that peak, then back up a little more so the first samples
/// are not cut. The detector's window ends after the attack has filled it, so
/// the true onset can sit before the window start.
fn refine_attack(frames: &[StereoFrame], window_start: usize, window: usize) -> u64 {
    const BLOCK: usize = 16;
    let end = (window_start + window).min(frames.len());
    let (peak_at, peak) = (window_start..end)
        .map(|i| (i, mono(frames[i]).abs()))
        .fold((window_start, 0.0_f32), |best, item| {
            if item.1 > best.1 { item } else { best }
        });
    let threshold = peak * 0.04;
    let floor = peak_at.saturating_sub(3 * window);
    let mut onset = peak_at;
    while onset > floor {
        let from = onset.saturating_sub(BLOCK);
        let envelope = frames[from..onset]
            .iter()
            .map(|f| mono(*f).abs())
            .fold(0.0_f32, f32::max);
        if envelope < threshold {
            break;
        }
        onset = from;
    }
    // `onset` now sits at most one block after the true start.
    (onset as u64).saturating_sub(PRE_ROLL_FRAMES)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// `hits` seconds positions of a decaying 200 Hz thump with a noise click.
    pub(crate) fn synthetic_loop(hits: &[f64], seconds: f64) -> Vec<StereoFrame> {
        let len = (seconds * f64::from(RATE)) as usize;
        let mut out = vec![StereoFrame::ZERO; len];
        let mut noise = 0x1234_5678_u32;
        for &hit in hits {
            let start = (hit * f64::from(RATE)) as usize;
            for i in 0..(0.25 * f64::from(RATE)) as usize {
                let Some(slot) = out.get_mut(start + i) else {
                    break;
                };
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let n = (noise >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0;
                let t = i as f32 / RATE as f32;
                let env = (-t * 22.0).exp();
                let v = ((std::f32::consts::TAU * 200.0 * t).sin() * 0.8
                    + n * 0.2 * (-t * 90.0).exp())
                    * env;
                slot.left += v;
                slot.right += v;
            }
        }
        out
    }

    #[test]
    fn equal_slices_tile_the_source() {
        let frames = vec![StereoFrame::ZERO; 1000];
        assert_eq!(
            slice_starts(&frames, RATE, SliceMode::Equal(4)),
            [0, 250, 500, 750]
        );
        assert_eq!(slice_starts(&frames, RATE, SliceMode::Equal(99)).len(), 16);
        assert_eq!(
            slice_starts(&[], RATE, SliceMode::Equal(4)),
            Vec::<u64>::new()
        );
    }

    #[test]
    fn grid_slices_follow_the_step_and_cap_at_sixteen() {
        let frames = vec![StereoFrame::ZERO; 10_000];
        assert_eq!(
            slice_starts(
                &frames,
                RATE,
                SliceMode::Grid {
                    step_frames: 3000.0
                }
            ),
            [0, 3000, 6000, 9000]
        );
        let many = slice_starts(&frames, RATE, SliceMode::Grid { step_frames: 100.0 });
        assert_eq!(many.len(), 16);
        assert_eq!(
            slice_starts(
                &frames,
                RATE,
                SliceMode::Grid {
                    step_frames: f64::NAN
                }
            ),
            [0]
        );
    }

    #[test]
    fn transients_find_each_hit_of_a_four_hit_loop_within_five_ms() {
        let hits = [0.0, 0.5, 1.0, 1.5];
        let frames = synthetic_loop(&hits, 2.0);
        let starts = slice_starts(&frames, RATE, SliceMode::Transients { sensitivity: 0.5 });
        assert_eq!(starts.len(), 4, "{starts:?}");
        for (start, hit) in starts.iter().zip(hits) {
            let want = (hit * f64::from(RATE)) as i64;
            let off_ms = (*start as i64 - want).abs() as f64 / f64::from(RATE) * 1000.0;
            assert!(
                off_ms <= 5.0,
                "slice at {start} is {off_ms:.2} ms from {want}"
            );
        }
    }

    #[test]
    fn transients_with_an_offset_first_hit_still_start_at_zero() {
        let hits = [0.2, 0.7, 1.2, 1.7];
        let frames = synthetic_loop(&hits, 2.0);
        let starts = slice_starts(&frames, RATE, SliceMode::Transients { sensitivity: 0.5 });
        assert_eq!(starts[0], 0);
        assert_eq!(starts.len(), 5, "{starts:?}");
        let near = (0.2 * f64::from(RATE)) as i64;
        assert!((starts[1] as i64 - near).abs() < 240);
    }

    #[test]
    fn transients_respect_min_gap_cap_and_silence() {
        // Hits 20 ms apart merge down.
        let hits: Vec<f64> = (0..40).map(|i| i as f64 * 0.02).collect();
        let frames = synthetic_loop(&hits, 1.0);
        let starts = slice_starts(&frames, RATE, SliceMode::Transients { sensitivity: 1.0 });
        assert!(starts.len() <= MAX_SLICES);
        let gap = (MIN_SLICE_GAP_MS / 1000.0 * f64::from(RATE)) as u64;
        // Neighbouring slices (other than the forced 0) keep the minimum gap
        // up to the pre-roll backoff.
        for pair in starts.windows(2).skip(1) {
            assert!(pair[1] - pair[0] + 2 * PRE_ROLL_FRAMES >= gap, "{starts:?}");
        }
        let silent = vec![StereoFrame::ZERO; 48_000];
        assert_eq!(
            slice_starts(&silent, RATE, SliceMode::Transients { sensitivity: 1.0 }),
            [0]
        );
        let tiny = vec![StereoFrame::ZERO; 10];
        assert_eq!(
            slice_starts(&tiny, RATE, SliceMode::Transients { sensitivity: 0.5 }),
            [0]
        );
    }

    #[test]
    fn higher_sensitivity_never_finds_fewer_hits() {
        let mut frames = synthetic_loop(&[0.0, 0.5, 1.0, 1.5], 2.0);
        // A quiet ghost note between the loud hits.
        let ghost = synthetic_loop(&[0.75], 2.0);
        for (frame, g) in frames.iter_mut().zip(&ghost) {
            frame.left += g.left * 0.15;
            frame.right += g.right * 0.15;
        }
        let few = slice_starts(&frames, RATE, SliceMode::Transients { sensitivity: 0.1 }).len();
        let many = slice_starts(&frames, RATE, SliceMode::Transients { sensitivity: 0.95 }).len();
        assert!(many >= few && few >= 4, "{few} {many}");
    }
}
