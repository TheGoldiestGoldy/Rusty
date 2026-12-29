// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn a_slow_open_cannot_block_a_frame_or_steal_a_new_input() {
    let source = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, "hw:fixture"),
        label: "test input".into(),
        channels: 2,
    };
    let ctx = egui::Context::default();
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.add_audio_track();
    let track = studio.selected_track.unwrap();
    studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
    let (_, channels) = studio.track_capture_settings(Some(track)).unwrap();
    for change in ["disarm", "record", "project", "device", "loss", "unchanged"] {
        let (release, gate) = sync_channel(1);
        studio
            .spawn_input_open(track, &source, channels, move |_| {
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
                Err("device refused this open".into())
            })
            .unwrap();
        studio.poll_input_open(&ctx, &[track], &[]);
        assert!(studio.opening_input_for(track));
        let competing = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.fixture"),
            label: "same physical input through PulseAudio".into(),
            channels: 2,
        };
        assert!(studio.input_open_conflicts(&competing, &[track + 1]));
        assert_eq!(
            studio.audio_health.input_opening.as_ref().unwrap().source,
            source.id
        );
        assert!(studio.input_probes.is_empty());
        let mut wanted = vec![track];
        let mut recording = Vec::new();
        match change {
            "disarm" => wanted.clear(),
            "record" => recording.push(track),
            "project" => studio.project_generation += 1,
            "device" => studio.capture_devices = Some((Instant::now(), Ok(vec![]))),
            "loss" => studio.audio_health.test_engine_lost = true,
            _ => {}
        }
        studio.poll_input_open(&ctx, &wanted, &recording);
        assert_eq!(studio.opening_input_for(track), change == "unchanged");
        assert!(studio.input_open_conflicts(&source, &[track]));
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while studio.audio_health.input_opening.is_some() {
            studio.poll_input_open(&ctx, &wanted, &recording);
            assert!(Instant::now() < deadline, "{change}");
            std::thread::yield_now();
        }
        assert!(!studio.input_open_conflicts(&source, &[track]));
        if change == "unchanged" {
            assert!(matches!(
                studio.track_input_status(track),
                TrackInputStatus::Unavailable("device refused this open")
            ));
        } else {
            assert!(studio.input_probes.is_empty(), "stale reply after {change}");
            assert!(!studio.track_monitors.contains_key(&track));
        }
        studio.audio_health.test_engine_lost = false;
        studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone()])));
    }
}
