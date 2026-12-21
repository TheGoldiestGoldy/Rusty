// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{EngineCommand, GraphBuilder, NodeSpec, StereoFrame, create_engine};
use daw_core::{
    AudioClip, AutomationLane, AutomationTarget, ClipEnvelope, FollowAction, FollowAfter,
    FollowStep, LaunchMode, MusicalTime, PPQ, RepeatRate,
};

const RATE: u32 = 1_000;

fn voice(id: u64, duration: i64, amplitude: f32, launch: ClipLaunch) -> SessionVoice {
    let clip = Clip {
        id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(duration),
        kind: ClipKind::Audio(AudioClip::new("perf.wav".into())),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    };
    let mut gain = AutomationLane::new(AutomationTarget::Volume);
    gain.set_point(MusicalTime::ZERO, 0.1);
    gain.set_point(MusicalTime::from_ticks(PPQ / 4), 0.8);
    SessionVoice::new(&clip)
        .with_launch(launch, id as u32, id)
        .with_audio(Source::LoopedSamples {
            // Different samples on either side of the legato/cycle anchor.
            frames: (0..4096)
                .map(|frame| StereoFrame {
                    left: amplitude + (frame % 64) as f32 / 128.0,
                    right: amplitude,
                })
                .collect::<Vec<_>>()
                .into(),
            start_frame: 0,
            loop_frames: 500,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 8,
            fade_out_frames: 16,
            play: crate::ClipPlayback::NORMAL,
        })
        .with_envelopes(vec![SessionEnvelope::new(
            1,
            crate::AutomationParam::Gain,
            ClipEnvelope {
                lane: gain,
                loop_ticks: None,
            },
        )])
}

fn lane(clock: &Arc<SessionClock>) -> SessionLane {
    let initial = voice(10, PPQ * 2, 0.1, ClipLaunch::default());
    let retriggered = voice(
        11,
        PPQ * 2,
        0.2,
        ClipLaunch {
            mode: LaunchMode::Repeat,
            repeat: RepeatRate::Quarter,
            legato: true,
            ..ClipLaunch::default()
        },
    );
    let follow = voice(
        12,
        PPQ / 2,
        0.3,
        ClipLaunch {
            follow: Some(FollowAction {
                after: FollowAfter::Linked,
                a: FollowStep::Stop,
                chance: 100,
                ..FollowAction::default()
            }),
            ..ClipLaunch::default()
        },
    );
    SessionLane::new(
        Arc::clone(clock),
        0,
        vec![initial, retriggered, follow],
        None,
    )
}

fn engine(lane: SessionLane) -> (crate::Controller, crate::RenderEngine) {
    let mut spec = NodeSpec::audio(1, Source::Silence);
    spec.session = Some(lane);
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(spec)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    create_engine(builder.build().unwrap())
}

#[test]
fn realized_launches_repeat_follow_and_stops_render_identically() {
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    let mut live_lane = lane(&clock);
    let mut trace = live_lane.enable_performance_trace();
    let (mut control, mut renderer) = engine(live_lane);
    control.immediate(EngineCommand::Play).unwrap();
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();

    let mut live = vec![0.0; 3200 * 2];
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(10);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[..257 * 2], 2);
    launch.grid_ticks = PPQ / 2;
    launch.tracks[0] = TrackLaunch::Clip(11);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[257 * 2..1733 * 2], 2);
    launch.grid_ticks = 0;
    launch.tracks[0] = TrackLaunch::Clip(12);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[1733 * 2..2239 * 2], 2);
    launch.tracks[0] = TrackLaunch::Clip(10);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[2239 * 2..2803 * 2], 2);
    launch.tracks[0] = TrackLaunch::Stop;
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut live[2803 * 2..], 2);
    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut [0.0; 16], 2);

    let mut events = Vec::new();
    assert!(trace.drain(&mut events, 20));
    assert_eq!(
        events.iter().map(|event| event.kind).collect::<Vec<_>>(),
        vec![
            SessionTransitionKind::Initial,
            SessionTransitionKind::Launch,
            SessionTransitionKind::Launch,
            SessionTransitionKind::Repeat,
            SessionTransitionKind::Repeat,
            SessionTransitionKind::Repeat,
            SessionTransitionKind::Launch,
            SessionTransitionKind::Follow,
            SessionTransitionKind::Launch,
            SessionTransitionKind::Stop,
        ]
    );
    assert_eq!(events[2].frame, 500);
    assert!(events[2].anchor_tick < events[2].tick, "legato phase");
    assert_eq!(events.last().unwrap().frame, 2803);
    let cues = events
        .into_iter()
        .map(|event| SessionReplayCue {
            frame: event.frame,
            tick: event.tick,
            clip: event.clip,
            source_clip: event.clip.unwrap_or(0),
            phase_ticks: event.tick.saturating_sub(event.anchor_tick).max(0),
            launch_age_ticks: event.tick.saturating_sub(event.launch_tick).max(0),
            kind: event.kind,
            opening_audio: event.opening_audio,
        })
        .collect();
    let (mut control, mut renderer) = engine(lane(&clock).with_performance_replay(cues));
    control.immediate(EngineCommand::Play).unwrap();
    let mut reopened = vec![0.0; live.len()];
    for block in reopened.chunks_mut(131 * 2) {
        renderer.process_interleaved(block, 2);
    }
    assert!(live.iter().any(|sample| sample.abs() > 0.1));
    let first_difference = live
        .iter()
        .zip(&reopened)
        .position(|(live, replayed)| live != replayed);
    assert_eq!(
        first_difference.map(|sample| (sample / 2, live[sample], reopened[sample])),
        None
    );
}

#[test]
fn scene_clock_change_and_launch_share_the_realized_frame() {
    let opening = TempoMap::default();
    let clock = Arc::new(SessionClock::new(&opening, RATE).unwrap());
    let mut map = opening;
    let tick = PPQ * 4;
    let boundary = clock.frame(tick);
    map.insert(
        MusicalTime::from_ticks(tick),
        daw_core::Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let meter = daw_core::TimeSignature::default();
    let meters = [(1, daw_core::TimeSignature::new(3, 4).unwrap())];
    let mut node = lane(&clock);
    let mut trace = node.enable_performance_trace();
    let (mut control, mut renderer) = engine(node);
    control.immediate(EngineCommand::Play).unwrap();
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut first = SessionLaunch::new(0);
    first.tracks[0] = TrackLaunch::Clip(10);
    control.launch_session(first).unwrap();
    renderer.process_interleaved(&mut [0.0; 257 * 2], 2);

    let mut scene = SessionLaunch::new(0);
    scene.tracks[0] = TrackLaunch::Clip(12);
    let change =
        SessionSceneClockUpdate::new(1, boundary, tick, scene, &map, RATE, meter, &meters).unwrap();
    control.schedule_session_scene(change).unwrap();
    let mut audio = vec![0.0; 3_000 * 2];
    renderer.process_interleaved(&mut audio, 2);
    assert_eq!(
        control
            .telemetry()
            .session_scene_applied
            .load(Ordering::Acquire),
        1
    );
    let mut events = Vec::new();
    assert!(trace.drain(&mut events, 10));
    assert_eq!(events[2].frame, boundary);
    assert_eq!(events[2].tick, tick);
    assert_eq!(events[3].kind, SessionTransitionKind::Follow);
    assert_eq!(events[3].frame, boundary + 500);
    assert_eq!(events[3].tick, tick + PPQ / 2);
    let change =
        SessionSceneClockUpdate::new(2, boundary, tick, scene, &map, RATE, meter, &meters).unwrap();
    control.schedule_session_scene(change).unwrap();
    renderer.process_interleaved(&mut [0.0; 16], 2);
    assert_eq!(
        control
            .telemetry()
            .session_scene_rejected
            .load(Ordering::Acquire),
        2
    );
}

#[test]
fn transport_stop_seals_capture_with_a_full_command_queue() {
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    let mut node = lane(&clock);
    let mut trace = node.enable_performance_trace();
    let (mut control, mut renderer) = engine(node);
    control.immediate(EngineCommand::Play).unwrap();
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(10);
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut [0.0; 320 * 2], 2);

    while control
        .immediate(EngineCommand::SetMonitoring(false))
        .is_ok()
    {}
    assert!(control.immediate(EngineCommand::Stop).is_err());
    control.stop_session_capture(1);
    let mut after_stop = [0.0; 16];
    renderer.process_interleaved(&mut after_stop, 2);

    let telemetry = control.telemetry();
    assert_eq!(telemetry.session_trace_stop_ack.load(Ordering::Acquire), 1);
    assert_eq!(telemetry.session_trace_end.load(Ordering::Acquire), 321);
    assert!(!telemetry.session_trace_invalid.load(Ordering::Acquire));
    assert!(!renderer.playing());
    assert_eq!(renderer.project_frame(), 320);
    assert_eq!(after_stop, [0.0; 16]);
    let mut events = Vec::new();
    assert!(trace.drain(&mut events, 20));
    assert_eq!(events[1].clip, Some(10));
}

#[test]
fn starting_a_capture_with_an_already_playing_midi_note_fails_closed() {
    use daw_core::{MidiClip, MidiNote};
    let voice = SessionVoice::new(&Clip {
        id: 21,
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
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    });
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    let mut lane = SessionLane::new(clock, 0, vec![voice], None);
    let mut trace = lane.enable_performance_trace();
    let mut node = NodeSpec::midi(1);
    node.session = Some(lane);
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(node)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    let (mut control, mut renderer) = create_engine(builder.build().unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(21);
    control.launch_session(launch).unwrap();
    let mut output = [0.0; 257 * 2];
    renderer.process_interleaved(&mut output, 2);
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut output, 2);
    let telemetry = control.telemetry();
    assert_eq!(telemetry.session_trace_ticket.load(Ordering::Acquire), 1);
    assert!(
        telemetry
            .session_trace_opening_rejected
            .load(Ordering::Relaxed)
    );
    assert_eq!(
        telemetry.session_trace_start.load(Ordering::Relaxed),
        telemetry.session_trace_end.load(Ordering::Acquire)
    );
    let mut events = Vec::new();
    assert!(trace.drain(&mut events, 8));
    assert!(events.is_empty());
    assert!(
        output.iter().any(|sample| sample.abs() > 0.001),
        "playback continues"
    );
}

#[test]
fn cold_record_starts_before_launch_and_rejects_an_existing_master_tail() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    let mut lane = lane(&clock);
    let mut reader = lane.enable_performance_trace();
    let mut node = NodeSpec::audio(1, Source::Silence);
    node.session = Some(lane);
    let mut master = NodeSpec::master(9);
    master.effects = crate::effects::EffectRack::prepare(
        &[BuiltinEffect::new(BuiltinEffectKind::GuitarReverb)],
        RATE,
    );
    let mut builder = GraphBuilder::new(RATE);
    builder.add_node(node).add_node(master).route(1, 9, 1.0);
    let (mut control, mut renderer) = create_engine(builder.build().unwrap());
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(10);
    control.launch_session(launch).unwrap();
    let mut output = [0.0; 257 * 2];
    renderer.process_interleaved(&mut output, 2);
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
    let telemetry = Arc::clone(control.telemetry());
    assert_eq!(telemetry.session_trace_start.load(Ordering::Acquire), 1);
    assert!(
        !telemetry
            .session_trace_opening_rejected
            .load(Ordering::Relaxed)
    );
    let mut events = Vec::new();
    assert!(reader.drain(&mut events, 8));
    assert_eq!(events[0].clip, None);
    assert_eq!(events[1].clip, Some(10));
    assert_eq!(events[1].frame, events[0].frame);

    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    launch.tracks[0] = TrackLaunch::Stop;
    control.launch_session(launch).unwrap();
    renderer.process_interleaved(&mut output, 2);
    assert!(
        output[2 * 128..]
            .iter()
            .any(|sample| sample.abs() > 0.00001),
        "reverb continues on the master after the Session lane's gate closed"
    );
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 2 })
        .unwrap();
    renderer.process_interleaved(&mut output, 2);
    assert_eq!(telemetry.session_trace_ticket.load(Ordering::Acquire), 2);
    assert!(
        telemetry
            .session_trace_opening_rejected
            .load(Ordering::Relaxed)
    );
    assert_eq!(
        telemetry.session_trace_start.load(Ordering::Relaxed),
        telemetry.session_trace_end.load(Ordering::Acquire)
    );
}

#[test]
fn auditioned_midi_on_the_separate_monitor_rejects_an_opening_take() {
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    let mut lane = lane(&clock);
    let mut trace = lane.enable_performance_trace();
    let mut player = NodeSpec::audio(1, Source::Silence);
    player.session = Some(lane);
    let monitor = NodeSpec::midi(2);
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(player)
        .add_node(monitor)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0)
        .route(2, 9, 1.0);
    let (mut control, mut renderer) = create_engine(builder.build().unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    control
        .immediate(EngineCommand::NoteOn {
            node: 2,
            note: 60,
            velocity: 127,
        })
        .unwrap();
    let mut output = [0.0; 257 * 2];
    renderer.process_interleaved(&mut output, 2);
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 1 })
        .unwrap();
    renderer.process_interleaved(&mut output, 2);
    let telemetry = control.telemetry();
    assert_eq!(telemetry.session_trace_ticket.load(Ordering::Acquire), 1);
    assert!(telemetry.session_trace_live_input.load(Ordering::Relaxed));
    assert_eq!(
        telemetry.session_trace_start.load(Ordering::Relaxed),
        telemetry.session_trace_end.load(Ordering::Acquire)
    );
    let mut events = Vec::new();
    assert!(trace.drain(&mut events, 8));
    assert!(events.is_empty());
}

#[test]
fn audible_pre_effects_monitor_tap_rejects_a_take_before_the_post_effects_echo() {
    use crate::effects::EffectRack;
    use daw_core::{BuiltinEffect, BuiltinEffectKind};

    const SAMPLE_RATE: u32 = 48_000;
    for pre_fx_tap in [false, true] {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), SAMPLE_RATE).unwrap());
        let mut lane = lane(&clock);
        let _trace = lane.enable_performance_trace();
        let mut player = NodeSpec::audio(1, Source::Silence);
        player.session = Some(lane);
        let mut monitor = NodeSpec::midi(2);
        let mut delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
        delay.wet = 1.0;
        monitor.effects = EffectRack::prepare(&[delay], SAMPLE_RATE);
        let mut builder = GraphBuilder::new(SAMPLE_RATE);
        builder
            .add_node(player)
            .add_node(monitor)
            .add_node(NodeSpec::master(9))
            .route(1, 9, 1.0)
            .route(2, 9, 1.0);
        if pre_fx_tap {
            builder
                .add_node(NodeSpec::returns(3)) // Audio track input tap.
                .add_node(NodeSpec::returns(4)) // Armed Audio monitor.
                .route_pre_fx(2, 3)
                .route(3, 4, 1.0)
                .route(4, 9, 1.0);
        }
        let (mut control, mut renderer) = create_engine(builder.build().unwrap());
        control
            .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
            .unwrap();
        let mut output = [0.0; 257 * 2];
        renderer.process_interleaved(&mut output, 2);
        let telemetry = Arc::clone(control.telemetry());
        assert_eq!(telemetry.session_trace_ticket.load(Ordering::Acquire), 1);
        assert_eq!(telemetry.session_trace_end.load(Ordering::Acquire), 0);
        control
            .immediate(EngineCommand::NoteOn {
                node: 2,
                note: 60,
                velocity: 127,
            })
            .unwrap();
        renderer.process_interleaved(&mut output, 2);
        // The entire take is shorter than the wet Delay's first echo. Only
        // the routed pre-effects signal can reach the master in this block.
        assert_eq!(output.iter().any(|sample| sample.abs() > 0.001), pre_fx_tap);
        assert_eq!(
            telemetry.session_trace_live_input.load(Ordering::Relaxed),
            pre_fx_tap
        );
        if !pre_fx_tap {
            control
                .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
                .unwrap();
            renderer.process_interleaved(&mut output, 2);
        }
        assert_eq!(telemetry.session_trace_end.load(Ordering::Acquire), 515);
    }
}

#[test]
fn audio_on_an_armed_monitor_disqualifies_a_fresh_take_after_it_starts() {
    use crate::monitor::{MonitorCursor, RecordingMonitor};

    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    let mut lane = lane(&clock);
    let mut trace = lane.enable_performance_trace();
    let mut player = NodeSpec::audio(1, Source::Silence);
    player.session = Some(lane);
    let input = Arc::new(RecordingMonitor::new());
    let monitor = NodeSpec::audio(
        2,
        Source::LiveInput {
            monitor: Arc::clone(&input),
            cursor: MonitorCursor::default(),
        },
    );
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(player)
        .add_node(monitor)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0)
        .route(2, 9, 1.0);
    let (mut control, mut renderer) = create_engine(builder.build().unwrap());
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    let mut launch = SessionLaunch::new(0);
    launch.tracks[0] = TrackLaunch::Clip(10);
    control.launch_session(launch).unwrap();
    let mut output = [0.0; 257 * 2];
    renderer.process_interleaved(&mut output, 2);
    let telemetry = Arc::clone(control.telemetry());
    assert_eq!(telemetry.session_trace_ticket.load(Ordering::Acquire), 1);
    assert_eq!(telemetry.session_trace_end.load(Ordering::Acquire), 0);
    assert!(!telemetry.session_trace_live_input.load(Ordering::Relaxed));
    for _ in 0..257 {
        input.write(StereoFrame {
            left: 0.25,
            right: -0.25,
        });
    }
    renderer.process_interleaved(&mut output, 2);
    assert!(
        output.chunks_exact(2).any(|sample| sample[1] < -0.15),
        "the monitor was audible"
    );
    assert_eq!(telemetry.session_trace_end.load(Ordering::Acquire), 515);
    assert!(telemetry.session_trace_live_input.load(Ordering::Relaxed));
    let mut events = Vec::new();
    assert!(trace.drain(&mut events, 8));
    assert_eq!(events[1].clip, Some(10));
    assert!(
        renderer.playing(),
        "the capture is discarded without stopping playback"
    );

    // Stop input closes the monitor but its earlier signal may still have left
    // effect history. An immediate new take still needs a clean graph.
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 2 })
        .unwrap();
    renderer.process_interleaved(&mut output, 2);
    assert_eq!(telemetry.session_trace_ticket.load(Ordering::Acquire), 2);
    assert!(telemetry.session_trace_live_input.load(Ordering::Relaxed));
    assert_eq!(
        telemetry.session_trace_start.load(Ordering::Relaxed),
        telemetry.session_trace_end.load(Ordering::Acquire)
    );
}
