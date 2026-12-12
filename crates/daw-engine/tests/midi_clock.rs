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

#[test]
fn midi_clock_input_follows_within_point_one_bpm_and_relocks() {
    use daw_engine::midi_clock::ClockFollower;
    let mut follow = ClockFollower::default();
    let mut now = 1_000_000_000_u64;
    for bpm in [123.25, 88.125, 172.0] {
        let start = now;
        let mut last = None;
        for i in 0_u32..=96 {
            let ideal = start + (f64::from(i) * 60e9 / (24. * bpm)).round() as u64;
            now = ideal + [0, 100_000, 20_000, 80_000][i as usize % 4];
            last = follow.pulse(now);
        }
        let lock = last.unwrap();
        assert!((lock.bpm - bpm).abs() < 0.1);
        assert!(lock.phase_ns.abs() < 300_000);
        now += 1_000_000_000;
        assert!(follow.pulse(now).is_none());
    }
}

#[test]
fn midi_clock_transport_and_song_position_decode_without_consuming_notes() {
    use daw_engine::midi_clock::ClockMessage::{self, *};
    for (bytes, expected) in [
        (&[0xfa][..], Start),
        (&[0xfc], Stop),
        (&[0xfb], Continue),
        (&[0xf8], Pulse),
        (&[0xf2, 1, 2], SongPosition(257)),
    ] {
        assert_eq!(ClockMessage::from_bytes(bytes), Some(expected));
    }
    for bytes in [
        &[0x90, 60, 90][..],
        &[0xf2, 2],
        &[0xf2, 128, 0],
        &[0xfe],
        &[],
    ] {
        assert_eq!(ClockMessage::from_bytes(bytes), None);
    }
}

#[test]
fn external_follow_keeps_the_saved_ramp_and_every_pre_anchor_frame() {
    let mut saved = TempoMap::new(Tempo::from_bpm(90.).unwrap());
    saved
        .insert(
            MusicalTime::from_ticks(9600),
            Tempo::from_bpm(170.).unwrap(),
        )
        .unwrap();
    saved.set_ramp(MusicalTime::ZERO, true);
    let original = saved.clone();
    let anchor = MusicalTime::from_ticks(2400);
    let projected =
        daw_engine::midi_clock::followed_map(&saved, anchor, Tempo::from_bpm(135.).unwrap())
            .unwrap();
    for tick in (0..=2400).step_by(7) {
        let t = MusicalTime::from_ticks(tick);
        assert_eq!(
            saved.sample_frame_at(t, 48000),
            projected.sample_frame_at(t, 48000)
        );
    }
    assert_eq!(
        saved.sample_frame_at(anchor, 48000),
        projected.sample_frame_at(anchor, 48000)
    );
    assert_eq!(
        projected.bpm_at(MusicalTime::from_ticks(2500)).unwrap(),
        135.
    );
    assert_eq!(saved, original);
}
