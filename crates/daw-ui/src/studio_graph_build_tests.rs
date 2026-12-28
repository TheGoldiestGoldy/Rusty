// SPDX-License-Identifier: GPL-3.0-or-later
//! Node order, live routes and sound of one project that uses every kind of
//! channel. The expected values were recorded before `GraphBuild` existed.
//!
//! Set `RUSTY_GRAPH_ORDER_DIR` to an existing folder to write what a run
//! produced, with a hash of the exact sample bits, for comparing two builds
//! on one computer.

use super::*;
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const FRAMES: usize = 192 * BLOCK;

fn sine_wav(path: &Path, freq: f32, amp: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..RATE {
        wav.write_sample((std::f32::consts::TAU * freq * i as f32 / RATE as f32).sin() * amp)
            .unwrap();
    }
    wav.finalize().unwrap();
}

fn clip(id: u64, kind: ClipKind) -> Clip {
    Clip {
        id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind,
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }
}

fn audio(id: u64, source: &Path) -> Clip {
    clip(
        id,
        ClipKind::Audio(AudioClip {
            source: source.to_owned(),
            warped: false,
            warp: None,
            source_offset_frames: 0,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        }),
    )
}

fn note(id: u64, pitch: u8) -> Clip {
    clip(
        id,
        ClipKind::Midi(daw_core::MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            velocity: 110,
            muted: false,
        }])),
    )
}

/// Two parallel chains, so the rack compiles to nodes of its own.
fn parallel_rack(uid: u64, kind: RackKind) -> DeviceRack {
    let chain = |index: u64| {
        let mut chain = RackChain::new(uid + index);
        chain.volume = 0.4 * index as f32;
        chain.pan = if index == 1 { -0.5 } else { 0.5 };
        if kind == RackKind::Instrument {
            chain.instrument = Some(RackInstrument::Sine);
        }
        chain
    };
    DeviceRack {
        uid,
        kind,
        selector: 0,
        chains: vec![chain(1), chain(2)],
        macros: Default::default(),
    }
}

fn send(return_id: u64, level: f32, pre_fader: bool) -> daw_core::TrackSend {
    daw_core::TrackSend {
        return_id,
        level,
        pre_fader,
    }
}

fn effect(uid: u64, kind: BuiltinEffectKind) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(kind);
    effect.uid = uid;
    effect
}

fn keyed_by_kick(uid: u64) -> BuiltinEffect {
    let mut comp = effect(uid, BuiltinEffectKind::Compressor);
    comp.threshold_db = -30.0;
    comp.ratio = 8.0;
    comp.sidechain = Some(daw_core::SidechainConfig::new(9));
    comp
}

/// Keys, a split instrument rack, drums with a pad output, two audio tracks
/// (one keys compressors, flat and inside a rack), four tracks that listen to
/// others, a frozen track, nested groups and two returns. Channels are
/// deliberately not in ID order.
fn full_project(dir: &Path) -> Studio {
    let (low, high) = (dir.join("low.wav"), dir.join("high.wav"));
    sine_wav(&low, 55.0, 0.5);
    sine_wav(&high, 330.0, 0.2);

    let mut keys = Track::new(7, "Keys", TrackKind::Midi);
    keys.group_id = Some(4);
    keys.volume = 0.6;
    keys.effects.push(keyed_by_kick(41));
    keys.clips.push(note(100, 60));
    keys.session_slots.insert(30, note(101, 64));
    keys.sends = vec![send(5, 0.5, true), send(12, 0.3, false)];
    let mut lane = AutomationLane::new(AutomationTarget::Send { return_id: 5 });
    lane.points.push(AutomationPoint {
        time: MusicalTime::ZERO,
        value: 0.5,
        segment: AutomationSegment::default(),
    });
    keys.automation.push(lane);

    let mut split = Track::new(2, "Split", TrackKind::Midi);
    split.racks.push(parallel_rack(200, RackKind::Instrument));
    split.device_chain = Some(daw_core::TrackDeviceChain {
        instrument_rack: Some(200),
        ..Default::default()
    });
    split.clips.push(note(110, 48));
    split.session_slots.insert(30, note(111, 52));
    split.sends = vec![send(5, 0.4, false)];

    let mut state = daw_core::drum_rack::DrumRackState::default();
    state.pads[0].sample = Some(SampleRef::File { path: high.clone() });
    state.pad_outputs.insert(0, 4);
    state.pad_outputs.insert(1, 5);
    let mut drums = Track::new(11, "Drums", TrackKind::Midi);
    drums.instrument = Some(BuiltinInstrument::drum_rack(state));
    let pad = daw_core::drum_rack::DRUM_FIRST_NOTE;
    drums.clips.push(note(120, pad));
    drums.session_slots.insert(30, note(121, pad));

    let mut kick = Track::new(9, "Kick", TrackKind::Audio);
    kick.clips.push(audio(130, &low));
    kick.session_slots.insert(30, audio(131, &low));
    kick.sends = vec![send(12, 0.7, true)];

    let mut bass = Track::new(3, "Bass", TrackKind::Audio);
    bass.group_id = Some(4);
    bass.pan = 0.3;
    let mut rack = parallel_rack(210, RackKind::Audio);
    rack.chains[0].devices = vec![RackDevice::Builtin(Box::new(keyed_by_kick(40)))];
    bass.racks.push(rack);
    bass.clips.push(audio(140, &high));
    bass.session_slots.insert(30, audio(141, &high));

    let mut listener = Track::new(8, "Listener", TrackKind::Audio);
    listener.input_tap = Some(AudioInputTap::Track {
        track_id: 3,
        stage: TrackTapStage::PostFx,
    });
    let mut dry_listener = Track::new(6, "Dry listener", TrackKind::Audio);
    dry_listener.input_tap = Some(AudioInputTap::Track {
        track_id: 2,
        stage: TrackTapStage::PreFx,
    });

    // These two hear the live input of an audio track, which passes only while
    // that track's own MON is on: off for the kick, on for the listener.
    let mut kick_listener = Track::new(14, "Kick listener", TrackKind::Audio);
    kick_listener.input_tap = Some(AudioInputTap::Track {
        track_id: 9,
        stage: TrackTapStage::PreFx,
    });
    let mut relay = Track::new(15, "Relay", TrackKind::Audio);
    relay.input_tap = Some(AudioInputTap::Track {
        track_id: 8,
        stage: TrackTapStage::PostMixer,
    });

    let mut frozen = Track::new(10, "Frozen", TrackKind::Audio);
    frozen.volume = 0.5;
    frozen.frozen = Some(daw_core::FrozenRender {
        path: low.clone(),
        frames: u64::from(RATE),
    });
    frozen.session_slots.insert(30, audio(150, &high));
    frozen.sends = vec![send(5, 0.2, false)];

    let mut inner = Track::new(4, "Inner bus", TrackKind::Group);
    inner.group_id = Some(13);
    inner.volume = 0.8;
    inner.racks.push(parallel_rack(220, RackKind::Audio));
    inner.sends = vec![send(12, 0.25, false)];
    let mut outer = Track::new(13, "Outer bus", TrackKind::Group);
    outer.effects.push(effect(50, BuiltinEffectKind::Filter));

    let mut echo = Track::new(12, "Echo", TrackKind::Return);
    echo.effects.push(effect(60, BuiltinEffectKind::Delay));
    let mut wide = Track::new(5, "Wide", TrackKind::Return);
    wide.racks.push(parallel_rack(230, RackKind::Audio));

    let mut studio = Studio::with_sample_rate(RATE);
    studio.project = Project::new("Every channel", Tempo::default());
    studio.project.metronome_enabled = false;
    // Quiet enough that the realtime output never clips and hides a change.
    studio.project.master.volume = 0.25;
    studio.project.session = Some(daw_core::Session {
        scenes: vec![30],
        ..Default::default()
    });
    studio.project.tracks = vec![
        inner,
        keys,
        split,
        drums,
        kick,
        bass,
        outer,
        listener,
        frozen,
        dry_listener,
        relay,
        kick_listener,
        echo,
        wide,
    ];
    for track in &mut studio.project.tracks {
        if !track.racks.is_empty() && track.device_chain.is_none() {
            track.device_chain = Some(track.resolved_device_chain());
        }
    }
    studio
        .project
        .master
        .effects
        .push(effect(70, BuiltinEffectKind::Utility));
    studio.next_id = 1_000;
    for track in &studio.project.tracks {
        if track.input_tap.is_some() {
            let input = MonitoredInput {
                tap: track.input_tap,
                id: None,
                label: None,
                channels: track.record_input_channels,
                device: None,
            };
            studio.input_monitors.0.insert(track.id, input);
        }
    }
    for (track, clip) in [(7, 101), (2, 111), (11, 121), (9, 131), (3, 141), (10, 150)] {
        studio.session_active.insert(track, clip);
    }
    // An offline build waits for the drum sample, so the realtime builds
    // below have it too.
    studio.compiled_graph_with_live(false).unwrap();
    studio
}

struct Built {
    nodes: Vec<u32>,
    routes: String,
    /// Interleaved stereo.
    pcm: Vec<f32>,
}

fn routes(live: &[LiveRoute], pads: &[LivePadRoute]) -> String {
    let mut text = String::new();
    for route in live {
        writeln!(
            text,
            "{}>{} gain {:.4} send {:?} tap {:?} pre {} lane {:?} session {:?}",
            route.from,
            route.to,
            route.gain,
            route.send,
            route.tap_source,
            route.pre_fader,
            route.automation_audible,
            route.session_audible,
        )
        .unwrap();
    }
    for pad in pads {
        writeln!(
            text,
            "pad {}:{} of {} to {} {}",
            pad.from, pad.pad, pad.source, pad.destination, pad.audible
        )
        .unwrap();
    }
    text
}

/// Every sidechain link, in node order.
fn sidechains(graph: &daw_engine::AudioGraph) -> String {
    let nodes: Vec<u32> = graph.node_ids().collect();
    let mut text = String::new();
    for &from in &nodes {
        for &to in nodes.iter().filter(|&&to| graph.has_sidechain(from, to)) {
            writeln!(text, "key {from}>{to}").unwrap();
        }
    }
    text
}

fn realtime(studio: &mut Studio, view: View) -> Built {
    studio.view = view;
    let mut graph = studio.compiled_graph_with_live(true).unwrap();
    let nodes = graph.node_ids().collect();
    let routes = routes(&studio.live_routes, &studio.live_pad_routes) + &sidechains(&graph);
    let mut pcm = Vec::with_capacity(FRAMES * 2);
    if view == View::Session {
        let mut block = [daw_engine::StereoFrame::ZERO; BLOCK];
        for start in (0..FRAMES).step_by(BLOCK) {
            graph.render_block(start as u64, &mut block);
            pcm.extend(block.iter().flat_map(|frame| [frame.left, frame.right]));
        }
    } else {
        let schedule = studio.compiled_arrangement_schedule();
        graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0; BLOCK * 2];
        for _ in (0..FRAMES).step_by(BLOCK) {
            engine.process_interleaved(&mut block, 2);
            pcm.extend_from_slice(&block);
        }
    }
    assert!(studio.error.is_none(), "{:?}", studio.error);
    Built { nodes, routes, pcm }
}

fn offline(studio: &mut Studio, channel: Option<u64>) -> Built {
    studio.view = View::Arrangement;
    let live = studio.live_routes.clone();
    let compiled = studio.compiled_plugin_export_channel(channel).unwrap();
    assert_eq!(studio.live_routes, live, "an export changed live routes");
    let nodes = compiled.graph.node_ids().collect();
    let routes = routes(&studio.offline_routes, &[]) + &sidechains(&compiled.graph);
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let mut pcm = Vec::with_capacity(FRAMES * 2);
    stream_export(compiled, &schedule, 0, FRAMES as u64, true, |block| {
        pcm.extend_from_slice(block);
        Ok(())
    })
    .unwrap();
    Built { nodes, routes, pcm }
}

/// The first line holds node IDs, then the routes and sidechain links, then one
/// line of sound for each stretch: a left and a right sample, and the energy of both sides.
fn describe(built: &Built) -> String {
    let mut text = format!("nodes {:?}\n{}", built.nodes, built.routes);
    for stretch in built.pcm.chunks_exact(2 * 1_024) {
        let energy = |side: usize| {
            stretch
                .iter()
                .skip(side)
                .step_by(2)
                .map(|sample| f64::from(*sample).powi(2))
                .sum::<f64>()
        };
        writeln!(
            text,
            "sound {:.7} {:.7} {:.7} {:.7}",
            stretch[1_000],
            stretch[1_001],
            energy(0),
            energy(1)
        )
        .unwrap();
    }
    text
}

fn record(name: &str, built: &Built) {
    let Some(dir) = std::env::var_os("RUSTY_GRAPH_ORDER_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::write(dir.join(format!("{name}.txt")), describe(built)).unwrap();
    let mut hash = DefaultHasher::new();
    for sample in &built.pcm {
        sample.to_bits().hash(&mut hash);
    }
    let hash = format!("{:016x}\n", hash.finish());
    std::fs::write(dir.join(format!("{name}.bits")), hash).unwrap();
}

fn check(name: &str, built: &Built, expected: &str) {
    let actual = describe(built);
    assert!(built.pcm.iter().any(|sample| sample.abs() > 0.01), "{name}");
    assert!(built.pcm.iter().all(|sample| sample.abs() < 0.99), "{name}");
    assert_eq!(
        actual.lines().count(),
        expected.lines().count(),
        "{name}\n{actual}"
    );
    for (actual, expected) in actual.lines().zip(expected.lines()) {
        let (Some(got), Some(want)) = (
            actual.strip_prefix("sound "),
            expected.strip_prefix("sound "),
        ) else {
            assert_eq!(actual, expected, "{name}");
            continue;
        };
        for (got, want) in got.split(' ').zip(want.split(' ')) {
            let (got, want) = (got.parse::<f64>().unwrap(), want.parse::<f64>().unwrap());
            // Other processors may round the last bits differently.
            assert!(
                (got - want).abs() <= 2e-5 * want.abs().max(1.0),
                "{name}: sound {got}, expected {want}"
            );
        }
    }
}

/// Audio stays in the app for a graph the engine process cannot read, so
/// every kind of channel has to be built in shared memory, and the project
/// has to stay out of it.
#[test]
fn the_engine_process_can_read_what_the_app_plays() {
    // The test binary only reserves shared memory when the audit is enabled.
    if std::env::var_os("RUSTY_SHARED_AUDIT").is_none() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rusty-graph-shared-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut studio = full_project(&dir);
    for (view, name) in [
        (View::Arrangement, "Arrangement"),
        (View::Session, "Session"),
    ] {
        studio.view = view;
        let mut graph = studio.compiled_graph_with_live(true).unwrap();
        if view == View::Arrangement {
            let schedule = studio.compiled_arrangement_schedule();
            graph.set_sequencer(studio.arrangement_sequencer(&schedule));
        }
        assert!(graph.is_shared(), "{name} cannot reach the engine process");
        daw_engine::process::audit_private("the project", &studio.project);
        if view == View::Session {
            // Plays without a launch only outside a renderer.
            daw_engine::process::rehearse("the Session graph", &[], &mut || {
                let mut sum = 0_u64;
                let mut block = [daw_engine::StereoFrame::ZERO; BLOCK];
                for start in (0..FRAMES).step_by(BLOCK) {
                    graph.render_block(start as u64, &mut block);
                    for frame in block {
                        let bits = frame.left.to_bits() ^ frame.right.to_bits().rotate_left(16);
                        sum = sum.rotate_left(5) ^ u64::from(bits);
                    }
                }
                sum
            });
        }
        let (mut controller, mut renderer) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        // Long enough for the notes and clips of every channel to have started.
        let mut song = vec![0.0; FRAMES * 2];
        renderer.process_interleaved(&mut song, 2);
        controller
            .schedule_session_scene(studio.meter_clock_update().unwrap())
            .unwrap();
        renderer.process_interleaved(&mut song, 2);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_channel_kind_keeps_its_node_order_routes_and_sound() {
    let dir = std::env::temp_dir().join(format!("rusty-graph-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut studio = full_project(&dir);
    let results = [
        (
            "realtime-arrangement",
            realtime(&mut studio, View::Arrangement),
            include_str!("test_data/graph-order/realtime-arrangement.txt"),
        ),
        (
            "realtime-session",
            realtime(&mut studio, View::Session),
            include_str!("test_data/graph-order/realtime-session.txt"),
        ),
        (
            "offline-mix",
            offline(&mut studio, None),
            include_str!("test_data/graph-order/offline-mix.txt"),
        ),
        (
            "offline-return",
            offline(&mut studio, Some(5)),
            include_str!("test_data/graph-order/offline-return.txt"),
        ),
    ];
    std::fs::remove_dir_all(&dir).unwrap();
    for (name, built, _) in &results {
        record(name, built);
    }
    for (name, built, expected) in &results {
        check(name, built, expected);
    }
}

fn marked_studio() -> (Studio, LiveRoute) {
    let mut studio = Studio::with_sample_rate(RATE);
    studio.view = View::Arrangement;
    studio.project = Project::new("Early return", Tempo::default());
    let route = LiveRoute {
        from: 1,
        to: 2,
        send: None,
        tap_source: None,
        gain: 0.25,
        pre_fader: false,
        automation_audible: None,
        session_audible: None,
    };
    let pad = LivePadRoute {
        from: 3,
        pad: 4,
        source: 5,
        destination: 6,
        audible: true,
    };
    studio.live_routes = vec![route];
    studio.offline_routes = vec![route];
    studio.live_pad_routes = vec![pad];
    studio.live_plugin_controls.insert((90, 91), 92);
    studio.live_plugin_errors.insert((90, 91), "old".into());
    studio.planned_live_adoptions.push(93);
    (studio, route)
}

/// What a build leaves when a bus, or the finished graph, is refused: the
/// playing routes stay, and the plug-in tables were already emptied.
fn assert_left_after_failure(studio: &Studio, route: LiveRoute, compiles: u64) {
    assert_eq!(studio.live_routes, [route]);
    assert_eq!(studio.offline_routes, [route]);
    assert_eq!(studio.live_pad_routes.len(), 1);
    assert_eq!(studio.live_pad_routes[0].from, 3);
    assert!(studio.live_plugin_controls.is_empty());
    assert!(studio.live_plugin_runtimes.is_empty());
    assert!(studio.live_plugin_errors.is_empty());
    assert!(studio.planned_live_adoptions.is_empty());
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(studio.graph_compiles, compiles + 1);
}

#[test]
fn a_refused_bus_leaves_the_playing_routes() {
    let (mut studio, route) = marked_studio();
    studio
        .project
        .tracks
        .push(Track::new(u64::from(u32::MAX), "Bus", TrackKind::Group));
    let compiles = studio.graph_compiles;
    let error = studio.compiled_graph_with_live(true).err().unwrap();
    assert_eq!(error, "group id out of range");
    assert_left_after_failure(&studio, route, compiles);
}

#[test]
fn a_refused_bus_plugin_fails_an_export_and_leaves_the_playing_routes() {
    let (mut studio, route) = marked_studio();
    let mut bus = Track::new(1, "Bus", TrackKind::Group);
    bus.live_inserts.push(ClapLiveInsert {
        uid: 7,
        bundle: PathBuf::from("/nope/missing.clap"),
        class_id: "none".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    studio.project.tracks.push(bus);
    let compiles = studio.graph_compiles;
    let error = studio
        .compiled_export_routing(PluginGraphMode::Offline, false, None)
        .err()
        .unwrap();
    assert!(
        error.starts_with("offline export could not load plug-in on 'Bus': "),
        "{error}"
    );
    assert_left_after_failure(&studio, route, compiles);
}

#[test]
fn a_missing_room_recording_fails_an_export_after_the_graph_is_built() {
    let (mut studio, route) = marked_studio();
    let mut room = BuiltinEffect::new(BuiltinEffectKind::Convolution);
    room.spatial.response = ImpulseResponse::Wav("/nope/missing.wav".into());
    studio.project.master.effects.push(room);
    let compiles = studio.graph_compiles;
    let failed = studio.compiled_export_routing(PluginGraphMode::Offline, false, None);
    assert!(failed.is_err());
    assert_left_after_failure(&studio, route, compiles);
}
