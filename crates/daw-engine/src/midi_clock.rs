// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::time::{PPQ, TempoTimeline};

const PULSE_TICKS: i64 = PPQ / 24;

/// Position on the project tempo map. Deadlines are always derived from an
/// absolute tick, so fractional frames never accumulate across clock pulses.
#[derive(Clone, Copy, Debug)]
pub struct ClockPulse(i64);

impl ClockPulse {
    pub fn at_or_after(timeline: &TempoTimeline, frame: u64) -> Self {
        Self(match frame.checked_sub(1) {
            Some(previous) => timeline.next_grid(previous, PULSE_TICKS),
            None => 0,
        })
    }

    pub fn frame(self, timeline: &TempoTimeline, offset_frames: i64) -> u64 {
        timeline
            .frame_at_tick(self.0)
            .saturating_add_signed(offset_frames)
    }

    pub fn advance(&mut self) {
        self.0 = self.0.saturating_add(PULSE_TICKS);
    }
}

/// Measured tempo and residual arrival error after bounded phase correction.
#[derive(Clone, Copy, Debug)]
pub struct ClockEstimate {
    pub bpm: f64,
    pub phase_ns: i64,
}

/// MIDI wire timestamps only, independent of the GUI's polling cadence.
#[derive(Debug, Default)]
pub struct ClockFollower {
    intervals: [u64; 24],
    next: usize,
    count: usize,
    previous: Option<u64>,
    phase: f64,
}

impl ClockFollower {
    pub fn pulse(&mut self, time_ns: u64) -> Option<ClockEstimate> {
        let previous = self.previous.replace(time_ns)?;
        let interval = time_ns.saturating_sub(previous);
        // Ignore duplicate or backwards stamps; reacquire after a missing source.
        if interval == 0 {
            self.previous = Some(previous);
            return None;
        }
        if interval > 250_000_000 {
            *self = Self {
                previous: Some(time_ns),
                ..Self::default()
            };
            return None;
        }
        self.intervals[self.next] = interval;
        self.next = (self.next + 1) % self.intervals.len();
        self.count = (self.count + 1).min(self.intervals.len());
        if self.count < self.intervals.len() {
            return None;
        }
        let mut sorted = self.intervals;
        sorted.sort_unstable();
        let median = (sorted[11] + sorted[12]) / 2;
        let mut sum = 0;
        let mut accepted = 0;
        for dt in sorted {
            if dt.abs_diff(median) <= median / 4 {
                sum += dt;
                accepted += 1;
            }
        }
        if accepted < 12 {
            self.phase = 0.;
            return None;
        }
        let period = sum as f64 / f64::from(accepted);
        let predicted = if self.phase == 0. {
            time_ns as f64
        } else {
            self.phase + period
        };
        let error = time_ns as f64 - predicted;
        self.phase = predicted + error.clamp(-period / 24., period / 24.);
        Some(ClockEstimate {
            bpm: 60e9 / (period * 24.),
            phase_ns: (time_ns as f64 - self.phase).round() as i64,
        })
    }
}

/// Only complete supported system messages reach the clock receiver. Channel
/// voice traffic continues through the existing note and mapping router.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockMessage {
    Pulse,
    Start,
    Continue,
    Stop,
    SongPosition(u16),
}

impl ClockMessage {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0xf8] => Some(Self::Pulse),
            [0xfa] => Some(Self::Start),
            [0xfb] => Some(Self::Continue),
            [0xfc] => Some(Self::Stop),
            [0xf2, low, high] if *low < 128 && *high < 128 => Some(Self::SongPosition(
                u16::from(*low) | (u16::from(*high) << 7),
            )),
            _ => None,
        }
    }
}

/// Replace the future part of a *runtime* tempo map. Preserve the exact
/// authored ramp up to the anchor by recording its interpolated endpoint
/// before inserting the external tempo on the next musical tick.
pub fn followed_map(
    current: &daw_core::TempoMap,
    anchor: daw_core::MusicalTime,
    tempo: daw_core::Tempo,
) -> Result<daw_core::TempoMap, daw_core::TimeError> {
    use daw_core::{MusicalTime, Tempo};
    let mut map = current.clone();
    let boundary_tempo = Tempo::from_bpm(current.bpm_at(anchor)?)?;
    for (at, _) in current.changes().filter(|(at, _)| *at > anchor) {
        map.remove(at);
    }
    map.insert(anchor, boundary_tempo)?;
    map.set_ramp(anchor, false);
    map.insert(
        MusicalTime::from_ticks(anchor.ticks().saturating_add(1)),
        tempo,
    )?;
    Ok(map)
}
