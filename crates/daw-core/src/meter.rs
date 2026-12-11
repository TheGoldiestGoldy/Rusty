// SPDX-License-Identifier: GPL-3.0-or-later
//! Bar-indexed meter changes. [`crate::model::Project::time_signature`] is the
//! meter from bar 0 until the first change; a change at bar `N` applies from
//! the start of bar `N`. Helpers convert between absolute ticks and bars
//! for the transport position and arrangement timeline.

use crate::time::{PPQ, TimeSignature};

pub(crate) fn deserialize_changes<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(u32, TimeSignature)>, D::Error> {
    use serde::{Deserialize, de::Error};
    let mut changes = Vec::<(u32, TimeSignature)>::deserialize(deserializer)?;
    for (_, signature) in &changes {
        TimeSignature::new(signature.numerator, signature.denominator).map_err(D::Error::custom)?;
    }
    changes.sort_by_key(|entry| entry.0);
    if changes.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(D::Error::custom("two time signatures at the same bar"));
    }
    Ok(changes)
}

/// Ticks in one bar of `signature`. Exact for every valid signature: a whole
/// note is `4 * PPQ` ticks and denominators are powers of two up to 32, which
/// always divide it.
pub fn bar_ticks(signature: TimeSignature) -> i64 {
    let valid = TimeSignature::new(signature.numerator, signature.denominator).unwrap_or_default();
    i64::from(valid.numerator) * (4 * PPQ / i64::from(valid.denominator))
}

/// Sort changes by bar and drop duplicates at the same bar. The model keeps
/// the list in this shape; helpers assume it.
pub fn normalize(changes: &mut Vec<(u32, TimeSignature)>) {
    changes.sort_by_key(|&(bar, _)| bar);
    changes.dedup_by_key(|&mut (bar, _)| bar);
}

/// Set (or replace) the meter from `bar` on, keeping the list sorted. A change
/// before a later change remains an explicit anchor for subsequent edits.
/// A redundant trailing change is dropped.
pub fn set_meter(
    changes: &mut Vec<(u32, TimeSignature)>,
    initial: TimeSignature,
    bar: u32,
    signature: TimeSignature,
) {
    changes.retain(|&(b, _)| b != bar);
    if changes.last().is_some_and(|&(next, _)| next > bar)
        || meter_at(changes, initial, u64::from(bar)) != signature
    {
        changes.push((bar, signature));
        normalize(changes);
    }
}

/// Meter that applies at `bar`.
pub fn meter_at(
    changes: &[(u32, TimeSignature)],
    initial: TimeSignature,
    bar: u64,
) -> TimeSignature {
    let end = changes.partition_point(|&(change_bar, _)| u64::from(change_bar) <= bar);
    changes[..end]
        .last()
        .map_or(initial, |&(_, signature)| signature)
}

/// Tick where `bar` starts. Requires sorted `changes`.
pub fn bar_start_tick(changes: &[(u32, TimeSignature)], initial: TimeSignature, bar: u64) -> i64 {
    let mut tick = 0_i64;
    let mut current_bar = 0_u64;
    let mut meter = initial;
    for &(change_bar, change_meter) in changes {
        let change_bar = u64::from(change_bar);
        if change_bar >= bar {
            break;
        }
        tick += (change_bar - current_bar) as i64 * bar_ticks(meter);
        current_bar = change_bar;
        meter = change_meter;
    }
    let remaining_bars = i64::try_from(bar - current_bar).unwrap_or(i64::MAX);
    tick.saturating_add(remaining_bars.saturating_mul(bar_ticks(meter)))
}

/// `(bar, tick inside that bar)` for an absolute tick. Requires sorted
/// `changes`; walks segments, so it stays O(changes).
pub fn bar_and_offset_of_tick(
    changes: &[(u32, TimeSignature)],
    initial: TimeSignature,
    tick: i64,
) -> (u64, i64) {
    let tick = tick.max(0);
    let mut cursor = 0_i64;
    let mut bar = 0_u32;
    let mut meter = initial;
    for &(change_bar, change_meter) in changes {
        let span = i64::from(change_bar - bar) * bar_ticks(meter);
        if span > 0 && tick < cursor + span {
            break;
        }
        cursor += span;
        bar = change_bar;
        meter = change_meter;
    }
    let len = bar_ticks(meter).max(1);
    let within = (tick - cursor).max(0);
    (u64::from(bar) + (within / len) as u64, within % len)
}

/// Iterate `(bar, start_tick, meter)` for every bar that intersects
/// `[from_tick, to_tick)`. Incremental; use for ruler and grid drawing.
pub fn bars_in_tick_range(
    changes: &[(u32, TimeSignature)],
    initial: TimeSignature,
    from_tick: i64,
    to_tick: i64,
) -> impl Iterator<Item = (u64, i64, TimeSignature)> + '_ {
    let first = from_tick.max(0);
    let (mut bar, offset) = bar_and_offset_of_tick(changes, initial, first);
    let mut start = first - offset;
    std::iter::from_fn(move || {
        if first >= to_tick || start >= to_tick {
            return None;
        }
        let meter = meter_at(changes, initial, bar);
        let item = (bar, start, meter);
        start = start.saturating_add(bar_ticks(meter));
        bar += 1;
        Some(item)
    })
}

/// Meter changes with their absolute tick anchors, prepared for realtime lookups.
#[derive(Clone, Debug)]
pub struct MeterTimeline(Vec<(u64, i64, TimeSignature)>);

impl MeterTimeline {
    pub fn new(initial: TimeSignature, changes: &[(u32, TimeSignature)]) -> Self {
        let validated =
            |s: TimeSignature| TimeSignature::new(s.numerator, s.denominator).unwrap_or_default();
        let mut segments = vec![(0, 0, validated(initial))];
        for &(bar, signature) in changes {
            let bar = u64::from(bar);
            let (last_bar, last_tick, meter) = *segments.last().expect("initial meter");
            if bar == last_bar {
                *segments.last_mut().expect("initial meter") =
                    (bar, last_tick, validated(signature));
            } else if bar > last_bar {
                let tick = last_tick + (bar - last_bar) as i64 * bar_ticks(meter);
                segments.push((bar, tick, validated(signature)));
            }
        }
        Self(segments)
    }

    /// Tick where `bar` starts (the inverse of [`Self::bar_at_tick`]).
    /// Requires `bar` to be within the timeline; allocation-free.
    pub fn start_tick(&self, bar: u64) -> Option<i64> {
        let index = self
            .0
            .partition_point(|&(segment_bar, _, _)| segment_bar <= bar)
            .checked_sub(1)?;
        let (segment_bar, start, meter) = self.0[index];
        let delta = i64::try_from(bar - segment_bar).ok()?;
        start.checked_add(delta.checked_mul(bar_ticks(meter))?)
    }

    pub fn bar_at_tick(&self, tick: i64) -> (u64, i64, TimeSignature) {
        let tick = tick.max(0);
        let index = self
            .0
            .partition_point(|&(_, start, _)| start <= tick)
            .saturating_sub(1);
        let (bar, start, meter) = self.0[index];
        let length = bar_ticks(meter);
        let elapsed = tick - start;
        (
            bar + (elapsed / length) as u64,
            tick - elapsed % length,
            meter,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR: TimeSignature = TimeSignature {
        numerator: 4,
        denominator: 4,
    };
    const SEVEN_EIGHT: TimeSignature = TimeSignature {
        numerator: 7,
        denominator: 8,
    };

    #[test]
    fn project_loads_old_and_changed_meters_and_rejects_ambiguous_or_invalid_changes() {
        let project = crate::Project::new("Meter", crate::Tempo::default());
        let mut data = serde_json::to_value(&project).unwrap();
        assert!(data.get("meter_changes").is_none());
        assert_eq!(
            serde_json::from_value::<crate::Project>(data.clone()).unwrap(),
            project
        );
        data["meter_changes"] = serde_json::json!([[5, SEVEN_EIGHT], [3, FOUR]]);
        let changed: crate::Project = serde_json::from_value(data.clone()).unwrap();
        assert_eq!(changed.meter_changes, vec![(3, FOUR), (5, SEVEN_EIGHT)]);
        let saved = serde_json::to_string(&changed).unwrap();
        assert_eq!(
            serde_json::from_str::<crate::Project>(&saved).unwrap(),
            changed
        );
        for entries in [
            serde_json::json!([[3, FOUR], [3, SEVEN_EIGHT]]),
            serde_json::json!([[1, {"numerator": 4, "denominator": 0}]]),
        ] {
            data["meter_changes"] = entries;
            assert!(serde_json::from_value::<crate::Project>(data.clone()).is_err());
        }
    }

    #[test]
    fn bar_length_is_exact_for_any_signature() {
        assert_eq!(bar_ticks(FOUR), 3840);
        assert_eq!(bar_ticks(SEVEN_EIGHT), 3360);
        assert_eq!(bar_ticks(TimeSignature::new(3, 32).unwrap()), 360);
    }

    #[test]
    fn bar_five_in_seven_eight_starts_at_the_right_tick() {
        let changes = vec![(5_u32, SEVEN_EIGHT)];
        // Bars 0..5 are 4/4, then 7/8 from bar 5.
        assert_eq!(bar_start_tick(&changes, FOUR, 0), 0);
        assert_eq!(bar_start_tick(&changes, FOUR, 5), 5 * 3840);
        assert_eq!(bar_start_tick(&changes, FOUR, 6), 5 * 3840 + 3360);
        assert_eq!(meter_at(&changes, FOUR, 4), FOUR);
        assert_eq!(meter_at(&changes, FOUR, 5), SEVEN_EIGHT);
        // A tick inside bar 6 maps back to bar 6 with its offset.
        let bar6 = 5 * 3840 + 3360;
        assert_eq!(bar_and_offset_of_tick(&changes, FOUR, bar6 + 480), (6, 480));
        assert_eq!(bar_and_offset_of_tick(&changes, FOUR, bar6 - 1), (5, 3359));
    }

    #[test]
    fn iterating_bars_follows_meter_changes() {
        let changes = vec![(2_u32, SEVEN_EIGHT)];
        let bars: Vec<(u64, i64, TimeSignature)> =
            bars_in_tick_range(&changes, FOUR, 0, 2 * 3840).collect();
        assert_eq!(bars, vec![(0, 0, FOUR), (1, 3840, FOUR)]);
        // A range that starts inside a 7/8 bar yields that partial bar and
        // the following ones, with their shifted start ticks.
        let bars: Vec<(u64, i64, TimeSignature)> =
            bars_in_tick_range(&changes, FOUR, 7681, 7680 + 2 * 3360).collect();
        assert_eq!(
            bars,
            vec![(2, 7680, SEVEN_EIGHT), (3, 7680 + 3360, SEVEN_EIGHT)]
        );
    }

    #[test]
    fn meter_timeline_bar_starts_invert_bar_positions() {
        let three_four = TimeSignature::new(3, 4).unwrap();
        let changes = vec![(2_u32, SEVEN_EIGHT), (5, three_four)];
        let timeline = MeterTimeline::new(FOUR, &changes);
        for bar in 0..12_u64 {
            let (found_bar, start, meter) = timeline.bar_at_tick(timeline.start_tick(bar).unwrap());
            assert_eq!(found_bar, bar, "bar {bar} round-trips");
            assert_eq!(start, timeline.start_tick(bar).unwrap());
            assert_eq!(meter, meter_at(&changes, FOUR, bar));
        }
        assert_eq!(timeline.start_tick(0), Some(0));
        assert_eq!(timeline.start_tick(2), Some(2 * 3840));
        assert_eq!(timeline.start_tick(5), Some(2 * 3840 + 3 * 3360));
    }

    #[test]
    fn empty_viewports_and_extreme_positions_are_bounded() {
        assert_eq!(bars_in_tick_range(&[], FOUR, 1, 1).count(), 0);
        assert_eq!(bars_in_tick_range(&[], FOUR, 42, 3).count(), 0);
        let bars: Vec<_> = bars_in_tick_range(&[], FOUR, i64::MAX - 1, i64::MAX).collect();
        assert_eq!(bars.len(), 1);
        assert!(bars[0].0 > u64::from(u32::MAX));
        assert_eq!(bar_and_offset_of_tick(&[], FOUR, i64::MIN), (0, 0));
    }

    #[test]
    fn set_meter_preserves_edit_anchors_and_drops_a_redundant_trailing_change() {
        let mut changes: Vec<(u32, TimeSignature)> = Vec::new();
        set_meter(&mut changes, FOUR, 4, SEVEN_EIGHT);
        assert_eq!(changes, vec![(4, SEVEN_EIGHT)]);
        set_meter(&mut changes, FOUR, 2, FOUR);
        // Setting the initial meter again at a bar with no surrounding change
        // would be redundant; the helper keeps it because neighbours differ.
        assert_eq!(changes, vec![(2, FOUR), (4, SEVEN_EIGHT)]);
        set_meter(&mut changes, FOUR, 4, FOUR);
        assert_eq!(changes, vec![(2, FOUR)]);
        // Bar 0 replaces the initial signature.
        set_meter(&mut changes, FOUR, 0, SEVEN_EIGHT);
        assert_eq!(changes[0], (0, SEVEN_EIGHT));
    }
}
