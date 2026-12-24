// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::{load_project_bytes, project_to_json};
use daw_engine::session::{SessionLaunch, TrackLaunch};

pub(in crate::studio) fn h02_pending_session_capture() -> Studio {
    h02_session_capture_with_renderer().0
}

fn h02_session_capture_with_renderer() -> (Studio, daw_engine::Controller, daw_engine::RenderEngine)
{
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Performance", Tempo::default());
    let mut track = Track::new(1, "Instrument", TrackKind::Midi);
    let mut clip = captured_midi_clip(2, 0, PPQ);
    clip.session_capture = None;
    track.session_slots.insert(1, clip.clone());
    studio.project.tracks.push(track);
    studio.next_id = 3;
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;

    let (mut control, mut renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(2);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut [0.0; 1024 * 2], 2);
    let (id, reader) = studio.session_trace_readers.pop().unwrap();
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: vec![TracedSessionTrack {
            id,
            reader,
            material: [(2, clip)].into(),
            events: Vec::new(),
        }],
        mix: None,
        ending: false,
        return_to_arrangement: false,
        failure: None,
    });
    (studio, control, renderer)
}

#[test]
fn a_track_and_remote_cc_records_the_mapped_fader_without_discarding_the_take() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Mapped performance", Tempo::default());
    let mut track = Track::new(1, "MIDI", TrackKind::Midi);
    track.volume = 0.25;
    track.session_slots.insert(
        1,
        Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                velocity: 127,
                muted: false,
            }])),
            scale_override: None,
            groove: None,
            color: None,
            session_capture: None,
            envelopes: Vec::new(),
            take_id: None,
        },
    );
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;
    let port = Arc::<str>::from("Performance controller");
    studio.midi_ports.insert(
        port.to_string(),
        MidiPortSetting {
            track: true,
            remote: true,
            sync: false,
        },
    );
    studio.project.midi_mappings.push(MidiMapping {
        port: port.to_string(),
        channel: Some(0),
        control: MidiControl::Cc(7),
        mode: MidiLearnMode::Absolute,
        min: 0.0,
        max: 1.0,
        takeover: MidiTakeover::Jump,
        target: MidiTarget::Param(AutomationTarget::Volume),
    });

    let graph = studio.compiled_graph().unwrap();
    let mut mix = studio.begin_session_mix_capture().unwrap();
    let (mut control, mut renderer) = daw_engine::create_engine(graph);
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(2);
    control.launch_session(launch).unwrap();
    let now = live_clock_ns();
    let mut output = [0.0; 257 * 2];
    renderer.process_interleaved_at(&mut output, 2, now);
    assert!(
        output.iter().any(|sample| sample.abs() > 0.001),
        "the slot is playing"
    );

    let shared = LiveMidiShared::default();
    *shared.sender.lock().unwrap() = Some(control.live_midi_sender());
    let settings = studio.midi_port_setting(&port);
    let node = Studio::track_midi_node(1).unwrap();
    let mut router = LiveMidiRouter::with_port(
        shared,
        port.clone(),
        Arc::new(std::sync::Mutex::new([(node, 1); 16])),
        Arc::new(AtomicBool::new(settings.track)),
    );
    let event = MidiInputEvent::ControlChange {
        channel: 0,
        controller: 7,
        value: 100,
    };
    let routed = router.route(event, now);
    assert!(routed.delivered && routed.node == Some(node));
    studio.apply_routed_midi(routed);
    studio.midi_remote_event(&port, event);
    let gain = studio.project.tracks[0].volume;
    assert!(gain > 0.25);
    assert!(studio.submit_session_mixer(&mut control));
    let next_callback = now + (257_u64 * 1_000_000_000).div_ceil(48_000);
    renderer.process_interleaved_at(&mut output, 2, next_callback);
    assert_eq!(
        control
            .telemetry()
            .session_trace_end
            .load(Ordering::Acquire),
        0
    );
    assert!(
        !control
            .telemetry()
            .session_trace_live_input
            .load(Ordering::Relaxed)
    );
    assert!(mix.drain());
    assert!(mix.events.iter().any(|event| matches!(event.command,
        EngineCommand::RampGain { node, target_gain, .. }
            if node == Studio::session_midi_node(1).unwrap() && target_gain == gain
    )));
}

#[test]
fn arrangement_capture_started_mid_clip_reopens_and_exports_exact_samples() {
    assert_opening_audio_replays(false, false);
}

#[test]
fn arrangement_capture_started_mid_crossfade_reopens_and_exports_both_voices() {
    assert_opening_audio_replays(true, false);
}

#[test]
fn seeking_into_the_opening_crossfade_keeps_its_gain_across_a_short_loop_wrap() {
    assert_opening_audio_replays(true, true);
}

fn assert_opening_audio_replays(crossfade: bool, short_loop: bool) {
    const RATE: u32 = 48_000;
    let temp = std::env::temp_dir().join(format!(
        "rusty-opening-capture-{}-{crossfade}-{short_loop}",
        std::process::id(),
    ));
    fs::create_dir(&temp).unwrap();
    let mut studio = Studio::with_sample_rate(RATE);
    studio.media_loader = MediaLoader::new(temp.join("cache"), false);
    studio.project = Project::new("Live capture", Tempo::default());
    let mut track = Track::new(1, "Audio", TrackKind::Audio);
    for (scene, sign) in [(1, 1_i16), (2, -1_i16)] {
        let path = temp.join(format!("scene-{scene}.wav"));
        let mut wav = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for frame in 0..24_000 {
            wav.write_sample(sign * (6000 + (frame % 227) as i16 * 45))
                .unwrap();
        }
        wav.finalize().unwrap();
        let mut audio = AudioClip::new(path);
        audio.fade_in_ms = 3;
        audio.fade_out_ms = 5;
        track.session_slots.insert(
            scene,
            Clip {
                id: scene + 1,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(if scene == 2 && short_loop { 2 } else { PPQ }),
                kind: ClipKind::Audio(audio),
                scale_override: None,
                groove: None,
                color: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
            },
        );
    }
    studio.project.tracks.push(track);
    studio.next_id = 4;
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;
    let graph = studio.compiled_graph().unwrap();
    let material = studio.project.tracks[0]
        .session_slots
        .values()
        .map(|clip| (clip.id, clip.clone()))
        .collect();
    let (mut control, mut renderer) = daw_engine::create_engine(graph);
    control.immediate(EngineCommand::Play).unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(2);
    control.launch_session(launch).unwrap();
    // Begin the take at a sub-tick sample. The longer pre-roll also
    // puts the first clip near the end of its original loop.
    renderer.process_interleaved(&mut vec![0.0; 23_731 * 2], 2);
    if crossfade {
        launch.tracks[0] = TrackLaunch::Clip(3);
        control.launch_session(launch).unwrap();
        renderer.process_interleaved(&mut [0.0; 31 * 2], 2);
    }
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut live = vec![0.0; 800 * 2];
    renderer.process_interleaved(&mut live, 2);
    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut [0.0; 8], 2);
    let [(id, reader)] = std::mem::take(&mut studio.session_trace_readers)
        .try_into()
        .ok()
        .unwrap();
    let mut capture = SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: vec![TracedSessionTrack {
            id,
            reader,
            material,
            events: Vec::new(),
        }],
        mix: None,
        ending: true,
        return_to_arrangement: false,
        failure: None,
    };
    let (start, end) = capture.bounds().unwrap();
    let end = end.unwrap();
    capture.drain(capture.bounds()).unwrap();
    assert_eq!(
        studio
            .publish_arrangement_performance(&capture, start, end)
            .unwrap(),
        1 + usize::from(crossfade),
    );
    studio.project.tracks[0].session_slots.clear();
    let bytes = project_to_json(&studio.project, true).unwrap();
    studio.project = load_project_bytes(&bytes).unwrap().project;
    studio.view = View::Arrangement;
    studio.playback_view = View::Arrangement;
    let (mut control, mut renderer) =
        daw_engine::create_engine(studio.compiled_graph_with_live(false).unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    let mut playback = vec![0.0; end as usize * 2];
    for block in playback.chunks_mut(131 * 2) {
        renderer.process_interleaved(block, 2);
    }
    assert!(live[0].abs() > 0.001);
    let assert_recorded_samples = |output: &[f32]| {
        let replayed = &output[start as usize * 2..end as usize * 2];
        let mismatch = live
            .iter()
            .zip(replayed)
            .position(|(live, replayed)| live != replayed);
        assert_eq!(mismatch.map(|i| (i / 2, live[i], replayed[i])), None);
    };
    assert_recorded_samples(&playback);

    if crossfade {
        let frame = start + if short_loop { 37 } else { 17 };
        let (mut control, mut renderer) =
            daw_engine::create_engine(studio.compiled_graph_with_live(false).unwrap());
        control
            .immediate(EngineCommand::Seek {
                project_frame: frame,
            })
            .unwrap();
        control.immediate(EngineCommand::Play).unwrap();
        let mut sought = [0.0; 257 * 2];
        renderer.process_interleaved(&mut sought, 2);
        let want = &playback[frame as usize * 2..frame as usize * 2 + sought.len()];
        let mismatch = sought
            .iter()
            .zip(want)
            .position(|(sought, want)| sought != want);
        assert_eq!(mismatch.map(|i| (i / 2, sought[i], want[i])), None);
    }

    // Force the normal streamed export reader on the same saved clip
    // material. This must honor both voices' independent loop positions.
    studio.media.clear();
    studio.media_loader = MediaLoader::new(temp.join("cache"), true).with_resident_threshold(0);
    let compiled = studio.compiled_plugin_export_graph().unwrap();
    assert!(
        studio
            .media
            .values()
            .all(|asset| matches!(asset.asset.as_ref(), AudioAsset::Streamed(_)))
    );
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let mut output = Vec::new();
    stream_export(compiled, &schedule, 0, end, false, |block| {
        output.extend_from_slice(block);
        Ok(())
    })
    .unwrap();
    assert_recorded_samples(&output);
    fs::remove_dir_all(temp).unwrap();
}

fn captured_midi_clip(id: u64, start: i64, duration: i64) -> Clip {
    Clip {
        id,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(duration),
        kind: ClipKind::Midi(MidiClip::default()),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: Some(CapturedSessionClip {
            loop_ticks: NonZeroU64::new(duration as u64).unwrap(),
            phase_ticks: 0,
            launch_age_ticks: 0,
            start_offset_ns: 0,
            end_offset_ns: 0,
            cue: CapturedSessionCue::Initial,
            follow_stop: false,
            source_clip: 99,
            opening_audio: None,
        }),
        take_id: None,
        groove: None,
        color: None,
    }
}

#[test]
fn capture_start_is_refused_over_existing_arrangement_clips_and_names_the_bar() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Overlap", Tempo::default());
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.session_slots.insert(1, captured_midi_clip(2, 0, PPQ));
    let mut plain = captured_midi_clip(3, 4 * PPQ, 4 * PPQ);
    plain.session_capture = None;
    track.clips.push(plain);
    let mut other = Track::new(5, "No slots", TrackKind::Midi);
    let mut blocker = captured_midi_clip(6, 0, 8 * PPQ);
    blocker.session_capture = None;
    other.clips.push(blocker);
    studio.project.tracks = vec![track, other];
    let before = studio.project.clone();

    // The clip at bar 2 is after the start: refused, naming bar 2.
    assert!(studio.performance_start_blocked(0));
    assert_eq!(
        studio.error.as_deref(),
        Some(
            "'Keys' already has arrangement clips at bar 2. clear them or choose another range before recording the session."
        )
    );
    // Starting at or after the clip's end is allowed.
    studio.error = None;
    let after = studio.tick_to_frame(8 * PPQ);
    assert!(!studio.performance_start_blocked(after));
    assert!(studio.error.is_none());
    assert_eq!(studio.project, before);
}

#[test]
fn recorded_session_clips_refuse_edits_that_would_replay_something_unperformed() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Captured edits", Tempo::default());
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.clips.push(captured_midi_clip(2, PPQ, 4 * PPQ));
    studio.project.tracks = vec![track];
    let before = studio.project.clone();
    let captured = studio.project.tracks[0].clips[0].clone();
    let refused = |studio: &Studio, word: &str| {
        assert!(
            studio.error.as_deref().is_some_and(
                |error| error.contains(word) && error.contains("record the performance again")
            ),
            "{:?}",
            studio.error
        );
        assert_eq!(studio.project, before);
    };

    studio.apply_clip_trim(2, ClipTrimEdge::Right, -PPQ);
    refused(&studio, "trimmed");
    studio.error = None;
    studio.insert_clip_copies(vec![(1, captured)], 4 * PPQ, true);
    refused(&studio, "copied or pasted");
    studio.error = None;
    assert!(studio.captured_clip_edit_blocked("split", [2]));
    refused(&studio, "split");
    studio.error = None;
    studio.time_selection = Some((2 * PPQ, 3 * PPQ));
    assert!(!studio.insert_time_selection());
    refused(&studio, "inserted");
    studio.error = None;
    assert!(!studio.delete_time_selection());
    refused(&studio, "deleted");
    // A range entirely after the captured clip is still editable.
    studio.error = None;
    assert!(!studio.captured_time_edit_blocked("inserted", 5 * PPQ));
    assert!(studio.error.is_none());
}

#[test]
fn h02_audio_settings_preserve_session_capture_through_finalization() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Performance", Tempo::default());
    let mut track = Track::new(1, "Instrument", TrackKind::Midi);
    let mut clip = captured_midi_clip(2, 0, PPQ);
    clip.session_capture = None;
    track.session_slots.insert(1, clip.clone());
    studio.project.tracks.push(track);
    studio.next_id = 3;
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;
    studio.backend = Backend::PulseAudio;
    studio.settings.preferred_sample_rate = None;
    studio.buffer_frames = 128;
    let (mut control, mut renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(2);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut [0.0; 1024], 2);
    let (id, reader) = studio.session_trace_readers.pop().unwrap();
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        tracks: vec![TracedSessionTrack {
            id,
            reader,
            material: [(2, clip)].into(),
            events: Vec::new(),
        }],
        mix: None,
        ending: false,
        return_to_arrangement: false,
        failure: None,
        interrupted_end: None,
    });
    studio.set_backend(Backend::Alsa);
    assert_eq!(studio.backend, Backend::PulseAudio);
    assert!(studio.error.take().unwrap().contains("finish the take"));
    studio.set_preferred_sample_rate(Some(44_100));
    assert_eq!(studio.settings.preferred_sample_rate, None);
    assert!(studio.error.take().unwrap().contains("finish the take"));
    studio.set_buffer_frames(512);
    assert_eq!(studio.buffer_frames, 128);
    assert!(studio.error.take().unwrap().contains("finish the take"));
    assert!(studio.session_performance.is_some() && studio.playing);
    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut [0.0; 8], 2);
    studio.poll_arrangement_performance();
    assert!(studio.session_performance.is_none());
    assert_eq!(
        studio.project.tracks[0].clips.len(),
        1,
        "{:?}",
        studio.error
    );
    assert!(studio.project.tracks[0].clips[0].session_capture.is_some());
}

#[test]
fn h02_output_loss_publishes_pending_session_capture_once_and_restores_it() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Performance", Tempo::default());
    let mut track = Track::new(1, "Instrument", TrackKind::Midi);
    let mut clip = captured_midi_clip(2, 0, PPQ);
    clip.session_capture = None;
    track.session_slots.insert(1, clip.clone());
    studio.project.tracks.push(track);
    studio.next_id = 3;
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;

    let (mut control, mut renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(2);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut [0.0; 1024 * 2], 2);
    let (id, reader) = studio.session_trace_readers.pop().unwrap();
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: vec![TracedSessionTrack {
            id,
            reader,
            material: [(2, clip)].into(),
            events: Vec::new(),
        }],
        mix: None,
        ending: false,
        return_to_arrangement: false,
        failure: None,
    });

    studio.stop_after_stream_failure();
    studio.stop_after_stream_failure();

    assert!(studio.session_performance.is_none());
    assert!(!studio.playing);
    assert_eq!(
        studio.project.tracks[0].clips.len(),
        1,
        "{:?}",
        studio.error
    );
    assert!(studio.project.tracks[0].clips[0].session_capture.is_some());
    assert!(
        studio
            .status
            .contains("recorded 1 performance clips to arrangement")
    );
    assert!(studio.error.is_none());

    let bytes = project_to_json(&studio.project, true).unwrap();
    let restored = load_project_bytes(&bytes).unwrap().project;
    assert_eq!(restored.tracks[0].clips.len(), 1);
    assert!(restored.tracks[0].clips[0].session_capture.is_some());
}

#[test]
fn h02_output_loss_applies_acknowledged_scene_clock_before_publication() {
    const RATE: u32 = 48_000;
    let mut studio = h02_pending_session_capture();
    let telemetry = Arc::clone(&studio.session_performance.as_ref().unwrap().telemetry);
    let end_frame = telemetry.project_frame.load(Ordering::Acquire);
    let mut scene_map = studio.project.tempo_map.clone();
    scene_map
        .insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap())
        .unwrap();
    let expected_end_tick = scene_map.tick_at_frame(end_frame, RATE).unwrap();
    let meters = vec![(0, daw_core::TimeSignature::new(3, 4).unwrap())];
    studio.pending_performance_scene = Some(PendingPerformanceScene {
        ticket: 7,
        frame: 0,
        scene: Some(2),
        map: scene_map.clone(),
        meters: meters.clone(),
    });
    telemetry.session_scene_applied.store(7, Ordering::Release);

    studio.stop_after_stream_failure();

    assert!(studio.session_performance.is_none());
    assert!(studio.pending_performance_scene.is_none());
    assert_eq!(studio.project.tempo_map, scene_map);
    assert_eq!(studio.project.meter_changes, meters);
    assert_eq!(studio.session_scene, Some((2, 0)));
    let clip = &studio.project.tracks[0].clips[0];
    assert_eq!(
        clip.start.ticks() + clip.duration.ticks(),
        expected_end_tick
    );
}

#[test]
fn h02_output_loss_discards_unacknowledged_scene_clock_before_publication() {
    const RATE: u32 = 48_000;
    let mut studio = h02_pending_session_capture();
    let telemetry = Arc::clone(&studio.session_performance.as_ref().unwrap().telemetry);
    let end_frame = telemetry.project_frame.load(Ordering::Acquire);
    let old_map = studio.project.tempo_map.clone();
    let expected_end_tick = old_map.tick_at_frame(end_frame, RATE).unwrap();
    let mut queued_map = old_map.clone();
    queued_map
        .insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap())
        .unwrap();
    let queued_meters = vec![(0, daw_core::TimeSignature::new(3, 4).unwrap())];
    studio.pending_performance_scene = Some(PendingPerformanceScene {
        ticket: 7,
        frame: 0,
        scene: Some(2),
        map: queued_map,
        meters: queued_meters,
    });

    studio.stop_after_stream_failure();

    assert!(studio.session_performance.is_none());
    assert!(studio.pending_performance_scene.is_none());
    assert_eq!(studio.project.tempo_map, old_map);
    assert!(studio.project.meter_changes.is_empty());
    assert!(studio.session_scene.is_none());
    let clip = &studio.project.tracks[0].clips[0];
    assert_eq!(
        clip.start.ticks() + clip.duration.ticks(),
        expected_end_tick
    );
}

#[test]
fn h02_pulse_auto_watchdog_finalizes_take_before_rate_probe_and_restart() {
    use std::cell::Cell;

    let mut studio = h02_pending_session_capture();
    studio.backend = Backend::PulseAudio;
    studio.settings.preferred_sample_rate = None;
    let probed = Cell::new(false);
    let restarted = Cell::new(false);
    let (rate_changed, had_session_take) = studio.restart_after_pulse_auto_stall(
        |studio| {
            assert!(studio.session_performance.is_none());
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            assert!(studio.status.contains("recorded 1 performance clips"));
            assert_eq!(studio.sample_rate, 48_000);
            probed.set(true);
            44_100
        },
        |studio| {
            assert!(probed.get());
            assert!(studio.session_performance.is_none());
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            assert_eq!(studio.audio_health.server_rate, Some(44_100));
            restarted.set(true);
        },
    );

    assert!(rate_changed);
    assert!(had_session_take);
    assert!(restarted.get());
}

#[test]
fn h02_output_loss_keeps_scene_applied_after_trace_end() {
    use daw_core::session::{SceneSetting, Session};
    use daw_engine::session::SessionSceneClockUpdate;

    const RATE: u32 = 48_000;
    const SCENE_TICKET: u32 = 7;
    let (mut studio, mut control, mut renderer) = h02_session_capture_with_renderer();
    let telemetry = Arc::clone(control.telemetry());
    let old_map = studio.project.tempo_map.clone();
    let scene_tick = 96;
    let scene_frame = old_map
        .sample_frame_at(MusicalTime::from_ticks(scene_tick), RATE)
        .unwrap();
    let mut scene_project = studio.project.clone();
    scene_project.session = Some(Session {
        scene_settings: vec![SceneSetting {
            scene: 2,
            tempo: Some(Tempo::from_bpm(60.0).unwrap()),
            time_signature: Some(daw_core::TimeSignature::new(3, 4).unwrap()),
            ..SceneSetting::default()
        }],
        ..Session::default()
    });
    assert!(scene_project.apply_scene_at(2, scene_tick));
    let update = SessionSceneClockUpdate::new(
        SCENE_TICKET,
        scene_frame,
        scene_tick,
        SessionLaunch::new(0),
        &scene_project.tempo_map,
        RATE,
        scene_project.time_signature,
        &scene_project.meter_changes,
    )
    .unwrap();
    control.schedule_session_scene(update).unwrap();
    studio.pending_performance_scene = Some(PendingPerformanceScene {
        ticket: SCENE_TICKET,
        frame: scene_frame,
        scene: Some(2),
        map: scene_project.tempo_map.clone(),
        meters: scene_project.meter_changes.clone(),
    });
    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut [0.0; 2048 * 2], 2);
    let trace_end = telemetry
        .session_trace_end
        .load(Ordering::Acquire)
        .checked_sub(1)
        .unwrap();
    assert!(trace_end < scene_frame);
    assert!(telemetry.project_frame.load(Ordering::Acquire) > scene_frame);
    assert_eq!(
        telemetry.session_scene_applied.load(Ordering::Acquire),
        SCENE_TICKET
    );
    let expected_end_tick = old_map.tick_at_frame(trace_end, RATE).unwrap();
    drop(renderer);

    studio.stop_after_stream_failure();

    assert!(studio.session_performance.is_none());
    assert!(studio.pending_performance_scene.is_none());
    assert_eq!(studio.project.tempo_map, scene_project.tempo_map);
    assert_eq!(studio.project.meter_changes, scene_project.meter_changes);
    assert_eq!(studio.session_scene, Some((2, scene_frame)));
    let clip = &studio.project.tracks[0].clips[0];
    assert_eq!(
        clip.start.ticks() + clip.duration.ticks(),
        expected_end_tick
    );
}

#[test]
fn h02_pulse_auto_watchdog_does_not_restore_an_old_error_after_publication() {
    for rate in [44_100, 48_000] {
        let mut studio = h02_pending_session_capture();
        studio.error = Some("arrangement record queue is full. try again.".into());
        let expected_restart = rate != studio.sample_rate;
        let restarted = std::cell::Cell::new(false);

        let (rate_changed, had_session_take) = studio.restart_after_pulse_auto_stall(
            |_| rate,
            |studio| {
                restarted.set(true);
                studio.error = None;
            },
        );

        assert!(had_session_take);
        assert_eq!(rate_changed, expected_restart);
        assert_eq!(restarted.get(), expected_restart);
        assert!(studio.error.is_none());
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert!(studio.status.contains("recorded 1 performance clips") || expected_restart);
    }
}

#[test]
fn h02_pulse_auto_watchdog_keeps_a_failed_publication_across_restart() {
    let mut studio = h02_pending_session_capture();
    studio.backend = Backend::PulseAudio;
    studio.settings.preferred_sample_rate = None;
    studio.project.tracks[0]
        .clips
        .push(captured_midi_clip(9, 0, PPQ));

    let (rate_changed, had_session_take) = studio.restart_after_pulse_auto_stall(
        |_| 44_100,
        |studio| {
            // A successful reopen clears the transient error and status.
            studio.error = None;
            studio.status = "audio clock changed: rebuilding graph at new rate".into();
        },
    );

    assert!(rate_changed);
    assert!(had_session_take);
    let error = studio.error.as_deref().unwrap_or_default();
    assert!(error.contains("already has arrangement clips"), "{error}");
}

#[test]
fn stopped_monitor_keeps_the_driver_parked_until_arrangement_capture_finishes() {
    let mut studio = Studio::with_sample_rate(48_000);
    let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: Vec::new(),
        mix: None,
        ending: true,
        return_to_arrangement: false,
        failure: None,
    });
    // Acquiring a monitor graph resets MIDI routing before touching the
    // device, so the sentinel detects entry without a hardware stream.
    studio
        .computer_keyboard_held
        .insert(egui::Key::A, (60, 100, 1));
    studio.start_monitor_driver();
    assert_eq!(
        studio.computer_keyboard_held.get(&egui::Key::A),
        Some(&(60, 100, 1))
    );
    assert!(studio.driver.is_none());
    assert!(studio.session_performance.is_some());
}

#[test]
fn arrangement_reopens_with_the_performed_slot_material_and_exact_samples() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Performance", Tempo::default());
    let mut track = Track::new(1, "Instrument", TrackKind::Midi);
    let path = std::env::temp_dir().join(format!(
        "rusty-session-performance-{}.wav",
        std::process::id()
    ));
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for frame in 0..24_000 {
        wav.write_sample((frame % 211) as i16 * 20 - 2100).unwrap();
    }
    wav.finalize().unwrap();
    let mut audio = Track::new(4, "Audio", TrackKind::Audio);
    let mut source = AudioClip::new(path.clone());
    source.fade_in_ms = 3;
    source.fade_out_ms = 4;
    audio.session_slots.insert(
        1,
        Clip {
            id: 5,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(source),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        },
    );
    audio.frozen = Some(daw_core::FrozenRender {
        path: path.clone(),
        frames: 24_000,
    });
    let mut unplayed = Track::new(6, "Unplayed frozen track", TrackKind::Audio);
    unplayed.frozen = Some(daw_core::FrozenRender {
        path: path.with_extension("missing"),
        frames: 1,
    });
    unplayed.session_slots.insert(
        1,
        Clip {
            id: 7,
            ..audio.session_slots[&1].clone()
        },
    );
    for (scene, pitch) in [(1, 60), (2, 67)] {
        let duration = MusicalTime::from_ticks(PPQ);
        let mut envelope = AutomationLane::new(AutomationTarget::Volume);
        envelope.set_point(MusicalTime::ZERO, 0.1);
        envelope.set_point(MusicalTime::from_ticks(PPQ / 4), 0.6);
        track.session_slots.insert(
            scene,
            Clip {
                id: scene + 1,
                start: MusicalTime::ZERO,
                duration,
                kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch,
                    start: MusicalTime::ZERO,
                    duration,
                    velocity: 127,
                    muted: false,
                }])),
                scale_override: None,
                envelopes: vec![daw_core::ClipEnvelope {
                    lane: envelope,
                    loop_ticks: None,
                }],
                take_id: None,
                groove: None,
                color: None,
                session_capture: None,
            },
        );
    }
    studio.project.tracks.push(track);
    studio.project.tracks.push(audio);
    studio.project.tracks.push(unplayed);
    studio.selected_track = Some(6);
    studio.next_id = 8;
    studio.view = View::Session;
    studio.playback_view = View::Session;
    studio.playing = true;
    let graph = studio.compiled_graph().unwrap();
    let mix = studio.begin_session_mix_capture();
    let (mut control, mut renderer) = daw_engine::create_engine(graph);
    control.immediate(EngineCommand::Play).unwrap();
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(2);
    launch.tracks[1] = TrackLaunch::Clip(5);
    control.launch_session(launch).unwrap();
    let mut live = vec![0.0; 2571 * 2];
    renderer.process_interleaved(&mut live[..683 * 2], 2);
    studio.project.master.volume = 0.6;
    studio.project.tracks[0].pan = -0.5;
    assert!(studio.submit_session_mixer(&mut control));
    launch.tracks[0] = TrackLaunch::Clip(3);
    launch.tracks[1] = TrackLaunch::Keep;
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[683 * 2..1439 * 2], 2);
    launch.tracks[0] = TrackLaunch::Stop;
    launch.tracks[1] = TrackLaunch::Stop;
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[1439 * 2..], 2);
    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut [0.0; 8], 2);
    let mut capture = SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: studio
            .session_trace_readers
            .drain(..)
            .map(|(id, reader)| TracedSessionTrack {
                id,
                reader,
                material: studio
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == id)
                    .unwrap()
                    .session_slots
                    .values()
                    .map(|clip| (clip.id, clip.clone()))
                    .collect(),
                events: Vec::new(),
            })
            .collect(),
        mix,
        ending: true,
        return_to_arrangement: false,
        failure: None,
    };
    let (start, end) = capture.bounds().unwrap();
    capture.drain(capture.bounds()).unwrap();
    let end = end.unwrap();
    let before = studio.project.clone();
    assert_eq!(
        studio
            .publish_arrangement_performance(&capture, start, end)
            .unwrap_err(),
        "unfreeze 'Audio' before recording its session clips to arrangement",
    );
    assert_eq!(studio.project, before);
    assert_eq!(studio.next_id, 8);
    studio.project.tracks[1].frozen = None;
    assert_eq!(
        studio
            .publish_arrangement_performance(&capture, start, end)
            .unwrap(),
        3
    );
    // A second take over the same span (identical or different) layers
    // clips and breaks replay equality, so it is refused with nothing
    // written; the same holds for each destination kind on its own.
    let published = studio.project.clone();
    let next = studio.next_id;
    let message = studio
        .publish_arrangement_performance(&capture, start, end)
        .unwrap_err();
    assert!(
        message.starts_with("'Instrument' already has arrangement clips at bar 1. clear them"),
        "{message}"
    );
    assert_eq!((&studio.project, studio.next_id), (&published, next));
    let midi_clips = std::mem::take(&mut studio.project.tracks[0].clips);
    let message = studio
        .publish_arrangement_performance(&capture, start, end)
        .unwrap_err();
    assert!(
        message.starts_with("'Audio' already has arrangement clips"),
        "{message}"
    );
    studio.project.tracks[0].clips = midi_clips;
    assert_eq!((&studio.project, studio.next_id), (&published, next));
    assert!(studio.project.tracks[2].frozen.is_some() && studio.project.tracks[2].clips.is_empty());
    assert!(
        studio.project.session_mixes[0]
            .events
            .iter()
            .any(|event| matches!(event.action, CapturedMixerAction::Pan(-0.5)))
    );
    for track in &mut studio.project.tracks {
        track.session_slots.clear();
    }
    let bytes = project_to_json(&studio.project, true).unwrap();
    studio.project = load_project_bytes(&bytes).unwrap().project;
    studio.view = View::Arrangement;
    let mut graph = studio.compiled_graph_with_live(false).unwrap();
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    let (mut control, mut renderer) = daw_engine::create_engine(graph);
    control.immediate(EngineCommand::Play).unwrap();
    let mut playback = vec![0.0; live.len()];
    for block in playback.chunks_mut(131 * 2) {
        renderer.process_interleaved(block, 2);
    }
    assert!(live.iter().any(|sample| sample.abs() > 0.001));
    let difference = live.iter().zip(&playback).position(|(a, b)| a != b);
    assert_eq!(difference.map(|at| (at / 2, live[at], playback[at])), None);

    let compiled = studio.compiled_plugin_export_graph().unwrap();
    let mut output = Vec::new();
    stream_export(
        compiled,
        &schedule,
        0,
        (live.len() / 2) as u64,
        false,
        |block| {
            output.extend_from_slice(block);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(output, live);
    fs::remove_file(path).unwrap();
}
