// SPDX-License-Identifier: GPL-3.0-or-later
//! MF02 scan contract.
//!
//! `measure` takes window edges in frames from the render start. Its sink takes
//! interleaved stereo samples and a flag that is false for a gap. A report with
//! a gap or a stale key proves nothing through `repeats`.
//!
//! `capture_node` taps one node's PreFx and PostFx; false means incomplete.
//! The guided MF02 render uses the raw analysis path, so `Window::flags`
//! observes non-finite and finite over-full-scale samples before the normal
//! meter sanitizes them. User-facing exports keep the ordinary finite path.

//! Bar-by-bar evidence from one offline render, for later mix briefs.
//!
//! Call `measure` on a worker thread. Its edges are project frames and each
//! neighbouring pair makes one `Window`. The render feeds a `Sink` with
//! interleaved stereo `f32`, where `false` marks a synthetic gap. The result
//! is a `Report` or a `Stopped` (`Range`, `Cancelled` or `Render`).
//!
//! `Report::windows`, `complete` and `repeats` take the current `ScanKey` and
//! refuse a stale one. `Report::whole` does not check the key.
//! `Window::flags` counts samples as the sink receives them. Another sink may
//! already have replaced or limited its samples, so zero counts there do not
//! show that the master was clean. The guided MF02 sink is the raw path.
//! `Window::peak` is the
//! linear sample peak, `Window::true_peak` the linear true peak and
//! `Window::lufs` integrated LUFS. `Window::mean_square` is the mean squared
//! sample over both channels. All four are `None` for a partial window.
//! `Window::true_peak_is_lower_bound` means a nearby gap hid some positions
//! between samples, so the real true peak may be higher.
//!
//! `capture_node` gives one node's PreFx and PostFx for its whole effect chain,
//! not for each device, so do not read it as per-device evidence.

use crate::graph::StereoFrame;
use crate::loudness::{LoudnessMeter, TruePeakMeter};
use daw_core::mix_plan::ScanKey;
use std::sync::atomic::{AtomicBool, Ordering};

/// FNV-1a, which changes when the same samples arrive in another order.
const DIGEST_SEED: u64 = 0xcbf2_9ce4_8422_2325;
const DIGEST_PRIME: u64 = 0x0000_0100_0000_01b3;

#[derive(Default)]
pub struct Coverage {
    pub seen: u64,
    pub valid: u64,
}
impl Coverage {
    pub fn push(&mut self, samples: &[f32], real: bool) {
        let frames = (samples.len() / 2) as u64;
        self.seen += frames;
        self.valid += if real { frames } else { 0 };
    }
}
/// Sample counts taken from the audio as the sink receives it. The render may
/// have corrected it first, so zero counts are not proof of a clean master.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    /// NaN or infinite samples.
    pub non_finite: u64,
    /// Finite samples beyond full scale.
    pub over: u64,
}
impl Flags {
    fn push(&mut self, samples: &[f32]) {
        for sample in samples {
            if !sample.is_finite() {
                self.non_finite += 1;
            } else if sample.abs() > 1.0 {
                self.over += 1;
            }
        }
    }
}

/// Evidence for one span of project frames, usually one bar.
pub struct Window {
    pub frames: std::ops::Range<u64>,
    coverage: Coverage,
    flags: Flags,
    peak: f32,
    squares: f64,
    loudness: Option<LoudnessMeter>,
    lufs: Option<f64>,
    true_peak: Option<f32>,
    true_peak_floor: bool,
    /// Running digest of the valid sample bits, in arrival order.
    digest: u64,
}

impl Window {
    fn complete(&self) -> bool {
        self.coverage.valid == self.frames.end - self.frames.start
    }

    /// Readable on an incomplete window too, since a broken sample is one
    /// reason a window is incomplete.
    pub fn flags(&self) -> Flags {
        self.flags
    }

    /// Sample peak, only when every frame of the span was measured.
    pub fn peak(&self) -> Option<f32> {
        self.complete().then_some(self.peak)
    }

    /// Integrated loudness of a complete span, None under 400 ms or for silence.
    pub fn lufs(&self) -> Option<f64> {
        self.lufs.filter(|_| self.complete())
    }

    /// Only a complete window reports a true peak.
    pub fn true_peak(&self) -> Option<f32> {
        self.true_peak.filter(|_| self.complete())
    }

    /// A nearby gap hid some positions between samples, so the real true
    /// peak may be higher than the one reported.
    pub fn true_peak_is_lower_bound(&self) -> bool {
        self.true_peak().is_some() && self.true_peak_floor
    }

    pub fn mean_square(&self) -> Option<f64> {
        let samples = 2 * (self.frames.end - self.frames.start);
        self.complete().then(|| self.squares / samples as f64)
    }
}

pub(crate) mod node_spans;
pub mod tap;

/// Aligned stereo output split at bar edges. Feed it off the audio thread.
pub struct Scan {
    windows: Vec<Window>,
    frame: u64,
    current: usize,
    overrun: bool,
}

impl Scan {
    pub fn new(edges: &[u64]) -> Option<Self> {
        if edges.len() < 2 || edges.windows(2).any(|pair| pair[0] >= pair[1]) {
            return None;
        }
        let windows = edges
            .windows(2)
            .map(|pair| Window {
                frames: pair[0]..pair[1],
                coverage: Coverage::default(),
                flags: Flags::default(),
                peak: 0.0,
                squares: 0.0,
                loudness: None,
                lufs: None,
                true_peak: None,
                true_peak_floor: false,
                digest: DIGEST_SEED,
            })
            .collect();
        Some(Self {
            windows,
            frame: edges[0],
            current: 0,
            overrun: false,
        })
    }

    /// Gives every window a loudness meter. The rate must be the render's.
    pub fn metered(mut self, sample_rate: u32) -> Self {
        for window in &mut self.windows {
            window.loudness = Some(LoudnessMeter::new(sample_rate));
        }
        self
    }

    pub fn push(&mut self, samples: &[f32], real: bool) {
        for pair in samples.chunks_exact(2) {
            while self
                .windows
                .get(self.current)
                .is_some_and(|window| self.frame >= window.frames.end)
            {
                self.current += 1;
            }
            let Some(window) = self.windows.get_mut(self.current) else {
                self.overrun = true;
                return;
            };
            let valid = real && pair.iter().all(|sample| sample.is_finite());
            window.coverage.push(pair, valid);
            if real {
                window.flags.push(pair);
            }
            if valid {
                if let Some(meter) = window.loudness.as_mut() {
                    meter.push(pair);
                }
                for &sample in pair {
                    window.peak = window.peak.max(sample.abs());
                    window.squares += f64::from(sample) * f64::from(sample);
                    window.digest =
                        (window.digest ^ u64::from(sample.to_bits())).wrapping_mul(DIGEST_PRIME);
                }
            }
            self.frame += 1;
        }
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn complete(&self) -> bool {
        !self.overrun && self.windows.iter().all(Window::complete)
    }
}

/// Where a render sends each block; `false` marks a synthetic gap.
pub type Sink<'a> = &'a mut dyn FnMut(&[f32], bool) -> Result<(), String>;
pub mod onset;
pub mod verify;

/// Why a pass produced no report.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    Range,
    Cancelled,
    Render(String),
}

/// A finished pass and the key of what it measured.
pub struct Report {
    key: ScanKey,
    scan: Scan,
}

impl Report {
    /// Evidence only for the state that was scanned. A stale key or a pass
    /// that ran past its range gets nothing.
    pub fn windows(&self, current: &ScanKey) -> Option<&[Window]> {
        (self.key == *current && !self.scan.overrun).then(|| self.scan.windows())
    }

    /// True when every bar was measured in full. This does not check the key,
    /// so the caller must already have refused stale results.
    pub fn whole(&self) -> bool {
        self.scan.complete()
    }

    /// True only when every scanned bar was measured in full. A stale key
    /// never is.
    pub fn complete(&self, current: &ScanKey) -> bool {
        self.windows(current)
            .is_some_and(|windows| windows.iter().all(Window::complete))
    }

    /// True only when two whole passes of the current state gave the same
    /// samples in every bar, bit for bit. Without this, a difference between
    /// renders cannot be credited to an edit: a randomized source fails here.
    /// Stale, incomplete and differently edged reports are refused.
    pub fn repeats(&self, other: &Report, current: &ScanKey) -> bool {
        self.complete(current)
            && other.complete(current)
            && self.scan.windows.len() == other.scan.windows.len()
            && self
                .scan
                .windows
                .iter()
                .zip(&other.scan.windows)
                .all(|(a, b)| a.frames == b.frames && a.digest == b.digest)
    }
}

impl Report {
    /// True only when a trial pass left the listed bars as this pass measured
    /// them. Both passes must be complete under their own keys, with the same
    /// scope, sample rate and bar edges. Listing nothing, an index out of
    /// range, a pair that does not run forward or an unknown loudness refuses.
    pub fn protects(
        &self,
        now: &ScanKey,
        trial: &Report,
        tried: &ScanKey,
        unrelated: &[usize],
        transitions: &[(usize, usize)],
    ) -> bool {
        let (Some(before), Some(after)) = (self.windows(now), trial.windows(tried)) else {
            return false;
        };
        let comparable = now.scope == tried.scope
            && now.sample_rate() == tried.sample_rate()
            && self.complete(now)
            && trial.complete(tried)
            && before.len() == after.len()
            && before.iter().zip(after).all(|(a, b)| a.frames == b.frames);
        let listed = !unrelated.is_empty() || !transitions.is_empty();
        comparable
            && listed
            && unrelated.iter().all(|&bar| {
                before
                    .get(bar)
                    .zip(after.get(bar))
                    .is_some_and(|(a, b)| verify::unrelated_kept(a.lufs(), b.lufs()))
            })
            && transitions.iter().all(|&(from, to)| {
                let step = |windows: &[Window]| {
                    windows
                        .get(from)
                        .zip(windows.get(to))
                        .map(|(a, b)| [a.lufs(), b.lufs()])
                };
                from < to
                    && step(before)
                        .zip(step(after))
                        .is_some_and(|(before, after)| verify::transition_kept(before, after))
            })
    }
}

/// One node to tap: its index, the project frames to keep and the render setup.
pub struct NodeRequest<'a> {
    pub node: usize,
    pub frames: std::ops::Range<u64>,
    pub setup: &'a [crate::engine::EngineCommand],
}

/// Worker only. `delay` gives the node's (PreFx, PostFx) delay. False means incomplete.
pub fn capture_node(
    graph: crate::graph::AudioGraph,
    request: NodeRequest<'_>,
    cancel: &AtomicBool,
    delay: impl Fn(&crate::graph::AudioGraph) -> Option<(u64, u64)>,
    pre: &mut impl FnMut(u64, &[StereoFrame]),
    post: &mut impl FnMut(u64, &[StereoFrame]),
) -> bool {
    let NodeRequest {
        node,
        frames,
        setup,
    } = request;
    let Some(mut taps) = tap::NodeTaps::new(frames.clone()) else {
        return false;
    };
    let stop = || cancel.load(Ordering::Relaxed);
    let done = crate::offline::render_offline_node_tap(
        graph,
        node,
        frames,
        setup,
        false,
        |from, graph, spans| {
            taps.block(from, delay(graph), spans, &mut *pre, &mut *post);
        },
        |_, _| if stop() { Err(()) } else { Ok(()) },
    );
    done.is_ok() && !stop() && taps.complete()
}

/// Run one render into bar windows. Call this from a worker thread only:
/// it lasts as long as the render does.
pub fn measure(
    edges: &[u64],
    key: ScanKey,
    cancel: &AtomicBool,
    render: impl FnOnce(Sink<'_>) -> Result<(), String>,
) -> Result<Report, Stopped> {
    let mut scan = Scan::new(edges)
        .ok_or(Stopped::Range)?
        .metered(key.sample_rate());
    let mut peaker = TruePeakMeter::new(key.sample_rate());
    let mut peaks = vec![0.0_f32; edges.len() - 1];
    // Invalid spans widened by the true-peak filter's reach, in frame order.
    const REACH: u64 = 64;
    let blind = std::cell::RefCell::new(Vec::<std::ops::Range<u64>>::new());
    let mut position = 0_u64;
    let mut observe = |frame: u64, peak: f32| {
        let spans = blind.borrow();
        let next = spans.partition_point(|span| span.end <= frame);
        if spans.get(next).is_some_and(|span| span.start <= frame) {
            return;
        }
        let bar = edges.partition_point(|&edge| edge <= edges[0] + frame);
        if let Some(slot) = bar.checked_sub(1).and_then(|bar| peaks.get_mut(bar)) {
            *slot = slot.max(peak);
        }
    };
    let outcome = render(&mut |samples, real| {
        if cancel.load(Ordering::Relaxed) {
            return Err("scan cancelled".into());
        }
        scan.push(samples, real);
        for pair in samples.chunks_exact(2) {
            let valid = real && pair.iter().all(|sample| sample.is_finite());
            let (left, right) = if valid {
                (pair[0], pair[1])
            } else {
                (0.0, 0.0)
            };
            if !valid {
                let (start, end) = (position.saturating_sub(REACH), position + REACH + 1);
                let mut spans = blind.borrow_mut();
                match spans.last_mut() {
                    Some(span) if span.end >= start => span.end = end,
                    _ => spans.push(start..end),
                }
            }
            position += 1;
            peaker.push_observed(&[StereoFrame { left, right }], &mut observe);
        }
        Ok(())
    });
    // A cancel that lands after the last block still discards the pass.
    if cancel.load(Ordering::Relaxed) {
        return Err(Stopped::Cancelled);
    }
    outcome.map_err(Stopped::Render)?;
    peaker.peaks_observed(&mut observe);
    for (window, peak) in scan.windows.iter_mut().zip(peaks) {
        let meter = window.loudness.take();
        window.lufs = meter.and_then(|mut meter| meter.integrated_lufs());
        window.true_peak = Some(peak.max(window.peak));
        let (start, end) = (window.frames.start - edges[0], window.frames.end - edges[0]);
        window.true_peak_floor = blind
            .borrow()
            .iter()
            .any(|span| span.start < end && span.end > start);
    }
    Ok(Report { key, scan })
}

#[cfg(test)]
#[path = "mix_scan_tests.rs"]
mod tests;
