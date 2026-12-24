// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn count_in_at_song_zero_keeps_the_take_at_zero_and_punch_uses_its_own_range() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Punch", Tempo::from_bpm(120.0).unwrap());
    studio.project.count_in_bars = 1;
    let zero = studio.recording_plan().unwrap();
    assert_eq!((zero.play_from, zero.start), (0, 0));
    assert_eq!(zero.count_in.unwrap().frames(), 96_000);
    studio.project.punch_range = Some(ArrangementLoop {
        start: MusicalTime::from_ticks(8 * PPQ),
        end: MusicalTime::from_ticks(12 * PPQ),
        enabled: true,
    });
    let punch = studio.recording_plan().unwrap();
    assert_eq!(
        (punch.play_from, punch.start, punch.end),
        (96_000, 192_000, Some(288_000))
    );
    studio.project.count_in_bars = 0;
    studio.playhead_frame = 150_000;
    assert_eq!(studio.recording_plan().unwrap().play_from, 150_000);
}

#[test]
fn planned_punch_crops_the_microphone_callback_at_both_boundary_samples() {
    check_punch_input_alignment(None, 119_000_000, 0);
}

#[test]
fn calibrated_punch_uses_the_measured_offset_and_does_not_subtract_output_again() {
    check_punch_input_alignment(Some(7), 124_000_000, 1_000_000);
}

#[test]
fn jack_punch_uses_the_server_quantum_before_the_first_callback_and_when_parked() {
    let source = CaptureSource {
        id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
        label: "JACK capture".into(),
        channels: 2,
    };
    let info = daw_engine::DriverInfo {
        backend: "Jack".into(),
        device: "JACK Output".into(),
        device_id: "jack:output".into(),
        sample_rate: 48_000,
        channels: 2,
        physical_output_channels: 2,
        requested_fixed_buffer_frames: None,
        buffer_selection: daw_engine::driver::BufferSelection::ServerManaged,
        negotiated_buffer_frames: None,
        jack_buffer_frames_at_open: Some(512),
        jack_route: None,
        rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
        render_workers: 0,
    };
    let channels = InputChannelMap::Stereo(0);
    let key = calibration_key_for_output(&source, channels, &info, 512, 128).unwrap();
    let mut settings = AppSettings::default();
    settings.confirmed_input_calibrations.insert(key.clone());
    settings.input_calibrations.insert(
        key,
        InputCalibration {
            measured: Some(7),
            ..InputCalibration::default()
        },
    );
    for observed in [0, 512] {
        let offset = input_offset_for_output(&settings, &source, channels, &info, observed, 128);
        assert_eq!(offset, Some(7));
        check_punch_input_alignment(offset, 124_000_000, 1_000_000);
    }
    assert_eq!(
        input_offset_for_output(&settings, &source, channels, &info, 256, 128),
        None
    );
}

fn check_punch_input_alignment(offset: Option<i64>, callback_ns: u64, input_age_ns: u64) {
    use rtrb::RingBuffer;
    let mut builder = GraphBuilder::new(1_000);
    builder.add_node(NodeSpec::master(9));
    let graph = builder.build().unwrap();
    let (mut controller, mut engine) = daw_engine::create_engine(graph);
    let telemetry = Arc::clone(controller.telemetry());
    telemetry
        .predicted_playback_delay_us
        .store(3_000, Ordering::Relaxed);
    controller
        .immediate(EngineCommand::BeginRecording {
            start_frame: 100,
            count_in: Some(CountIn {
                frames_per_beat: 30.0,
                beats_per_bar: 4,
                bars: 1,
                metronome_node: 0,
                gain: 1.0,
                playback_click: false,
            }),
        })
        .unwrap();
    let origin = 1_000_000_000;
    engine.process_interleaved_at(&mut [0.0; 256], 2, origin);
    let clock = Arc::new(CaptureClock {
        live_origin_ns: origin,
        input_age_ns: AtomicU64::new(input_age_ns),
        ..CaptureClock::default()
    });
    assert!(
        clock
            .timed_gate
            .set(TimedInputGate {
                telemetry,
                rate: 1_000,
                limit: 5,
                offset,
            })
            .is_ok()
    );
    let (producer, mut consumer) = RingBuffer::new(32);
    let (done, _done) = std::sync::mpsc::sync_channel(1);
    let mut sink = CaptureSink {
        timed_next_frame: None,
        physical_channels: 1,
        selected_channels: InputChannelMap::Mono(0).byte_offsets(),
        producer,
        dropped: Arc::default(),
        monitor: Arc::new(RecordingMonitor::new()),
        clock: Arc::clone(&clock),
        done,
    };
    let samples = (96..108)
        .flat_map(|frame| (frame as f32).to_le_bytes())
        .collect::<Vec<_>>();
    assert_eq!(engine.project_frame(), 108);
    // The sequence starts four frames before the punch boundary once aligned.
    sink.write_at(&samples, callback_ns);
    assert_eq!(
        std::iter::from_fn(|| consumer.pop().ok())
            .map(|frame| frame.left)
            .collect::<Vec<_>>(),
        [100.0, 101.0, 102.0, 103.0, 104.0]
    );
    assert_eq!(clock.timed_first_offset.load(Ordering::Acquire), 0);
    assert!(clock.timed_finished.load(Ordering::Acquire));
}

#[test]
fn queued_plan_translates_count_in_punch_and_loop_to_saved_map() {
    use daw_core::time::{Tempo, TempoMap};
    let rate = 48_000_u32;
    let saved = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let followed = daw_engine::midi_clock::followed_map(
        &saved,
        MusicalTime::from_ticks(960),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let mut studio = Studio::with_sample_rate(rate);
    studio.project = Project::new("Queued followed", Tempo::from_bpm(120.0).unwrap());
    studio.project.tempo_map = saved.clone();
    studio.external_clock.applied = Some(followed.clone());
    studio.project.count_in_bars = 1;
    studio.project.punch_range = Some(ArrangementLoop {
        start: MusicalTime::from_ticks(1_920),
        end: MusicalTime::from_ticks(3_840),
        enabled: true,
    });
    let cursor = followed
        .sample_frame_at(MusicalTime::from_ticks(3_840), rate)
        .unwrap();
    let resolved = studio.recording_cursor_on_saved_map(cursor);
    assert_eq!(resolved, 96_000);
    let plan = studio.recording_plan_for_saved_cursor(resolved);
    assert_eq!((plan.start, plan.end), (48_000, Some(96_000)));
    let count = plan.count_in.unwrap();
    assert_eq!(count.frames(), 96_000);
    assert_eq!(plan.play_from, 0);
    studio.project.punch_range = None;
    studio.project.arrangement_loop = Some(ArrangementLoop {
        start: MusicalTime::from_ticks(1_920),
        end: MusicalTime::from_ticks(3_840),
        enabled: true,
    });
    let loop_plan = studio.audio_recording_plan_for(resolved, &saved).unwrap();
    assert_eq!(
        (loop_plan.start, loop_plan.end, loop_plan.loop_pass),
        (48_000, None, Some((48_000, 96_000)))
    );
    assert_eq!(loop_plan.play_from, 0);
    assert_eq!(loop_plan.count_in.unwrap().frames(), 96_000);
}

#[test]
fn planned_midi_punch_drops_preroll_and_trims_held_notes_at_the_out_point() {
    let mut take = MidiTake::new(1, 24_000, 48_000, daw_core::TempoMap::default());
    take.timing = Some(RecordingPlan {
        play_from: 0,
        start: 24_000,
        end: Some(48_000),
        count_in: None,
        loop_pass: None,
        session_ticket: 0,
    });
    take.note_on(0, 55, 100, 23_999);
    take.note_on(0, 60, 100, 24_000);
    take.note_on(0, 70, 100, 48_000);
    take.controller(ControllerTarget::Cc(1), 64, 23_999);
    take.controller(ControllerTarget::Cc(1), 117, 36_000);
    take.controller(ControllerTarget::Cc(1), 40, 48_000);
    let (_, midi, duration) = take.finish(60_000);
    assert_eq!(duration, PPQ);
    assert_eq!(midi.notes.len(), 1);
    assert_eq!(
        (
            midi.notes[0].pitch,
            midi.notes[0].start.ticks(),
            midi.notes[0].duration.ticks()
        ),
        (60, 0, PPQ)
    );
    assert_eq!(midi.controllers[0].points.len(), 1);
    assert_eq!(midi.controllers[0].points[0].time.ticks(), PPQ / 2);
}
