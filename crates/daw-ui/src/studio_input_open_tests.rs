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

#[test]
fn poll_track_input_keeps_a_pending_open_for_another_wanted_track() {
    let source = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Alsa, "hw:fixture"),
        label: "direct input".into(),
        channels: 2,
    };
    let other = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.fixture"),
        label: "same input through PulseAudio".into(),
        channels: 2,
    };
    let ctx = egui::Context::default();
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.backend = Backend::Alsa;
    studio.add_audio_track();
    let first = studio.selected_track.unwrap();
    studio.add_audio_track();
    let second = studio.selected_track.unwrap();
    studio.selected_track = Some(first);
    studio.project.track_mut(first).unwrap().record_input_id = Some(source.saved_id().into_owned());
    studio.project.track_mut(second).unwrap().record_input_id = Some(other.saved_id().into_owned());
    studio.project.track_mut(second).unwrap().armed = true;
    studio.capture_devices = Some((Instant::now(), Ok(vec![source.clone(), other.clone()])));
    let (_, channels) = studio.track_capture_settings(Some(first)).unwrap();
    let (release, gate) = sync_channel(1);
    studio
        .spawn_input_open(first, &source, channels, move |_| {
            gate.recv_timeout(Duration::from_secs(5)).unwrap();
            Err("device refused this open".into())
        })
        .unwrap();
    studio.poll_input_open(&ctx, &[first], &[]);
    assert_eq!(
        studio.audio_health.input_opening.as_ref().unwrap().source,
        source.id
    );

    studio.poll_track_input(&ctx);

    assert_eq!(
        studio.audio_health.input_opening.as_ref().unwrap().source,
        source.id
    );
    assert!(!studio.opening_input_for(second));
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while studio.audio_health.input_opening.is_some() {
        studio.poll_input_open(&ctx, &[first], &[]);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn pending_input_alias_policy_covers_backend_pairs() {
    let alsa = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:fixture");
    let alsa_default = cpal::DeviceId::new(cpal::HostId::Alsa, "default");
    let alsa_other = cpal::DeviceId::new(cpal::HostId::Alsa, "hw:other");
    let pulse = cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.fixture");
    let pulse_other = cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.other");

    assert!(input_sources_may_alias(&alsa, &pulse));
    assert!(input_sources_may_alias(&pulse, &alsa));
    assert!(input_sources_may_alias(&alsa, &alsa_default));
    assert!(input_sources_may_alias(&alsa, &alsa_other));
    assert!(!input_sources_may_alias(&pulse, &pulse_other));
}
