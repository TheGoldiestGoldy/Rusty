// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::time::{MusicalTime, Tempo, TempoMap, TempoTimeline};
use daw_engine::midi_clock::ClockPulse;

#[test]
fn midi_clock_offline_jitter_under_half_ms() {
    for rate in [44_100, 48_000, 96_000] {
        let mut map = TempoMap::new(Tempo::from_bpm(123.25).unwrap());
        map.insert(
            MusicalTime::from_ticks(9600),
            Tempo::from_bpm(89.75).unwrap(),
        )
        .unwrap();
        let timeline = TempoTimeline::new(&map, rate).unwrap();
        for offset in [-193, 0, 271] {
            let mut cursor = ClockPulse::at_or_after(&timeline, 0);
            for pulse in 0..960 {
                let seconds = f64::from(pulse.min(240)) * 60.0 / (24.0 * 123.25)
                    + f64::from((pulse - 240_i32).max(0)) * 60.0 / (24.0 * 89.75);
                let actual = cursor.frame(&timeline, offset);
                let expected = (seconds * f64::from(rate) + offset as f64).max(0.0);
                assert!((actual as f64 - expected).abs() * 1000.0 / f64::from(rate) < 0.5);
                cursor.advance();
            }
        }
        let boundary = timeline.frame_at_tick(2440);
        assert_eq!(
            ClockPulse::at_or_after(&timeline, boundary).frame(&timeline, 0),
            boundary
        );
        assert_eq!(
            ClockPulse::at_or_after(&timeline, boundary + 1).frame(&timeline, 0),
            timeline.frame_at_tick(2480)
        );
    }
}
