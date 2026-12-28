// SPDX-License-Identifier: GPL-3.0-or-later
//! Bar edges for the scan that shares the assist render.

/// The render one scan belongs to: project generation, passage and rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScanPassage {
    pub(super) generation: u64,
    pub(super) start: u64,
    pub(super) frames: u64,
    pub(super) rate: u32,
    pub(super) region: bool,
    pub(super) song_frames: u64,
}

impl ScanPassage {
    pub(super) fn matches(
        self,
        generation: u64,
        measurement: &daw_core::mastering_assist::Measurements,
    ) -> bool {
        self.generation == generation
            && measurement.analysed_frames == self.frames
            && measurement.sample_rate == self.rate
            && measurement.region == self.region
            && measurement.song_frames == self.song_frames.max(self.frames)
    }
}

/// Hash of the caller's project identity bytes plus analysis settings. The
/// Studio caller passes the history revision and project generation, so a
/// project mutation that records no edit does not change the fingerprint.
pub(super) fn assist_fingerprint(
    project_bytes: &[u8],
    region: Option<(u64, u64)>,
    sample_rate: u32,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    project_bytes.hash(&mut hasher);
    region.hash(&mut hasher);
    sample_rate.hash(&mut hasher);
    hasher.finish()
}

/// Most bars walked to find the edges of one scan.
pub(super) const MAX_SCAN_BARS: u64 = 65_536;

/// Bar edges for one render, in absolute project frames. The first edge is the
/// render start, even partway through a bar, and the last is the render end.
/// `bar_frame` gives the frame where a zero-based bar starts.
pub(super) fn scan_edges(
    start: u64,
    frames: u64,
    bar_frame: impl Fn(u64) -> Option<u64>,
) -> Option<Vec<u64>> {
    let end = start.checked_add(frames).filter(|end| *end > start)?;
    // Find the first bar line past the start in a bounded number of steps.
    let (mut low, mut first) = (0_u64, 1_u64);
    while bar_frame(first)? <= start {
        (low, first) = (first, first.checked_mul(2)?);
    }
    while first - low > 1 {
        let middle = low + (first - low) / 2;
        if bar_frame(middle)? <= start {
            low = middle;
        } else {
            first = middle;
        }
    }
    let mut edges = vec![start];
    for bar in first..first.saturating_add(MAX_SCAN_BARS) {
        let frame = bar_frame(bar)?;
        if frame >= end {
            edges.push(end);
            return Some(edges);
        }
        if edges.last().is_some_and(|last| frame > *last) {
            edges.push(frame);
        }
    }
    None
}

/// Bar edges under the captured tempo map. `bar_time` gives the musical time
/// where a zero-based bar starts. A failed conversion rejects the edges.
pub(super) fn bar_edges(
    tempo: &daw_core::time::TempoMap,
    sample_rate: u32,
    start: u64,
    frames: u64,
    bar_time: impl Fn(u64) -> Option<daw_core::time::MusicalTime>,
) -> Option<Vec<u64>> {
    scan_edges(start, frames, |bar| {
        tempo.sample_frame_at(bar_time(bar)?, sample_rate).ok()
    })
}

/// Bar edges for a captured project, following its tempo and meter changes.
pub(super) fn project_bar_edges(
    project: &super::Project,
    sample_rate: u32,
    start: u64,
    frames: u64,
) -> Option<Vec<u64>> {
    let initial = project.time_signature;
    let changes = &project.meter_changes;
    bar_edges(&project.tempo_map, sample_rate, start, frames, |bar| {
        Some(daw_core::MusicalTime::from_ticks(
            daw_core::meter::bar_start_tick(changes, initial, bar),
        ))
    })
}

#[cfg(test)]
#[path = "studio_mastering_scan_tests.rs"]
mod tests;
