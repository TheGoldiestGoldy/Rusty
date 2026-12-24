// SPDX-License-Identifier: GPL-3.0-or-later
// TAP: tap tempo next to the tempo LCD.
//
// The tempo is the average interval of the last four taps (three gaps).
// A pause longer than TAP_RESET starts a new burst. While a burst is live
// the history treats it as one gesture, so one burst is one undo step.

use super::*;

/// Idle time after which the next tap starts a new burst.
const TAP_RESET: Duration = Duration::from_secs(2);
/// Taps averaged into the tempo.
const TAP_COUNT: usize = 4;

#[derive(Default)]
pub(super) struct TapTempo {
    /// Newest last; at most TAP_COUNT entries.
    pub(super) taps: Vec<Instant>,
}

impl TapTempo {
    /// Register a tap. Returns the tempo once the burst has two taps.
    pub(super) fn tap(&mut self, now: Instant) -> Option<f64> {
        if self
            .taps
            .last()
            .is_some_and(|last| now.saturating_duration_since(*last) > TAP_RESET)
        {
            self.taps.clear();
        }
        self.taps.push(now);
        if self.taps.len() > TAP_COUNT {
            self.taps.remove(0);
        }
        let (first, last) = (self.taps.first()?, self.taps.last()?);
        let gaps = self.taps.len().checked_sub(1).filter(|gaps| *gaps > 0)?;
        let interval = last.saturating_duration_since(*first).as_secs_f64() / gaps as f64;
        if interval <= 0.0 {
            return None;
        }
        Some(((60.0 / interval).clamp(20.0, 300.0) * 10.0).round() / 10.0)
    }

    /// A burst is live until TAP_RESET after its last tap.
    pub(super) fn burst_active(&self, now: Instant) -> bool {
        self.taps
            .last()
            .is_some_and(|last| now.saturating_duration_since(*last) <= TAP_RESET)
    }

    /// Time until the live burst ends, for a repaint that commits it.
    pub(super) fn burst_remaining(&self, now: Instant) -> Option<Duration> {
        let last = self.taps.last()?;
        TAP_RESET.checked_sub(now.saturating_duration_since(*last))
    }
}

impl Studio {
    /// TAP key: set the project tempo from the tap burst.
    pub(super) fn tap_tempo(&mut self, now: Instant) -> bool {
        let Some(bpm) = self.tap.tap(now) else {
            self.status = "tap • keep tapping on the beat".into();
            return false;
        };
        let current = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |t| t.bpm());
        self.status = format!("TAP • {bpm:.1} BPM");
        if (current - bpm).abs() < 1e-6 {
            return false;
        }
        let Ok(tempo) = Tempo::from_bpm(bpm) else {
            return false;
        };
        let _ = self.project.tempo_map.insert(MusicalTime::ZERO, tempo);
        self.dirty = true;
        self.note_recording_plan_changed();
        true
    }
}

#[cfg(test)]
mod tap_tempo_tests {
    use super::*;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn tap_tempo_averages_the_last_four_taps_and_resets_after_two_seconds() {
        let base = Instant::now();
        let mut tap = TapTempo::default();
        assert_eq!(tap.tap(at(base, 0)), None);
        // 500 ms gaps: 120 BPM.
        assert_eq!(tap.tap(at(base, 500)), Some(120.0));
        assert_eq!(tap.tap(at(base, 1000)), Some(120.0));
        // Gaps 500, 500, 400: average 466.67 ms over the last four taps.
        assert_eq!(tap.tap(at(base, 1400)), Some(128.6));
        // Fifth tap drops the first: gaps 500, 400, 400 -> 433.33 ms.
        assert_eq!(tap.tap(at(base, 1800)), Some(138.5));
        assert!(tap.burst_active(at(base, 3800)));
        assert!(!tap.burst_active(at(base, 3801)));
        // After 2 s idle a new burst starts: one tap gives no tempo.
        assert_eq!(tap.tap(at(base, 4000)), None);
        assert_eq!(tap.tap(at(base, 4750)), Some(80.0));
        // Very slow or very fast taps clamp to the tempo range.
        let mut fast = TapTempo::default();
        fast.tap(at(base, 0));
        assert_eq!(fast.tap(at(base, 10)), Some(300.0));
        let mut slow = TapTempo::default();
        slow.tap(at(base, 0));
        assert_eq!(slow.tap(at(base, 1999)), Some(30.0));
    }

    #[test]
    fn a_tap_burst_is_one_undo_step() {
        let mut studio = Studio::with_sample_rate(44_100);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let mut history = ProjectHistory::new(&studio.project);
        let base = Instant::now();
        let selection = EditorSelection::default();
        for (ms, expect) in [(0, 120.0), (600, 100.0), (1200, 100.0), (1700, 105.9)] {
            let now = at(base, ms);
            studio.tap_tempo(now);
            let bpm = studio
                .project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .unwrap()
                .bpm();
            assert!((bpm - expect).abs() < 1e-9, "{ms}: {bpm}");
            history.observe(
                &mut studio.project,
                selection.clone(),
                studio.tap.burst_active(now),
            );
        }
        // Burst over: the next check commits exactly one entry.
        history.observe(
            &mut studio.project,
            selection.clone(),
            studio.tap.burst_active(at(base, 3800)),
        );
        assert_eq!(history.undo_len(), 1);
        history.undo(&mut studio.project, selection);
        let bpm = studio
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .unwrap()
            .bpm();
        assert!((bpm - 120.0).abs() < 1e-9);
    }
}
