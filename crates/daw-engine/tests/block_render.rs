// SPDX-License-Identifier: GPL-3.0-or-later
//! Blocks sound exactly like single frames. One-frame callbacks take the
//! frame path, which is the reference for every other callback size.

#[path = "support/stress_scenes.rs"]
mod scenes;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::{BuiltinEffect, BuiltinEffectKind, CrossfadeCurve, SidechainConfig};
use daw_engine::{
    AudioGraph, ClipPlayback, EngineCommand, GraphBuilder, LaneClip, NativeKind, NativeParamStore,
    NodeSpec, ScheduledCommand, Source, StereoFrame, build_native_instrument, create_engine,
    effects::EffectRack, parallel::RenderPool,
};
use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const MASTER: u32 = 99;

fn at(at_engine_frame: u64, command: EngineCommand) -> ScheduledCommand {
    ScheduledCommand {
        at_engine_frame,
        command,
    }
}

fn render(
    graph: AudioGraph,
    commands: &[ScheduledCommand],
    frames: usize,
    callback: usize,
    workers: usize,
) -> Vec<u32> {
    let (mut controller, mut engine) = create_engine(graph);
    engine.set_render_pool(RenderPool::start(workers, false));
    for command in commands {
        controller.schedule(*command).unwrap();
    }
    let mut block = vec![0.0_f32; callback * 2];
    let mut out = Vec::with_capacity((frames + callback) * 2);
    while out.len() < frames * 2 {
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
        out.extend(block.iter().map(|sample| sample.to_bits()));
    }
    out.truncate(frames * 2);
    out
}

fn assert_blocks_match(
    what: &str,
    build: impl Fn() -> AudioGraph,
    commands: &[ScheduledCommand],
    frames: usize,
) {
    let reference = render(build(), commands, frames, 1, 0);
    assert!(
        reference.iter().any(|bits| f32::from_bits(*bits) != 0.0),
        "{what} is silent"
    );
    for (callback, workers) in [(128, 0), (100, 0), (37, 0), (300, 3)] {
        let got = render(build(), commands, frames, callback, workers);
        let first = reference.iter().zip(&got).position(|(a, b)| a != b);
        assert_eq!(
            first, None,
            "{what}: callback {callback}, {workers} workers, first differing sample"
        );
    }
}

fn noise(seed: u32, frames: usize) -> Arc<[StereoFrame]> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = (state >> 9) as f32 / (1 << 23) as f32 - 1.0;
            StereoFrame {
                left: v * 0.2,
                right: -v * 0.1,
            }
        })
        .collect()
}

fn clip(audio: &Arc<[StereoFrame]>, start: u64, end: u64) -> LaneClip {
    LaneClip {
        frames: Arc::clone(audio),
        start_frame: start,
        end_frame: end,
        source_offset_frames: 11,
        gain: 0.8,
        fade_in_frames: 0,
        fade_out_frames: 0,
        crossfade_frames: 0,
        crossfade_curve: CrossfadeCurve::Linear,
        play: ClipPlayback::NORMAL,
    }
}

/// Every kind of clip read and every kind of route.
fn clip_graph() -> AudioGraph {
    let audio = noise(7, 2_000);
    let keyed = |threshold_db: f32| {
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.threshold_db = threshold_db;
        comp.ratio = 8.0;
        comp.sidechain = Some(SidechainConfig::new(1));
        EffectRack::prepare(&[comp], RATE)
    };
    let lane = vec![
        LaneClip {
            fade_in_frames: 50,
            fade_out_frames: 70,
            ..clip(&audio, 20, 700)
        },
        // Fades longer than the clip, then a plain overlap and a crossfade.
        LaneClip {
            fade_in_frames: 400,
            fade_out_frames: 400,
            ..clip(&audio, 600, 900)
        },
        LaneClip {
            crossfade_frames: 90,
            ..clip(&audio, 850, 1_500)
        },
        LaneClip {
            play: ClipPlayback::new(true, 1.0),
            ..clip(&audio, 1_550, 2_000)
        },
        LaneClip {
            play: ClipPlayback::new(false, 1.5),
            ..clip(&audio, 1_900, 2_600)
        },
        // Longer than its audio: silent after the source ends.
        clip(&audio, 2_700, 6_000),
    ];
    let mut tracks = NodeSpec::audio(1, Source::clip_lane(lane));
    tracks.pan = 0.3;
    let mut late = NodeSpec::audio(
        2,
        Source::Samples {
            frames: noise(9, 5_000),
            start_frame: 333,
        },
    );
    late.latency_samples = 37;
    late.gain = 0.5;
    let mut ducked = NodeSpec::audio(4, Source::clip_lane(vec![clip(&noise(3, 9_000), 0, 8_000)]));
    ducked.effects = keyed(-30.0);
    let mut master = NodeSpec::master(MASTER);
    master.effects = EffectRack::prepare(&[BuiltinEffect::new(BuiltinEffectKind::Limiter)], RATE);
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(tracks)
        .add_node(late)
        .add_node(NodeSpec::returns(3))
        .add_node(ducked)
        .add_node(NodeSpec::midi(5))
        .add_node(master);
    builder
        .route(1, MASTER, 1.0)
        .route(2, MASTER, 0.7)
        .route(3, MASTER, 0.9)
        .route(4, MASTER, 0.6)
        .route(5, MASTER, 1.0)
        .route_pre_fader(1, 3, 0.4)
        .route_pre_fx_gain(4, 3, 0.2)
        .route(2, 3, 0.0)
        .sidechain(1, 4);
    builder.build().unwrap()
}

#[test]
fn clips_routes_ramps_and_loop_seams_match_the_frame_path() {
    let commands = [
        at(
            0,
            EngineCommand::SetArrangementLoop {
                start: 400,
                end: 3_100,
                enabled: true,
            },
        ),
        at(0, EngineCommand::Play),
        at(
            5,
            EngineCommand::NoteOn {
                node: 5,
                note: 60,
                velocity: 90,
            },
        ),
        at(
            500,
            EngineCommand::SetRouteGain {
                from: 1,
                to: 3,
                gain: 0.05,
            },
        ),
        at(
            611,
            EngineCommand::RampPan {
                node: 1,
                target_pan: -0.8,
                duration_frames: 700,
            },
        ),
        at(
            900,
            EngineCommand::AutomateRouteGain {
                from: 2,
                to: 3,
                gain: 0.9,
                frames: 321,
            },
        ),
        at(
            1_200,
            EngineCommand::GateRoute {
                from: 4,
                to: 3,
                audible: false,
            },
        ),
        at(
            1_500,
            EngineCommand::RampGain {
                node: MASTER,
                target_gain: 0.4,
                duration_frames: 900,
            },
        ),
        at(5_005, EngineCommand::NoteOff { node: 5, note: 60 }),
        at(7_001, EngineCommand::Seek { project_frame: 77 }),
    ];
    assert_blocks_match("clips and routes", clip_graph, &commands, 9_000);
}

#[test]
fn a_beat_with_instruments_effects_and_reverbs_matches_the_frame_path() {
    let assets = scenes::Assets::new();
    let schedule = scenes::beat_schedule(16, 4);
    assert_blocks_match(
        "beat",
        || scenes::beat_graph(16, &assets, &schedule, 1),
        &scenes::start_commands().map(|command| at(0, command)),
        24_000,
    );
}

#[test]
fn ladder_midi_and_release_match_across_callback_boundaries() {
    let kind = NativeKind::Ladder;
    let build = || {
        let mut graph = GraphBuilder::new(RATE);
        graph.add_node(NodeSpec::master(MASTER));
        for node in [1, 2] {
            let store = NativeParamStore::new(&kind.default_values());
            let mut voice = NodeSpec::midi(node);
            voice.source = Source::SoundFont {
                instrument: build_native_instrument(kind, RATE, store),
            };
            graph.add_node(voice).route(node, MASTER, 1.0);
        }
        graph.build().unwrap()
    };
    let commands = [
        at(0, EngineCommand::Play),
        at(
            29,
            EngineCommand::NoteOn {
                node: 1,
                note: 60,
                velocity: 100,
            },
        ),
        at(
            129,
            EngineCommand::NoteOn {
                node: 2,
                note: 67,
                velocity: 93,
            },
        ),
        at(4053, EngineCommand::NoteOff { node: 1, note: 60 }),
        at(4911, EngineCommand::NoteOff { node: 2, note: 67 }),
    ];
    assert_blocks_match("LDR-3 note edges", build, &commands, 8192);
}

#[test]
fn native_insert_chains_match_the_frame_path_with_a_tail_and_a_second_burst() {
    use BuiltinEffectKind as Kind;

    let source = noise(117, 900);
    let key = noise(59, 2_500);
    let play = [at(0, EngineCommand::Play)];
    for kind in [
        Kind::Eq3,
        Kind::Eq8,
        Kind::VocalReverb,
        Kind::GuitarReverb,
        Kind::Compressor,
        Kind::Delay,
        Kind::Filter,
        Kind::Saturator,
        Kind::Limiter,
        Kind::Bitcrusher,
        Kind::Chorus,
        Kind::Utility,
        Kind::Convolution,
        Kind::PlateHall,
        Kind::Spectrum,
        Kind::Tuner,
        Kind::Gate,
        Kind::Transient,
        Kind::Glue,
        Kind::Multiband,
        Kind::DeEss,
        Kind::Flanger,
        Kind::Phaser,
        Kind::AutoPan,
    ] {
        for keyed in [false, true] {
            let effect = || {
                let mut spec = BuiltinEffect::new(kind);
                if keyed {
                    spec.sidechain = Some(SidechainConfig::new(1));
                }
                spec
            };
            assert_blocks_match(
                &format!("{kind:?}, key {keyed}"),
                || {
                    let mut graph = GraphBuilder::new(RATE);
                    let mut channel = NodeSpec::audio(
                        2,
                        Source::clip_lane(vec![
                            clip(&source, 11, 911),
                            clip(&source, 2_707, 3_607),
                        ]),
                    );
                    channel.effects = EffectRack::prepare(
                        &[
                            BuiltinEffect::new(Kind::Eq3),
                            effect(),
                            BuiltinEffect::new(Kind::Limiter),
                        ],
                        RATE,
                    );
                    graph.add_node(channel).add_node(NodeSpec::master(MASTER));
                    graph.route(2, MASTER, 1.0);
                    if keyed {
                        graph.add_node(NodeSpec::audio(
                            1,
                            Source::Samples {
                                frames: key.clone(),
                                start_frame: 711,
                            },
                        ));
                        graph.sidechain(1, 2);
                    }
                    graph.build().unwrap()
                },
                &play,
                4_096,
            );
        }
    }
}

#[test]
fn silent_spans_preserve_delays_ramps_and_the_first_retriggered_sample() {
    let audio = noise(41, 2_500);
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq8);
    assert!(eq.set_param_value(2, 9.0));
    let build = || {
        let mut graph = GraphBuilder::new(RATE);
        let mut track = NodeSpec::audio(
            1,
            Source::clip_lane(vec![clip(&audio, 64, 900), clip(&audio, 16_081, 17_201)]),
        );
        track.effects = EffectRack::prepare(
            &[
                eq.clone(),
                BuiltinEffect::new(BuiltinEffectKind::Compressor),
            ],
            RATE,
        );
        let mut key = NodeSpec::audio(2, Source::clip_lane(vec![clip(&audio, 16_021, 16_900)]));
        key.latency_samples = 109;
        let mut bus = NodeSpec::returns(3);
        let mut compressor = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        compressor.sidechain = Some(SidechainConfig::new(2));
        bus.effects = EffectRack::prepare(&[compressor], RATE);
        graph
            .add_node(track)
            .add_node(key)
            .add_node(bus)
            .add_node(NodeSpec::master(MASTER));
        graph.route(1, MASTER, 0.6).route(3, MASTER, 0.8);
        graph.route_pre_fx_gain(1, 3, 0.0).sidechain(2, 3);
        graph.build().unwrap()
    };
    let commands = [
        at(0, EngineCommand::Play),
        at(
            10_300,
            EngineCommand::RampPan {
                node: 1,
                target_pan: -0.5,
                duration_frames: 400,
            },
        ),
        at(
            13_327,
            EngineCommand::SetRouteGain {
                from: 1,
                to: 3,
                gain: 0.7,
            },
        ),
    ];
    assert_blocks_match("silent spans", build, &commands, 18_000);
}

#[test]
fn session_clips_match_the_frame_path() {
    let assets = scenes::Assets::new();
    assert_blocks_match(
        "session",
        || scenes::session_graph(8, &assets),
        &scenes::start_commands().map(|command| at(0, command)),
        24_000,
    );
}

#[test]
fn session_notes_strums_and_rack_events_land_on_their_original_samples() {
    use daw_core::{
        Clip, ClipKind, MidiClip, MidiEffect, MidiEffectKind, MidiNote, MusicalTime, PPQ, TempoMap,
        device_rack::{DeviceRack, RackChain, RackInstrument, RackKind},
    };
    use daw_engine::{
        MidiFxChain,
        session::{SessionClock, SessionLane, SessionVoice},
    };

    let note = |pitch, start, duration| MidiNote {
        pitch,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(duration),
        velocity: 113,
        muted: false,
        expression: None,
        step: Default::default(),
    };
    let clip = Clip {
        id: 1,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 4),
        kind: ClipKind::Midi(MidiClip::new(vec![
            note(48, 3, 53),
            note(53, 56, 71),
            note(56, 151, 30),
        ])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).unwrap());
    for routed in [false, true] {
        assert_blocks_match(
            if routed { "rack strum" } else { "direct strum" },
            || {
                let mut node = if routed {
                    NodeSpec::rack_midi(1)
                } else {
                    NodeSpec::midi(1)
                };
                let mut chord = MidiEffect::new(MidiEffectKind::Chord);
                chord.params[7] = 2.3;
                node.midi_fx = Some(Box::new(MidiFxChain::from_effects(&[chord], 13)));
                node.session = Some(SessionLane::new(
                    Arc::clone(&clock),
                    0,
                    vec![SessionVoice::new(&clip)],
                    Some((1, 0)),
                ));
                let mut graph = GraphBuilder::new(RATE);
                graph.add_node(node).add_node(NodeSpec::master(MASTER));
                let output = if routed {
                    let mut chain = RackChain::new(1);
                    chain.instrument = Some(RackInstrument::Sine);
                    let rack = DeviceRack {
                        uid: 3,
                        kind: RackKind::Instrument,
                        selector: 0,
                        chains: vec![chain],
                        macros: Default::default(),
                    };
                    graph
                        .add_instrument_rack(
                            1,
                            &rack,
                            &mut |_, id| Ok(NodeSpec::midi(id)),
                            &mut |_, _| unreachable!(),
                        )
                        .unwrap()
                        .output
                } else {
                    1
                };
                graph.route(output, MASTER, 1.0);
                graph.build().unwrap()
            },
            &[
                at(0, EngineCommand::Play),
                at(
                    507,
                    EngineCommand::NoteOn {
                        node: 1,
                        note: 60,
                        velocity: 90,
                    },
                ),
                at(1043, EngineCommand::NoteOff { node: 1, note: 60 }),
            ],
            18_000,
        );
    }
}
