// SPDX-License-Identifier: GPL-3.0-or-later
//! Marker edits on the saved piecewise warp map.
//!
//! Every edit keeps the map's own contract: the first and last anchors are
//! the clip's protected endpoints, and anchors increase strictly on both the
//! source-frame and tick axes. An edit that cannot keep it is refused before
//! anything changes, so a failed gesture never leaves a half-edited map.
//!
//! A marker has no saved identity. Its source frame, in the map's own sample
//! rate, is the key a gesture holds on to: dragging a marker changes only its
//! tick, so the key stays valid for the whole drag.

use std::fmt;

use crate::model::{WarpAnchor, WarpMap};

/// Why a marker edit was refused. The map is unchanged in every case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarpEditError {
    /// The map itself is not a valid piecewise map.
    InvalidMap,
    /// The position is outside the clip's source or timeline range.
    OutOfRange,
    /// The first and last anchors belong to the clip trim and cannot be
    /// added again, moved or deleted.
    ProtectedEndpoint,
    /// A marker already sits on that source frame.
    DuplicateSource,
    /// No marker sits on that source frame.
    NoSuchMarker,
    /// The neighbours leave no whole tick for the marker to occupy.
    EmptyInterval,
}

impl fmt::Display for WarpEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidMap => "the warp map is not valid",
            Self::OutOfRange => "that position is outside the clip",
            Self::ProtectedEndpoint => "the clip's start and end markers are fixed",
            Self::DuplicateSource => "a warp marker is already there",
            Self::NoSuchMarker => "there is no warp marker there",
            Self::EmptyInterval => "there is no room between the neighbouring markers",
        })
    }
}

impl std::error::Error for WarpEditError {}

impl WarpMap {
    fn checked(&self) -> Result<(WarpAnchor, WarpAnchor), WarpEditError> {
        let (Some(first), Some(last)) = (self.anchors.first(), self.anchors.last()) else {
            return Err(WarpEditError::InvalidMap);
        };
        self.validate(first.source_frame, last.source_frame, last.tick)
            .map_err(|_| WarpEditError::InvalidMap)?;
        Ok((*first, *last))
    }

    /// Index of the interior marker keyed by `source_frame`.
    fn interior_index(&self, source_frame: u64) -> Result<usize, WarpEditError> {
        let (first, last) = self.checked()?;
        if source_frame == first.source_frame || source_frame == last.source_frame {
            return Err(WarpEditError::ProtectedEndpoint);
        }
        self.anchors
            .binary_search_by_key(&source_frame, |a| a.source_frame)
            .map_err(|_| WarpEditError::NoSuchMarker)
    }

    fn insert_anchor(&mut self, anchor: WarpAnchor) -> Result<usize, WarpEditError> {
        let (first, last) = self.checked()?;
        if anchor.source_frame == first.source_frame || anchor.source_frame == last.source_frame {
            return Err(WarpEditError::ProtectedEndpoint);
        }
        if anchor.source_frame < first.source_frame || anchor.source_frame > last.source_frame {
            return Err(WarpEditError::OutOfRange);
        }
        let index = match self
            .anchors
            .binary_search_by_key(&anchor.source_frame, |a| a.source_frame)
        {
            Ok(_) => return Err(WarpEditError::DuplicateSource),
            Err(index) => index,
        };
        let (before, after) = (self.anchors[index - 1], self.anchors[index]);
        if anchor.tick <= before.tick || anchor.tick >= after.tick {
            return Err(WarpEditError::EmptyInterval);
        }
        self.anchors.insert(index, anchor);
        Ok(index)
    }

    /// Add a marker at `source_frame` (in the map's sample rate) on the
    /// current interpolation, so nothing moves until the marker is dragged.
    pub fn insert_marker_at_source(&mut self, source_frame: u64) -> Result<usize, WarpEditError> {
        self.checked()?;
        // Endpoint, range and duplicate checks come first so they report the
        // real reason rather than a failed conversion.
        let (first, last) = (self.anchors[0], self.anchors[self.anchors.len() - 1]);
        if source_frame == first.source_frame || source_frame == last.source_frame {
            return Err(WarpEditError::ProtectedEndpoint);
        }
        let tick = self
            .source_to_tick(source_frame, self.sample_rate)
            .ok_or(WarpEditError::OutOfRange)?;
        self.insert_anchor(WarpAnchor { source_frame, tick })
    }

    /// Add a marker under clip-local `tick`, taking its source frame from the
    /// inverse map. This is the double-click in the editor.
    pub fn insert_marker_at_tick(&mut self, tick: i64) -> Result<usize, WarpEditError> {
        let (_, last) = self.checked()?;
        if tick == 0 || tick == last.tick {
            return Err(WarpEditError::ProtectedEndpoint);
        }
        let source_frame = self
            .tick_to_source(tick, self.sample_rate)
            .ok_or(WarpEditError::OutOfRange)?;
        self.insert_anchor(WarpAnchor { source_frame, tick })
    }

    /// Move the marker keyed by `source_frame` to clip-local `tick`. The
    /// source frame stays fixed. The caller snaps in project time first; the
    /// tick is then clamped strictly inside the neighbouring markers, so a
    /// drag can never cross or land on one. Returns the tick that was applied.
    pub fn move_marker(&mut self, source_frame: u64, tick: i64) -> Result<i64, WarpEditError> {
        let index = self.interior_index(source_frame)?;
        let low = self.anchors[index - 1].tick + 1;
        // A valid map already holds the marker strictly between its
        // neighbours, so this range always contains at least its own tick.
        let high = self.anchors[index + 1].tick - 1;
        let applied = tick.clamp(low, high);
        self.anchors[index].tick = applied;
        Ok(applied)
    }

    /// Delete the interior marker keyed by `source_frame`. Its two segments
    /// become one straight segment between the neighbours.
    pub fn delete_marker(&mut self, source_frame: u64) -> Result<WarpAnchor, WarpEditError> {
        let index = self.interior_index(source_frame)?;
        Ok(self.anchors.remove(index))
    }

    /// Add a marker on the current interpolation for every proposed source
    /// frame that has room, leaving existing markers exactly as they are.
    /// Returns how many were added; zero means the map is unchanged.
    pub fn insert_missing_markers(
        &mut self,
        source_frames: &[u64],
    ) -> Result<usize, WarpEditError> {
        self.checked()?;
        // Ticks come from the original map. If two proposals round to the
        // same tick, prefer the earlier source frame.
        let original = self.clone();
        let mut ordered = source_frames.to_vec();
        ordered.sort_unstable();
        ordered.dedup();
        let mut added = 0;
        for source_frame in ordered {
            let Some(tick) = original.source_to_tick(source_frame, original.sample_rate) else {
                continue;
            };
            if self
                .insert_anchor(WarpAnchor { source_frame, tick })
                .is_ok()
            {
                added += 1;
            }
        }
        Ok(added)
    }

    /// Keep the marker keyed by `source_frame` and everything before it, then
    /// run one straight segment from it to the clip's end marker. The clip's
    /// start marker is accepted, which straightens the whole clip. Returns
    /// how many markers were removed; zero means the map is unchanged.
    pub fn straighten_from(&mut self, source_frame: u64) -> Result<usize, WarpEditError> {
        let (_, last) = self.checked()?;
        if source_frame == last.source_frame {
            return Err(WarpEditError::ProtectedEndpoint);
        }
        let index = self
            .anchors
            .binary_search_by_key(&source_frame, |a| a.source_frame)
            .map_err(|_| WarpEditError::NoSuchMarker)?;
        let end = self.anchors.len() - 1;
        let removed = end - index - 1;
        self.anchors.drain(index + 1..end);
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::WarpEditError;
    use crate::PPQ;
    use crate::model::{WarpAnchor, WarpMap};

    const RATE: u32 = 48_000;

    fn anchor(source_frame: u64, tick: i64) -> WarpAnchor {
        WarpAnchor { source_frame, tick }
    }

    /// Two bars of a 90 BPM loop followed at 120 BPM: 256,000 source frames
    /// over 7,680 ticks.
    fn straight() -> WarpMap {
        WarpMap {
            sample_rate: RATE,
            anchors: vec![anchor(0, 0), anchor(256_000, 7_680)],
        }
    }

    /// Output frame of a clip-local tick at a constant tempo.
    fn output_frame(tick: i64, bpm: f64) -> i64 {
        (tick as f64 * 60.0 * f64::from(RATE) / (PPQ as f64 * bpm)).round() as i64
    }

    #[test]
    fn inserting_a_marker_on_a_segment_leaves_timing_intact() {
        let before = straight();
        let mut map = before.clone();
        assert_eq!(map.insert_marker_at_source(64_000), Ok(1));
        assert_eq!(map.anchors[1], anchor(64_000, 1_920));
        assert_eq!(map.insert_marker_at_tick(3_840), Ok(2));
        assert_eq!(map.anchors[2], anchor(128_000, 3_840));
        map.validate(0, 256_000, 7_680).unwrap();
        for tick in (0..=7_680).step_by(7) {
            assert_eq!(
                map.tick_to_source(tick, RATE),
                before.tick_to_source(tick, RATE),
                "tick {tick}"
            );
        }
        for frame in (0..=256_000).step_by(997) {
            assert_eq!(
                map.source_to_tick(frame, RATE),
                before.source_to_tick(frame, RATE),
                "frame {frame}"
            );
        }
    }

    #[test]
    fn moving_changes_only_the_chosen_marker_and_deleting_restores_the_neighbours() {
        let mut map = straight();
        map.insert_marker_at_source(64_000).unwrap();
        map.insert_marker_at_source(128_000).unwrap();
        let inserted = map.clone();

        assert_eq!(map.move_marker(64_000, 2_880), Ok(2_880));
        assert_eq!(
            map.anchors,
            [
                anchor(0, 0),
                anchor(64_000, 2_880),
                anchor(128_000, 3_840),
                anchor(256_000, 7_680)
            ]
        );
        map.validate(0, 256_000, 7_680).unwrap();
        // One beat later on the timeline, and nothing after the neighbour moved.
        assert_eq!(map.source_to_tick(64_000, RATE), Some(2_880));
        assert_eq!(map.source_to_tick(192_000, RATE), Some(5_760));

        assert_eq!(map.delete_marker(64_000), Ok(anchor(64_000, 2_880)));
        assert_eq!(map.source_to_tick(64_000, RATE), Some(1_920));
        map.insert_marker_at_source(64_000).unwrap();
        assert_eq!(map, inserted);
    }

    #[test]
    fn a_drag_past_a_neighbour_clamps_strictly_inside_it() {
        let mut map = straight();
        map.insert_marker_at_source(64_000).unwrap();
        map.insert_marker_at_source(128_000).unwrap();
        assert_eq!(map.move_marker(64_000, 9_000), Ok(3_839));
        assert_eq!(map.move_marker(64_000, -50), Ok(1));
        assert_eq!(map.move_marker(128_000, 0), Ok(2));
        map.validate(0, 256_000, 7_680).unwrap();
        let sources: Vec<u64> = map.anchors.iter().map(|a| a.source_frame).collect();
        assert_eq!(sources, [0, 64_000, 128_000, 256_000]);
    }

    #[test]
    fn refused_edits_leave_the_map_untouched() {
        let mut map = straight();
        map.insert_marker_at_source(64_000).unwrap();
        let before = map.clone();

        assert_eq!(
            map.insert_marker_at_source(64_000),
            Err(WarpEditError::DuplicateSource)
        );
        for endpoint in [0, 256_000] {
            assert_eq!(
                map.insert_marker_at_source(endpoint),
                Err(WarpEditError::ProtectedEndpoint)
            );
            assert_eq!(
                map.move_marker(endpoint, 100),
                Err(WarpEditError::ProtectedEndpoint)
            );
            assert_eq!(
                map.delete_marker(endpoint),
                Err(WarpEditError::ProtectedEndpoint)
            );
        }
        assert_eq!(
            map.insert_marker_at_tick(0),
            Err(WarpEditError::ProtectedEndpoint)
        );
        assert_eq!(
            map.insert_marker_at_tick(7_680),
            Err(WarpEditError::ProtectedEndpoint)
        );
        assert_eq!(
            map.insert_marker_at_source(256_001),
            Err(WarpEditError::OutOfRange)
        );
        assert_eq!(
            map.insert_marker_at_tick(7_681),
            Err(WarpEditError::OutOfRange)
        );
        assert_eq!(
            map.insert_marker_at_tick(-1),
            Err(WarpEditError::OutOfRange)
        );
        assert_eq!(
            map.move_marker(1_234, 100),
            Err(WarpEditError::NoSuchMarker)
        );
        assert_eq!(map.delete_marker(1_234), Err(WarpEditError::NoSuchMarker));
        assert_eq!(
            map.straighten_from(256_000),
            Err(WarpEditError::ProtectedEndpoint)
        );
        assert_eq!(map.straighten_from(1_234), Err(WarpEditError::NoSuchMarker));
        assert_eq!(map, before);

        // Neighbours one tick apart leave nowhere to put a new marker.
        let mut tight = WarpMap {
            sample_rate: RATE,
            anchors: vec![anchor(0, 0), anchor(100, 1), anchor(200, 2), anchor(300, 3)],
        };
        let before = tight.clone();
        assert_eq!(
            tight.insert_marker_at_source(150),
            Err(WarpEditError::EmptyInterval)
        );
        // The only legal tick for a hemmed-in marker is the one it has.
        assert_eq!(tight.move_marker(100, 5), Ok(1));
        assert_eq!(tight, before);

        let mut broken = WarpMap {
            sample_rate: RATE,
            anchors: vec![
                anchor(0, 0),
                anchor(50, 80),
                anchor(40, 90),
                anchor(100, 100),
            ],
        };
        let before = broken.clone();
        assert_eq!(
            broken.insert_marker_at_source(20),
            Err(WarpEditError::InvalidMap)
        );
        assert_eq!(broken.move_marker(50, 85), Err(WarpEditError::InvalidMap));
        assert_eq!(broken.delete_marker(50), Err(WarpEditError::InvalidMap));
        assert_eq!(broken.straighten_from(50), Err(WarpEditError::InvalidMap));
        assert_eq!(
            broken.insert_missing_markers(&[20]),
            Err(WarpEditError::InvalidMap)
        );
        assert_eq!(broken, before);
    }

    #[test]
    fn applying_proposed_beats_adds_only_the_missing_ones() {
        let mut map = straight();
        map.insert_marker_at_source(64_000).unwrap();
        map.move_marker(64_000, 2_880).unwrap();
        let beats: Vec<u64> = (0..=8).rev().map(|beat| beat * 32_000).collect();
        // Both endpoints and the existing marker are skipped.
        assert_eq!(map.insert_missing_markers(&beats), Ok(6));
        map.validate(0, 256_000, 7_680).unwrap();
        assert_eq!(map.anchors.len(), 9);
        assert_eq!(map.anchors[2], anchor(64_000, 2_880));
        // New markers sit on the interpolation that was there before Apply.
        assert_eq!(map.anchors[1], anchor(32_000, 1_440));
        assert_eq!(map.anchors[3], anchor(96_000, 3_680));
        let applied = map.clone();
        assert_eq!(map.insert_missing_markers(&beats), Ok(0));
        assert_eq!(map, applied);
    }

    #[test]
    fn proposals_that_round_to_the_same_tick_keep_the_earliest_frame() {
        let map = WarpMap {
            sample_rate: RATE,
            anchors: vec![anchor(0, 0), anchor(1_000, 10)],
        };
        for proposals in [[145, 115], [115, 145]] {
            let mut edited = map.clone();
            assert_eq!(edited.insert_missing_markers(&proposals), Ok(1));
            assert_eq!(edited.anchors[1], anchor(115, 1));
        }
    }

    #[test]
    fn straightening_keeps_the_prefix_and_the_end_marker() {
        let mut map = straight();
        for beat in 1..8 {
            map.insert_marker_at_source(beat * 32_000).unwrap();
        }
        map.move_marker(64_000, 2_400).unwrap();
        map.move_marker(160_000, 5_000).unwrap();
        let prefix = map.anchors[..=3].to_vec();

        assert_eq!(map.straighten_from(96_000), Ok(4));
        assert_eq!(map.anchors[..=3], prefix[..]);
        assert_eq!(map.anchors.len(), 5);
        assert_eq!(map.anchors[4], anchor(256_000, 7_680));
        map.validate(0, 256_000, 7_680).unwrap();
        // Half-way along the new suffix, in source frames and in ticks.
        assert_eq!(map.source_to_tick(176_000, RATE), Some(5_280));
        assert_eq!(map.straighten_from(96_000), Ok(0));

        assert_eq!(map.straighten_from(0), Ok(3));
        assert_eq!(map, straight());
    }

    #[test]
    fn warp_markers_round_trip_with_trim_tempo_changes() {
        // A clip that starts at bar 3 beat 2 of the project and was trimmed
        // 12,000 frames into its file: two bars of 90 BPM audio at 48 kHz.
        let clip_start: i64 = 2 * 4 * PPQ + PPQ;
        let trim: u64 = 12_000;
        let mut map = WarpMap {
            sample_rate: RATE,
            anchors: vec![anchor(trim, 0), anchor(trim + 256_000, 7_680)],
        };
        for beat in [2_u64, 4, 6] {
            map.insert_marker_at_source(trim + beat * 32_000).unwrap();
        }

        // The pointer is snapped on the project grid, then made clip-local.
        let snapped_project_tick = clip_start + 3 * PPQ;
        assert_eq!(
            map.move_marker(trim + 64_000, snapped_project_tick - clip_start),
            Ok(2_880)
        );
        map.validate(trim, trim + 256_000, 7_680).unwrap();

        let ticks: Vec<i64> = map.anchors.iter().map(|a| a.tick).collect();
        let sources: Vec<u64> = map.anchors.iter().map(|a| a.source_frame - trim).collect();
        assert_eq!(ticks, [0, 2_880, 3_840, 5_760, 7_680]);
        assert_eq!(sources, [0, 64_000, 128_000, 192_000, 256_000]);

        // Saved and reopened, the markers keep their identity and order.
        let saved = serde_json::to_vec(&map).unwrap();
        let reopened: WarpMap = serde_json::from_slice(&saved).unwrap();
        assert_eq!(reopened, map);

        // The map is musical: a tempo change moves every marker with the
        // grid. The moved beat stays one beat late at either tempo.
        for bpm in [120.0, 100.0] {
            let beat = output_frame(PPQ, bpm);
            let moved = output_frame(reopened.source_to_tick(trim + 64_000, RATE).unwrap(), bpm);
            assert_eq!(moved, 3 * beat, "{bpm} BPM");
            let neighbour =
                output_frame(reopened.source_to_tick(trim + 128_000, RATE).unwrap(), bpm);
            assert_eq!(neighbour, 4 * beat, "{bpm} BPM");
        }
        // The same map read at another device rate lands on the same ticks.
        assert_eq!(
            reopened.source_to_tick((trim + 64_000) * 441 / 480, 44_100),
            Some(2_880)
        );

        // Trimming the left edge to the moved marker rebases the rest.
        let right = reopened.trimmed(2_880, 7_680).unwrap();
        right
            .validate(trim + 64_000, trim + 256_000, 4_800)
            .unwrap();
        let ticks: Vec<i64> = right.anchors.iter().map(|a| a.tick).collect();
        assert_eq!(ticks, [0, 960, 2_880, 4_800]);
        // A further edit on the trimmed clip still keys on the source frame.
        let mut right = right;
        assert_eq!(right.delete_marker(trim + 128_000).map(|a| a.tick), Ok(960));
        assert_eq!(right.source_to_tick(trim + 128_000, RATE), Some(1_440));
        right
            .validate(trim + 64_000, trim + 256_000, 4_800)
            .unwrap();
    }
}
