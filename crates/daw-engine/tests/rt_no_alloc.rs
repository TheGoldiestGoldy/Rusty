// SPDX-License-Identifier: GPL-3.0-or-later
//! Fails immediately if render code allocates *or frees* inside the guarded RT section.
//! Tests the engine callback body, not the implementation inside ALSA/JACK/CPAL.
//! Runs in debug and release builds (`assert_no_alloc` is used without its
//! `disable_release` default, so release builds abort on allocation too).
use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_engine::{
    DrumRackInstrument, DrumRackParams, DrumRackShared, EngineCommand, GraphBuilder, Instrument,
    LaneClip, Lnf1Instrument, Lnf1ParamId, Lnf1ParamStore, Lnf1Params, MidiFxChain,
    MidiFxEventBuffer, NodeSpec, SamplerInstrument, SamplerParams, SamplerShared, ScheduledCommand,
    Source, StereoFrame, create_engine,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn a_mapped_click_crosses_a_ramp_and_meter_change_without_allocating() {
    use daw_core::{MusicalTime, PPQ, Tempo, TempoMap, TimeSignature};
    let mut map = TempoMap::new(Tempo::from_bpm(100.0).unwrap());
    map.insert(
        MusicalTime::from_ticks(4 * PPQ),
        Tempo::from_bpm(140.0).unwrap(),
    )
    .unwrap();
    map.set_ramp(MusicalTime::ZERO, true);
    let mut builder = GraphBuilder::new(48_000);
    let click = builder
        .project_timeline(
            &map,
            TimeSignature::default(),
            &[(1, TimeSignature::new(7, 8).unwrap())],
        )
        .expect("project timeline must compile for the metronome");
    builder
        .add_node(NodeSpec::audio(1, click))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    let frame = map
        .sample_frame_at(MusicalTime::from_ticks(4 * PPQ), 48_000)
        .unwrap();
    control.seek_arrangement(frame - 73, 1).unwrap();
    control.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0; 256];
    let mut peak = 0.0_f32;
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut block, 2);
            peak = block
                .iter()
                .fold(peak, |peak, sample| peak.max(sample.abs()));
        }
    });
    assert!(peak > 0.12);
}

#[test]
fn physical_pairs_are_isolated_and_live_edits_allocate_nothing() {
    let graph = |direct_pair: Option<usize>, master_pair| {
        let mut builder = GraphBuilder::new(48_000);
        let mut tone = |id, left, right| {
            builder.add_node(NodeSpec::audio(
                id,
                Source::Samples {
                    frames: vec![StereoFrame { left, right }; 512].into(),
                    start_frame: 0,
                },
            ));
        };
        tone(1, 0.125, -0.25);
        tone(2, 0.375, -0.5);
        builder.add_node(NodeSpec::master(3));
        builder.route(1, 3, 1.0);
        builder.set_master_output_pair(master_pair);
        if let Some(pair) = direct_pair {
            builder.add_node(NodeSpec::returns(4));
            builder.route(2, 4, 1.0);
            builder.add_hardware_output(pair, 4);
        }
        builder.build().unwrap()
    };
    let physical = graph(Some(1), 0);
    assert_eq!(physical.required_output_channels(), 4);
    let (mut control, mut render) = create_engine(physical);
    control.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0; 5 * 65];
    assert_no_alloc(|| render.process_interleaved(&mut block, 5));
    for frame in block.chunks_exact(5) {
        assert_eq!(frame, [0.125, -0.25, 0.375, -0.5, 0.0]);
    }
    let mut single = [1.0; 5];
    assert_no_alloc(|| render.process_interleaved(&mut single, 5));
    assert_eq!(single, [0.125, -0.25, 0.375, -0.5, 0.0]);

    assert!(control.replace_graph_live(graph(Some(1), 1), 1).is_err());
    assert!(control.replace_graph_live(graph(None, 0), 2).is_ok());
    let mut fade = [0.0; 5 * 257];
    assert_no_alloc(|| render.process_interleaved(&mut fade, 5));
    assert_eq!(fade[..5], [0.125, -0.25, 0.375, -0.5, 0.0]);
    assert_eq!(fade[fade.len() - 5..], [0.125, -0.25, 0.0, 0.0, 0.0]);
    assert!(fade.chunks_exact(5).all(|frame| frame[4] == 0.0));
}

#[cfg(feature = "native-pipewire")]
#[test]
fn provisional_pipewire_duplex_adapter_is_allocation_free() {
    use daw_engine::driver_pipewire::{DuplexProcessor, MAX_DUPLEX_FRAMES};

    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut processor, mut controller, capture, timing) =
        DuplexProcessor::new(builder.build().unwrap(), 1_000);
    controller.immediate(EngineCommand::Play).unwrap();
    let input_left = [0.125; 128];
    let input_right = [-0.375; 128];
    let mut output_left = [0.0; 128];
    let mut output_right = [0.0; 128];
    let mut oversized_left = [1.0; MAX_DUPLEX_FRAMES + 1];
    let mut oversized_right = [1.0; MAX_DUPLEX_FRAMES + 1];
    let mut rendered_nonzero = false;
    assert_no_alloc(|| {
        for now in [1_010, 1_020] {
            assert!(processor.process(
                128,
                [Some(&input_left), Some(&input_right)],
                [Some(&mut output_left), Some(&mut output_right)],
                now
            ));
            rendered_nonzero |= output_left.iter().any(|&sample| sample != 0.0);
        }
        assert!(!processor.process(
            128,
            [None, Some(&input_right)],
            [Some(&mut output_left), Some(&mut output_right)],
            1_030
        ));
        assert!(!processor.process(
            MAX_DUPLEX_FRAMES + 1,
            [Some(&oversized_left), Some(&oversized_right)],
            [Some(&mut output_left), Some(&mut output_right)],
            1_040
        ));
        assert!(!processor.process(
            128,
            [Some(&input_left), Some(&input_right)],
            [Some(&mut oversized_left), Some(&mut oversized_right)],
            1_050
        ));
        assert!(!processor.process(
            128,
            [Some(&input_left), Some(&input_right)],
            [Some(&mut output_left), None],
            1_060
        ));
    });
    assert!(rendered_nonzero);
    assert_eq!(timing.elapsed(), Some(std::time::Duration::from_nanos(10)));
    assert_eq!(capture.next_index(), 256);
    let mut cursor = 0;
    let frame = capture.take(&mut cursor);
    assert_eq!((frame.left, frame.right), (0.125, -0.375));
    assert!(
        oversized_left
            .iter()
            .chain(&oversized_right)
            .all(|&x| x == 0.0)
    );
    assert!(output_left.iter().all(|&x| x == 0.0));
}

#[cfg(feature = "native-pipewire")]
#[test]
fn native_pipewire_buffer_path_is_allocation_free_with_aliases_and_invalid_buffers() {
    use daw_engine::driver_pipewire::{MAX_DUPLEX_FRAMES, NativeBufferProcessor};
    use std::ptr;
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut processor, mut controller, capture, timing) =
        NativeBufferProcessor::new(builder.build().unwrap(), 1_000);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut left = [0.125_f32; MAX_DUPLEX_FRAMES + 1];
    let mut right = [-0.375_f32; MAX_DUPLEX_FRAMES + 1];
    let mut output_left = [1.0_f32; MAX_DUPLEX_FRAMES + 1];
    let mut output_right = [1.0_f32; MAX_DUPLEX_FRAMES + 1];
    let lp = left.as_mut_ptr();
    let rp = right.as_mut_ptr();
    let ol = output_left.as_mut_ptr();
    let or = output_right.as_mut_ptr();
    assert_no_alloc(|| {
        // SAFETY: all non-null pointers address the allocated arrays for the
        // stated frame count. One case deliberately aliases input and output.
        unsafe {
            processor.process_buffers([lp, rp, lp, or], 128, true, 1_010);
            processor.process_buffers([lp, rp, ol, or], 128, true, 1_020);
            processor.process_buffers([ptr::null_mut(), rp, ol, or], 128, true, 1_030);
            processor.process_buffers([lp, rp, ol, or], MAX_DUPLEX_FRAMES + 1, true, 1_040);
            processor.process_buffers([lp, rp, ol, or], 128, false, 1_050);
            processor.process_buffers([lp, rp, ol, ol], 128, true, 1_060);
        }
    });
    assert_eq!(timing.elapsed(), Some(std::time::Duration::from_nanos(10)));
    assert_eq!(capture.next_index(), 256);
    let mut cursor = 0;
    let frame = capture.take(&mut cursor);
    assert_eq!((frame.left, frame.right), (0.125, -0.375));
    assert!(output_left.iter().chain(&output_right).all(|&x| x == 0.0));
}

#[test]
fn all_graph_render_and_automation_operations_are_allocation_free() {
    let mut builder = GraphBuilder::new(48_000);
    let mut slow = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        },
    );
    slow.latency_samples = 64;
    builder
        .add_node(slow)
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::returns(3))
        .add_node(NodeSpec::returns(4))
        .add_node(NodeSpec::master(99));
    builder
        .route(1, 3, 0.2)
        .route(1, 99, 0.8)
        .route(2, 3, 0.3)
        .route(2, 99, 0.8)
        .route(3, 4, 0.5)
        .route(4, 99, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .immediate(EngineCommand::NoteOn {
            node: 2,
            note: 60,
            velocity: 100,
        })
        .unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 100,
            command: EngineCommand::SetGain { node: 1, gain: 0.5 },
        })
        .unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 200,
            command: EngineCommand::NoteOff { node: 2, note: 60 },
        })
        .unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 300,
            command: EngineCommand::Seek { project_frame: 0 },
        })
        .unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 400,
            command: EngineCommand::Stop,
        })
        .unwrap();

    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for _ in 0..100 {
            engine.process_interleaved(&mut output, 2);
        }
    });
}

#[test]
fn send_route_gain_sweeps_are_allocation_free() {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::returns(2))
        .add_node(NodeSpec::master(3));
    builder.route(1, 3, 1.0).route(1, 2, 0.0).route(2, 3, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for step in 0..400 {
            controller
                .immediate(EngineCommand::SetRouteGain {
                    from: 1,
                    to: 2,
                    gain: (step % 101) as f32 / 100.0,
                })
                .unwrap();
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn sixty_four_send_lanes_chase_and_ramp_alongside_mixer_automation_without_allocations() {
    use daw_engine::{ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam};

    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::master(100))
        .add_node(NodeSpec::returns(99));
    builder.route(99, 100, 1.0);
    let mut curves = vec![AutomationCurve {
        segments: Vec::new(),
        node: 100,
        param: AutomationParam::Gain,
        points: vec![(0, 0.6), (512, 0.3)],
    }];
    for node in 1..=64 {
        builder.add_node(NodeSpec::audio(
            node,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        ));
        builder.route(node, 99, 0.0);
        curves.push(AutomationCurve {
            segments: Vec::new(),
            node,
            param: AutomationParam::Send { to: 99 },
            points: vec![(0, 0.0), (512, 0.01)],
        });
    }
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        Vec::new(),
        curves,
    )));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 768,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(128, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    assert_no_alloc(|| {
        for _ in 0..15 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn sixty_four_native_filter_lanes_chase_and_ramp_without_allocations() {
    native_effect_lanes_without_allocations(false);
}

#[test]
fn mixed_native_effect_lanes_chase_and_ramp_without_allocations() {
    native_effect_lanes_without_allocations(true);
}

fn native_effect_lanes_without_allocations(mixed: bool) {
    use daw_core::{BuiltinEffect, BuiltinEffectKind, EffectParam};
    use daw_engine::effects::EffectRack;
    use daw_engine::{ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam};

    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::master(100));
    let mut curves = vec![AutomationCurve {
        segments: Vec::new(),
        node: 100,
        param: AutomationParam::Gain,
        points: vec![(0, 0.6), (512, 0.3)],
    }];
    for node in 1..=64 {
        let (kind, param) = match (mixed, node % 3) {
            (true, 0) => (BuiltinEffectKind::Filter, EffectParam::Resonance),
            (true, 1) => (BuiltinEffectKind::Bitcrusher, EffectParam::Wet),
            _ => (BuiltinEffectKind::Filter, EffectParam::Cutoff),
        };
        let effect = BuiltinEffect::new(kind);
        let mut source = NodeSpec::audio(
            node,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        );
        source.gain = 0.01;
        source.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
        builder.add_node(source).route(node, 100, 1.0);
        curves.push(AutomationCurve {
            segments: Vec::new(),
            node,
            param: AutomationParam::NativeEffect {
                device: effect.uid,
                param: param as u16,
            },
            points: vec![(0, 1.0), (512, 0.25)],
        });
    }
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        Vec::new(),
        curves,
    )));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 768,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(128, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    assert_no_alloc(|| {
        for _ in 0..15 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn sixty_four_native_reverb_lanes_chase_and_ramp_without_allocations() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind, EffectParam};
    use daw_engine::effects::EffectRack;
    use daw_engine::{ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam};

    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::master(100));
    let mut curves = vec![AutomationCurve {
        segments: Vec::new(),
        node: 100,
        param: AutomationParam::Gain,
        points: vec![(0, 0.6), (512, 0.3)],
    }];
    for node in 1..=64 {
        let effect = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
        let mut source = NodeSpec::audio(
            node,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        );
        source.gain = 0.01;
        source.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
        builder.add_node(source).route(node, 100, 1.0);
        curves.push(AutomationCurve {
            segments: Vec::new(),
            node,
            param: AutomationParam::NativeEffect {
                device: effect.uid,
                param: EffectParam::Wet as u16,
            },
            points: vec![(0, 1.0), (512, 0.25)],
        });
    }
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        Vec::new(),
        curves,
    )));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 768,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(128, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    assert_no_alloc(|| {
        for _ in 0..15 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn sixty_four_mixed_native_effect_lanes_chase_and_ramp_without_allocations() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;
    use daw_engine::{ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam};

    let shapes = [
        daw_core::AutomationSegment::Curve {
            bend: 0.75.try_into().unwrap(),
        },
        daw_core::AutomationSegment::Hold,
        daw_core::AutomationSegment::Linear,
    ];
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::master(100));
    let mut curves = vec![AutomationCurve {
        segments: shapes.to_vec(),
        node: 100,
        param: AutomationParam::Gain,
        points: vec![(0, 0.6), (512, 0.3)],
    }];
    for node in 1..=64 {
        use BuiltinEffectKind::*;
        let kinds = [
            Eq3,
            Eq8,
            VocalReverb,
            GuitarReverb,
            Compressor,
            Delay,
            Filter,
            Saturator,
            Limiter,
            Bitcrusher,
        ];
        let kind = kinds[((node - 1) as usize) % kinds.len()];
        let effect = BuiltinEffect::new(kind);
        let mut source = NodeSpec::audio(
            node,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        );
        source.gain = 0.01;
        source.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
        builder.add_node(source).route(node, 100, 1.0);
        curves.push(AutomationCurve {
            segments: shapes.to_vec(),
            node,
            param: AutomationParam::NativeEffect {
                device: effect.uid,
                param: daw_core::params::effect_params(kind)[0].0,
            },
            points: vec![(0, 0.2), (143, 0.8), (167, 0.35), (512, 0.7)],
        });
    }
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        Vec::new(),
        curves,
    )));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 768,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(128, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    assert_no_alloc(|| {
        for _ in 0..15 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn native_instrument_lanes_chase_and_ramp_without_allocations() {
    use daw_core::BuiltinInstrument;
    use daw_engine::instruments::AutomatedInstrument;
    use daw_engine::{
        ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam,
        MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, NativeKind, NativeParamStore,
        build_native_instrument,
    };
    use std::sync::Arc;
    let mut devices: Vec<(BuiltinInstrument, Box<dyn Instrument>)> = NativeKind::ALL
        .into_iter()
        .map(|kind| {
            let spec = BuiltinInstrument::new(kind.bank(), kind.presets()[0].name);
            let store = NativeParamStore::new(&kind.default_values());
            (spec, build_native_instrument(kind, 48_000, store))
        })
        .collect();
    devices.push((
        BuiltinInstrument::new(daw_core::LNF1_BANK, "default"),
        Box::new(Lnf1Instrument::with_param_store(
            48_000,
            Lnf1ParamStore::new(Lnf1Params::default()),
        )),
    ));
    let pcm: Arc<[StereoFrame]> = (0..4096)
        .map(|i| StereoFrame {
            left: (i as f32 * 0.1).sin() * 0.1,
            right: (i as f32 * 0.1).sin() * 0.1,
        })
        .collect::<Vec<_>>()
        .into();
    devices.push((
        BuiltinInstrument::new(daw_core::SAMPLER_BANK, "default"),
        Box::new(SamplerInstrument::new(
            48_000,
            Some(pcm.clone()),
            SamplerShared::new(SamplerParams::default()),
        )),
    ));
    devices.push((
        BuiltinInstrument::new(daw_core::DRUM_RACK_BANK, "default"),
        Box::new(DrumRackInstrument::new(
            48_000,
            core::array::from_fn(|_| Some(pcm.clone())),
            DrumRackShared::new(DrumRackParams::default()),
        )),
    ));
    let parsed =
        daw_core::sfz::parse_sfz("<region> sample=a.wav lokey=0 hikey=127", &mut |_| None).unwrap();
    let sample = daw_engine::multisample::ZoneSample {
        path: "a.wav".into(),
        data: vec![1000_i16; 48_000].into(),
        channels: 1,
        rate: 48_000,
        frames: 48_000,
        file_loop: None,
    };
    let regions = parsed
        .regions
        .into_iter()
        .map(|region| (region, 0))
        .collect();
    let multi = MultiSampleSet::from_parts("curve fixture", regions, vec![sample]);
    devices.push((
        BuiltinInstrument::new(daw_core::MULTISAMPLER_BANK, "default"),
        Box::new(MultiSamplerInstrument::new(
            48_000,
            Arc::new(multi),
            MultiSamplerShared::new(&daw_core::MultiSamplerState::default()),
        )),
    ));
    let shapes = [
        daw_core::AutomationSegment::Curve {
            bend: 0.75.try_into().unwrap(),
        },
        daw_core::AutomationSegment::Hold,
        daw_core::AutomationSegment::Linear,
    ];
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::master(100));
    let mut curves = Vec::new();
    let mut events = Vec::new();
    for (i, (spec, inner)) in devices.into_iter().enumerate() {
        let node = i as u32 + 1;
        let mut source = NodeSpec::midi(node);
        source.gain = 0.1;
        source.source = Source::SoundFont {
            instrument: AutomatedInstrument::wrap(&spec, inner),
        };
        builder.add_node(source).route(node, 100, 1.0);
        let count = match spec.bank.as_str() {
            daw_core::TINES73_BANK => 16,
            daw_core::JUNE6_BANK => daw_core::native_params::june::COUNT as u16,
            daw_core::DRUM_RACK_BANK => 12,
            daw_core::MULTISAMPLER_BANK => 4,
            _ => 8,
        };
        for param in 0..count {
            assert!(daw_core::params::instrument_param_info(&spec, param).is_some());
            curves.push(AutomationCurve {
                segments: shapes.to_vec(),
                node,
                param: AutomationParam::NativeEffect {
                    device: spec.uid,
                    param,
                },
                points: vec![(0, 0.2), (143, 0.8), (167, 0.35), (512, 0.7)],
            });
        }
        events.push((
            0,
            EngineCommand::NoteOn {
                node,
                note: 60,
                velocity: 100,
            },
        ));
        events.push((600, EngineCommand::NoteOff { node, note: 60 }));
    }
    assert_eq!(curves.len(), 80 + daw_core::native_params::june::COUNT);
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        events, curves,
    )));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 768,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(128, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    let mut peak = 0.0_f32;
    assert_no_alloc(|| {
        for _ in 0..15 {
            engine.process_interleaved(&mut output, 2);
            for &sample in &output {
                assert!(sample.is_finite());
                peak = peak.max(sample.abs());
            }
        }
    });
    assert!(peak > 0.001);
}

/// Pre-fader sends read the post-effects tap and ramp like post-fader ones.
#[test]
fn pre_fader_send_sweeps_with_a_fader_ramp_are_allocation_free() {
    let mut source = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    source.gain = 0.0;
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(source)
        .add_node(NodeSpec::audio(
            4,
            Source::Tone {
                frequency_hz: 330.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::returns(2))
        .add_node(NodeSpec::master(3));
    builder
        .route(1, 3, 1.0)
        .route_pre_fader(1, 2, 0.0)
        .route(4, 2, 0.0)
        .route(4, 3, 1.0)
        .route(2, 3, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for step in 0..400 {
            let gain = (step % 101) as f32 / 100.0;
            controller
                .immediate(EngineCommand::SetRouteGain {
                    from: 1,
                    to: 2,
                    gain,
                })
                .unwrap();
            controller
                .immediate(EngineCommand::SetRouteGain {
                    from: 4,
                    to: 2,
                    gain: 1.0 - gain,
                })
                .unwrap();
            controller
                .immediate(EngineCommand::RampGain {
                    node: 1,
                    target_gain: gain,
                    duration_frames: 64,
                })
                .unwrap();
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn loaded_buffers_are_read_without_allocation() {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: vec![
                    StereoFrame {
                        left: 0.25,
                        right: -0.25
                    };
                    512
                ]
                .into(),
                start_frame: 0,
            },
        ))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert_eq!(output[0], 0.25);
}

#[test]
fn reversed_and_pitched_clip_lanes_render_without_allocation() {
    let frames: std::sync::Arc<[StereoFrame]> = (0..4096)
        .map(|i| StereoFrame {
            left: (i as f32 * 0.01).sin(),
            right: (i as f32 * 0.013).cos(),
        })
        .collect::<Vec<_>>()
        .into();
    let plays = [
        daw_engine::ClipPlayback::new(true, 1.0),
        daw_engine::ClipPlayback::new(false, 2.0_f64.powf(7.0 / 12.0)),
        daw_engine::ClipPlayback::new(true, 0.5),
        daw_engine::ClipPlayback::new(true, 2.0),
    ];
    let clips = plays
        .iter()
        .enumerate()
        .map(|(i, play)| LaneClip {
            frames: std::sync::Arc::clone(&frames),
            start_frame: i as u64 * 1_000,
            end_frame: i as u64 * 1_000 + 3_000,
            source_offset_frames: 100,
            gain: 1.0,
            fade_in_frames: 16,
            fade_out_frames: 16,
            play: *play,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        })
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, Source::clip_lane(clips)))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 1_500,
            command: EngineCommand::Seek { project_frame: 200 },
        })
        .unwrap();
    let mut output = [0.0_f32; 1024];
    let mut heard = false;
    for _ in 0..16 {
        assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
        heard |= output.iter().any(|sample| *sample != 0.0);
    }
    assert!(heard);
}

#[test]
fn overlap_crossfade_lanes_render_without_allocation() {
    let frames: std::sync::Arc<[StereoFrame]> = (0..4096)
        .map(|i| StereoFrame {
            left: (i as f32 * 0.01).sin(),
            right: (i as f32 * 0.013).cos(),
        })
        .collect::<Vec<_>>()
        .into();
    let clip = |start: u64, crossfade: u64| LaneClip {
        frames: std::sync::Arc::clone(&frames),
        start_frame: start,
        end_frame: start + 3_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        crossfade_frames: crossfade,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        play: daw_engine::ClipPlayback::NORMAL,
    };
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::clip_lane(vec![clip(0, 0), clip(1_000, u64::MAX), clip(2_000, 500)]),
        ))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 1024];
    let mut heard = false;
    for _ in 0..16 {
        assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
        heard |= output.iter().any(|sample| *sample != 0.0);
    }
    assert!(heard);
}

#[test]
fn reversed_session_loop_renders_without_allocation() {
    use daw_core::{Clip, ClipKind, MusicalTime, PPQ, Tempo, TempoMap};
    use daw_engine::session::{SessionClock, SessionLane, SessionVoice};
    use std::sync::Arc;

    let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let rate = 48_000;
    let clock = Arc::new(SessionClock::new(&map, rate).unwrap());
    let clip = Clip {
        id: 10,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(daw_core::AudioClip {
            reversed: true,
            ..daw_core::AudioClip::new("synthetic".into())
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    let looped = Source::LoopedSamples {
        frames: (0..40_000)
            .map(|i| StereoFrame {
                left: (i as f32 * 0.02).sin(),
                right: (i as f32 * 0.02).sin(),
            })
            .collect::<Vec<_>>()
            .into(),
        start_frame: 0,
        loop_frames: 24_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 32,
        fade_out_frames: 32,
        play: daw_engine::ClipPlayback::new(true, 1.0),
    };
    let mut node = NodeSpec::audio(10, Source::Silence);
    node.session = Some(SessionLane::new(
        clock,
        0,
        vec![SessionVoice::new(&clip).with_audio(looped)],
        Some((10, 0)),
    ));
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(node)
        .add_node(NodeSpec::master(99))
        .route(10, 99, 1.0);
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    ui.immediate(EngineCommand::Play).unwrap();
    let mut output = vec![0.0; 60_000];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 1));
    assert!(output.iter().any(|sample| sample.abs() > 0.01));
}

#[test]
fn clip_lane_renders_seeks_and_loops_without_allocation() {
    let frames: std::sync::Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.25,
            right: -0.25
        };
        512
    ]
    .into();
    let clips = (0..400_u64)
        .map(|i| LaneClip {
            frames: std::sync::Arc::clone(&frames),
            start_frame: i * 64,
            end_frame: i * 64 + 96,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 8,
            fade_out_frames: 8,
            play: daw_engine::ClipPlayback::NORMAL,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        })
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, Source::clip_lane(clips)))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 1_000,
            command: EngineCommand::Seek { project_frame: 64 },
        })
        .unwrap();
    let mut output = [0.0_f32; 512];
    assert_no_alloc(|| {
        for _ in 0..8 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| *sample != 0.0));
}

#[test]
fn multi_core_block_rendering_is_allocation_free_on_the_audio_thread() {
    let mut builder = GraphBuilder::new(48_000);
    for id in 1..=12_u32 {
        builder
            .add_node(NodeSpec::audio(
                id,
                Source::Tone {
                    frequency_hz: 100.0 * id as f32,
                    phase: 0.0,
                },
            ))
            .route(id, 99, 0.1);
    }
    builder.add_node(NodeSpec::master(99));
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    engine.set_render_pool(daw_engine::parallel::RenderPool::start(2, false));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 512];
    assert_no_alloc(|| {
        for _ in 0..16 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| *sample != 0.0));
}

#[test]
fn live_input_monitor_and_metronome_render_without_allocations() {
    use daw_engine::monitor::RecordingMonitor;
    use std::sync::Arc;

    let monitor = Arc::new(RecordingMonitor::new());
    let cursor = monitor.clocked_cursor(128);
    for _ in 0..1024 {
        monitor.write(StereoFrame {
            left: 0.1,
            right: -0.1,
        });
    }
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::LiveInput {
                monitor: Arc::clone(&monitor),
                cursor,
            },
        ))
        .add_node(NodeSpec::audio(
            2,
            Source::Metronome {
                bpm: 120.0,
                beats_per_bar: 4,
                beat_denominator: 4,
            },
        ))
        .add_node(NodeSpec::master(3));
    builder.route(1, 3, 1.0).route(2, 3, 0.5);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    let mut peak = 0.0_f32;
    let mut stereo_input = 0.0_f32;
    assert_no_alloc(|| {
        for _ in 0..200 {
            // The device block differs from the cursor's requested 128.
            engine.note_device_callback(output.len() / 2 * 3);
            engine.process_interleaved(&mut output, 2);
            for frame in output.chunks_exact(2) {
                peak = peak.max(frame[0].abs()).max(frame[1].abs());
                stereo_input = stereo_input.max((frame[0] - frame[1]).abs());
            }
        }
    });
    assert!(peak > 0.001);
    assert!(stereo_input > 0.1);
}

#[cfg(feature = "native-pipewire")]
#[test]
fn pipewire_fallback_monitor_follows_drift_without_allocations() {
    use daw_engine::{driver_pipewire::PipeWireCapture, monitor::RecordingMonitor};
    use std::sync::Arc;

    let fallback = Arc::new(RecordingMonitor::new());
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::PipeWireInput {
                capture: Arc::new(PipeWireCapture::default()),
                channels: None,
                cursor: 0,
                fallback_cursor: fallback.clocked_cursor(128),
                fallback: Arc::clone(&fallback),
            },
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    let mut output = [0.0_f32; 256];
    let mut peak = 0.0_f32;
    assert_no_alloc(|| {
        for block in 0..512 {
            // Capture runs slightly fast, so the read rate has to move.
            for _ in 0..128 + usize::from(block % 8 == 0) {
                fallback.write(StereoFrame {
                    left: 0.2,
                    right: 0.2,
                });
            }
            engine.process_interleaved(&mut output, 2);
            for sample in &output {
                peak = peak.max(sample.abs());
            }
        }
    });
    assert!(peak > 0.1);
}

#[test]
fn two_armed_monitors_render_while_stopped_and_arm_ramps_without_allocations() {
    use daw_engine::monitor::RecordingMonitor;
    use std::sync::Arc;

    // Two armed audio tracks, each with its own input ring, heard with the
    // transport stopped (monitoring on). Arm/disarm is a gain ramp only.
    let first = Arc::new(RecordingMonitor::new());
    let second = Arc::new(RecordingMonitor::new());
    let mut builder = GraphBuilder::new(48_000);
    for (id, monitor) in [(1, &first), (2, &second)] {
        let mut node = NodeSpec::audio(
            id,
            Source::LiveInput {
                monitor: Arc::clone(monitor),
                cursor: Default::default(),
            },
        );
        node.gain = 0.0; // disarmed until the ramp below
        builder.add_node(node);
    }
    builder.add_node(NodeSpec::master(3));
    builder.route(1, 3, 1.0).route(2, 3, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    for node in [1, 2] {
        controller
            .immediate(EngineCommand::RampGain {
                node,
                target_gain: 1.0,
                duration_frames: 128,
            })
            .unwrap();
    }
    let mut output = [0.0_f32; 256];
    let mut peak = 0.0_f32;
    assert_no_alloc(|| {
        for _ in 0..64 {
            for _ in 0..128 {
                first.write(StereoFrame {
                    left: 0.2,
                    right: 0.2,
                });
                second.write(StereoFrame {
                    left: 0.1,
                    right: 0.1,
                });
            }
            engine.process_interleaved(&mut output, 2);
            for sample in &output {
                peak = peak.max(sample.abs());
            }
        }
    });
    assert!(
        peak > 0.25,
        "both inputs reach master while stopped: {peak}"
    );
    controller
        .immediate(EngineCommand::RampGain {
            node: 1,
            target_gain: 0.0,
            duration_frames: 128,
        })
        .unwrap();
    controller
        .immediate(EngineCommand::RampGain {
            node: 2,
            target_gain: 0.0,
            duration_frames: 128,
        })
        .unwrap();
    let mut tail = 0.0_f32;
    assert_no_alloc(|| {
        for block in 0..16 {
            for _ in 0..128 {
                first.write(StereoFrame {
                    left: 0.2,
                    right: 0.2,
                });
            }
            engine.process_interleaved(&mut output, 2);
            if block > 2 {
                for sample in &output {
                    tail = tail.max(sample.abs());
                }
            }
        }
    });
    assert!(tail < 1e-6, "disarmed monitors are silent: {tail}");
}

#[test]
fn built_in_eq_and_reverb_process_in_audio_callback_without_allocations() {
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;

    let mut builder = GraphBuilder::new(48_000);
    let mut audio = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    audio.effects = EffectRack::prepare(
        &[
            BuiltinEffect::new(BuiltinEffectKind::Eq3),
            BuiltinEffect::new(BuiltinEffectKind::Eq8),
            BuiltinEffect::new(BuiltinEffectKind::VocalReverb),
            BuiltinEffect::new(BuiltinEffectKind::GuitarReverb),
        ],
        48_000,
    );
    builder.add_node(audio).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn live_effect_parameter_sweeps_render_without_allocations() {
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_core::{EFFECT_PARAM_COUNT, SidechainConfig};
    use daw_engine::EffectParams;
    use daw_engine::effects::EffectRack;
    use std::sync::Arc;

    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.sidechain = Some(SidechainConfig::new(3));
    let chain = [
        BuiltinEffect::new(BuiltinEffectKind::Eq3),
        BuiltinEffect::new(BuiltinEffectKind::Eq8),
        comp,
        BuiltinEffect::new(BuiltinEffectKind::VocalReverb),
    ];
    let params: Vec<Arc<EffectParams>> = chain
        .iter()
        .map(|effect| Arc::new(EffectParams::from_effect(effect)))
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    let mut audio = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    audio.effects = EffectRack::prepare_shared(&chain, 48_000, |slot, _| Arc::clone(&params[slot]));
    let key = NodeSpec::audio(
        3,
        Source::Tone {
            frequency_hz: 55.0,
            phase: 0.0,
        },
    );
    builder
        .add_node(audio)
        .add_node(key)
        .add_node(NodeSpec::master(2));
    builder
        .route(1, 2, 1.0)
        .route(3, 2, 0.1)
        .sidechain_slot(3, 1, 2);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for block in 0..400 {
            // Every knob of every unit moves while the song plays.
            let t = block as f32 / 400.0;
            for bank in &params {
                for index in 0..EFFECT_PARAM_COUNT {
                    let value = match index {
                        0..=7 => -24.0 + 48.0 * t,
                        8 | 10 => t,
                        9 => 0.2 + 7.8 * t,
                        11 => -60.0 * t,
                        12 => 1.0 + 19.0 * t,
                        13 => 0.1 + 100.0 * t,
                        14 => 5.0 + 500.0 * t,
                        15 => 24.0 * t,
                        16 => -24.0 + 48.0 * t,
                        17 => 500.0 * t,
                        _ => (block % 2) as f32,
                    };
                    bank.set(index, value);
                }
            }
            engine.process_interleaved(&mut output, 2);
            assert!(output.iter().all(|sample| sample.is_finite()));
        }
    });
}

#[test]
fn beat_effects_pack_sweeps_render_without_allocations() {
    use daw_core::EffectParam as P;
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::EffectParams;
    use daw_engine::beat_effects::RackTempo;
    use daw_engine::effects::EffectRack;
    use std::sync::Arc;

    let chain = [
        BuiltinEffectKind::Delay,
        BuiltinEffectKind::Filter,
        BuiltinEffectKind::Saturator,
        BuiltinEffectKind::Limiter,
        BuiltinEffectKind::Bitcrusher,
        BuiltinEffectKind::Chorus,
        BuiltinEffectKind::Utility,
    ]
    .map(BuiltinEffect::new);
    let params: Vec<Arc<EffectParams>> = chain
        .iter()
        .map(|effect| Arc::new(EffectParams::from_effect(effect)))
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    let mut audio = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 110.0,
            phase: 0.0,
        },
    );
    audio.effects = EffectRack::prepare_shared_with_tempo(
        &chain,
        48_000,
        RackTempo {
            bpm: 92.0,
            quarters_per_bar: 4.0,
        },
        |slot, _| Arc::clone(&params[slot]),
    );
    builder.add_node(audio).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for block in 0..600 {
            // Every knob of every beat device moves while the song plays,
            // including the discrete ones (sync, mode, curve, shape).
            let t = block as f32 / 600.0;
            let step = |count: usize| (block % count) as f32;
            for bank in &params {
                bank.set(P::Wet.index(), t);
                bank.set(P::Release.index(), 10.0 + 990.0 * t);
                bank.set(P::DelaySync.index(), step(11));
                bank.set(P::DelayMs.index(), 1.0 + 1999.0 * t);
                bank.set(P::Feedback.index(), 0.95 * t);
                bank.set(P::PingPong.index(), step(2));
                bank.set(P::DelayHp.index(), 20.0 + 1980.0 * t);
                bank.set(P::DelayLp.index(), 20_000.0 - 19_500.0 * t);
                bank.set(P::FilterMode.index(), step(4));
                bank.set(P::Slope24.index(), step(2));
                bank.set(P::Cutoff.index(), 20.0 + 19_980.0 * t);
                bank.set(P::Resonance.index(), t);
                bank.set(P::FilterDrive.index(), 24.0 * t);
                bank.set(P::LfoSync.index(), step(8));
                bank.set(P::LfoHz.index(), 0.05 + 19.95 * t);
                bank.set(P::LfoDepth.index(), t);
                bank.set(P::LfoShape.index(), step(3));
                bank.set(P::SatDrive.index(), 36.0 * t);
                bank.set(P::SatCurve.index(), step(3));
                bank.set(P::SatTone.index(), -6.0 + 12.0 * t);
                bank.set(P::SatOutput.index(), -24.0 + 30.0 * t);
                bank.set(P::Ceiling.index(), -12.0 * t);
                bank.set(P::LimiterGain.index(), 24.0 * t);
                bank.set(P::Bits.index(), 1.0 + 15.0 * t);
                bank.set(P::Downsample.index(), 1.0 + 49.0 * t);
                bank.set(P::ChorusDelay.index(), 2.0 + 28.0 * t);
                bank.set(P::ChorusSpread.index(), t);
                bank.set(P::ChorusFeedback.index(), 1.5 * t - 0.75);
                bank.set(P::ChorusVoices.index(), 2.0 + step(3));
                bank.set(P::ChorusEnsemble.index(), step(2));
                bank.set(P::UtilityGain.index(), -60.0 + 84.0 * t);
                bank.set(P::UtilityPan.index(), 2.0 * t - 1.0);
                bank.set(P::UtilityWidth.index(), 2.0 * t);
                bank.set(P::UtilityMono.index(), step(2));
                bank.set(P::UtilityBassMono.index(), 500.0 * t);
                bank.set(P::UtilityPhase.index(), step(4));
                bank.set(P::UtilitySwap.index(), step(2));
                bank.set(P::UtilityDc.index(), step(2));
            }
            engine.process_interleaved(&mut output, 2);
            assert!(output.iter().all(|sample| sample.is_finite()));
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn modulation_effects_sweep_and_automate_without_allocations() {
    use daw_core::EffectParam as P;
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::EffectParams;
    use daw_engine::beat_effects::RackTempo;
    use daw_engine::effects::EffectRack;
    use std::sync::Arc;

    let mut chain = [
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
        BuiltinEffectKind::Chorus,
    ]
    .map(BuiltinEffect::new);
    chain[1].beat.flanger.through_zero = true;
    let params: Vec<Arc<EffectParams>> = chain
        .iter()
        .map(|effect| Arc::new(EffectParams::from_effect(effect)))
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    let mut audio = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    audio.effects = EffectRack::prepare_shared_with_tempo(
        &chain,
        48_000,
        RackTempo {
            bpm: 128.0,
            quarters_per_bar: 4.0,
        },
        |slot, _| Arc::clone(&params[slot]),
    );
    assert_eq!(
        audio.effects.latency_samples(),
        daw_engine::beat_effects::flanger_reference_frames(48_000)
    );
    builder.add_node(audio).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for block in 0..600 {
            // Every live knob of every modulation device moves while the
            // song plays, including the discrete ones.
            let t = block as f32 / 600.0;
            let step = |count: usize| (block % count) as f32;
            for bank in &params {
                bank.set(P::Wet.index(), t);
                bank.set(P::LfoSync.index(), step(8));
                bank.set(P::LfoHz.index(), 0.05 + 19.95 * t);
                bank.set(P::LfoDepth.index(), t);
                bank.set(P::FlangerDelay.index(), 0.1 + 9.9 * t);
                bank.set(P::FlangerFeedback.index(), 1.9 * t - 0.95);
                bank.set(P::PhaserStages.index(), 2.0 + step(11));
                bank.set(P::PhaserCentre.index(), 100.0 + 7_900.0 * t);
                bank.set(P::PhaserFeedback.index(), 0.95 - 1.9 * t);
                bank.set(P::PhaserStereo.index(), 180.0 * t);
                bank.set(P::ModShape.index(), step(4));
                bank.set(P::ModPhase.index(), 360.0 * t);
                bank.set(P::AutoPanMode.index(), step(2));
                bank.set(P::ChorusDelay.index(), 2.0 + 28.0 * t);
            }
            engine.process_interleaved(&mut output, 2);
            assert!(output.iter().all(|sample| sample.is_finite()));
        }
    });
    assert!(output.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn lnf1_render_and_atomic_parameter_snapshot_are_allocation_free() {
    let handle = Lnf1ParamStore::new(Lnf1Params::default());
    let mut piano = Lnf1Instrument::with_param_store(48_000, handle.clone());
    let mut second = Lnf1Instrument::with_param_store(48_000, handle.clone());
    piano.note_on(60, 110);
    second.note_on(64, 110);
    let mut params = Lnf1Params::default();
    params.set(Lnf1ParamId::ReverbMix, 42.0);
    params.set(Lnf1ParamId::OutputLevel, -6.0);
    handle.set_params(params);
    let mut left = [0.0_f32; 128];
    let mut right = [0.0_f32; 128];
    assert_no_alloc(|| {
        for _ in 0..100 {
            piano.render(&mut left, &mut right);
            second.render(&mut left, &mut right);
        }
    });
    assert!(
        left.iter()
            .chain(right.iter())
            .any(|sample| sample.abs() > 0.0001)
    );
}

#[test]
fn routed_drum_pad_mixes_without_allocations() {
    let audio: std::sync::Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.4,
            right: -0.2
        };
        512
    ]
    .into();
    let mut pads = std::array::from_fn(|_| None);
    pads[1] = Some(audio);
    let mut node = NodeSpec::midi(1);
    node.source = Source::SoundFont {
        instrument: Box::new(DrumRackInstrument::new(
            48_000,
            pads,
            DrumRackShared::new(DrumRackParams::default()),
        )),
    };
    let mut strip = NodeSpec::returns(2);
    strip.gain = 0.4;
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(node)
        .add_node(strip)
        .add_node(NodeSpec::master(3));
    builder
        .route(1, 3, 1.0)
        .route(2, 3, 1.0)
        .route_drum_pad(1, 1, 2, 1.0);
    let mut graph = builder.build().unwrap();
    let mut out = [StereoFrame {
        left: 0.0,
        right: 0.0,
    }; 128];
    assert_no_alloc(|| {
        for block in 0..16 {
            graph.note_on(1, 37, 100);
            graph.render_block(block * 128, &mut out);
            assert!(out[0].left > 0.0);
        }
    });

    let (mut control, mut renderer) = daw_engine::create_engine(graph);
    control.immediate(daw_engine::EngineCommand::Play).unwrap();
    let mut buffer = [0.0; 256];
    control
        .immediate(daw_engine::EngineCommand::SetDrumPadOutputGain {
            from: 1,
            pad: 1,
            gain: 0.0,
        })
        .unwrap();
    assert_no_alloc(|| {
        renderer.process_interleaved(&mut buffer, 2);
        renderer.process_interleaved(&mut buffer, 2);
    });
    assert!(buffer.iter().all(|sample| sample.abs() < 1e-6));
    control
        .immediate(daw_engine::EngineCommand::NoteOn {
            node: 1,
            note: 37,
            velocity: 100,
        })
        .unwrap();
    control
        .immediate(daw_engine::EngineCommand::SetDrumPadOutputGain {
            from: 1,
            pad: 1,
            gain: 1.0,
        })
        .unwrap();
    assert_no_alloc(|| renderer.process_interleaved(&mut buffer, 2));
    assert!(buffer.iter().any(|sample| sample.abs() > 0.01));
}

#[test]
fn drum_bank_d_layers_trigger_and_mix_without_allocations() {
    use daw_core::drum_rack::{DRUM_TOTAL_PADS, DrumLayerMode};
    use daw_engine::drum_rack::{DrumLayerAudio, DrumPadAudio};
    let audio: std::sync::Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.2,
            right: -0.2
        };
        512
    ]
    .into();
    let mut pads: [DrumPadAudio; DRUM_TOTAL_PADS] =
        std::array::from_fn(|_| DrumPadAudio::default());
    pads[63] = DrumPadAudio {
        mode: DrumLayerMode::Stack,
        layers: std::array::from_fn(|_| {
            Some(DrumLayerAudio::new(
                Some(audio.clone()),
                0.5,
                0.0,
                0,
                1..=127,
            ))
        }),
    };
    let mut rack = DrumRackInstrument::with_layers(
        48_000,
        pads,
        DrumRackShared::new(DrumRackParams::default()),
    );
    let mut left = [0.0; 128];
    let mut right = [0.0; 128];
    assert_no_alloc(|| {
        for _ in 0..32 {
            rack.note_on(99, 100);
            rack.render(&mut left, &mut right);
            assert!(left[0] > 0.0);
        }
        rack.reset();
    });
}

#[test]
fn drum_rack_and_sampler_render_trigger_and_edit_without_allocations() {
    let one_shot: std::sync::Arc<[StereoFrame]> = (0..9_600)
        .map(|i| {
            let v = (i as f32 * 0.05).sin() * 0.5;
            StereoFrame { left: v, right: v }
        })
        .collect::<Vec<_>>()
        .into();
    let rack_handle = DrumRackShared::new(DrumRackParams::default());
    let mut rack = DrumRackInstrument::new(
        48_000,
        std::array::from_fn(|_| Some(one_shot.clone())),
        rack_handle.clone(),
    );
    let mut edited = DrumRackParams::default();
    edited.pads[2].tune_st = 7.0;
    edited.pads[4].choke = 1;
    edited.pads[5].choke = 1;
    let sampler_handle = SamplerShared::new(SamplerParams {
        loop_on: true,
        ..SamplerParams::default()
    });
    let mut sampler =
        SamplerInstrument::new(48_000, Some(one_shot.clone()), sampler_handle.clone());
    // Zone and slice voices share the same callback: key/velocity layers,
    // round robin, an explicit slice region and a one-shot.
    let zone_set = std::sync::Arc::new(daw_engine::SamplerZoneSet::new(
        vec![
            daw_engine::SamplerZoneSample {
                frames: one_shot.clone(),
                key_low: 60,
                key_high: 60,
                vel_low: 0,
                vel_high: 63,
                root_note: 60,
                gain: 0.8,
                tune_st: 0.0,
                group: 1,
                seq_position: 1,
                region: None,
                one_shot: false,
            },
            daw_engine::SamplerZoneSample {
                frames: one_shot.clone(),
                key_low: 60,
                key_high: 60,
                vel_low: 64,
                vel_high: 127,
                root_note: 60,
                gain: 0.6,
                tune_st: 2.0,
                group: 1,
                seq_position: 2,
                region: Some((0.25, 0.75)),
                one_shot: true,
            },
        ],
        daw_core::RoundRobinMode::Random,
        9,
    ));
    let mut zoned =
        SamplerInstrument::new(48_000, None, sampler_handle.clone()).with_zones(Some(zone_set));
    let filtered = SamplerParams {
        cutoff_hz: 900.0,
        resonance: 0.6,
        filter_env_amount: 0.7,
        lfo_target: daw_core::LfoTarget::Filter,
        lfo_depth: 0.5,
        ..SamplerParams::default()
    };
    let mut left = [0.0_f32; 1];
    let mut right = [0.0_f32; 1];
    assert_no_alloc(|| {
        for step in 0..12_000_u32 {
            if step % 500 == 0 {
                let note = 36 + (step / 500 % 16) as u8;
                rack.note_on(note, 110);
                sampler.note_on(48 + (step / 500 % 24) as u8, 100);
                sampler.note_off(48 + ((step / 500 + 20) % 24) as u8);
                zoned.note_on(60, 70);
                zoned.note_off(60);
            }
            if step == 3_000 {
                rack_handle.set_params(edited);
                sampler_handle.set_params(filtered);
                rack.pitch_bend(12_000);
                sampler.pitch_bend(4_000);
                sampler.control_change(64, 127);
                rack.control_change(7, 90);
            }
            rack.render(&mut left, &mut right);
            sampler.render(&mut left, &mut right);
            zoned.render(&mut left, &mut right);
        }
        sampler.all_notes_off();
        rack.all_notes_off();
        zoned.reset();
    });
    assert!(rack_handle.hits(0) > 0);
}

#[test]
fn dense_sampler_group_bursts_do_not_allocate() {
    let frames: std::sync::Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.1,
            right: 0.1
        };
        128
    ]
    .into();
    let zones = (1..=255)
        .map(|group| daw_engine::SamplerZoneSample {
            frames: frames.clone(),
            key_low: 60,
            key_high: 72,
            vel_low: 1,
            vel_high: 127,
            root_note: 60,
            gain: 1.0,
            tune_st: 0.0,
            group,
            seq_position: 1,
            region: None,
            one_shot: false,
        })
        .collect();
    let set = std::sync::Arc::new(daw_engine::SamplerZoneSet::new(
        zones,
        daw_core::RoundRobinMode::Random,
        7,
    ));
    let mut sampler =
        SamplerInstrument::new(48_000, None, SamplerShared::new(SamplerParams::default()))
            .with_zones(Some(set));
    assert_no_alloc(|| {
        for hit in 0..128 {
            sampler.note_on(60 + (hit % 13) as u8, 100);
        }
    });
}

#[test]
fn session_scene_queue_saturation_replacement_cancel_and_midi_without_ui_callbacks() {
    use daw_core::{Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, TempoMap};
    use daw_engine::session::{
        SessionClock, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    use std::sync::Arc;

    let rate = 48_000;
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), rate).unwrap());
    let mut builder = GraphBuilder::new(rate);
    let mut meters = Vec::new();
    // One lane node per track: clips 1 and 2 on track 0, 3 and 4 on track 1.
    let mut lanes: [Vec<SessionVoice>; 2] = Default::default();
    for (id, track) in [(1u64, 0usize), (2, 0), (3, 1), (4, 1)] {
        let clip = Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ / 4),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            kind: ClipKind::Midi(MidiClip {
                notes: vec![MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch: 69,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    velocity: 96,
                    muted: false,
                }],
                ..Default::default()
            }),
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        meters.push(voice.meter());
        lanes[track].push(voice);
    }
    for (track, voices) in lanes.into_iter().enumerate() {
        let id = track as u32 + 1;
        let mut node = NodeSpec::midi(id);
        node.session = Some(SessionLane::new(clock.clone(), track, voices, None));
        builder.add_node(node).route(id, 99, 1.0);
    }
    builder.add_node(NodeSpec::master(99));
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    ui.immediate(EngineCommand::Play).unwrap();
    let mut first = SessionLaunch::new(PPQ / 4);
    first.tracks[0] = TrackLaunch::Clip(1);
    first.tracks[1] = TrackLaunch::Clip(3);
    let mut second = first;
    second.tracks[0] = TrackLaunch::Clip(2);
    second.tracks[1] = TrackLaunch::Clip(4);
    for _ in 0..16 {
        ui.launch_session(first).unwrap();
    }
    assert!(ui.launch_session(second).is_err());
    let mut block = vec![0.0; 6000];
    assert_no_alloc(|| engine.process_interleaved(&mut block, 1));
    assert!(block.iter().all(|x| *x == 0.0));
    assert_eq!(meters[0].state(), (false, true, 0));
    assert_eq!(meters[1].state(), (false, false, 0));
    assert_no_alloc(|| engine.process_interleaved(&mut block, 1));
    assert_eq!(meters[0].state(), (true, false, 6000));
    assert_eq!(meters[2].state(), (true, false, 6000));
    assert!(block.iter().any(|x| x.abs() > 0.01));

    // Reach the frame before the next grid, replace a scene, then cancel it.
    ui.launch_session(second).unwrap();
    let mut cancel = first;
    cancel.tracks.fill(TrackLaunch::Cancel);
    ui.launch_session(cancel).unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut block[..5999], 1));
    assert!(meters[0].state().0 && !meters[1].state().1);
    let mut superseded = first;
    superseded.tracks.fill(TrackLaunch::Stop);
    ui.launch_session(superseded).unwrap();
    ui.launch_session(second).unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut block[..1], 1));
    assert_eq!(meters[1].state(), (false, true, 0));
    assert_no_alloc(|| engine.process_interleaved(&mut block, 1));
    assert_eq!(meters[1].state(), (true, false, 18000));
    assert_eq!(meters[3].state(), (true, false, 18000));
    assert!(!meters[0].state().0 && !meters[2].state().0);
    for _ in 0..20 {
        assert_no_alloc(|| engine.process_interleaved(&mut block, 1));
        assert!(block.iter().any(|x| x.abs() > 0.01));
    }
    let mut stop = first;
    stop.tracks.fill(TrackLaunch::Stop);
    ui.launch_session(stop).unwrap();
    for _ in 0..3 {
        assert_no_alloc(|| engine.process_interleaved(&mut block, 1));
    }
    assert!(block.iter().all(|x| *x == 0.0));
    assert!(meters.iter().all(|m| !m.state().0));
}

#[test]
fn one_hundred_twenty_eight_session_lanes_launch_every_sixteenth_for_ten_seconds() {
    use daw_core::{Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, TempoMap};
    use daw_engine::session::{
        SESSION_TRACKS, SessionClock, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    use std::sync::Arc;

    let rate = 48_000;
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), rate).unwrap());
    let clip = |id: u64, pitch: u8| Clip {
        id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 2),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ / 8),
            velocity: 90,
            muted: false,
        }])),
        color: None,
    };
    let mut builder = GraphBuilder::new(rate);
    let mut meters = Vec::new();
    for track in 0..SESSION_TRACKS {
        let base = track as u64 * 4;
        let voices: Vec<_> = (1..=3)
            .map(|n| SessionVoice::new(&clip(base + n, 40 + n as u8)))
            .collect();
        meters.push(voices[0].meter());
        let id = track as u32 + 1;
        let mut node = NodeSpec::midi(id);
        node.session = Some(SessionLane::new(clock.clone(), track, voices, None));
        builder.add_node(node).route(id, 999, 1.0 / 64.0);
    }
    builder.add_node(NodeSpec::master(999));
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    ui.immediate(EngineCommand::Play).unwrap();
    // One 1/16 at 120 BPM is 6000 frames: 80 launches in 10 s, each a whole
    // scene across all 128 tracks, cycling three clips and a stop.
    // Launches are sent half a sixteenth before each grid line.
    let mut block = vec![0.0; 3_000];
    let mut heard = false;
    for half in 0..160_u64 {
        let step = half / 2;
        if half % 2 == 1 {
            let mut launch = SessionLaunch::new(PPQ / 4);
            for (track, action) in launch.tracks.iter_mut().enumerate() {
                *action = match (step + track as u64) % 4 {
                    3 => TrackLaunch::Stop,
                    n => TrackLaunch::Clip(track as u64 * 4 + n + 1),
                };
            }
            ui.launch_session(launch).unwrap();
        }
        assert_no_alloc(|| engine.process_interleaved(&mut block, 1));
        heard |= block.iter().any(|x| x.abs() > 0.001);
    }
    assert!(heard);
    assert!(meters.iter().any(|m| m.state().0));
}

#[test]
fn follow_action_retrigger_and_chance_evaluate_without_allocating() {
    use daw_core::{
        AudioClip, Clip, ClipKind, FollowAction, FollowAfter, FollowStep, LaunchMode,
        LaunchQuantize, MusicalTime, PPQ, RepeatRate, TempoMap,
    };
    use daw_engine::session::{
        SessionClock, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    use std::sync::Arc;

    let rate = 48_000;
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), rate).unwrap());
    let clip = |id: u64| Clip {
        id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(AudioClip::new("synthetic".into())),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    let voice = |id: u64, mode: LaunchMode, follow: Option<FollowAction>| {
        let clip = clip(id);
        SessionVoice::new(&clip)
            .with_audio(Source::LoopedSamples {
                frames: vec![
                    StereoFrame {
                        left: 0.05,
                        right: 0.05
                    };
                    48_000
                ]
                .into(),
                start_frame: 0,
                loop_frames: 1,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 16,
                fade_out_frames: 16,
                play: daw_engine::ClipPlayback::NORMAL,
            })
            .with_launch(
                daw_core::ClipLaunch {
                    mode,
                    repeat: RepeatRate::Bar,
                    legato: id.is_multiple_of(2),
                    quantize: LaunchQuantize::Sixteenth,
                    follow,
                    ..daw_core::ClipLaunch::default()
                },
                id as u32 - 1,
                id,
            )
    };
    let follow = FollowAction {
        after: FollowAfter::Bars(1),
        chance: 50,
        a: FollowStep::Next,
        b: FollowStep::Any,
    };
    let voices = vec![
        voice(1, LaunchMode::Repeat, Some(follow)),
        voice(2, LaunchMode::Trigger, Some(follow)),
        voice(3, LaunchMode::Toggle, Some(follow)),
    ];
    let mut node = NodeSpec::audio(1, Source::Silence);
    node.session =
        Some(SessionLane::new(clock, 0, voices, None).with_follow_seed(0x00DD_EEAA_55AA_55AA));
    let mut builder = GraphBuilder::new(rate);
    builder.add_node(node).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    let mut launch = SessionLaunch::new(PPQ / 4);
    launch.tracks[0] = TrackLaunch::Clip(1);
    control.launch_session(launch).unwrap();
    let mut block = vec![0.0; 512];
    // Two bars of 4/4 at 120 BPM is 192000 frames: the follow actions and the
    // Repeat retrigger both fire inside this window.
    for _ in 0..(2 * 192_000 / 512) {
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
    }
    assert!(block.iter().any(|sample| *sample != 0.0));
}

#[test]
fn session_audio_loop_reanchors_at_absolute_ticks_across_tempo_change() {
    use daw_core::{AudioClip, Clip, ClipKind, MusicalTime, PPQ, Tempo, TempoMap};
    use daw_engine::session::{SessionClock, SessionLane, SessionVoice};
    use std::sync::Arc;

    let mut map = TempoMap::new(Tempo::from_bpm(137.125).unwrap());
    map.insert(
        MusicalTime::from_ticks(PPQ + PPQ / 3),
        Tempo::from_bpm(87.25).unwrap(),
    )
    .unwrap();
    let rate = 44_100;
    let clock = Arc::new(SessionClock::new(&map, rate).unwrap());
    let clip = Clip {
        id: 10,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 4),
        kind: ClipKind::Audio(AudioClip {
            source: "synthetic".into(),
            warped: false,
            warp: None,
            source_offset_frames: 1,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    let looped = Source::LoopedSamples {
        frames: vec![
            StereoFrame {
                left: 0.5,
                right: 0.5
            };
            201
        ]
        .into(),
        start_frame: 0,
        loop_frames: 1,
        source_offset_frames: 1,
        gain: 1.0,
        fade_in_frames: 32,
        fade_out_frames: 32,
        play: daw_engine::ClipPlayback::NORMAL,
    };
    let mut node = NodeSpec::audio(10, Source::Silence);
    node.session = Some(SessionLane::new(
        clock,
        0,
        vec![SessionVoice::new(&clip).with_audio(looped)],
        Some((10, 0)),
    ));
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(node)
        .add_node(NodeSpec::master(99))
        .route(10, 99, 1.0);
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    ui.immediate(EngineCommand::Play).unwrap();
    let frame = |cycle| {
        map.sample_frame_at(MusicalTime::from_ticks(cycle * (PPQ / 4)), rate)
            .unwrap() as usize
    };
    let mut output = vec![0.0; frame(128)];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 1));
    for cycle in 1..128 {
        let at = frame(cycle);
        assert_eq!(output[at - 1], 0.0);
        assert_eq!(output[at], 0.0);
        assert_eq!(output[at + 1], 0.5 / 32.0);
        assert_eq!(output[at + 32], 0.5);
        assert_eq!(output[at + 199], 0.5 / 32.0);
        assert_eq!(output[at + 200], 0.0);
    }
}

#[test]
fn saturated_live_plugin_midi_bridge_is_allocation_free() {
    use daw_engine::live_plugin::{
        LIVE_BLOCK, LIVE_MIDI_CAPACITY, LiveMidiMessage, live_plugin_pair,
    };

    let (mut bridge, _worker) = live_plugin_pair();
    assert_no_alloc(|| {
        for _ in 0..128 {
            bridge.midi(7, LiveMidiMessage::PolyPressure(60, 93));
            let setup = [(101, 0), (100, 0), (6, 48), (38, 0), (101, 127), (100, 127)];
            for channel in 0..16u8 {
                for (controller, value) in setup {
                    bridge.midi(channel, LiveMidiMessage::ControlChange(controller, value));
                }
            }
            for step in 0..LIVE_MIDI_CAPACITY + 16 {
                bridge.midi(7, LiveMidiMessage::NoteOn((step % 128) as u8, 100));
            }
            bridge.midi(7, LiveMidiMessage::Sustain(0));
            bridge.midi(7, LiveMidiMessage::PitchBend(8192));
            for _ in 0..LIVE_BLOCK {
                bridge.process(StereoFrame::ZERO);
            }
        }
    });
}

#[test]
fn live_plugin_sidechain_input_is_allocation_free() {
    use daw_engine::live_plugin::{LIVE_BLOCK, live_plugin_pair};

    let (mut bridge, _worker) = live_plugin_pair();
    // A keyed insert writes a second, fixed-size stereo buffer per sample;
    // the ring still carries one Copy block per 128 frames.
    bridge.set_sidechain_slot(daw_engine::effects::BUILTIN_KEY_SLOTS);
    assert_no_alloc(|| {
        for _ in 0..128 {
            for _ in 0..LIVE_BLOCK {
                bridge.process_with_key(
                    StereoFrame {
                        left: 0.25,
                        right: 0.25,
                    },
                    StereoFrame {
                        left: 0.5,
                        right: 0.5,
                    },
                );
            }
        }
    });
}

#[test]
fn saturated_live_plugin_parameter_events_are_allocation_free() {
    use daw_engine::live_plugin::{LIVE_BLOCK, live_plugin_pair};

    let (mut bridge, worker) = live_plugin_pair();
    let control = worker.control();
    assert_no_alloc(|| {
        for block in 0..128_u32 {
            // UI knob changes are pushed outside the callback (they lock the
            // UI-side producer); the callback only drains the ring.
            for frame in 0..LIVE_BLOCK as u32 {
                bridge.param(frame % 90, f64::from(frame) / 128.0);
                bridge.process(StereoFrame::ZERO);
            }
            bridge.param(block, 2.0);
        }
    });
    for id in 0..300 {
        control.set_param(id, 0.5);
    }
    assert_no_alloc(|| {
        for _ in 0..8 * LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
    });
}

#[test]
fn soundfont_swaps_and_plays_a_new_note_without_realtime_heap_activity() {
    use daw_engine::{SoundFontInstrument, build_synth};
    use std::sync::Arc;

    let bytes = include_bytes!("fixtures/qa-two-programs.sf2");
    let bank = Arc::new(rustysynth::SoundFont::new(&mut bytes.as_slice()).unwrap());
    let (instrument, mut handle) = SoundFontInstrument::new(bank.clone(), 48_000, 0, 0).unwrap();
    let mut node = NodeSpec::midi(1);
    node.source = Source::SoundFont {
        instrument: Box::new(instrument),
    };
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(node).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    handle
        .replace(build_synth(&bank, 48_000, 0, 1).unwrap(), 0)
        .unwrap();
    controller
        .immediate(EngineCommand::NoteOn {
            node: 1,
            note: 69,
            velocity: 110,
        })
        .unwrap();

    let mut output = [0.0_f32; 1024];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|sample| sample.abs() > 0.01));
    handle.reclaim_retired();
}

#[test]
fn a_soundfont_carried_across_a_live_swap_is_allocation_free() {
    use daw_engine::{SoundFontHandle, SoundFontInstrument, build_synth};
    use std::sync::Arc;

    let bytes = include_bytes!("fixtures/qa-two-programs.sf2");
    let bank = Arc::new(rustysynth::SoundFont::new(&mut bytes.as_slice()).unwrap());
    let graph = || -> (daw_engine::AudioGraph, SoundFontHandle) {
        let (instrument, handle) = SoundFontInstrument::new(bank.clone(), 48_000, 0, 0).unwrap();
        let mut node = NodeSpec::midi(1);
        node.source = Source::SoundFont {
            instrument: Box::new(instrument),
        };
        node.state_key = 7;
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        (builder.build().unwrap(), handle)
    };
    let (first, mut old_handle) = graph();
    let (mut controller, mut engine) = create_engine(first);
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .immediate(EngineCommand::NoteOn {
            node: 1,
            note: 69,
            velocity: 110,
        })
        .unwrap();
    let mut output = [0.0_f32; 1024];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    let (next, mut handle) = graph();
    assert!(controller.replace_graph_live(next, 1).is_ok());
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    handle
        .replace(build_synth(&bank, 48_000, 0, 1).unwrap(), 0)
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    // A synth replaced through its handle is left behind, queued or not.
    let (third, mut third_handle) = graph();
    handle
        .replace(build_synth(&bank, 48_000, 0, 0).unwrap(), 0)
        .unwrap();
    assert!(controller.replace_graph_live(third, 2).is_ok());
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    controller.collect_retired();
    old_handle.reclaim_retired();
    handle.reclaim_retired();
    third_handle.reclaim_retired();
}

#[test]
fn sf16_multitimbral_render_and_channel_midi_are_allocation_free() {
    use daw_engine::{Sf16Instrument, Sf16Settings, live_plugin::LiveMidiMessage};
    use std::sync::Arc;

    let bytes = include_bytes!("fixtures/qa-two-programs.sf2");
    let bank = Arc::new(rustysynth::SoundFont::new(&mut bytes.as_slice()).unwrap());
    let instrument = Sf16Instrument::new(&bank, 48_000, Sf16Settings::default()).unwrap();
    let mut node = NodeSpec::midi(1);
    node.source = Source::SoundFont {
        instrument: Box::new(instrument),
    };
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(node).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .immediate(EngineCommand::LiveMidi {
            node: 1,
            channel: 4,
            message: LiveMidiMessage::NoteOn(69, 110),
        })
        .unwrap();

    let mut output = [0.0_f32; 1024];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert!(output.iter().any(|sample| sample.abs() > 0.01));
}

#[test]
fn arrangement_seek_barriers_and_rebased_midi_are_allocation_free() {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(1))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    for target in [0, 40_000, 200, 80_000] {
        controller
            .schedule_arrangement(
                target + 1000,
                EngineCommand::NoteOn {
                    node: 1,
                    note: 60,
                    velocity: 100,
                },
            )
            .unwrap();
        assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
        controller.seek_arrangement(target, target + 1).unwrap();
        controller
            .schedule_arrangement(
                target,
                EngineCommand::NoteOn {
                    node: 1,
                    note: 64,
                    velocity: 100,
                },
            )
            .unwrap();
        controller
            .schedule_arrangement(target + 20, EngineCommand::NoteOff { node: 1, note: 64 })
            .unwrap();
        assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    }
}

#[test]
fn softened_stops_and_seeks_are_allocation_free() {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: vec![
                    StereoFrame {
                        left: 0.5,
                        right: -0.5,
                    };
                    48_000
                ]
                .into(),
                start_frame: 0,
            },
        ))
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    engine.soften_transport_cuts();
    let mut block = [0.0_f32; 512];
    for frame in 0..8 {
        controller.immediate(EngineCommand::Play).unwrap();
        controller
            .immediate(EngineCommand::Seek {
                project_frame: frame * 1_000 + 27,
            })
            .unwrap();
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
        controller.immediate(EngineCommand::Stop).unwrap();
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
    }
}

#[test]
fn replacing_the_graph_on_a_running_callback_neither_allocates_nor_frees() {
    let tone = |frequency_hz| {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(99));
        builder.route(1, 99, 1.0);
        builder.build().unwrap()
    };
    let (mut controller, mut engine) = create_engine(tone(220.0));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    engine.process_interleaved(&mut output, 2);
    // Two replacements queued at once: the callback must take both and hand
    // both old graphs back without dropping either on the audio thread.
    assert!(controller.replace_graph(tone(330.0)).is_ok());
    assert!(controller.replace_graph(tone(440.0)).is_ok());
    assert_no_alloc(|| {
        for _ in 0..8 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(controller.graph_swap_settled());
    assert_eq!(controller.collect_retired(), 2);
}

#[test]
fn compressor_loop_wrap_and_automation_ramps_are_allocation_free() {
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;

    let mut builder = GraphBuilder::new(48_000);
    let mut audio = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 110.0,
            phase: 0.0,
        },
    );
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.threshold_db = -30.0;
    audio.effects = EffectRack::prepare(&[comp], 48_000);
    builder.add_node(audio).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 1_000,
            end: 3_000,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    for (at, command) in [
        (
            500,
            EngineCommand::RampGain {
                node: 1,
                target_gain: 0.2,
                duration_frames: 4_000,
            },
        ),
        (
            700,
            EngineCommand::RampPan {
                node: 1,
                target_pan: -0.5,
                duration_frames: 9_000,
            },
        ),
        (5_500, EngineCommand::SetGain { node: 1, gain: 1.0 }),
        (6_000, EngineCommand::SetPan { node: 1, pan: 0.0 }),
    ] {
        controller.schedule_arrangement(at, command).unwrap();
    }
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    let telemetry = controller.telemetry();
    assert!(
        telemetry
            .loop_wraps
            .load(std::sync::atomic::Ordering::Relaxed)
            > 5
    );
    let reduction = telemetry.node_gain_reduction.peak_of(1).unwrap();
    assert!(reduction > 1.0, "compressor meter published {reduction} dB");
    assert!(engine.project_frame() >= 1_000 && engine.project_frame() < 3_000);
}

#[test]
fn native_devices_render_play_and_take_parameter_updates_without_allocating() {
    use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};
    for kind in NativeKind::ALL {
        let values = kind.default_values();
        let store = NativeParamStore::new(&values);
        // Construction decodes sample tables and may allocate; render may not.
        let mut device = build_native_instrument(kind, 48_000, store.clone());
        let mut changed = values.clone();
        changed[0] = 1.0 - changed[0];
        let mut left = [0.0_f32; 1];
        let mut right = [0.0_f32; 1];
        let mut peak = 0.0_f32;
        assert_no_alloc(|| {
            device.note_on(60, 110);
            device.note_on(67, 90);
            device.control_change(64, 127);
            device.pitch_bend(10_000);
            for frame in 0..9_600 {
                if frame == 4_000 {
                    store.set_values(&changed);
                    device.note_off(60);
                    device.program_change(1);
                    device.control_change(64, 0);
                }
                device.render(&mut left, &mut right);
                peak = peak.max(left[0].abs()).max(right[0].abs());
            }
            device.all_notes_off();
        });
        assert!(peak > 0.0001, "{kind:?} stayed silent");
    }
}

#[test]
fn sidechain_keyed_compressor_renders_and_meters_without_allocations() {
    use daw_core::SidechainConfig;
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;

    let mut builder = GraphBuilder::new(48_000);
    let kick = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 50.0,
            phase: 0.0,
        },
    );
    let mut bass = NodeSpec::audio(
        2,
        Source::Tone {
            frequency_hz: 110.0,
            phase: 0.0,
        },
    );
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.threshold_db = -30.0;
    let mut key = SidechainConfig::new(1);
    key.hpf_hz = 40.0;
    comp.sidechain = Some(key);
    bass.effects = EffectRack::prepare(&[comp], 48_000);
    builder
        .add_node(bass)
        .add_node(kick)
        .add_node(NodeSpec::returns(3))
        .add_node(NodeSpec::master(9));
    builder
        .route(1, 3, 1.0)
        .route(2, 9, 1.0)
        .route(3, 9, 1.0)
        .sidechain(1, 2)
        .sidechain(3, 2);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 3_000,
            command: EngineCommand::Seek { project_frame: 0 },
        })
        .unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for _ in 0..100 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    let telemetry = controller.telemetry();
    assert!(telemetry.node_gain_reduction.peak_of(2).unwrap() > 1.0);
    assert!(telemetry.node_key_level.peak_of(2).unwrap() > 0.05);
    assert_eq!(telemetry.node_key_level.peak_of(1), Some(0.0));
}

#[test]
fn swung_session_midi_loops_without_allocating() {
    use daw_core::{
        Clip, ClipKind, GrooveGrid, GroovePlan, MidiClip, MidiNote, MusicalTime, PPQ, TempoMap,
    };
    use daw_engine::session::{SessionClock, SessionLane, SessionVoice};
    use std::sync::Arc;

    let rate = 48_000;
    let map = TempoMap::default();
    let clock = Arc::new(SessionClock::new(&map, rate).unwrap());
    let notes = (0..8)
        .map(|i| MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 42 + (i % 2) as u8,
            start: MusicalTime::from_ticks(i * PPQ / 4),
            duration: MusicalTime::from_ticks(PPQ / 4),
            velocity: 100,
            muted: false,
        })
        .collect();
    let clip = Clip {
        id: 5,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(2 * PPQ),
        kind: ClipKind::Midi(MidiClip::new(notes)),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    // Swung times are computed here, before the render thread runs.
    let plan = GroovePlan::swing(62.0, GrooveGrid::Sixteenth);
    let mut node = NodeSpec::midi(5);
    node.session = Some(SessionLane::new(
        clock,
        0,
        vec![SessionVoice::new_grooved(&clip, plan.as_ref(), None, &map)],
        Some((5, 0)),
    ));
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(node)
        .add_node(NodeSpec::master(99))
        .route(5, 99, 1.0);
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    ui.immediate(EngineCommand::Play).unwrap();
    let mut block = vec![0.0; 2 * 512];
    let mut heard = false;
    // Several clip loops, crossing the wrap many times.
    for _ in 0..600 {
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
        heard |= block.iter().any(|x| x.abs() > 0.001);
    }
    assert!(heard);
}

#[test]
fn controller_lanes_bend_and_mod_render_and_reset_without_allocating() {
    use daw_core::{
        Clip, ClipKind, ControllerTarget, MidiClip, MidiNote, MusicalTime, PPQ, TempoMap,
    };
    use daw_engine::live_plugin::LiveMidiMessage;
    use daw_engine::session::{SessionClock, SessionLane, SessionVoice};
    use std::sync::Arc;

    let rate = 48_000;
    let map = TempoMap::default();
    let clock = Arc::new(SessionClock::new(&map, rate).unwrap());
    let mut midi = MidiClip::new(vec![MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        velocity: 100,
        muted: false,
    }]);
    let bend = midi.controller_mut(ControllerTarget::PitchBend);
    bend.set_point(0, 0.5, false);
    bend.set_point(PPQ, 1.0, false);
    midi.controller_mut(ControllerTarget::Cc(1))
        .set_point(0, 1.0, false);
    let clip = Clip {
        id: 7,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(2 * PPQ),
        kind: ClipKind::Midi(midi),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    let tone: Arc<[StereoFrame]> = (0..48_000)
        .map(|i| {
            let v = (i as f32 * 0.03).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect::<Vec<_>>()
        .into();
    let mut node = NodeSpec::midi(7);
    node.source = Source::SoundFont {
        instrument: Box::new(SamplerInstrument::new(
            rate,
            Some(tone),
            SamplerShared::new(SamplerParams {
                loop_on: true,
                ..SamplerParams::default()
            }),
        )),
    };
    node.apply_pitch_bend_range(12);
    node.session = Some(SessionLane::new(
        clock,
        0,
        vec![SessionVoice::new(&clip)],
        Some((7, 0)),
    ));
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(node)
        .add_node(NodeSpec::midi(8))
        .add_node(NodeSpec::master(99))
        .route(7, 99, 1.0)
        .route(8, 99, 1.0);
    let (mut ui, mut engine) = create_engine(builder.build().unwrap());
    ui.immediate(EngineCommand::Play).unwrap();
    for (frame, message) in [
        (64, LiveMidiMessage::PitchBend(12_000)),
        (128, LiveMidiMessage::ControlChange(1, 90)),
        (192, LiveMidiMessage::ChannelPressure(70)),
        (256, LiveMidiMessage::ControlChange(64, 127)),
    ] {
        ui.schedule(ScheduledCommand {
            at_engine_frame: frame,
            command: EngineCommand::LiveMidi {
                node: 8,
                channel: 0,
                message,
            },
        })
        .unwrap();
    }
    ui.schedule(ScheduledCommand {
        at_engine_frame: 40_000,
        command: EngineCommand::Stop,
    })
    .unwrap();
    let mut block = vec![0.0; 2 * 512];
    for _ in 0..200 {
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
    }
}

#[test]
fn multisampler_notes_pedal_and_release_triggers_are_allocation_free() {
    use daw_engine::multisample::{
        MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, ZoneSample,
    };
    use std::sync::Arc;
    let parsed = daw_core::sfz::parse_sfz(
        "<region> sample=a.wav lokey=0 hikey=127 seq_length=2 seq_position=1\n\
         <region> sample=a.wav lokey=0 hikey=127 seq_length=2 seq_position=2 group=1 off_by=1\n\
         <region> sample=a.wav lokey=0 hikey=127 trigger=release rt_decay=3",
        &mut |_| None,
    )
    .unwrap();
    let sample = ZoneSample {
        path: "a.wav".into(),
        data: vec![1000_i16; 2 * 48_000].into(),
        channels: 2,
        rate: 44_100,
        frames: 48_000,
        file_loop: Some((100, 40_000)),
    };
    let regions = parsed.regions.into_iter().map(|r| (r, 0)).collect();
    let set = Arc::new(MultiSampleSet::from_parts("t", regions, vec![sample]));
    let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState::default());
    let mut inst = MultiSamplerInstrument::new(48_000, set, shared);
    let mut l = vec![0.0; 512];
    let mut r = vec![0.0; 512];
    assert_no_alloc(|| {
        for round in 0..3 {
            inst.control_change(64, if round == 1 { 127 } else { 0 });
            for note in 30..100 {
                inst.note_on(note, 20 + note);
            }
            inst.render(&mut l, &mut r);
            for note in 30..100 {
                inst.note_off(note);
            }
            inst.control_change(64, 0);
            inst.pitch_bend(10_000);
            inst.render(&mut l, &mut r);
        }
        inst.all_notes_off();
        inst.reset();
    });
}

#[test]
fn multisampler_cc_conditions_and_modulation_are_allocation_free() {
    use daw_engine::multisample::{
        MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, ZoneSample,
    };
    use std::sync::Arc;
    let parsed = daw_core::sfz::parse_sfz(
        "<control> set_cc1=64\n\
         <region> sample=a.wav lokey=0 hikey=127 locc1=32 hicc1=96 amplitude_oncc1=100 pan_oncc10=-100\n\
         <region> sample=a.wav lokey=0 hikey=127 locc74=0 hicc74=127 amplitude_oncc74=50 \
         pan_oncc10=100 pan_curvecc10=1 amp_veltrack_oncc74=-50 ampeg_release_oncc74=1\n\
         <region> sample=a.wav lokey=0 hikey=127 \
         amplitude_oncc2=3.4028235e38 amplitude_oncc3=3.4028235e38 \
         amplitude_oncc4=3.4028235e38 amplitude_oncc5=3.4028235e38 \
         amplitude_oncc6=3.4028235e38 amplitude_oncc7=3.4028235e38 \
         amplitude_oncc8=3.4028235e38 amplitude_oncc9=3.4028235e38 \
         amplitude_oncc10=3.4028235e38 amplitude_oncc11=3.4028235e38 \
         amplitude_oncc12=3.4028235e38 amplitude_oncc13=3.4028235e38",
        &mut |_| None,
    )
    .unwrap();
    let sample = ZoneSample {
        path: "a.wav".into(),
        data: vec![1000_i16; 2 * 48_000].into(),
        channels: 2,
        rate: 44_100,
        frames: 48_000,
        file_loop: None,
    };
    let mut set = MultiSampleSet::from_parts(
        "t",
        parsed.regions.into_iter().map(|r| (r, 0)).collect(),
        vec![sample],
    );
    set.set_cc = parsed.set_cc;
    let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState::default());
    let mut inst = MultiSamplerInstrument::new(48_000, Arc::new(set), shared);
    let mut l = vec![0.0; 512];
    let mut r = vec![0.0; 512];
    assert_no_alloc(|| {
        for controller in 2..=13 {
            inst.control_change(controller, 127);
        }
        for round in 0..3 {
            inst.control_change(1, [0, 64, 127][round]);
            inst.control_change(10, [127, 64, 0][round]);
            inst.control_change(74, 90);
            for note in 50..60 {
                inst.note_on(note, 100);
            }
            inst.render(&mut l, &mut r);
            for note in 50..60 {
                inst.note_off(note);
            }
            inst.render(&mut l, &mut r);
        }
        inst.all_notes_off();
        inst.reset_performance();
        inst.reset();
    });
    assert!(l.iter().chain(&r).all(|sample| sample.is_finite()));
}

#[test]
fn wrapped_multisampler_stop_and_seek_restart_random_layers_without_allocating() {
    use daw_core::{BuiltinInstrument, MultiSamplerState};
    use daw_engine::instruments::AutomatedInstrument;
    use daw_engine::multisample::{
        MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, ZoneSample,
    };
    use std::sync::Arc;

    let rate = 48_000;
    let parsed = daw_core::sfz::parse_sfz(
        "<region> sample=low.wav key=60 lorand=0 hirand=0.52\n\
         <region> sample=high.wav key=60 lorand=0.52 hirand=1",
        &mut |_| None,
    )
    .unwrap();
    let sample = |path: &str, value| ZoneSample {
        path: path.into(),
        data: vec![value; 128].into(),
        channels: 1,
        rate,
        frames: 128,
        file_loop: None,
    };
    let set = Arc::new(MultiSampleSet::from_parts(
        "random layers",
        parsed.regions.into_iter().zip([0, 1]).collect(),
        vec![sample("low.wav", -12_000), sample("high.wav", 12_000)],
    ));
    // Keep the gain smoother at unity so the PCM comparison isolates the layer.
    let state = MultiSamplerState {
        gain: 1.0,
        ..MultiSamplerState::default()
    };
    let instrument = MultiSamplerInstrument::new(rate, set, MultiSamplerShared::new(&state));
    let mut device = BuiltinInstrument::multisampler(state);
    device.uid = 42;
    let mut node = NodeSpec::midi(7);
    node.source = Source::SoundFont {
        instrument: AutomatedInstrument::wrap(&device, Box::new(instrument)),
    };
    let mut builder = GraphBuilder::new(rate);
    builder.add_node(node).add_node(NodeSpec::master(99));
    builder.route(7, 99, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());

    let hit = |control: &mut daw_engine::Controller, engine: &mut daw_engine::RenderEngine| {
        control.immediate(EngineCommand::Play).unwrap();
        control
            .immediate(EngineCommand::NoteOn {
                node: 7,
                note: 60,
                velocity: 127,
            })
            .unwrap();
        let mut block = [0.0; 512];
        assert_no_alloc(|| engine.process_interleaved(&mut block, 2));
        block
    };

    // The first two RNG draws fall on opposite sides of the SFZ split.
    let first = hit(&mut control, &mut engine);
    assert!(first.iter().any(|&sample| sample > 0.01));
    assert!(
        hit(&mut control, &mut engine)
            .iter()
            .any(|&sample| sample < -0.01)
    );
    control.immediate(EngineCommand::Stop).unwrap();
    assert!(
        hit(&mut control, &mut engine) == first,
        "first hit after Stop"
    );
    assert!(
        hit(&mut control, &mut engine)
            .iter()
            .any(|&sample| sample < -0.01)
    );
    control
        .immediate(EngineCommand::Seek { project_frame: 0 })
        .unwrap();
    assert!(
        hit(&mut control, &mut engine) == first,
        "first hit after Seek"
    );
    assert!(
        hit(&mut control, &mut engine)
            .iter()
            .any(|&sample| sample < -0.01)
    );
    control.seek_arrangement(0, 1).unwrap();
    assert!(
        hit(&mut control, &mut engine) == first,
        "first hit after an Arrangement seek"
    );
}

#[test]
fn live_graph_swap_adoption_crossfade_and_retirement_do_not_allocate() {
    let tone = |gain: f32| {
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 330.0,
                phase: 0.0,
            },
        );
        node.gain = gain;
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        builder.build().unwrap()
    };
    let (mut controller, mut engine) = create_engine(tone(0.5));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    engine.process_interleaved(&mut output, 2);
    assert!(controller.replace_graph_live(tone(0.3), 1).is_ok());
    assert_no_alloc(|| {
        // Adoption, a full crossfade and the retirement push.
        for _ in 0..8 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert_eq!(controller.collect_retired(), 1);
}

#[test]
fn streamed_arrangement_lane_seek_loop_replacement_and_retirement_do_not_allocate() {
    use daw_engine::media::{AudioAsset, Direction, MediaLoader, MediaTransport};
    use daw_engine::{ClipPlayback, LaneClipPlacement, LaneClipSource, StreamedLaneClip};

    let dir = std::env::temp_dir().join(format!("rusty-rt-arrangement-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("source.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for _ in 0..8000 {
        wav.write_sample(8192_i16).unwrap();
        wav.write_sample(-4096_i16).unwrap();
    }
    wav.finalize().unwrap();

    let mut loader = MediaLoader::new(dir.join("cache"), true).with_resident_threshold(0);
    let asset = loader.load(&path, 48_000).unwrap();
    let AudioAsset::Streamed(asset) = asset.as_ref() else {
        panic!("fixture must stream");
    };
    let transport = MediaTransport::new(48_000);
    let graph = |start, end| {
        let placement = LaneClipPlacement {
            start_frame: 0,
            end_frame: 5_000,
            source_offset_frames: 320,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::new(true, 1.25),
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        };
        let voice = StreamedLaneClip::new(placement, asset, &transport, 0, Some(start)).unwrap();
        let source = Source::prepared_clip_lane(vec![LaneClipSource::Streamed(Box::new(voice))]);
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(1, source))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let mut graph = builder.build().unwrap();
        graph.set_media_underruns(transport.underrun_counter());
        graph.set_live_arrangement_loop(Some((start, end)));
        graph
    };
    let (mut controller, mut engine) = create_engine(graph(512, 896));
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 512,
            end: 896,
            enabled: true,
        })
        .unwrap();
    controller
        .immediate(EngineCommand::Seek { project_frame: 512 })
        .unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    assert_no_alloc(|| {
        for _ in 0..9 {
            engine.process_interleaved(&mut pcm, 2);
        }
    });
    assert!(pcm.iter().any(|&sample| sample != 0.0));
    assert!((512..896).contains(&engine.project_frame()));

    // The test producer intentionally withholds all PCM. The same episode
    // path used by a streamed clip publishes DISK once with no RT allocation.
    let (_voice_control, mut starved, _producer) =
        transport.create_idle_voice(asset, 0, Direction::Forward);
    let mut missing = [daw_engine::StereoFrame::ZERO; 16];
    assert_no_alloc(|| {
        assert!(starved.fill(&mut missing).episode);
        assert!(!starved.fill(&mut missing).episode);
        engine.process_interleaved(&mut pcm, 2);
    });
    assert_eq!(
        controller
            .telemetry()
            .stream_underruns
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );

    assert!(controller.replace_graph_live(graph(1024, 1408), 1).is_ok());
    assert_no_alloc(|| {
        for _ in 0..12 {
            engine.process_interleaved(&mut pcm, 2);
        }
    });
    assert_eq!(controller.collect_retired(), 1);
    assert!((1024..1408).contains(&engine.project_frame()));
    assert!(pcm.iter().any(|&sample| sample != 0.0));
    assert_eq!(
        controller
            .telemetry()
            .stream_underruns
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    drop((controller, engine, transport));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn streamed_session_launch_switch_stop_relaunch_and_graph_swap_do_not_allocate() {
    use daw_core::{AudioClip, Clip, ClipKind, MusicalTime, TempoMap};
    use daw_engine::media::{AudioAsset, MediaLoader, MediaTransport};
    use daw_engine::session::{
        SessionClock, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    use daw_engine::{ClipPlayback, LaneClipPlacement};
    use std::sync::Arc;

    let dir = std::env::temp_dir().join(format!("rusty-rt-session-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("source.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for frame in 0..8000 {
        let value = if frame < 1000 { 8192_i16 } else { -4096_i16 };
        wav.write_sample(value).unwrap();
        wav.write_sample(value).unwrap();
    }
    wav.finalize().unwrap();
    let mut loader = MediaLoader::new(dir.join("cache"), true).with_resident_threshold(0);
    let asset = loader.load(&path, 48_000).unwrap();
    let AudioAsset::Streamed(asset) = asset.as_ref() else {
        panic!("fixture must stream")
    };
    let transport = MediaTransport::new(48_000);
    let graph = || {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = [(1, 0), (2, 2000)]
            .into_iter()
            .map(|(id, offset)| {
                let clip = Clip {
                    id,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(24),
                    kind: ClipKind::Audio(AudioClip::new(path.clone())),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                };
                SessionVoice::new(&clip)
                    .with_streamed_audio(
                        asset,
                        &transport,
                        LaneClipPlacement {
                            start_frame: 0,
                            end_frame: 600,
                            source_offset_frames: offset,
                            gain: 1.0,
                            fade_in_frames: 32,
                            fade_out_frames: 32,
                            play: ClipPlayback::new(id == 2, 1.0),
                            crossfade_frames: 0,
                            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
                        },
                    )
                    .unwrap()
            })
            .collect();
        let mut lane = NodeSpec::audio(1, Source::Silence);
        lane.session = Some(SessionLane::new(clock, 0, voices, None));
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(lane).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        builder.build().unwrap()
    };
    let (mut control, mut engine) = create_engine(graph());
    control.immediate(EngineCommand::Play).unwrap();
    let launch = |control: &mut daw_engine::Controller, action| {
        let mut launch = SessionLaunch::new(1);
        launch.tracks[0] = action;
        control.launch_session(launch).unwrap();
    };
    let mut output = [0.0_f32; 256];
    let mut render = || {
        assert_no_alloc(|| {
            for _ in 0..8 {
                engine.process_interleaved(&mut output, 2);
            }
        });
        output
    };
    launch(&mut control, TrackLaunch::Clip(1));
    assert!(render().iter().any(|sample| *sample > 0.1));
    assert!(control.replace_graph_live(graph(), 1).is_ok());
    assert!(render().iter().any(|sample| *sample > 0.1));
    assert_eq!(control.collect_retired(), 1);
    launch(&mut control, TrackLaunch::Clip(2));
    assert!(render().iter().any(|sample| *sample < -0.05));
    launch(&mut control, TrackLaunch::Stop);
    assert!(render().iter().all(|sample| *sample == 0.0));
    launch(&mut control, TrackLaunch::Clip(1));
    assert!(render().iter().any(|sample| *sample > 0.1));
    drop((control, engine, transport));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn live_plugin_adoption_swap_fade_and_retirement_do_not_allocate() {
    use daw_engine::AudioGraph;
    use daw_engine::live_plugin::{LivePluginWorker, live_plugin_pair};

    // The running worker's bridge half stays with the test; the engine only
    // ever moves the callback half between graphs.
    let plugin_graph = |key: u64, keep_worker: bool| -> (AudioGraph, Option<LivePluginWorker>) {
        let (mut effect, worker) = live_plugin_pair();
        effect.set_runtime_key(key);
        let keep = keep_worker.then_some(worker);
        let mut node = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 330.0,
                phase: 0.0,
            },
        );
        node.effects.add_live(effect);
        node.latency_samples = daw_engine::live_plugin::LIVE_DELAY;
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        (builder.build().unwrap(), keep)
    };
    let (running, worker) = plugin_graph(55, true);
    let mut worker = worker.unwrap();
    let (mut controller, mut engine) = create_engine(running);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    engine.process_interleaved(&mut output, 2);
    let (replacement, _placeholder_worker) = plugin_graph(55, false);
    assert!(controller.replace_graph_live(replacement, 1).is_ok());
    assert_no_alloc(|| {
        // Adoption swaps the running effect into the new graph, the fade
        // runs, and the retired box leaves through the ring.
        for _ in 0..8 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(
        !worker.stopped(),
        "the adopted worker's bridge survives the swap"
    );
    assert_eq!(controller.collect_retired(), 1);
    engine.process_interleaved(&mut output, 2);
    assert!(
        !worker.stopped(),
        "the worker keeps serving the adopted effect"
    );
    // The block queue must still flow through the adopted pair.
    let mut blocks = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while blocks == 0 && std::time::Instant::now() < deadline {
        while let Some(mut block) = worker.recv() {
            for frame in &mut block.frames {
                frame.left *= 2.0;
                frame.right *= 2.0;
            }
            assert!(worker.send(block));
            blocks += 1;
        }
        std::thread::yield_now();
    }
    assert!(blocks > 0, "the adopted worker still receives blocks");
}

#[test]
fn startup_timing_first_and_subsequent_callbacks_do_not_allocate() {
    use daw_engine::driver::StartupTiming;
    use std::time::Duration;

    let timing = StartupTiming::new(1_000);
    let mut first_callback = true;
    assert_eq!(timing.elapsed(), None);
    assert_no_alloc(|| timing.on_callback(&mut first_callback, 1_250));
    assert!(!first_callback);
    assert_eq!(timing.elapsed(), Some(Duration::from_nanos(250)));
    assert_no_alloc(|| {
        for now_ns in 1_251..2_251 {
            timing.on_callback(&mut first_callback, now_ns);
        }
    });
    assert_eq!(timing.elapsed(), Some(Duration::from_nanos(250)));
}

#[test]
fn guarded_callbacks_xrun_accounting_and_the_silent_panic_path_do_not_allocate() {
    use daw_engine::{StreamHealth, XrunDetector};
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let health = StreamHealth::default();
    let mut detector = XrunDetector::default();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        let mut now = 0_u64;
        for step in 0..200_u64 {
            now += if step % 50 == 49 {
                20_000_000
            } else {
                2_666_666
            };
            let missed = detector.on_callback(now, 128, 48_000);
            if missed > 0 {
                health
                    .xruns
                    .fetch_add(missed, std::sync::atomic::Ordering::Relaxed);
            }
            health.record_cpal_error(&cpal::ErrorKind::Xrun.into());
            health.guarded_process(&mut engine, &mut output, 2);
        }
        // After a panic the guard only writes silence.
        health
            .panicked
            .store(true, std::sync::atomic::Ordering::Relaxed);
        health.guarded_process(&mut engine, &mut output, 2);
    });
    assert!(output.iter().all(|sample| *sample == 0.0));
    assert!(health.xruns.load(std::sync::atomic::Ordering::Relaxed) > 200);
}

#[test]
fn arrangement_sequencer_dispatch_chase_wrap_and_replacement_do_not_allocate() {
    use daw_engine::{ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam};
    let build = |revision: u64, offset: u64| {
        // Over three checkpoints of notes and controller moves, plus a gain
        // curve, so chase replays from a checkpoint and ramps.
        let mut events = Vec::new();
        for i in 0..1_600_u64 {
            let at = offset + i * 300;
            let note = 48 + (i % 24) as u8;
            events.push((
                at,
                EngineCommand::NoteOn {
                    node: 2,
                    note,
                    velocity: 90,
                },
            ));
            events.push((at + 900, EngineCommand::NoteOff { node: 2, note }));
            events.push((
                at + 10,
                EngineCommand::ControlChange {
                    node: 2,
                    channel: 0,
                    controller: 1,
                    value: (i % 128) as u8,
                },
            ));
        }
        let curve = AutomationCurve {
            segments: Vec::new(),
            node: 2,
            param: AutomationParam::Gain,
            points: vec![(0, 1.0), (240_000, 0.2), (480_000, 0.8)],
        };
        ArrangementSequencer::new(&ArrangementSchedule::new(events, vec![curve]))
            .with_revision(revision)
    };
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::master(9));
    builder.route(2, 9, 1.0);
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(build(1, 0));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 100_000,
            end: 104_000,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 512];
    assert_no_alloc(|| {
        for _ in 0..40 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    // Chase from a late checkpoint, then several loop wraps.
    controller.seek_arrangement(99_000, 2).unwrap();
    assert_no_alloc(|| {
        for _ in 0..80 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    // A sequencer-only replacement: release, chase and retirement.
    assert!(controller.replace_sequencer(build(2, 37)).is_ok());
    assert_no_alloc(|| {
        for _ in 0..20 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    controller.collect_retired();
}

#[test]
fn plugin_parameter_automation_lane_plays_chases_and_wraps_without_allocating() {
    use daw_engine::live_plugin::live_plugin_pair;
    use daw_engine::plugin_params::{PluginParamInfo, PluginParamValue, flags};
    use daw_engine::{ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam};
    let (mut bridge, worker) = live_plugin_pair();
    let control = worker.control();
    let parameter = |value| {
        vec![(
            PluginParamInfo {
                id: 0,
                name: "Fixture gain".into(),
                module: String::new(),
                min: 0.0,
                max: 1.0,
                default: 0.5,
                flags: flags::AUTOMATABLE,
                steps: 0,
            },
            PluginParamValue {
                id: 0,
                value,
                text: String::new(),
            },
        )]
    };
    control.load_params(parameter(0.75));
    bridge.set_key(77);
    let mut node = NodeSpec::audio(2, Source::Silence);
    node.effects.add_live(bridge);
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(node).add_node(NodeSpec::master(9));
    builder.route(2, 9, 1.0);
    let mut graph = builder.build().unwrap();
    // Several lanes on one insert: steps, long ramps, more than fit at once.
    let curves = (0..12_u32)
        .map(|param| AutomationCurve {
            segments: vec![
                daw_core::AutomationSegment::Hold,
                daw_core::AutomationSegment::Hold,
                daw_core::AutomationSegment::Curve {
                    bend: 0.5.try_into().unwrap(),
                },
            ],
            node: 2,
            param: AutomationParam::Plugin { insert: 77, param },
            points: vec![
                (0, 0.0),
                (4_000 + u64::from(param), 0.0),
                (4_001 + u64::from(param), 1.0),
                (90_000, 0.3),
            ],
        })
        .collect();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        Vec::new(),
        curves,
    )));
    let (mut controller, mut engine) = create_engine(graph);
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 20_000,
            end: 30_000,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 512];
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    controller.seek_arrangement(25_000, 2).unwrap();
    assert_no_alloc(|| {
        for _ in 0..100 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    control.load_params(parameter(0.3));
    assert!(
        controller
            .replace_sequencer(
                ArrangementSequencer::new(&ArrangementSchedule::default()).with_revision(3),
            )
            .is_ok()
    );
    // The audio thread may acquire the newly published snapshot, release the
    // previous one, and restore the manual value without freeing either list.
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
}

#[test]
fn loop_wrap_crossfade_on_clip_lanes_does_not_allocate() {
    let wave: std::sync::Arc<[StereoFrame]> = (0..8_000)
        .map(|i| StereoFrame {
            left: (i as f32 * 0.01).sin(),
            right: (i as f32 * 0.013).sin(),
        })
        .collect();
    let clips = (0..4)
        .map(|i| LaneClip {
            frames: wave.clone(),
            start_frame: i * 2_000,
            end_frame: i * 2_000 + 3_000,
            source_offset_frames: 0,
            gain: 0.5,
            fade_in_frames: 32,
            fade_out_frames: 32,
            play: daw_engine::ClipPlayback::NORMAL,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        })
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, Source::clip_lane(clips)))
        .add_node(NodeSpec::master(9));
    builder.route(1, 9, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 1_500,
            end: 6_100,
            enabled: true,
        })
        .unwrap();
    controller.seek_arrangement(1_000, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 512];
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    controller
        .immediate(EngineCommand::SetLoopCrossfade { frames: 960 })
        .unwrap();
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut output, 2);
        }
    });
}

#[test]
fn timestamped_live_midi_and_the_live_clock_do_not_allocate() {
    use daw_engine::{TimedLiveMidi, live_plugin::LiveMidiMessage};
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::master(9))
        .route(2, 9, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    let sender = controller.live_midi_sender();
    let telemetry = std::sync::Arc::clone(controller.telemetry());
    let mut output = [0.0_f32; 512];
    let period_ns = 256 * 1_000_000_000 / 48_000;
    for k in 0..200_u64 {
        // The MIDI thread's pushes happen outside the callback.
        for i in 0..4 {
            let message = if (k + i) % 2 == 0 {
                LiveMidiMessage::NoteOn(48 + (i as u8) * 3, 100)
            } else {
                LiveMidiMessage::NoteOff(48 + (i as u8) * 3)
            };
            assert!(sender.send(TimedLiveMidi {
                time_ns: 1_000_000_000 + k * period_ns + i * period_ns / 5,
                node: 2,
                channel: 0,
                message,
                generation: 0,
                delivery_id: 0,
            }));
        }
        let now = 1_000_000_000 + (k + 1) * period_ns + (k % 7) * 50_000;
        assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
    }
    assert!(telemetry.live_clock().is_some());
    assert_eq!(
        telemetry
            .pending_overflows
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

/// Admission, whole-group rejection with fail-closed cleanup across nodes,
/// eviction by a stop and fencing of grouped live MIDI, all in the callback.
#[test]
fn grouped_live_midi_admission_rejection_eviction_and_fences_do_not_allocate() {
    use daw_engine::engine::MAX_PENDING_COMMANDS;
    use daw_engine::{TimedLiveMidi, live_plugin::LiveMidiMessage};
    const BLOCK_NS: u64 = 2_666_667;
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::midi(3))
        .add_node(NodeSpec::master(9))
        .route(2, 9, 1.0)
        .route(3, 9, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    let sender = controller.live_midi_sender();
    let registry = sender.delivery_rejections();
    let mut output = [0.0_f32; 256];
    let mut now = 1_000_000_000_u64;
    // One delivery spanning both nodes, with a release on each.
    let retrigger = |delivery_id, time_ns| {
        [
            (2, LiveMidiMessage::NoteOff(60)),
            (3, LiveMidiMessage::Sustain(0)),
            (3, LiveMidiMessage::PitchBend(8_192)),
            (2, LiveMidiMessage::NoteOn(60, 100)),
        ]
        .map(|(node, message)| TimedLiveMidi {
            time_ns,
            node,
            channel: 0,
            message,
            generation: 0,
            delivery_id,
        })
    };
    let far = now + 100_000_000_000;

    // Admitted: one plays, two wait far in the future.
    for (id, time_ns) in [(1, now), (2, far), (3, far)] {
        assert!(sender.send_group(&retrigger(id, time_ns)));
    }
    for _ in 0..3 {
        assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
        now += BLOCK_NS;
    }
    assert!(output.iter().any(|sample| sample.abs() > 0.01));

    // Fill the store exactly, then lose the last delivery to a stop.
    for _ in 0..MAX_PENDING_COMMANDS - 8 {
        controller
            .schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
    }
    assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
    now += BLOCK_NS;
    controller
        .schedule(ScheduledCommand {
            at_engine_frame: 900_000,
            command: EngineCommand::Stop,
        })
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
    now += BLOCK_NS;
    // Its releases fail closed on both nodes, taking delivery 2 along.
    for (id, rejected) in [(1, false), (2, true), (3, true)] {
        assert_eq!(registry.is_rejected(id), rejected, "delivery {id}");
    }

    // Seven slots are free: one delivery fits, the next is rejected whole and
    // discards the first with it.
    for id in [4, 5] {
        assert!(sender.send_group(&retrigger(id, far)));
    }
    assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
    now += BLOCK_NS;
    assert!(registry.is_rejected(4) && registry.is_rejected(5));

    // Fenced both in the pending store and in the ring.
    assert!(sender.send_group(&retrigger(6, far)));
    assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
    now += BLOCK_NS;
    assert!(!registry.is_rejected(6));
    assert!(sender.send_group(&retrigger(7, now)));
    controller.recovery_barrier(1).unwrap();
    assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, now));
    assert!(registry.is_rejected(6) && registry.is_rejected(7));
}

#[test]
fn gain_and_pan_ramps_on_64_nodes_render_in_blocks_on_workers_without_allocation() {
    let mut builder = GraphBuilder::new(48_000);
    for id in 1..=64_u32 {
        builder
            .add_node(NodeSpec::audio(
                id,
                Source::Tone {
                    frequency_hz: 50.0 * id as f32,
                    phase: 0.0,
                },
            ))
            .route(id, 99, 0.05);
    }
    builder.add_node(NodeSpec::master(99));
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    engine.set_render_pool(daw_engine::parallel::RenderPool::start(3, false));
    controller.immediate(EngineCommand::Play).unwrap();
    for id in 1..=64_u32 {
        let command = if id % 2 == 0 {
            EngineCommand::RampGain {
                node: id,
                target_gain: 0.2,
                duration_frames: 5_000,
            }
        } else {
            EngineCommand::RampPan {
                node: id,
                target_pan: -0.5,
                duration_frames: 300,
            }
        };
        controller.immediate(command).unwrap();
    }
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for _ in 0..64 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(output.iter().any(|sample| *sample != 0.0));
}

#[test]
fn track_input_capture_arm_write_stop_and_retire_are_allocation_free() {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::returns(2))
        .add_node(NodeSpec::master(3));
    builder.route_pre_fx(1, 2).route(1, 3, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    let (take, mut captured, status) = daw_engine::track_capture::TrackCapture::new(2, false, 1024);
    controller.start_track_capture(take).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 514];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    status.stop();
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert!(status.producer_stopped());
    assert_eq!(status.frames(), 257);
    assert_eq!(status.first_frame(), Some(0));
    assert_eq!((0..257).filter(|_| captured.pop().is_ok()).count(), 257);
}

#[test]
fn dense_midi_fx_chain_processes_without_audio_thread_allocation() {
    use daw_core::{MidiEffect, MidiEffectKind};
    let effects = MidiEffectKind::ALL
        .iter()
        .copied()
        .map(MidiEffect::new)
        .collect::<Vec<_>>();
    let mut chain = MidiFxChain::from_effects_with_clock(&effects, 0x15, 48_000, 120.0);
    let mut output = MidiFxEventBuffer::default();
    assert_no_alloc(|| {
        for frame in 0..10_000_u64 {
            output.clear();
            if frame % 2 == 0 {
                chain.input(
                    frame,
                    0,
                    daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100),
                    &mut output,
                );
            } else {
                chain.input(
                    frame,
                    0,
                    daw_engine::live_plugin::LiveMidiMessage::NoteOff(60),
                    &mut output,
                );
            }
            chain.process_frame(frame, &mut output);
        }
    });
}

#[test]
fn retrospective_midi_feed_leaves_the_audio_callback_allocation_free() {
    use daw_engine::midi_capture::{CapturePosition, CapturedMidi, MidiCaptureHistory};
    use daw_engine::{TimedLiveMidi, live_plugin::LiveMidiMessage};
    use std::sync::Arc;

    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::midi(2))
        .add_node(NodeSpec::master(9))
        .route(2, 9, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let sender = controller.live_midi_sender();
    let mut history = MidiCaptureHistory::default();
    let targets: Arc<[u32]> = Arc::from([2]);
    let mut output = [0.0; 480];
    for block in 0..200 {
        let time_ns = 1_000_000_000 + block * 5_000_000;
        assert_no_alloc(|| engine.process_interleaved_at(&mut output, 2, time_ns));
        // These are the operations performed on the hardware MIDI thread.
        let time_ns = time_ns + 1_000_000;
        let message = if block % 2 == 0 {
            LiveMidiMessage::NoteOn(60, 98)
        } else {
            LiveMidiMessage::NoteOff(60)
        };
        assert!(sender.send(TimedLiveMidi {
            time_ns,
            node: 2,
            channel: 0,
            message,
            generation: 0,
            delivery_id: 0,
        }));
        let clock = sender.clock_snapshot().unwrap();
        history.push(
            CapturedMidi {
                time_ns,
                channel: 0,
                message,
                position: CapturePosition::Playing {
                    frame: clock.project_frame_at(time_ns),
                    sample_rate: 48_000,
                    seek_revision: 0,
                    clock_origin: 0,
                },
                port: Arc::from("Test"),
                effective_channel: None,
                sequence: 0,
                restore: false,
                delivery_id: 0,
            },
            Arc::clone(&targets),
        );
    }
    assert_eq!(history.for_node(2, 2_000_000_000).len(), 200);
}

#[test]
fn count_in_transition_and_punch_bounds_do_not_allocate() {
    use daw_engine::engine::CountIn;
    use daw_engine::track_capture::TrackCapture;

    // Pending commands are stored inline on the engine. A larger count-in
    // payload overflowed the normal UI test thread's stack.
    assert!(std::mem::size_of::<EngineCommand>() <= 32);

    let mut builder = GraphBuilder::new(48_000);
    let source = (0..64)
        .map(|n| StereoFrame {
            left: n as f32 / 64.0,
            right: 0.0,
        })
        .collect::<Vec<_>>();
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: source.into(),
                start_frame: 0,
            },
        ))
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    let (mut capture, mut reader, status) = TrackCapture::new(9, true, 16);
    capture.set_range(8, Some(13));
    assert!(control.start_track_capture(capture).is_ok());
    control
        .immediate(EngineCommand::BeginRecording {
            start_frame: 8,
            count_in: Some(CountIn {
                frames_per_beat: 5.0,
                beats_per_bar: 4,
                bars: 1,
                metronome_node: 0,
                gain: 0.5,
                playback_click: false,
            }),
        })
        .unwrap();
    // The 12-frame virtual lead-in ends inside the second callback, and the
    // punch-in and punch-out both end inside later callback blocks.
    let mut output = [0.0; 14];
    assert_no_alloc(|| {
        for block in 0..6 {
            engine.process_interleaved_at(&mut output, 2, 1_000_000_000 + block * 145_833);
        }
    });
    assert_eq!(status.first_frame(), Some(8));
    assert!(status.producer_stopped());
    let selected = std::iter::from_fn(|| reader.pop().ok())
        .map(|frame| frame.left)
        .collect::<Vec<_>>();
    assert_eq!(
        selected,
        [
            8.0 / 64.0,
            9.0 / 64.0,
            10.0 / 64.0,
            11.0 / 64.0,
            12.0 / 64.0
        ]
    );
    assert_eq!(
        control
            .telemetry()
            .recording_start
            .load(std::sync::atomic::Ordering::Acquire),
        21
    );
    assert_eq!(engine.project_frame(), 30);
}

#[test]
fn dynamic_latency_propagates_through_serial_inserts_without_allocating() {
    for swap_frame in [2496, 2592] {
        assert_serial_insert_latency_through_live_swap(swap_frame);
    }
}

fn assert_serial_insert_latency_through_live_swap(swap_frame: usize) {
    use daw_engine::live_plugin::{LIVE_DELAY, PluginTiming, live_plugin_pair};

    let (mut a, mut worker_a) = live_plugin_pair();
    let (mut b, mut worker_b) = live_plugin_pair();
    a.set_runtime_key(10);
    b.set_runtime_key(20);
    let impulse = |left, right| {
        let mut frames = vec![StereoFrame::ZERO; 4096];
        frames[1900] = StereoFrame { left, right };
        Source::Samples {
            frames: frames.into(),
            start_frame: 0,
        }
    };
    let graph = |a, b, delta, add_track| {
        let mut wet = NodeSpec::audio(1, impulse(0.125, 0.0));
        wet.latency_samples = 2 * LIVE_DELAY + delta;
        wet.effects.add_live(a);
        wet.effects.add_live(b);
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(wet)
            .add_node(NodeSpec::audio(2, impulse(0.0, 0.125)))
            .add_node(NodeSpec::master(3))
            .route(1, 3, 1.0)
            .route(2, 3, 1.0);
        if add_track {
            builder
                .add_node(NodeSpec::audio(4, Source::Silence))
                .route(4, 3, 0.0);
        }
        builder.build().unwrap()
    };
    let (mut controller, mut engine) = create_engine(graph(a, b, 0, false));
    let (mut a, placeholder_a) = live_plugin_pair();
    let (mut b, _placeholder_b) = live_plugin_pair();
    a.set_runtime_key(10);
    b.set_runtime_key(20);
    placeholder_a.control().set_reported_latency(256, 0);
    let mut replacement = Some(graph(a, b, 256, true));
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 8192];
    let mut history = [StereoFrame::ZERO; 256];
    let mut position = 0;
    {
        for (i, callback) in output.chunks_mut(192).enumerate() {
            if i * 96 == swap_frame {
                assert!(
                    controller
                        .replace_graph_live(replacement.take().unwrap(), 1)
                        .is_ok()
                );
            }
            assert_no_alloc(|| engine.process_interleaved(callback, 2));
            while let Some(mut block) = worker_a.recv() {
                let latency = if position >= 2048 { 256 } else { 0 };
                block.timing = Some(PluginTiming { latency, tail: 0 });
                for frame in &mut block.frames {
                    let old = std::mem::replace(&mut history[position % 256], *frame);
                    if latency != 0 {
                        *frame = old;
                    }
                    position += 1;
                }
                assert!(worker_a.send(block));
            }
            while let Some(block) = worker_b.recv() {
                assert!(worker_b.send(block));
            }
        }
    }
    let nonzero: Vec<_> = output
        .chunks_exact(2)
        .enumerate()
        .filter(|(_, frame)| frame[0] != 0.0 || frame[1] != 0.0)
        .map(|(index, frame)| (index, frame[0], frame[1]))
        .collect();
    // Increasing latency can replay an interval; both paths agree throughout.
    assert_eq!(nonzero, [(2924, 0.125, 0.125), (3180, 0.125, 0.125)]);
    assert_eq!(worker_a.missed_blocks() + worker_b.missed_blocks(), 0);
    assert_eq!(engine.project_frame(), 4096);
    assert!(engine.playing());
}

#[test]
fn live_session_take_begin_cancel_replacement_and_retirement_do_not_allocate() {
    use daw_engine::engine::CountIn;
    use daw_engine::track_capture::TrackCapture;

    assert!(std::mem::size_of::<EngineCommand>() <= 32);
    let mut builder = GraphBuilder::new(1_000);
    let mut click = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 123.0,
            phase: 0.0,
        },
    );
    click.gain = 0.25;
    builder
        .add_node(click)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 257 * 2];
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));

    let (mut first, first_frames, first_status) = TrackCapture::new(9, true, 512);
    first.set_range(800, Some(820));
    control
        .begin_track_capture(
            first,
            1,
            800,
            Some(CountIn {
                frames_per_beat: 25.0,
                beats_per_bar: 4,
                bars: 1,
                metronome_node: 1,
                gain: 0.25,
                playback_click: true,
            }),
        )
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert_eq!(engine.project_frame(), 514);
    assert_eq!(
        engine.graph().gain_of(1),
        Some(0.25),
        "the ordinary click stays on before count-in"
    );
    assert_eq!(first_frames.slots(), 0);
    // 771 frames is inside the 100-frame count-in ending at 800: this block
    // runs `mix_count_in`'s click generation, not just its early return.
    let remaining = control
        .telemetry()
        .count_in_remaining
        .load(std::sync::atomic::Ordering::Acquire);
    assert!(remaining >= 100, "count-in not started yet: {remaining}");
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    let remaining = control
        .telemetry()
        .count_in_remaining
        .load(std::sync::atomic::Ordering::Acquire);
    assert!(
        (1..100).contains(&remaining),
        "the click path did not run: {remaining}"
    );

    first_status.stop();
    control
        .immediate(EngineCommand::CancelSessionRecording { ticket: 1 })
        .unwrap();
    let (mut second, mut second_frames, second_status) = TrackCapture::new(9, true, 512);
    second.set_range(900, Some(920));
    control.begin_track_capture(second, 2, 900, None).unwrap();
    assert_no_alloc(|| {
        for _ in 0..3 {
            engine.process_interleaved(&mut output, 2);
        }
    });
    assert!(first_status.producer_stopped());
    assert_eq!(second_status.first_frame(), Some(900));
    assert!(second_status.producer_stopped());
    assert_eq!(second_frames.slots(), 20);
    assert!(second_frames.pop().unwrap().left.abs() > 0.0001);
}

/// A warped (time-stretched, pitch-shifted) clip renders on a worker thread; the
/// callback only reads its ring. Playing and seeking must not allocate in the
/// callback, and audio must arrive after the start and after each seek. Loop
/// wrap is not exercised here.
#[test]
fn warped_clip_play_and_seek_do_not_allocate_in_the_callback() {
    use daw_engine::{ClipPlayback, LaneClipPlacement, WarpMode, WarpParams, WarpedLaneClip};
    let source: std::sync::Arc<[StereoFrame]> = (0..60_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    let placement = LaneClipPlacement {
        start_frame: 0,
        end_frame: 30_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        play: ClipPlayback::NORMAL,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    };
    let voice = WarpedLaneClip::new(
        placement,
        source,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 4.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        },
        WarpMode::Realtime,
        0,
    )
    .unwrap();
    warped_voice_plays_and_seeks_without_allocating(voice);
}

/// A rewind to before a warped clip restarts its voice from the callback while
/// the playhead approaches. That must not allocate either.
#[test]
fn rewinding_before_a_warped_clip_does_not_allocate_in_the_callback() {
    use daw_engine::{ClipPlayback, LaneClipPlacement, WarpMode, WarpParams, WarpedLaneClip};
    let source: std::sync::Arc<[StereoFrame]> = (0..60_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    let start = 20_000_u64;
    let voice = WarpedLaneClip::new(
        LaneClipPlacement {
            start_frame: start,
            end_frame: start + 30_000,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        },
        source,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 4.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        },
        WarpMode::Realtime,
        0,
    )
    .unwrap();
    let underruns = voice.underrun_counter();
    let lane =
        Source::prepared_clip_lane(vec![daw_engine::LaneClipSource::Warped(Box::new(voice))]);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, lane))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    let mut pcm = [0.0; 256];
    // First pass: into the clip, so the voice is left past its start.
    controller
        .immediate(EngineCommand::Seek {
            project_frame: start,
        })
        .unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    for _ in 0..20 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    }
    // Rewind: 10 112 frames before the clip, in blocks of 128.
    controller
        .immediate(EngineCommand::Seek {
            project_frame: start - 79 * 128,
        })
        .unwrap();
    for _ in 0..79 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    let before = underruns.load(std::sync::atomic::Ordering::Relaxed);
    for _ in 0..8 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    }
    assert_eq!(
        underruns.load(std::sync::atomic::Ordering::Relaxed),
        before,
        "the clip's first frames were silent after a rewind"
    );
    assert!(pcm.iter().any(|sample| sample.abs() > 0.01));
}

/// The same play and seek check for a warp voice that reads a streamed media
/// cache: its disk reads run on the warp worker, never in the callback.
#[test]
fn streamed_warped_clip_play_and_seek_do_not_allocate_in_the_callback() {
    use daw_engine::{
        ClipPlayback, LaneClipPlacement, WarpMapPoint, WarpMode, WarpParams, WarpPlaybackMap,
        WarpedLaneClip,
        media::{AudioAsset, MediaLoader},
    };
    let dir = std::env::temp_dir().join(format!("rusty-rt-warp-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("source.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..120_000 {
        let v = ((std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 12_000.0) as i16;
        wav.write_sample(v).unwrap();
        wav.write_sample(v).unwrap();
    }
    wav.finalize().unwrap();
    let mut loader = MediaLoader::new(dir.join("cache"), true).with_resident_threshold(0);
    let asset = loader.load(&path, 48_000).unwrap();
    let AudioAsset::Streamed(asset) = asset.as_ref() else {
        panic!("expected a streamed asset");
    };
    let placement = LaneClipPlacement {
        start_frame: 0,
        end_frame: 30_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        play: ClipPlayback::NORMAL,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    };
    let map = WarpPlaybackMap::new(vec![
        WarpMapPoint {
            output_frame: 0,
            source_frame: 0,
        },
        WarpMapPoint {
            output_frame: 12_000,
            source_frame: 30_000,
        },
        WarpMapPoint {
            output_frame: 30_000,
            source_frame: 54_000,
        },
    ])
    .unwrap();
    let voice = WarpedLaneClip::new_streamed(
        placement,
        asset,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 4.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        },
        WarpMode::Realtime,
        0,
        Some(std::sync::Arc::new(map)),
    )
    .unwrap();
    warped_voice_plays_and_seeks_without_allocating(voice);
    let _ = std::fs::remove_dir_all(dir);
}

fn warped_voice_plays_and_seeks_without_allocating(voice: daw_engine::WarpedLaneClip) {
    let source =
        Source::prepared_clip_lane(vec![daw_engine::LaneClipSource::Warped(Box::new(voice))]);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, source))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    // Each phase runs the callback without allocation until audio arrives, with
    // a generous deadline so a slow CI runner cannot fail a correct worker.
    let mut until_audible = |engine: &mut daw_engine::RenderEngine, phase: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut heard = false;
        while !heard && std::time::Instant::now() < deadline {
            assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
            heard = pcm.iter().any(|sample| sample.abs() > 0.01);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(
            heard,
            "{phase}: the worker's audio never reached the callback"
        );
    };
    until_audible(&mut engine, "after start");
    controller
        .immediate(EngineCommand::Seek {
            project_frame: 12_000,
        })
        .unwrap();
    until_audible(&mut engine, "after seek to 12000");
    controller
        .immediate(EngineCommand::Seek { project_frame: 200 })
        .unwrap();
    until_audible(&mut engine, "after seek to 200");
}

/// A Beats clip (transient slices at original speed) renders in the callback
/// from a slice table prepared before publication. Play, seek and an
/// Arrangement loop wrap must not allocate, and audio is heard at once after
/// a seek: Beats needs no worker or pre-roll.
#[test]
fn beats_clip_play_seek_and_loop_do_not_allocate_in_the_callback() {
    use daw_engine::{BeatsLaneClip, ClipPlayback, LaneClipPlacement, LaneClipSource};
    let source: std::sync::Arc<[StereoFrame]> = (0..96_000_u32)
        .map(|i| {
            let age = (i % 12_000) as f32 / 48_000.0;
            let v = 0.05 * (std::f32::consts::TAU * 110.0 * i as f32 / 48_000.0).sin()
                + 0.7 * (std::f32::consts::TAU * 1_500.0 * age).sin() * (-age * 200.0).exp();
            StereoFrame { left: v, right: v }
        })
        .collect();
    let placement = LaneClipPlacement {
        start_frame: 0,
        end_frame: 120_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        play: ClipPlayback::NORMAL,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    };
    let voice = BeatsLaneClip::new(placement, source, 48_000, 0.75, None).unwrap();
    assert!(voice.slices().len() >= 7);
    let source = Source::prepared_clip_lane(vec![LaneClipSource::Beats(Box::new(voice))]);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, source))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0_f32; 256];
    let mut heard = |engine: &mut daw_engine::RenderEngine, phase: &str| {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        assert!(
            pcm.iter().any(|sample| sample.abs() > 0.01),
            "{phase}: no Beats audio in the first callback"
        );
    };
    heard(&mut engine, "after start");
    controller
        .immediate(EngineCommand::Seek {
            project_frame: 40_000,
        })
        .unwrap();
    heard(&mut engine, "after seek to 40000");
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 16_000,
            end: 20_000,
            enabled: true,
        })
        .unwrap();
    controller
        .immediate(EngineCommand::Seek {
            project_frame: 16_000,
        })
        .unwrap();
    assert_no_alloc(|| {
        for _ in 0..200 {
            engine.process_interleaved(&mut pcm, 2);
        }
    });
    assert!(pcm.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn spatial_convolution_fdn_spectrum_and_tuner_remain_allocation_free_through_a_live_swap() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;
    let rate = 48_000;
    let mut effects = [
        BuiltinEffect::new(BuiltinEffectKind::Convolution),
        BuiltinEffect::new(BuiltinEffectKind::PlateHall),
        BuiltinEffect::new(BuiltinEffectKind::Spectrum),
        BuiltinEffect::new(BuiltinEffectKind::Tuner),
    ];
    effects[0].spatial.predelay_ms = 25.5;
    let samples: std::sync::Arc<[_]> = (0..4096)
        .map(|frame| {
            let tone = (frame as f32 * std::f32::consts::TAU * 440.0 / rate as f32).sin() * 0.4;
            StereoFrame {
                left: tone,
                right: -tone * 0.5,
            }
        })
        .collect();
    let graph = || {
        let mut builder = GraphBuilder::new(rate);
        let mut node = NodeSpec::audio(
            1,
            Source::Samples {
                frames: std::sync::Arc::clone(&samples),
                start_frame: 0,
            },
        );
        node.effects = EffectRack::prepare(&effects, rate);
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let graph = builder.build().unwrap();
        assert_eq!(graph.node_output_latency(2), Some(0));
        graph
    };
    let mut first = graph();
    let mut readers = first.take_analysis_readers();
    assert_eq!(readers.len(), 2);
    for (_, _, reader) in &mut readers {
        reader.set_active(true);
    }
    let (mut control, mut engine) = create_engine(first);
    let (mut expected_control, mut expected_engine) = create_engine(graph());
    control.immediate(EngineCommand::Play).unwrap();
    expected_control.immediate(EngineCommand::Play).unwrap();
    let mut before = [0.0; 574];
    let mut expected = [0.0; 574];
    for _ in 0..15 {
        assert_no_alloc(|| engine.process_interleaved(&mut before, 2));
        expected_engine.process_interleaved(&mut expected, 2);
        assert_eq!(before, expected);
    }
    let mut candidate = graph();
    let mut next_readers = candidate.take_analysis_readers();
    for (_, _, reader) in &mut next_readers {
        reader.set_active(true);
    }
    assert!(control.replace_graph_live(candidate, 1).is_ok());
    let mut block = [0.0; 64];
    let mut expected = [0.0; 64];
    assert_no_alloc(|| {
        for _ in 0..240 {
            engine.process_interleaved(&mut block, 2);
            expected_engine.process_interleaved(&mut expected, 2);
            assert_eq!(
                block, expected,
                "compatible effect state should survive the fade"
            );
        }
    });
    assert!(control.collect_retired() > 0);
    let (_, _, reader) = &mut next_readers[0];
    assert!(reader.spectrum(0.0, 0.0, false).is_some());
}

/// Measured product graph workload. Run the release test with --ignored and
/// --nocapture on the reference host. Allocation and PCM assertions are in
/// the focused tests; this reports callback timing without imposing a
/// nondeterministic wall-clock requirement on other CI machines.
#[test]
#[ignore = "opt-in callback timing probe"]
fn spatial_product_graph_callback_cost() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;
    use std::{hint::black_box, time::Instant};

    for rate in [48_000_u32, 96_000, 192_000] {
        for (label, kinds) in [
            ("baseline", &[][..]),
            ("convolution", &[BuiltinEffectKind::Convolution][..]),
            ("plate_hall", &[BuiltinEffectKind::PlateHall][..]),
            ("spectrum", &[BuiltinEffectKind::Spectrum][..]),
            ("tuner", &[BuiltinEffectKind::Tuner][..]),
            (
                "stack",
                &[
                    BuiltinEffectKind::Convolution,
                    BuiltinEffectKind::Convolution,
                    BuiltinEffectKind::PlateHall,
                    BuiltinEffectKind::Spectrum,
                    BuiltinEffectKind::Tuner,
                ][..],
            ),
        ] {
            let specs: Vec<_> = kinds
                .iter()
                .map(|&kind| {
                    let mut device = BuiltinEffect::new(kind);
                    device.spatial.response = daw_core::spatial_fx::ImpulseResponse::Factory(
                        daw_core::spatial_fx::FactoryIr::Hall,
                    );
                    device.spatial.size = 2.0;
                    device
                })
                .collect();
            let make_graph = || {
                let mut builder = GraphBuilder::new(rate);
                let mut node = NodeSpec::audio(
                    1,
                    Source::Tone {
                        frequency_hz: 440.0,
                        phase: 0.0,
                    },
                );
                node.effects = EffectRack::prepare(&specs, rate);
                builder.add_node(node).add_node(NodeSpec::master(2));
                builder.route(1, 2, 1.0);
                builder.build().unwrap()
            };
            let mut graph = make_graph();
            let frames = graph.spatial_workload_frames();
            let mut readers = graph.take_analysis_readers();
            for (_, _, reader) in &mut readers {
                reader.set_active(true);
            }
            let (mut control, mut engine) = create_engine(graph);
            control.immediate(EngineCommand::Play).unwrap();
            let mut buffer = [0.0; 64];
            for index in 0..6500 {
                engine.process_interleaved(&mut buffer, 2);
                if index % 120 == 119 {
                    for (_, _, reader) in &mut readers {
                        black_box(reader.spectrum(0.0, 0.0, false));
                    }
                }
            }
            let callback_ns = 32_000_000_000_u64 / u64::from(rate);
            let mut durations = Vec::with_capacity(2_000);
            for index in 0..2000 {
                let then = Instant::now();
                engine.process_interleaved(&mut buffer, 2);
                durations.push(then.elapsed().as_nanos());
                black_box(&buffer);
                if index % 120 == 119 {
                    for (_, _, reader) in &mut readers {
                        black_box(reader.spectrum(0.0, 0.0, false));
                    }
                }
            }
            durations.sort_unstable();
            let mean = durations.iter().sum::<u128>() as f64 / 2000.0;
            let p99 = durations[1980] as f64;
            let missed = durations
                .iter()
                .filter(|&&time| time > u128::from(callback_ns))
                .count();
            eprintln!(
                "SPATIAL_PRODUCT rate={rate} callback=32 fixture={label} prepared_ir_frames={frames} mean_us={:.2} p99_us={:.2} max_us={:.2} p99_deadline_pct={:.1} missed={missed}/2000",
                mean / 1e3,
                p99 / 1e3,
                durations[1999] as f64 / 1e3,
                100.0 * p99 / callback_ns as f64
            );
        }
    }
}

#[test]
fn linked_and_independent_session_envelopes_use_the_render_clock_without_allocating() {
    use daw_core::{
        AutomationLane, AutomationTarget, Clip, ClipEnvelope, ClipKind, MidiClip, MusicalTime, PPQ,
        TempoMap,
    };
    use daw_engine::session::{
        SessionClock, SessionEnvelope, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    use std::sync::Arc;

    for (length, expected_after_first_clip_wrap) in [
        (None, 0.1_f32),
        (std::num::NonZeroU64::new(3 * PPQ as u64), 0.3),
    ] {
        let map = TempoMap::default();
        let clock = Arc::new(SessionClock::new(&map, 1_000).unwrap());
        let tick = MusicalTime::from_ticks;
        let clip = Clip {
            id: 8,
            start: tick(0),
            duration: tick(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        };
        let mut lane = AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(tick(0), 0.2);
        lane.set_point(tick(PPQ), 0.6);
        let voice = SessionVoice::new(&clip)
            .with_audio(Source::LoopedSamples {
                frames: vec![
                    StereoFrame {
                        left: 0.5,
                        right: 0.5
                    };
                    2_000
                ]
                .into(),
                start_frame: 0,
                loop_frames: 2_000,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                play: daw_engine::ClipPlayback::NORMAL,
            })
            .with_envelopes(vec![SessionEnvelope::new(
                1,
                daw_engine::AutomationParam::Gain,
                ClipEnvelope {
                    lane,
                    loop_ticks: length,
                },
            )]);
        let mut source = NodeSpec::audio(1, Source::Silence);
        source.session = Some(SessionLane::new(clock, 0, vec![voice], Some((8, 0))));
        let mut builder = GraphBuilder::new(1_000);
        builder
            .add_node(source)
            .add_node(NodeSpec::master(9))
            .route(1, 9, 1.0);
        let (mut control, mut engine) = create_engine(builder.build().unwrap());
        control.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 4_520];
        assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
        for (frame, expected) in [
            (250, 0.2),
            (500, 0.3),
            (2_000, expected_after_first_clip_wrap),
        ] {
            assert!(
                (output[2 * frame] - expected).abs() <= 0.00001,
                "envelope {length:?} at {frame}: {}",
                output[2 * frame]
            );
        }
        let mut stop = SessionLaunch::new(0);
        stop.tracks[0] = TrackLaunch::Stop;
        control.launch_session(stop).unwrap();
        let mut tail = [0.0; 512];
        assert_no_alloc(|| engine.process_interleaved(&mut tail, 2));
        assert_eq!(engine.graph().gain_of(1), Some(1.0));
    }
}

#[test]
fn session_mixer_envelope_keeps_mutes_and_manual_values_independent() {
    use daw_core::{
        AutomationLane, AutomationTarget, Clip, ClipEnvelope, ClipKind, MidiClip, MusicalTime, PPQ,
        TempoMap,
    };
    use daw_engine::session::{
        SessionClock, SessionEnvelope, SessionLane, SessionLaunch, SessionVoice, TrackLaunch,
    };
    use std::sync::Arc;

    let clock = Arc::new(SessionClock::new(&TempoMap::default(), 1_000).unwrap());
    let clip = Clip {
        id: 8,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::default()),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    };
    let envelope = |target, value, param| {
        let mut lane = AutomationLane::new(target);
        lane.set_point(MusicalTime::ZERO, value);
        SessionEnvelope::new(
            1,
            param,
            ClipEnvelope {
                lane,
                loop_ticks: None,
            },
        )
    };
    let voice = SessionVoice::new(&clip)
        .with_audio(Source::LoopedSamples {
            frames: vec![
                StereoFrame {
                    left: 0.5,
                    right: 0.5
                };
                500
            ]
            .into(),
            start_frame: 0,
            loop_frames: 500,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: daw_engine::ClipPlayback::NORMAL,
        })
        .with_envelopes(vec![
            envelope(
                AutomationTarget::Volume,
                0.4,
                daw_engine::AutomationParam::Gain,
            ),
            envelope(
                AutomationTarget::Send { return_id: 2 },
                0.5,
                daw_engine::AutomationParam::Send { to: 2 },
            ),
        ]);
    let mut source = NodeSpec::audio(1, Source::Silence);
    source.session = Some(SessionLane::new(clock, 0, vec![voice], Some((8, 0))));
    let mut builder = GraphBuilder::new(1_000);
    builder
        .add_node(source)
        .add_node(NodeSpec::returns(2))
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0)
        .route_pre_fader(1, 2, 0.25)
        .route(2, 9, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    let mut output = [0.0; 257 * 2];
    control.immediate(EngineCommand::Play).unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert!((output[512] - 0.45).abs() < 0.00001);
    control
        .immediate(EngineCommand::SetGain { node: 1, gain: 0.6 })
        .unwrap();
    control
        .immediate(EngineCommand::SetRouteGain {
            from: 1,
            to: 2,
            gain: 0.1,
        })
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert!(
        (output[512] - 0.45).abs() < 0.00001,
        "manual values wait under active envelopes"
    );
    for audible in [false, true] {
        let mut batch = vec![EngineCommand::SetPan { node: 9, pan: 0.0 }; 1024];
        batch.push(EngineCommand::SetSessionFaderAudible { node: 1, audible });
        batch.push(EngineCommand::SetSessionSendAudible {
            from: 1,
            to: 2,
            audible,
        });
        control.update_session_mixer(batch).unwrap();
        assert!(control.update_session_mixer(Vec::new()).is_err());
        assert_no_alloc(|| {
            for _ in 0..3 {
                engine.process_interleaved(&mut output, 2);
            }
        });
        let expected = if audible { 0.45 } else { 0.0 };
        assert!(
            output
                .iter()
                .all(|sample| (*sample - expected).abs() < 0.00001)
        );
    }
    let mut stop = SessionLaunch::new(0);
    stop.tracks[0] = TrackLaunch::Stop;
    control.launch_session(stop).unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut output, 2));
    assert!(
        (output[0] - 0.35 * 127.0 / 128.0).abs() < 0.00001,
        "stop exposes the latest manual 0.6 + 0.1, during the track tail"
    );
}

#[test]
fn recording_session_performance_and_changing_scene_clocks_do_not_allocate() {
    use daw_core::{Clip, ClipKind, MidiClip, MusicalTime, PPQ, Tempo, TempoMap, TimeSignature};
    use daw_engine::session::{
        SessionClock, SessionLane, SessionLaunch, SessionSceneClockUpdate, SessionVoice,
        TrackLaunch,
    };
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    let rate = 1_000;
    let opening = TempoMap::default();
    let clock = Arc::new(SessionClock::new(&opening, rate).unwrap());
    let clip = Clip {
        id: 8,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::default()),
        scale_override: None,
        groove: None,
        color: None,
        session_capture: None,
        envelopes: Vec::new(),
        take_id: None,
    };
    let mut lane = SessionLane::new(clock, 0, vec![SessionVoice::new(&clip)], None);
    let mut trace = lane.enable_performance_trace();
    let mut source = NodeSpec::audio(1, Source::Silence);
    source.session = Some(lane);
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(source)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    let mut graph = builder.build().unwrap();
    let mut mix_trace = graph.enable_session_mix_trace();
    let (mut control, mut renderer) = create_engine(graph);
    let mut out = [0.0; 257 * 2];
    control
        .immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 })
        .unwrap();
    assert_no_alloc(|| renderer.process_interleaved(&mut out, 2));

    let mut map = opening;
    let tick = PPQ;
    map.insert(
        MusicalTime::from_ticks(tick),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    let mut change = SessionLaunch::new(0);
    change.tracks[0] = TrackLaunch::Clip(8);
    let scene = SessionSceneClockUpdate::new(
        1,
        500,
        tick,
        change,
        &map,
        rate,
        TimeSignature::default(),
        &[],
    )
    .unwrap();
    control.schedule_session_scene(scene).unwrap();
    control
        .update_session_mixer(vec![EngineCommand::SetGain { node: 1, gain: 0.3 }])
        .unwrap();
    assert_no_alloc(|| renderer.process_interleaved(&mut out, 2));
    assert_eq!(
        control
            .telemetry()
            .session_scene_applied
            .load(Ordering::Acquire),
        1
    );

    let meter = TimeSignature::new(7, 8).unwrap();
    let meter_only = SessionSceneClockUpdate::for_meter(&map, rate, meter, &[]).unwrap();
    control.schedule_session_scene(meter_only).unwrap();
    control
        .immediate(EngineCommand::EndSessionTrace { ticket: 1 })
        .unwrap();
    assert_no_alloc(|| renderer.process_interleaved(&mut out, 2));
    assert_eq!(
        control
            .telemetry()
            .session_trace_end
            .load(Ordering::Acquire),
        515
    );
    let mut events = Vec::new();
    let mut mix = Vec::new();
    assert!(trace.drain(&mut events, 20));
    assert!(mix_trace.drain(&mut mix, 20));
    assert_eq!(events[1].frame, 500);
    assert!(mix.iter().any(|event| event.frame == 257
        && event.command == EngineCommand::SetGain { node: 1, gain: 0.3 }));
    control
        .immediate(EngineCommand::BeginSessionTrace { ticket: 2 })
        .unwrap();
    assert_no_alloc(|| renderer.process_interleaved(&mut out, 2));
    control.stop_session_capture(2);
    assert_no_alloc(|| renderer.process_interleaved(&mut out, 2));
    assert_eq!(
        control
            .telemetry()
            .session_trace_stop_ack
            .load(Ordering::Acquire),
        2
    );
    assert!(!renderer.playing());
    control.collect_retired();
}

#[test]
fn instrument_rack_fans_out_split_notes_and_releases_without_heap_calls() {
    use daw_core::device_rack::{DeviceRack, RackChain, RackInstrument, RackKind};

    let mut low = RackChain::new(4);
    low.key_zone = Some([0, 60]);
    low.pan = -1.0;
    low.instrument = Some(RackInstrument::Sine);
    let mut high = RackChain::new(5);
    high.key_zone = Some([61, 127]);
    high.pan = 1.0;
    high.instrument = Some(RackInstrument::Sine);
    let rack = DeviceRack {
        uid: 3,
        kind: RackKind::Instrument,
        selector: 0,
        chains: vec![low, high],
        macros: Default::default(),
    };
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::rack_midi(1))
        .add_node(NodeSpec::master(2));
    let prepared = builder
        .add_instrument_rack(
            1,
            &rack,
            &mut |_, id| Ok(NodeSpec::midi(id)),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
    builder.route(prepared.output, 2, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    control
        .immediate(EngineCommand::SetMonitoring(true))
        .unwrap();
    control
        .immediate(EngineCommand::NoteOn {
            node: 1,
            note: 60,
            velocity: 127,
        })
        .unwrap();
    let mut out = [0.0; 128];
    assert_no_alloc(|| engine.process_interleaved(&mut out, 2));
    assert!(out.chunks_exact(2).any(|pair| pair[0] != 0.0));
    assert!(out.chunks_exact(2).all(|pair| pair[1] == 0.0));
    control
        .immediate(EngineCommand::AllNotesOff { node: 1 })
        .unwrap();
    control
        .immediate(EngineCommand::NoteOn {
            node: 1,
            note: 61,
            velocity: 127,
        })
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut out, 2));
    assert!(out.chunks_exact(2).all(|pair| pair[0] == 0.0));
    assert!(out.chunks_exact(2).any(|pair| pair[1] != 0.0));
    control
        .immediate(EngineCommand::NoteOff { node: 1, note: 61 })
        .unwrap();
    assert_no_alloc(|| engine.process_interleaved(&mut out, 2));
    assert_eq!(out, [0.0; 128]);
}

#[test]
fn parallel_rack_macro_callback_matches_export_without_heap_calls() {
    use daw_core::device_rack::{
        DeviceRack, MacroMapping, MacroTarget, RackChain, RackDevice, RackKind,
    };
    use daw_core::{AutomationSegment, BuiltinEffect, BuiltinEffectKind, EffectParam};
    use daw_engine::{
        ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam,
        effects::EffectRack,
    };

    let make_graph = || {
        let signal = StereoFrame {
            left: 0.125,
            right: -0.25,
        };
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: vec![signal; 1_024].into(),
                start_frame: 0,
            },
        ));
        let param = EffectParam::UtilityGain as u16;
        let mut utility = BuiltinEffect::new(BuiltinEffectKind::Utility);
        utility.uid = 6;
        let chain = |uid, name: &str, devices| RackChain {
            uid,
            name: name.into(),
            volume: 0.5,
            pan: 0.0,
            mute: false,
            solo: false,
            selector_zone: None,
            key_zone: None,
            velocity_zone: None,
            instrument: None,
            devices,
        };
        let mut rack = DeviceRack {
            uid: 3,
            kind: RackKind::Audio,
            selector: 0,
            macros: Default::default(),
            chains: vec![
                chain(4, "Dry", Vec::new()),
                chain(5, "Effect", vec![RackDevice::Builtin(Box::new(utility))]),
            ],
        };
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native { uid: 6, param },
            min: 0.8,
            max: 0.4,
        });
        let expanded = builder
            .add_audio_rack(1, 1, &rack, &mut |device, id| {
                let RackDevice::Builtin(effect) = device else {
                    unreachable!()
                };
                let mut node = NodeSpec::returns(id);
                node.effects = EffectRack::prepare(std::slice::from_ref(effect), 48_000);
                Ok(node)
            })
            .unwrap();
        builder
            .add_node(NodeSpec::master(2))
            .route(expanded.output, 2, 1.0);
        let mut graph = builder.build().unwrap();
        let schedule = ArrangementSchedule::new(
            Vec::new(),
            vec![AutomationCurve {
                node: 1,
                param: AutomationParam::NativeEffect {
                    device: rack.uid,
                    param: 0,
                },
                points: vec![(0, 0.1), (270, 0.8), (600, 0.25), (767, 0.9)],
                segments: vec![
                    AutomationSegment::Hold,
                    AutomationSegment::Curve {
                        bend: 0.5.try_into().unwrap(),
                    },
                ],
            }],
        );
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        graph
    };

    let (mut controller, mut engine) = create_engine(make_graph());
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut live = [0.0_f32; 2_048];
    assert_no_alloc(|| {
        for block in live.chunks_mut(146) {
            engine.process_interleaved(block, 2);
        }
    });
    let mut offline = Vec::new();
    daw_engine::render_offline(make_graph(), 1_024, &[], |samples| {
        offline.extend_from_slice(samples);
        Ok::<(), ()>(())
    })
    .unwrap();
    assert_eq!(live.as_slice(), offline);
    assert_ne!(live[0], live[600]);
}

/// Live graph swaps that carry warped voices. Changed keys build a new voice;
/// unchanged keys keep the old one. The old graph retires inside the callback
/// when its fade ends, and that retirement must not deallocate there: this
/// test would fail if the retired graph were dropped in the callback.
#[test]
fn live_swaps_with_looped_warped_voices_retire_without_allocating_in_the_callback() {
    use daw_engine::{
        AudioGraph, ClipPlayback, EngineCommand, LaneClipPlacement, LaneClipSource, WarpMode,
        WarpParams, WarpedLaneClip,
    };
    let source: std::sync::Arc<[StereoFrame]> = (0..60_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    let build = |speed: f64| -> AudioGraph {
        let placement = LaneClipPlacement {
            // Inside the active loop, so graph replacement must carry the
            // loop-entry preparation hint to every newly built voice.
            start_frame: 16_000,
            end_frame: 50_000,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        };
        let voice = WarpedLaneClip::new(
            placement,
            std::sync::Arc::clone(&source),
            48_000,
            WarpParams {
                speed,
                semitones: 0.0,
                seed: 5,
                accurate_pitch: false,
                tonality_hz: 0.0,
            },
            WarpMode::Realtime,
            0,
        )
        .unwrap();
        let lane = Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]);
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(1, lane))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        builder.build().unwrap()
    };
    let (mut controller, mut engine) = create_engine(build(1.0));
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 12_000,
            end: 20_000,
            enabled: true,
        })
        .unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    let mut run = |engine: &mut daw_engine::RenderEngine, blocks: usize| {
        for _ in 0..blocks {
            assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    run(&mut engine, 40);
    // Changed key (1.25, 1.0) and unchanged key (same as the current graph).
    let plan = [1.25, 1.0, 1.0, 1.25, 1.25, 1.0, 1.0, 1.25];
    let mut current = 1.0;
    for (index, &speed) in plan.iter().enumerate() {
        let graph = build(speed);
        let revision = index as u64 + 1;
        assert!(
            controller.replace_graph_live(graph, revision).is_ok(),
            "live swap {index} was refused"
        );
        current = speed;
        // Let the fade finish and the old graph retire in the callback.
        run(&mut engine, 30);
        controller.collect_retired();
    }
    run(&mut engine, 200);
    assert_eq!(current, 1.25);
    assert!(
        controller
            .telemetry()
            .graph_swaps
            .load(std::sync::atomic::Ordering::Relaxed)
            >= plan.len() as u64,
        "the swaps did not take effect"
    );
    assert!(
        controller
            .telemetry()
            .loop_wraps
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0,
        "the active loop did not wrap while warped graphs were swapped"
    );
}

#[test]
fn arrangement_replay_lanes_prepare_launch_stop_and_seek_without_allocating() {
    use daw_core::session_capture::CapturedAudioState;
    use daw_core::{AudioClip, Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, TempoMap};
    use daw_engine::session::{
        SessionClock, SessionLane, SessionReplayCue, SessionTransitionKind, SessionVoice,
    };
    use std::sync::Arc;

    let rate = 48_000;
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), rate).unwrap());
    let audio_voice = |id: u64| {
        let clip = Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip::new("synthetic".into())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        SessionVoice::new(&clip).with_audio(Source::LoopedSamples {
            frames: vec![
                StereoFrame {
                    left: 0.05,
                    right: 0.05
                };
                24_000
            ]
            .into(),
            start_frame: 0,
            loop_frames: 24_000,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 16,
            fade_out_frames: 16,
            play: daw_engine::ClipPlayback::NORMAL,
        })
    };
    let midi_voice = |id: u64| {
        let clip = Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ / 2),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        SessionVoice::new(&clip)
    };
    let state = CapturedAudioState {
        sample_rate: 48_000.try_into().unwrap(),
        position: 100,
        frames_to_wrap: 23_900,
        loop_frames: 24_000.try_into().unwrap(),
        voice_gain: 64,
        track_gate: 100,
        falling: false,
    };
    let cue = |frame, tick, clip: Option<u64>, kind, opening| SessionReplayCue {
        frame,
        tick,
        clip,
        source_clip: clip.unwrap_or(0),
        phase_ticks: 0,
        launch_age_ticks: 0,
        kind,
        opening_audio: opening,
    };
    let make_cues = |first: u64, second: u64, opening| {
        vec![
            cue(0, 0, Some(first), SessionTransitionKind::Initial, opening),
            cue(400, 1, Some(second), SessionTransitionKind::Launch, None),
            cue(900, 2, None, SessionTransitionKind::Stop, None),
        ]
    };
    let audio_lane = SessionLane::new(
        Arc::clone(&clock),
        0,
        vec![audio_voice(8), audio_voice(9)],
        None,
    )
    .with_performance_replay(make_cues(8, 9, Some(state)));
    let midi_lane = SessionLane::new(clock, 0, vec![midi_voice(18), midi_voice(19)], None)
        .with_performance_replay(make_cues(18, 19, None));
    let mut audio = NodeSpec::audio(1, Source::Silence);
    audio.session = Some(audio_lane);
    let mut midi = NodeSpec::midi(3);
    midi.session = Some(midi_lane);
    let mut builder = GraphBuilder::new(rate);
    builder
        .add_node(audio)
        .add_node(midi)
        .add_node(NodeSpec::master(2))
        .route(1, 2, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    let mut out = [0.0f32; 128 * 2];
    let mut peak = 0.0f32;
    // Initial, Launch and Stop cues all fall inside these 12 blocks.
    assert_no_alloc(|| {
        for _ in 0..12 {
            engine.process_interleaved(&mut out, 2);
            peak = out.iter().fold(peak, |p, s| p.max(s.abs()));
        }
    });
    assert!(peak > 0.001, "replay produced audio");
    // A seek between cues re-prepares the replay (chase) in the callback.
    control
        .immediate(EngineCommand::Seek { project_frame: 450 })
        .unwrap();
    control.immediate(EngineCommand::Play).unwrap();
    let mut after_seek = 0.0f32;
    assert_no_alloc(|| {
        for _ in 0..4 {
            engine.process_interleaved(&mut out, 2);
            after_seek = out.iter().fold(after_seek, |p, s| p.max(s.abs()));
        }
    });
    assert!(after_seek > 0.001, "seeked replay chased the launched clip");
    control
        .immediate(EngineCommand::Seek { project_frame: 0 })
        .unwrap();
    control.immediate(EngineCommand::Play).unwrap();
    assert_no_alloc(|| {
        for _ in 0..12 {
            engine.process_interleaved(&mut out, 2);
        }
    });
}

/// M2 in the callback: a seek to a prepared warped jump target plays from the
/// seam buffer in the very first callback block, and that path must not
/// allocate.
#[test]
fn prepared_warped_jump_plays_at_once_without_allocating_in_the_callback() {
    use daw_engine::{
        ClipPlayback, LaneClipPlacement, LaneClipSource, WarpMode, WarpParams, WarpedLaneClip,
    };
    let source: std::sync::Arc<[StereoFrame]> = (0..60_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    let placement = LaneClipPlacement {
        start_frame: 0,
        end_frame: 30_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        play: ClipPlayback::NORMAL,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    };
    let mut voice = WarpedLaneClip::new(
        placement,
        source,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 0.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        },
        WarpMode::Realtime,
        0,
    )
    .unwrap();
    voice.prepare_jump_to(12_000);
    let source = Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, source))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    // Let the worker prepare the seam buffer and the main ring at the start.
    for _ in 0..200 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    controller
        .immediate(EngineCommand::Seek {
            project_frame: 12_000,
        })
        .unwrap();
    // The first block after the jump is served from the seam buffer, so it is
    // audible without waiting for the main ring to restart.
    assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
    assert!(
        pcm.iter().any(|sample| sample.abs() > 0.01),
        "the first block after the prepared jump is silent"
    );
}

/// Slice 4: a loop-start hint sent during playback (`SetArrangementLoop`) is
/// applied on the command path without allocating, and the next jump to that
/// loop start is audible at once from the prepared seam buffer.
#[test]
fn loop_start_hint_is_applied_in_the_callback_without_allocating() {
    use daw_engine::{
        ClipPlayback, LaneClipPlacement, LaneClipSource, WarpMode, WarpParams, WarpedLaneClip,
    };
    let source: std::sync::Arc<[StereoFrame]> = (0..60_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    let placement = LaneClipPlacement {
        start_frame: 0,
        end_frame: 30_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        play: ClipPlayback::NORMAL,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    };
    let voice = WarpedLaneClip::new(
        placement,
        source,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 0.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 0.0,
        },
        WarpMode::Realtime,
        0,
    )
    .unwrap();
    let source = Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, source))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    for _ in 0..100 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // The hint reaches the voice inside the callback's command handling.
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 12_000,
            end: 20_000,
            enabled: true,
        })
        .unwrap();
    for _ in 0..200 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    controller
        .immediate(EngineCommand::Seek {
            project_frame: 12_000,
        })
        .unwrap();
    let mut audible = false;
    for _ in 0..4 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        audible |= pcm.iter().any(|sample| sample.abs() > 0.01);
    }
    assert!(audible, "the hinted loop start stayed silent");
}

#[test]
fn texture_voice_wraps_a_loop_without_allocating_in_the_callback() {
    use daw_engine::{
        ClipPlayback, LaneClipPlacement, LaneClipSource, WarpMode, WarpParams, WarpedLaneClip,
    };
    let source: std::sync::Arc<[StereoFrame]> = (0..60_000)
        .map(|i| {
            let v = (std::f32::consts::TAU * 330.0 * i as f32 / 48_000.0).sin() * 0.4;
            StereoFrame { left: v, right: v }
        })
        .collect();
    let placement = LaneClipPlacement {
        start_frame: 0,
        end_frame: 30_000,
        source_offset_frames: 0,
        gain: 1.0,
        fade_in_frames: 0,
        fade_out_frames: 0,
        play: ClipPlayback::NORMAL,
        crossfade_frames: 0,
        crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
    };
    let voice = WarpedLaneClip::new(
        placement,
        source,
        48_000,
        WarpParams {
            speed: 1.0,
            semitones: 0.0,
            seed: 5,
            accurate_pitch: false,
            tonality_hz: 1500.0,
        },
        WarpMode::Realtime,
        0,
    )
    .unwrap();
    let source = Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]);
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(1, source))
        .add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 256];
    for _ in 0..100 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // Start inside the loop so it wraps: a wrap needs the frame to land on the end.
    controller
        .immediate(EngineCommand::Seek {
            project_frame: 12_000,
        })
        .unwrap();
    // The hint reaches the voice inside the callback's command handling.
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 12_000,
            end: 20_000,
            enabled: true,
        })
        .unwrap();
    // Poll until the worker has primed the voice (a few ms), with a deadline.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut audible = false;
    while !audible && std::time::Instant::now() < deadline {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        audible = pcm.iter().any(|sample| sample.abs() > 0.01);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(audible, "the textured loop never became audible");
    for _ in 0..800 {
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let wraps = controller
        .telemetry()
        .loop_wraps
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(wraps >= 3, "expected several wraps, saw {wraps}");
}

#[test]
fn external_clock_changes_arrangement_and_session_without_interrupting_a_take() {
    use daw_core::{
        Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, Tempo, TempoMap, TimeSignature,
    };
    use daw_engine::session::{
        SessionClock, SessionLane, SessionLaunch, SessionSceneClockUpdate, SessionVoice,
    };
    use daw_engine::{ArrangementSchedule, ArrangementSequencer};
    use std::sync::{Arc, atomic::Ordering};
    let rate = 48000;
    let opening = TempoMap::default();
    let anchor = MusicalTime::from_ticks(PPQ / 4);
    let at = opening.sample_frame_at(anchor, rate).unwrap();
    let map = daw_engine::midi_clock::followed_map(&opening, anchor, Tempo::from_bpm(90.).unwrap())
        .unwrap();
    assert_eq!(map.sample_frame_at(anchor, rate).unwrap(), at);
    let note_tick = MusicalTime::from_ticks(PPQ);
    let new_on = map.sample_frame_at(note_tick, rate).unwrap();
    let old_on = opening.sample_frame_at(note_tick, rate).unwrap();
    for session in [false, true] {
        let clip = Clip {
            id: 5,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ * 2),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                pitch: 60,
                velocity: 100,
                muted: false,
                start: note_tick,
                duration: MusicalTime::from_ticks(PPQ / 2),
                step: Default::default(),
            }])),
            scale_override: None,
            envelopes: vec![],
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut node = NodeSpec::midi(5);
        if session {
            node.session = Some(SessionLane::new(
                Arc::new(SessionClock::new(&opening, rate).unwrap()),
                0,
                vec![SessionVoice::new(&clip)],
                Some((5, 0)),
            ));
        }
        let mut builder = GraphBuilder::new(rate);
        builder
            .add_node(node)
            .add_node(NodeSpec::master(99))
            .route(5, 99, 1.);
        let mut graph = builder.build().unwrap();
        let schedule = |on, revision| {
            ArrangementSequencer::new(&ArrangementSchedule::new(
                vec![(
                    on,
                    EngineCommand::NoteOn {
                        node: 5,
                        note: 60,
                        velocity: 100,
                    },
                )],
                vec![],
            ))
            .with_revision(revision)
        };
        if !session {
            graph.set_sequencer(schedule(old_on, 1));
        }
        let (mut ui, mut engine) = create_engine(graph);
        let (take, captured, status) =
            daw_engine::track_capture::TrackCapture::new(99, true, (new_on + 1000) as usize);
        ui.start_track_capture(take).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        let update = SessionSceneClockUpdate::new(
            9,
            at,
            anchor.ticks(),
            SessionLaunch::new(0),
            &map,
            rate,
            TimeSignature::default(),
            &[],
        )
        .unwrap()
        .external((!session).then(|| schedule(new_on, 2)));
        let mut pre = [0.; 128];
        engine.process_interleaved(&mut pre, 2);
        ui.schedule_session_scene(update).unwrap();
        let mut pcm = vec![0.; (new_on as usize + 500 - 64) * 2];
        for block in pcm.chunks_mut(2 * 257) {
            assert_no_alloc(|| engine.process_interleaved(block, 2));
        }
        assert!(
            pcm[..(new_on as usize - 64) * 2]
                .iter()
                .all(|x| x.abs() < 1e-6),
            "early note, session={session}"
        );
        assert!(
            pcm[(new_on as usize - 64) * 2..]
                .iter()
                .any(|x| x.abs() > 1e-4),
            "missing note, session={session}"
        );
        assert_eq!(
            ui.telemetry()
                .external_clock_applied
                .load(Ordering::Acquire),
            9
        );
        assert_eq!(status.first_frame(), Some(0));
        assert_eq!(status.frames(), new_on + 500);
        assert_eq!(captured.slots() as u64, new_on + 500);
        assert!(!status.interrupted());
        assert_eq!(engine.project_frame(), new_on + 500);
    }
}

#[test]
fn native_dynamics_sweeps_render_without_allocations() {
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::EffectParams;
    use daw_engine::beat_effects::RackTempo;
    use daw_engine::effects::EffectRack;
    use std::sync::Arc;

    let mut chain = [
        BuiltinEffectKind::Gate,
        BuiltinEffectKind::Transient,
        BuiltinEffectKind::Glue,
        BuiltinEffectKind::Multiband,
        BuiltinEffectKind::DeEss,
    ]
    .map(BuiltinEffect::new);
    chain[0].dynamics.gate_lookahead = 5.;
    chain[0].sidechain = Some(daw_core::SidechainConfig::new(3));
    let params: Vec<Arc<EffectParams>> = chain
        .iter()
        .map(|effect| Arc::new(EffectParams::from_effect(effect)))
        .collect();
    let mut builder = GraphBuilder::new(48_000);
    let mut audio = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 110.0,
            phase: 0.0,
        },
    );
    audio.effects = EffectRack::prepare_shared_with_tempo(
        &chain,
        48_000,
        RackTempo {
            bpm: 92.0,
            quarters_per_bar: 4.0,
        },
        |slot, _| Arc::clone(&params[slot]),
    );
    builder.add_node(audio).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc(|| {
        for block in 0..96 {
            for (bank, effect) in params.iter().zip(&chain) {
                for &(i, _, lo, hi) in daw_core::params::effect_params(effect.kind) {
                    if i != daw_core::EffectParam::GateLookahead as u16 {
                        bank.set(i as usize, lo + (hi - lo) * (block as f32 / 95.));
                    }
                }
            }
            engine.process_interleaved(&mut output, 2);
            assert!(output.iter().all(|v| v.is_finite()));
        }
    });
}

#[test]
fn master_live_worker_adoption_after_latency_change_never_allocates() {
    use daw_engine::live_plugin::{LIVE_DELAY, LivePluginEffect, PluginTiming, live_plugin_pair};
    for rate in [48_000, 96_000] {
        let graph = |mut effect: LivePluginEffect| {
            effect.set_runtime_key(77);
            let mut master = NodeSpec::master(2);
            master.effects.add_live(effect);
            master.latency_samples = LIVE_DELAY;
            let mut builder = GraphBuilder::new(rate);
            builder.add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 220.0,
                    phase: 0.0,
                },
            ));
            builder.add_node(master).route(1, 2, 1.0);
            builder.build().unwrap()
        };
        let (effect, mut worker) = live_plugin_pair();
        let (mut control, mut engine) = create_engine(graph(effect));
        let (placeholder, _unused_worker) = live_plugin_pair();
        let mut next = Some(graph(placeholder));
        control.immediate(EngineCommand::Play).unwrap();
        control
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: 0.0,
                mono: false,
            })
            .unwrap();
        let mut pcm = [0.0_f32; 128];
        let mut processed = 0;
        for callback in 0..100 {
            if callback == 50 {
                assert!(control.replace_graph_live(next.take().unwrap(), 1).is_ok());
            }
            assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
            while let Some(mut block) = worker.recv() {
                block.timing = Some(PluginTiming {
                    latency: 256,
                    tail: 0,
                });
                processed += block.frames.len();
                assert!(worker.send(block));
            }
        }
        assert!(processed >= 2048);
        assert_eq!(worker.missed_blocks(), 0);
    }
}

#[test]
fn master_live_insert_latency_transition_never_allocates() {
    use daw_engine::live_plugin::{LIVE_DELAY, PluginTiming, live_plugin_pair};
    for rate in [44_100, 48_000, 96_000] {
        let (effect, mut worker) = live_plugin_pair();
        let mut master = NodeSpec::master(2);
        master.effects.add_live(effect);
        master.latency_samples = LIVE_DELAY;
        let mut builder = GraphBuilder::new(rate);
        builder.add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        ));
        builder.add_node(master).route(1, 2, 1.0);
        let (mut control, mut engine) = create_engine(builder.build().unwrap());
        control.immediate(EngineCommand::Play).unwrap();
        control
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: 0.0,
                mono: false,
            })
            .unwrap();
        let mut pcm = [0.0_f32; 128];
        let mut frames = 0;
        for _ in 0..100 {
            assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
            while let Some(mut block) = worker.recv() {
                block.timing = Some(PluginTiming {
                    latency: if frames >= 2048 { 256 } else { 0 },
                    tail: 0,
                });
                frames += block.frames.len();
                assert!(worker.send(block));
            }
        }
        assert!(frames >= 2048);
        assert_eq!(worker.missed_blocks(), 0);
    }
}

#[test]
fn master_monitor_before_after_match_mono_and_dry_meters_never_allocate() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    eq.gains_db[0] = 4.0;
    let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.4,
        },
    ));
    let mut master = NodeSpec::master(2);
    master.effects = daw_engine::effects::EffectRack::prepare(&[eq, limiter], 48_000);
    builder.add_node(master);
    builder.route(1, 2, 1.0);
    let (mut control, mut engine) = create_engine(builder.build().unwrap());
    control.immediate(EngineCommand::Play).unwrap();
    control
        .immediate(EngineCommand::SetMasterMonitor {
            before: true,
            gain_db: -6.0,
            mono: true,
        })
        .unwrap();
    let mut small = [0.0_f32; 2];
    let mut block = [0.0_f32; 257 * 2];
    assert_no_alloc(|| {
        for _ in 0..8 {
            engine.process_interleaved(&mut small, 2);
            engine.process_interleaved(&mut block, 2);
        }
    });
    assert!(block.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn monitored_output_true_peak_never_allocates() {
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 12_000.0,
            phase: 0.125,
        },
    ));
    builder.add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let (mut controller, mut engine) = create_engine(builder.build().unwrap());
    controller.immediate(EngineCommand::Play).unwrap();
    controller
        .immediate(EngineCommand::SetMasterMonitor {
            before: true,
            gain_db: -6.0,
            mono: false,
        })
        .unwrap();
    let mut stereo = [0.0_f32; 128 * 2];
    let mut mono = [0.0_f32; 128];
    assert_no_alloc(|| {
        for _ in 0..8 {
            engine.process_interleaved(&mut stereo, 2);
            engine.process_interleaved(&mut mono, 1);
        }
    });
    assert!(stereo.iter().any(|sample| sample.abs() > 0.001));
}

#[test]
fn member_channel_expression_events_never_allocate() {
    use daw_engine::live_plugin::LiveMidiMessage;
    use daw_engine::native::{NativeKind, NativeParamStore, build_native_instrument};
    use daw_engine::{ArrangementSchedule, ArrangementSequencer};
    let mut values = NativeKind::Poly.default_values();
    values[3] = 0.0;
    let mut builder = GraphBuilder::new(48_000);
    let mut node = NodeSpec::midi(1);
    node.source = Source::SoundFont {
        instrument: build_native_instrument(
            NativeKind::Poly,
            48_000,
            NativeParamStore::new(&values),
        ),
    };
    builder.add_node(node).add_node(NodeSpec::master(2));
    builder.route(1, 2, 1.0);
    let live = |channel, message| EngineCommand::LiveMidi {
        node: 1,
        channel,
        message,
    };
    let schedule = ArrangementSchedule::new(
        vec![
            (0, live(1, LiveMidiMessage::NoteOn(60, 100))),
            (0, live(2, LiveMidiMessage::NoteOn(60, 100))),
            (64, live(1, LiveMidiMessage::PitchBend(12_288))),
            (64, live(2, LiveMidiMessage::PitchBend(4096))),
            (64, live(1, LiveMidiMessage::ControlChange(74, 100))),
            (64, live(2, LiveMidiMessage::ControlChange(74, 20))),
            (128, live(1, LiveMidiMessage::PolyPressure(60, 100))),
            (128, live(2, LiveMidiMessage::PolyPressure(60, 30))),
            (192, live(1, LiveMidiMessage::ChannelPressure(80))),
            (192, live(2, LiveMidiMessage::ChannelPressure(20))),
            (512, live(1, LiveMidiMessage::NoteOff(60))),
            (512, live(2, LiveMidiMessage::NoteOff(60))),
        ],
        Vec::new(),
    );
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    let (mut controller, mut engine) = create_engine(graph);
    controller.seek_arrangement(0, 1).unwrap();
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = [0.0_f32; 256];
    let mut peak = 0.0_f32;
    assert_no_alloc(|| {
        for _ in 0..300 {
            engine.process_interleaved(&mut block, 2);
            peak = block
                .iter()
                .fold(peak, |peak, sample| peak.max(sample.abs()));
        }
    });
    assert!(peak > 0.001, "member expression produced audible output");
}

#[test]
fn midi_fx_poly_pressure_mapping_never_allocates() {
    use daw_engine::live_plugin::LiveMidiMessage;
    let mut effect = daw_core::MidiEffect::new(daw_core::MidiEffectKind::Pitch);
    effect.params[0] = 12.0;
    let mut chain = MidiFxChain::from_effects(&[effect], 1);
    let mut out = MidiFxEventBuffer::default();
    assert_no_alloc(|| {
        chain.input(0, 1, LiveMidiMessage::NoteOn(60, 100), &mut out);
        chain.input(1, 1, LiveMidiMessage::PolyPressure(60, 70), &mut out);
        chain.input(2, 1, LiveMidiMessage::PolyPressure(61, 40), &mut out);
        chain.input(3, 1, LiveMidiMessage::NoteOff(60), &mut out);
    });
    assert!(out.as_slice().iter().any(|event| {
        event.channel == 1 && event.message == Some(LiveMidiMessage::PolyPressure(72, 70))
    }));
}

#[test]
fn native_flanger_parallel_compensation_swap_retains_pcm_without_allocating_or_freeing() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;
    use std::sync::Arc;
    for (rate, copies) in [(48_000, 1), (96_000, 1), (48_000, 2), (96_000, 2)] {
        let frames: Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 0.25,
                right: 0.125
            };
            8192
        ]
        .into();
        let graph = |through_zero| {
            let mut builder = GraphBuilder::new(rate);
            let mut affected = NodeSpec::audio(1, Source::Silence);
            let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            flanger.beat.flanger.through_zero = through_zero;
            affected.effects = EffectRack::prepare(&[flanger], rate);
            builder
                .add_node(affected)
                .add_node(NodeSpec::audio(
                    2,
                    Source::Samples {
                        frames: frames.clone(),
                        start_frame: 0,
                    },
                ))
                .add_node(NodeSpec::master(9));
            builder.route(1, 9, 1.0);
            for _ in 0..copies {
                builder.route(2, 9, 1.0 / copies as f32);
            }
            builder.build().unwrap()
        };
        let (mut control, mut engine) = create_engine(graph(false));
        control.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 128 * 2];
        assert_no_alloc(|| {
            for _ in 0..16 {
                engine.process_interleaved(&mut output, 2);
            }
        });
        for (revision, through_zero) in [(1, false), (2, true), (3, false)] {
            let candidate = graph(through_zero);
            assert!(control.replace_graph_live(candidate, revision).is_ok());
            assert_no_alloc(|| {
                for _ in 0..8 {
                    engine.process_interleaved(&mut output, 2);
                    for frame in output.chunks_exact(2) {
                        assert_eq!(frame, [0.25, 0.125]);
                    }
                }
            });
            control.collect_retired();
        }
    }
}

/// A full swap queue hands the compensated graph back; offering the same
/// graph again after the callback has made room must keep the sibling's PCM.
#[test]
fn rejected_flanger_compensation_swap_retries_without_a_gap_or_allocating() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;
    use std::sync::Arc;
    for rate in [48_000, 96_000] {
        let frames: Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 0.25,
                right: 0.125
            };
            16_384
        ]
        .into();
        let graph = |through_zero| {
            let mut builder = GraphBuilder::new(rate);
            let mut affected = NodeSpec::audio(1, Source::Silence);
            let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            flanger.beat.flanger.through_zero = through_zero;
            affected.effects = EffectRack::prepare(&[flanger], rate);
            builder
                .add_node(affected)
                .add_node(NodeSpec::audio(
                    2,
                    Source::Samples {
                        frames: frames.clone(),
                        start_frame: 0,
                    },
                ))
                .add_node(NodeSpec::master(9));
            builder.route(1, 9, 1.0);
            builder.route(2, 9, 1.0);
            builder.build().unwrap()
        };
        let (mut control, mut engine) = create_engine(graph(false));
        control.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 128 * 2];
        let mut run = |engine: &mut daw_engine::RenderEngine, blocks| {
            assert_no_alloc(|| {
                for _ in 0..blocks {
                    engine.process_interleaved(&mut output, 2);
                    for frame in output.chunks_exact(2) {
                        assert_eq!(frame, [0.25, 0.125], "{rate} Hz");
                    }
                }
            });
        };
        run(&mut engine, 16);
        assert!(control.replace_graph_live(graph(true), 1).is_ok());
        assert!(control.replace_graph_live(graph(false), 2).is_ok());
        let Err(rejected) = control.replace_graph_live(graph(true), 3) else {
            panic!("a third waiting graph must be handed back");
        };
        // The first is adopted and still fading; the second waits.
        run(&mut engine, 1);
        assert!(control.replace_graph_live(*rejected, 3).is_ok());
        for _ in 0..4 {
            run(&mut engine, 8);
            control.collect_retired();
        }
        assert!(control.graph_swap_settled());
        assert_eq!(
            control
                .telemetry()
                .graph_swaps
                .load(std::sync::atomic::Ordering::Relaxed),
            3,
            "{rate} Hz"
        );
    }
}

#[test]
fn native_flanger_and_dynamic_worker_latency_adoption_never_allocates() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    use daw_engine::effects::EffectRack;
    use daw_engine::live_plugin::{LIVE_DELAY, LivePluginEffect, PluginTiming, live_plugin_pair};
    use std::{sync::Arc, time::Instant};
    let rate = 96_000;
    let samples: Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.0125,
            right: 0.0125
        };
        48_000
    ]
    .into();
    let graph = |through_zero: bool, mut effect: LivePluginEffect| {
        let mut builder = GraphBuilder::new(rate);
        let mut affected = NodeSpec::audio(1, Source::Silence);
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.beat.flanger.through_zero = through_zero;
        affected.effects = EffectRack::prepare(&[flanger], rate);
        effect.set_runtime_key(77);
        affected.effects.add_live(effect);
        affected.latency_samples = LIVE_DELAY;
        builder.add_node(affected);
        for id in 2..=16 {
            builder.add_node(NodeSpec::audio(
                id,
                Source::Samples {
                    frames: samples.clone(),
                    start_frame: 0,
                },
            ));
            builder.route(id, 17, 1.0);
        }
        builder.add_node(NodeSpec::master(17)).route(1, 17, 1.0);
        builder.build().unwrap()
    };
    let (effect, mut worker) = live_plugin_pair();
    let (mut control, mut engine) = create_engine(graph(false, effect));
    let (placeholder, _unused) = live_plugin_pair();
    let mut next = Some(graph(true, placeholder));
    control.immediate(EngineCommand::Play).unwrap();
    let mut pcm = [0.0; 128 * 2];
    let mut steady = Vec::new();
    let mut adoption = None;
    let mut fade_min = f32::INFINITY;
    let mut settled_min = f32::INFINITY;
    for i in 0..180 {
        if i == 100 {
            assert!(control.replace_graph_live(next.take().unwrap(), 1).is_ok());
        }
        let start = Instant::now();
        assert_no_alloc(|| engine.process_interleaved(&mut pcm, 2));
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        if (80..100).contains(&i) {
            steady.push(ms);
        }
        if i == 100 {
            adoption = Some(ms);
        }
        if (100..102).contains(&i) {
            fade_min = fade_min.min(pcm.iter().copied().fold(f32::INFINITY, f32::min));
        }
        if (120..180).contains(&i) {
            settled_min = settled_min.min(pcm.iter().copied().fold(f32::INFINITY, f32::min));
        }
        while let Some(mut block) = worker.recv() {
            block.timing = Some(PluginTiming {
                latency: if i >= 32 { 256 } else { 0 },
                tail: 0,
            });
            assert!(worker.send(block));
        }
    }
    steady.sort_by(f64::total_cmp);
    eprintln!(
        "Q15 mixed dynamic+native: siblings=15 normal_median_ms={:.4} adoption_callback_ms={:.4} fade_min={fade_min} settled_min={settled_min} worker_missed={}",
        steady[steady.len() / 2],
        adoption.unwrap(),
        worker.missed_blocks()
    );
    assert!(
        (fade_min - 0.1875).abs() < 1e-5,
        "unaffected siblings stay continuous through mixed fade: {fade_min}"
    );
    assert!(
        (settled_min - 0.1875).abs() < 1e-5,
        "unaffected siblings remain continuous after mixed transition: {settled_min}"
    );
    assert_eq!(worker.missed_blocks(), 0);
}

#[path = "rt_no_alloc/warp_seek.rs"]
mod warp_seek;
