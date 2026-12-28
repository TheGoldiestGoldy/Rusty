// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds and measures hits in one tapped run of interleaved stereo audio.
//!
//! `onsets(samples, rate)` takes the rate in Hz and returns frame indexes
//! counted from the start of the run. A 5 ms window, slid one frame at a time,
//! finds each hit. The mark is then the first frame, in that window or the 5 ms
//! before it, that is above -60 dBFS and 2 dB over every sample of the older
//! history. A hit with no such sample keeps the start of its window, so it is
//! only placed to within 5 ms.
//! `attack_body(samples, rate, onset)` returns linear RMS.
//!
//! Nothing is claimed for the first 40 ms, below -60 dBFS RMS, or where the
//! window or its history is not finite. A cut or non-finite window gives `None`.

/// Blocks of history a hit must stand out from: 40 ms of 5 ms blocks.
const HISTORY: usize = 8;
/// 6 dB as a ratio of mean squares.
const RISE: f32 = 3.981_072;
/// A block below -60 dBFS RMS is not a hit.
const FLOOR: f32 = 1.0e-6;
/// 2 dB as a ratio of amplitudes, so the peaks of a steady bed are not a hit.
const MARGIN: f32 = 1.258_925;

/// Frame indexes where the 5 ms RMS of one unbroken run of interleaved stereo
/// rises at least 6 dB over the 40 ms before it. Hits less than 60 ms after
/// the last one merge into it. The first 40 ms have no history, so they claim
/// nothing: a hit that starts there is never reported, though it still opens
/// the 60 ms merge window.
pub fn onsets(samples: &[f32], rate: u32) -> Vec<usize> {
    let rate = rate as usize;
    let size = (rate * 5 / 1_000).max(1);
    let merge = rate * 60 / 1_000;
    let (sums, span) = (running_energy(samples), (HISTORY + 1) * size);
    let mut found: Vec<usize> = Vec::new();
    // The latest hit, including one too early to report.
    let mut last = None::<usize>;
    let mut merged = false; // A merged rise is still going.
    for base in 0..sums.len().saturating_sub(span) {
        let (from, now_at, to) = (sums[base], sums[base + span - size], sums[base + span]);
        let now = (to.0 - now_at.0) / (size * 2) as f64;
        let before = (now_at.0 - from.0) / (size * 2 * HISTORY) as f64;
        let heard = to.1 == from.1 && now >= f64::from(FLOOR) && now >= before * f64::from(RISE);
        merged &= heard;
        if heard && !merged && last.is_none_or(|last| base + span > last + merge) {
            let mark = base + first_rise(&samples[base * 2..], size, HISTORY);
            merged = last.is_some_and(|last| mark < last + merge);
            if !merged {
                last = Some(mark);
                if mark >= HISTORY * size {
                    found.push(mark);
                }
            }
        }
    }
    found
}

fn running_energy(samples: &[f32]) -> Vec<(f64, usize)> {
    let (mut sum, mut bad) = (0.0_f64, 0);
    let frames = samples.chunks_exact(2).map(|frame| {
        let energy: f64 = frame.iter().map(|&s| f64::from(s).powi(2)).sum();
        sum += if energy.is_finite() { energy } else { 0.0 };
        bad += usize::from(!energy.is_finite());
        (sum, bad)
    });
    std::iter::once((0.0, 0)).chain(frames).collect()
}

/// The first frame of step `at`, or of the one before it, that stands above the
/// older history. `size` is frames per step and `at` is at least `HISTORY`.
fn first_rise(samples: &[f32], size: usize, at: usize) -> usize {
    let step = size * 2;
    let bed = samples[(at - HISTORY) * step..(at - 1) * step]
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let limit = (bed * MARGIN).max(FLOOR.sqrt());
    samples[(at - 1) * step..(at + 1) * step]
        .chunks_exact(2)
        .position(|frame| frame.iter().any(|sample| sample.abs() > limit))
        .map_or(at * size, |offset| (at - 1) * size + offset)
}

/// Linear RMS over both channels of one hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttackBody {
    /// 0 to 15 ms after the onset.
    pub attack: f32,
    /// 20 to 100 ms after the onset.
    pub body: f32,
}

/// Measures the hit at frame `onset` of the run given to `onsets`. None unless
/// both windows are wholly present and finite.
pub fn attack_body(samples: &[f32], rate: u32, onset: usize) -> Option<AttackBody> {
    let rate = rate as usize;
    let rms = |from_ms: usize, to_ms: usize| {
        let from = onset.checked_add(rate * from_ms / 1_000)?.checked_mul(2)?;
        let to = onset.checked_add(rate * to_ms / 1_000)?.checked_mul(2)?;
        let part = samples.get(from..to).filter(|part| !part.is_empty())?;
        let sum: f64 = part.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        let mean = sum / part.len() as f64;
        mean.is_finite().then(|| mean.sqrt() as f32)
    };
    Some(AttackBody {
        attack: rms(0, 15)?,
        body: rms(20, 100)?,
    })
}

#[cfg(test)]
#[path = "onset_tests.rs"]
mod tests;
