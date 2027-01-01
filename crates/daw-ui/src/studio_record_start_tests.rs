// SPDX-License-Identifier: GPL-3.0-or-later
//! Record pressed again at once, and sound that reaches Rusty late.

use super::*;

/// One interface frame's worth of polling, in the order of `Studio::update`.
fn poll_frame(studio: &mut Studio, ctx: &egui::Context) {
    studio.poll_track_input(ctx);
    if studio.recorder.is_some() {
        studio.poll_recording_input();
    }
    studio.poll_publication_live_rebuild();
    std::thread::sleep(Duration::from_millis(1));
}

/// An idle meter that is still opening its input until the sender is used.
pub(super) fn slow_idle_input(studio: &mut Studio, track: u64) -> std::sync::mpsc::SyncSender<()> {
    let (source, channels) = studio.track_capture_settings(Some(track)).unwrap();
    let source = source.clone();
    let (release, gate) = std::sync::mpsc::sync_channel(1);
    studio
        .spawn_input_open(track, &source, channels, move |_| {
            let _ = gate.recv_timeout(Duration::from_secs(20));
            Err("the meter gave up".into())
        })
        .unwrap();
    release
}

fn poll_until(studio: &mut Studio, ctx: &egui::Context, done: impl Fn(&Studio) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(studio) {
        poll_frame(studio, ctx);
        assert!(
            Instant::now() < deadline,
            "{:?} {}",
            studio.error,
            studio.status
        );
    }
}

#[test]
fn a_queued_take_waits_for_an_idle_input_that_is_opening() {
    let rate = 48_000_u32;
    let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "queued-behind-meter");
    let fanout = FakeFanoutGuard::enable().enable_transport();
    let ctx = egui::Context::default();
    studio.toggle_recording();
    let mut sink = take_fake_fanout_sink();
    let (_, _, bytes) = fixture_bytes(rate, 1, 512);
    pulseaudio::RecordSink::write(&mut sink, &bytes);
    drop(sink);
    studio.stop_playback();
    studio.toggle_recording();
    assert!(studio.recorder.as_ref().unwrap().preview.has_queued());
    while studio.recorder.is_some() {
        studio.poll_recording_input();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(studio.pending_queued_resume.is_some(), "{:?}", studio.error);
    let meter = slow_idle_input(&mut studio, 2);
    // However slowly this runs, the limit for opening an input must not end it.
    let far = Instant::now() + Duration::from_secs(3_600);
    studio.pending_queued_resume.as_mut().unwrap().ready_since = far;
    for _ in 0..300 {
        poll_frame(&mut studio, &ctx);
    }
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert!(
        studio.recorder_has_queued_intent(),
        "the take was forgotten"
    );
    assert_eq!(
        fanout.transport_starts(),
        1,
        "started beside the open input"
    );
    meter.send(()).unwrap();
    poll_until(&mut studio, &ctx, |studio| studio.recorder.is_some());
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(fanout.transport_starts(), 2);
    assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 0);
}

#[test]
fn record_pressed_while_the_input_opens_starts_once_when_it_is_ready() {
    let rate = 48_000_u32;
    for armed in [0_usize, 1, 2] {
        for cancel in ["", "stop", "escape"] {
            let what = format!("{armed} armed tracks, cancel by {cancel:?}");
            let (mut studio, _dir, devices) = two_armed_audio_studio(rate, "press-while-opening");
            for track in studio.project.tracks.iter_mut().skip(armed) {
                track.armed = false;
            }
            studio.selected_track = Some(1);
            studio.history = ProjectHistory::new(&studio.project);
            let fanout = FakeFanoutGuard::enable().enable_transport();
            let ctx = egui::Context::default();
            let meter = slow_idle_input(&mut studio, 1);
            studio.toggle_recording();
            assert!(studio.error.is_none(), "{what}: {:?}", studio.error);
            assert!(studio.recorder_has_queued_intent(), "{what}");
            assert!(studio.transport_record_control().on, "{what}");
            assert!(studio.status.contains("record queued"), "{what}");
            // A second press must not add a second take.
            studio.toggle_recording();
            assert!(studio.status.contains("waiting for the input"), "{what}");
            let far = Instant::now() + Duration::from_secs(3_600);
            studio.pending_queued_resume.as_mut().unwrap().ready_since = far;
            for _ in 0..50 {
                poll_frame(&mut studio, &ctx);
            }
            assert!(studio.recorder.is_none(), "{what}");
            match cancel {
                "stop" => studio.stop_playback(),
                "escape" => {
                    let input = egui::RawInput {
                        events: vec![egui::Event::Key {
                            key: egui::Key::Escape,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        }],
                        ..Default::default()
                    };
                    studio.settings.open = true;
                    let _ = ctx.run(input.clone(), |ctx| studio.poll_track_input(ctx));
                    assert!(studio.recorder_has_queued_intent(), "{what}: for Settings");
                    studio.settings.open = false;
                    let _ = ctx.run(input, |ctx| studio.poll_track_input(ctx));
                }
                _ => {}
            }
            if !cancel.is_empty() {
                assert!(!studio.recorder_has_queued_intent(), "{what}");
                continue;
            }
            meter.send(()).unwrap();
            while studio.audio_health.input_opening.is_some() {
                studio.poll_track_input(&ctx);
                std::thread::sleep(Duration::from_millis(1));
            }
            // One track records from its own input; two share the fake one.
            studio.input_probes.clear();
            let _single = (armed < 2).then(|| open_fake_single_input(&mut studio, &devices[0], 64));
            poll_until(&mut studio, &ctx, |studio| studio.recorder.is_some());
            assert!(studio.error.is_none(), "{what}: {:?}", studio.error);
            assert_eq!(studio.recorder.as_ref().unwrap().start_frame, 0, "{what}");
            assert_eq!(fanout.transport_starts(), 1, "{what}");
            assert!(studio.project.tracks[0].armed, "{what}");
            assert!(!studio.recorder_has_queued_intent(), "{what}");
        }
    }
}

#[test]
fn a_pause_as_long_as_the_servers_queue_ends_the_take_before_the_pause() {
    let rate = 48_000_u32;
    let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "long-pause");
    let _fanout = FakeFanoutGuard::enable().enable_transport();
    studio.toggle_recording();
    let mut sink = take_fake_fanout_sink();
    let clock = Arc::clone(&sink.clock);
    clock.queue_ns.store(800_000_000, Ordering::Relaxed);
    let (_, _, bytes) = fixture_bytes(rate, 1, 480);
    let start = clock.elapsed_ns() + 1_000_000_000;
    // One 10 ms buffer after 500 ms, another after 200 ms more: neither pause
    // is as long as the queue, but together the sound is that late.
    for at in [0, 10, 510] {
        sink.write_at(&bytes, start + at * 1_000_000);
    }
    assert_eq!(clock.committed_frames(), 3 * 480, "half a queue is safe");
    // Placing late sound uses nothing the audio engine process cannot reach.
    rehearse_recording(&mut sink, start + 520_000_000);
    sink.write_at(&bytes, start + 710_000_000);
    assert_eq!(clock.fault_kind(), Some(CaptureFaultKind::Discontinuity));
    assert_eq!(clock.committed_frames(), 3 * 480);
}

#[test]
fn the_empty_track_button_and_a_rolling_song_wait_for_the_input_too() {
    let rate = 48_000_u32;
    for rolling in [false, true] {
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "button-while-opening");
        studio.project.tracks[0].armed = false;
        studio.history = ProjectHistory::new(&studio.project);
        let fanout = FakeFanoutGuard::enable().enable_transport();
        let ctx = egui::Context::default();
        studio.playing = rolling;
        let meter = slow_idle_input(&mut studio, 2);
        studio.record_empty_audio_track_action(1);
        assert!(studio.recorder_has_queued_intent(), "{:?}", studio.error);
        meter.send(()).unwrap();
        poll_until(&mut studio, &ctx, |studio| studio.recorder.is_some());
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(fanout.transport_starts(), 1);
        assert_eq!(studio.recording_lane_track_ids().len(), 2);
        assert!(studio.project.tracks.iter().all(|track| track.armed));
    }
}

/// Which take frame every recorded sample was played at must match its place.
#[test]
fn sound_held_up_before_a_take_starts_keeps_its_place() {
    let rate = 48_000_u32;
    let block = 480_i64;
    // Hold-ups in blocks of 10 ms around take frame 0. With `gap` the device
    // recorded nothing meanwhile, so the later sound really is later.
    for (from, to, gap) in [
        (-80, -30, false), // just before Record, or early in the count-in
        (-50, -1, false),
        (-25, 25, false), // across the punch-in
        (-1, 1, false),
        (-80, -30, true),
    ] {
        let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "held-up");
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        studio.toggle_recording();
        let mut sink = take_fake_fanout_sink();
        let clock = Arc::clone(&sink.clock);
        clock.queue_ns.store(10_000_000_000, Ordering::Relaxed);
        let (start_ns, _engine) = open_headless_record_gate(&clock, rate);
        for at in -95..100_i64 {
            let held = (from..to).contains(&at);
            if held && gap {
                continue;
            }
            // Block `at` starts at frame at * 480. Waiting blocks come together.
            let arrives = if held { to } else { at };
            let bytes: Vec<u8> = (0..block)
                .flat_map(|frame| [(at * block + frame) as f32; 2])
                .flat_map(f32::to_le_bytes)
                .collect();
            let late = if held { (at - from) as u64 * 50_000 } else { 0 };
            let time = gated_frame_ns(start_ns, arrives * block, rate) + late;
            sink.write_at(
                &bytes,
                if at == to && !gap {
                    time + 2_550_000
                } else {
                    time
                },
            );
        }
        let padding = clock.timed_first_offset.load(Ordering::Acquire);
        drop(sink);
        let path = studio.recorder.as_ref().unwrap().path.clone();
        studio.finish_recording_sync();
        let what = format!("held up {from}..{to}, device gap {gap}");
        let sound = read_mono_bits(&path, rate);
        let first = padding as usize + 100;
        let shift = f32::from_bits(sound[first]) - first as f32;
        // A millisecond covers the allowance for a slow device clock.
        assert!(shift.abs() <= 48.0, "{what}: {shift} frames off");
        assert!(padding <= 512, "{what}: {padding} frames of silence");
    }
}

#[test]
fn a_queued_take_gives_up_on_an_input_that_never_opens() {
    let rate = 48_000_u32;
    let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "never-opens");
    let fanout = FakeFanoutGuard::enable().enable_transport();
    let ctx = egui::Context::default();
    let meter = slow_idle_input(&mut studio, 1);
    studio.toggle_recording();
    let started = studio.pending_queued_resume.as_ref().unwrap().ready_since;
    // A second press neither adds a take nor buys more time.
    studio.toggle_recording();
    let intent = studio.pending_queued_resume.as_mut().unwrap();
    assert_eq!(intent.ready_since, started);
    intent.ready_since = started.checked_sub(CAPTURE_OPEN_TIMEOUT).unwrap();
    poll_frame(&mut studio, &ctx);
    assert!(!studio.recorder_has_queued_intent());
    let error = studio.error.clone().expect("the musician must be told");
    assert!(error.contains("the input did not open"), "{error}");
    assert!(error.contains("the new take did not start"), "{error}");
    // The input opens after all. The old press must stay dead.
    studio.project.tracks[0].armed = false;
    studio.project.tracks[1].armed = false;
    studio.selected_track = None;
    meter.send(()).unwrap();
    for _ in 0..200 {
        poll_frame(&mut studio, &ctx);
    }
    assert!(studio.recorder.is_none());
    assert_eq!(fanout.transport_starts(), 0);
}

#[test]
fn a_track_tap_starts_while_another_tracks_meter_opens() {
    let rate = 48_000_u32;
    let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "tap-beside-meter");
    studio.project.tracks[0].armed = false;
    studio.project.tracks[1].input_tap = Some(AudioInputTap::Master);
    studio.history = ProjectHistory::new(&studio.project);
    install_private_alsa_driver(&mut studio);
    let _meter = slow_idle_input(&mut studio, 1);
    studio.toggle_recording();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert!(!studio.recorder_has_queued_intent());
    let recording = studio.recorder.as_ref().expect("the tap records at once");
    assert_eq!(recording.track_id, 2);
    assert!(recording.tap.is_some());
    studio.stop_playback();
    studio.wait_for_recording_finalization();
    // The same press for the ordinary track waits.
    studio.project.tracks[1].armed = false;
    studio.project.tracks[0].armed = true;
    studio.toggle_recording();
    assert!(studio.recorder_has_queued_intent(), "{:?}", studio.error);
}

#[test]
fn a_full_server_queue_ends_the_take_after_an_earlier_hold_up_too() {
    let rate = 48_000_u32;
    let (mut studio, _dir, _devices) = two_armed_audio_studio(rate, "overflow-after-hold-up");
    let _fanout = FakeFanoutGuard::enable().enable_transport();
    studio.toggle_recording();
    let mut sink = take_fake_fanout_sink();
    let clock = Arc::clone(&sink.clock);
    // 18 channels at 48 kHz fill the server's 4 MiB in 1.21 s.
    clock.queue_ns.store(1_213_000_000, Ordering::Relaxed);
    let (_, _, bytes) = fixture_bytes(rate, 1, 480);
    let start = clock.elapsed_ns() + 1_000_000_000;
    let ms = |at: u64| start + at * 1_000_000;
    for at in 0..100 {
        sink.write_at(&bytes, ms(at * 10));
    }
    // Held up for 0.8 s, 110 ms of it read, then held up for 1.2 s.
    for at in 0..11 {
        sink.write_at(&bytes, ms(1_800) + at * 50_000);
    }
    assert_eq!(clock.fault_kind(), None);
    let kept = clock.committed_frames();
    sink.write_at(&bytes, ms(3_001));
    assert_eq!(clock.fault_kind(), Some(CaptureFaultKind::Discontinuity));
    assert_eq!(clock.committed_frames(), kept);
}
