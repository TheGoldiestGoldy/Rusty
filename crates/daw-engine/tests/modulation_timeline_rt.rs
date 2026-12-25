// SPDX-License-Identifier: GPL-3.0-or-later
//! Realtime allocation and cost checks for timeline-synced modulation.

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::time::{MusicalTime, Tempo, TempoMap, TempoTimeline, TimeSignature};
use daw_core::{AutoPanMode, BuiltinEffect, BuiltinEffectKind, LfoSync, ModShape};
use daw_engine::beat_effects::{RackTempo, RackTimeline};
use daw_engine::effects::EffectRack;
use daw_engine::session::{SessionLaunch, SessionSceneClockUpdate};
use daw_engine::{
    EngineCommand, GraphBuilder, NodeSpec, QueueError, RenderEngine, Source, StereoFrame,
    create_engine,
};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;

fn opening_tempo() -> RackTempo {
    RackTempo {
        bpm: 120.0,
        quarters_per_bar: 4.0,
    }
}

fn ramp_map() -> TempoMap {
    let mut map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    map.insert(
        MusicalTime::from_ticks(3_840),
        Tempo::from_bpm(60.0).unwrap(),
    )
    .unwrap();
    assert!(map.set_ramp(MusicalTime::ZERO, true));
    map
}

fn synced_effect(kind: BuiltinEffectKind, sync: LfoSync) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(kind);
    match kind {
        BuiltinEffectKind::Chorus => effect.beat.chorus.sync = sync,
        BuiltinEffectKind::Flanger => effect.beat.flanger.sync = sync,
        BuiltinEffectKind::Phaser => effect.beat.phaser.sync = sync,
        BuiltinEffectKind::AutoPan => {
            effect.beat.auto_pan.mode = AutoPanMode::Tremolo;
            effect.beat.auto_pan.shape = ModShape::Square;
            effect.beat.auto_pan.sync = sync;
            effect.beat.auto_pan.depth = 1.0;
        }
        BuiltinEffectKind::Filter => effect.beat.lfo_sync = sync,
        _ => {}
    }
    effect
}

fn rms(samples: &[f32], center: usize, half: usize) -> f32 {
    let start = center.saturating_sub(half);
    let end = (center + half).min(samples.len());
    (samples[start..end]
        .iter()
        .map(|sample| sample * sample)
        .sum::<f32>()
        / (end - start).max(1) as f32)
        .sqrt()
}

fn render_block(engine: &mut RenderEngine, buffer: &mut [f32; 128 * 2], out: &mut [f32]) {
    engine.process_interleaved(buffer, 2);
    for (dst, frame) in out.iter_mut().zip(buffer.chunks_exact(2)) {
        *dst = frame[0];
    }
}

fn synced_tone_graph(
    map: &TempoMap,
    effect: &BuiltinEffect,
    old_timeline: Option<&Arc<RackTimeline>>,
) -> daw_engine::AudioGraph {
    let mut builder = GraphBuilder::new(RATE);
    if old_timeline.is_none() {
        builder
            .project_timeline(map, TimeSignature::default(), &[])
            .expect("project timeline must attach to the graph builder");
    }
    let mut node = NodeSpec::audio(
        1,
        Source::Tone {
            frequency_hz: 220.0,
            phase: 0.0,
        },
    );
    node.effects =
        EffectRack::prepare_with_tempo(std::slice::from_ref(effect), RATE, opening_tempo());
    if let Some(timeline) = old_timeline {
        node.effects.set_modulation_timeline(Arc::clone(timeline));
    }
    builder
        .add_node(node)
        .add_node(NodeSpec::master(9))
        .route(1, 9, 1.0);
    builder.build().unwrap()
}

#[test]
fn external_clock_update_replaces_modulation_timeline_for_live_playback() {
    let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let effect = synced_effect(BuiltinEffectKind::AutoPan, LfoSync::Bar);
    let graph = synced_tone_graph(&map, &effect, None);
    let (mut controller, mut engine) = create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();

    let mut samples = vec![0.0_f32; 43_008];
    let mut buffer = [0.0_f32; 128 * 2];
    let mut rendered = 0;
    while rendered < 35_968 {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
        rendered += 128;
    }
    let frame = controller.telemetry().project_frame.load(Ordering::Acquire);
    assert_eq!(frame, 35_968);
    let timeline = TempoTimeline::new(&map, RATE).unwrap();
    let tick = timeline.position_at_frame(frame as f64).0.round() as i64;
    let update = SessionSceneClockUpdate::new(
        7,
        frame,
        tick,
        SessionLaunch::new(0),
        &map,
        RATE,
        TimeSignature::new(3, 4).unwrap(),
        &[],
    )
    .unwrap()
    .external(None);
    controller.schedule_session_scene(update).unwrap();
    assert_no_alloc(|| {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
    });
    rendered += 128;
    controller.collect_retired();
    while rendered < samples.len() {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
        rendered += 128;
    }
    assert_eq!(
        controller
            .telemetry()
            .external_clock_applied
            .load(Ordering::Acquire),
        7
    );
    assert!(
        rms(&samples, 24_000, 96) > 0.05,
        "opening 4/4 phase .25 should be audible before the external update"
    );
    assert!(
        rms(&samples, 42_000, 96) < 0.01,
        "external 4/4 -> 3/4 update should make frame 42000 phase .583 muted"
    );
}

#[test]
fn graph_clock_update_is_allocation_free_and_retires_old_timeline_on_control_thread() {
    let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let old_timeline =
        Arc::new(RackTimeline::new(&map, RATE, TimeSignature::default(), &[]).unwrap());
    let effect = synced_effect(BuiltinEffectKind::AutoPan, LfoSync::Bar);
    let graph = synced_tone_graph(&map, &effect, Some(&old_timeline));
    let (mut controller, mut engine) = create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();
    assert_eq!(Arc::strong_count(&old_timeline), 2, "test + graph rack");

    let mut samples = vec![0.0_f32; 43_008];
    let mut buffer = [0.0_f32; 128 * 2];
    let mut rendered = 0;
    while rendered < 35_968 {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
        rendered += 128;
    }
    let update =
        SessionSceneClockUpdate::for_meter(&map, RATE, TimeSignature::new(3, 4).unwrap(), &[])
            .unwrap();
    controller.schedule_session_scene(update).unwrap();
    assert_no_alloc(|| {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
    });
    rendered += 128;
    assert_eq!(
        Arc::strong_count(&old_timeline),
        2,
        "old timeline must ride back in the retired packet, not drop on the audio thread"
    );
    assert_eq!(controller.collect_retired(), 0);
    assert_eq!(
        Arc::strong_count(&old_timeline),
        1,
        "controller must drop the retired old timeline"
    );
    assert_no_alloc(|| {
        while rendered < samples.len() {
            render_block(
                &mut engine,
                &mut buffer,
                &mut samples[rendered..rendered + 128],
            );
            rendered += 128;
        }
    });
    assert!(
        rms(&samples, 24_000, 96) > 0.05,
        "opening 4/4 phase .25 should be audible before the live update"
    );
    assert!(
        rms(&samples, 42_000, 96) < 0.01,
        "live 4/4 -> 3/4 update should make frame 42000 phase .583 muted"
    );
}

#[test]
fn full_scene_clock_queue_rejects_update_and_retires_applied_timeline() {
    let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let old_timeline =
        Arc::new(RackTimeline::new(&map, RATE, TimeSignature::default(), &[]).unwrap());
    let effect = synced_effect(BuiltinEffectKind::AutoPan, LfoSync::Bar);
    let graph = synced_tone_graph(&map, &effect, Some(&old_timeline));
    let (mut controller, mut engine) = create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut buffer = [0.0_f32; 128 * 2];
    let mut first = [0.0_f32; 128];
    render_block(&mut engine, &mut buffer, &mut first);

    let accepted =
        SessionSceneClockUpdate::for_meter(&map, RATE, TimeSignature::new(3, 4).unwrap(), &[])
            .unwrap();
    controller.schedule_session_scene(accepted).unwrap();
    let rejected =
        SessionSceneClockUpdate::for_meter(&map, RATE, TimeSignature::default(), &[]).unwrap();
    assert_eq!(
        controller.schedule_session_scene(rejected),
        Err(QueueError::Full)
    );

    let mut samples = vec![0.0_f32; 43_008];
    samples[..128].copy_from_slice(&first);
    let mut rendered = 128;
    assert_no_alloc(|| {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
    });
    rendered += 128;
    assert_eq!(Arc::strong_count(&old_timeline), 2);
    controller.collect_retired();
    assert_eq!(Arc::strong_count(&old_timeline), 1);
    while rendered < samples.len() {
        render_block(
            &mut engine,
            &mut buffer,
            &mut samples[rendered..rendered + 128],
        );
        rendered += 128;
    }
    assert!(
        rms(&samples, 42_000, 96) < 0.01,
        "accepted 3/4 update should still apply after the rejected queued update"
    );

    let recovered =
        SessionSceneClockUpdate::for_meter(&map, RATE, TimeSignature::default(), &[]).unwrap();
    controller.schedule_session_scene(recovered).unwrap();
    assert_no_alloc(|| {
        render_block(&mut engine, &mut buffer, &mut first);
    });
    controller.collect_retired();
}

#[test]
fn max_node_graph_clock_update_retires_timelines_without_allocation() {
    let max_nodes = 4 * daw_core::session::MAX_TRACKS + 2 + daw_engine::MAX_OUTPUT_PAIRS;
    let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let mut builder = GraphBuilder::new(RATE);
    builder
        .project_timeline(&map, TimeSignature::default(), &[])
        .expect("project timeline must attach to the graph builder");
    for id in 1..max_nodes as u32 {
        builder.add_node(NodeSpec::audio(id, Source::Silence));
    }
    builder.add_node(NodeSpec::master(max_nodes as u32 + 1));
    let graph = builder.build().unwrap();
    assert_eq!(graph.node_keys().len(), max_nodes);
    let (mut controller, mut engine) = create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut buffer = [0.0_f32; 128 * 2];
    engine.process_interleaved(&mut buffer, 2);

    for meter in [TimeSignature::new(3, 4).unwrap(), TimeSignature::default()] {
        let update = SessionSceneClockUpdate::for_meter(&map, RATE, meter, &[]).unwrap();
        controller.schedule_session_scene(update).unwrap();
        assert_no_alloc(|| {
            engine.process_interleaved(&mut buffer, 2);
        });
        controller.collect_retired();
    }
}

#[test]
fn timeline_attached_rack_processing_and_live_meter_replacement_are_allocation_free() {
    let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
    let initial = Arc::new(RackTimeline::new(&map, RATE, TimeSignature::default(), &[]).unwrap());
    let updated =
        Arc::new(RackTimeline::new(&map, RATE, TimeSignature::new(3, 4).unwrap(), &[]).unwrap());
    let effect = synced_effect(BuiltinEffectKind::AutoPan, LfoSync::Bar);
    let mut rack =
        EffectRack::prepare_with_tempo(std::slice::from_ref(&effect), RATE, opening_tempo());
    rack.set_modulation_timeline(Arc::clone(&initial));
    let mut samples = vec![0.0_f32; 44_000];
    let mut retired: Option<Arc<RackTimeline>> = None;
    assert_no_alloc(|| {
        for (frame, sample) in samples.iter_mut().enumerate() {
            if frame % 128 == 0 {
                rack.begin_block_at(frame as u64);
            }
            if frame == 36_000 {
                retired = rack.replace_modulation_timeline(Arc::clone(&updated));
            }
            let output = rack.process(StereoFrame {
                left: 0.25,
                right: 0.25,
            });
            *sample = output.left;
        }
    });
    assert!(
        retired.is_some(),
        "replacement returns old timeline to retire off callback"
    );
    let live = rms(&samples, 42_000, 96);
    assert!(
        live < 0.01,
        "frame 42000 after live 4/4 -> 3/4 update should be muted, got rms {live:.4}"
    );

    let ramp =
        Arc::new(RackTimeline::new(&ramp_map(), RATE, TimeSignature::default(), &[]).unwrap());
    let mut ramp_rack =
        EffectRack::prepare_with_tempo(std::slice::from_ref(&effect), RATE, opening_tempo());
    ramp_rack.set_modulation_timeline(ramp);
    let mut checksum = 0.0_f32;
    assert_no_alloc(|| {
        for frame in 0..48_000usize {
            if frame % 128 == 0 {
                ramp_rack.begin_block_at(frame as u64);
            }
            checksum += ramp_rack
                .process(StereoFrame {
                    left: 0.25,
                    right: 0.25,
                })
                .left;
        }
    });
    assert!(checksum.is_finite() && checksum != 0.0);
}

/// CPU time this thread has used. A cost limit measured by the wall clock also
/// counts the time other programs held the processor.
fn thread_cpu_time() -> std::time::Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid `timespec` for the call to fill in.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(status, 0);
    std::time::Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[test]
fn timeline_ramp_processing_cost_stays_within_realtime_budget() {
    let timeline =
        Arc::new(RackTimeline::new(&ramp_map(), RATE, TimeSignature::default(), &[]).unwrap());
    let effects = [
        synced_effect(BuiltinEffectKind::AutoPan, LfoSync::Bar),
        synced_effect(BuiltinEffectKind::Chorus, LfoSync::L4),
        synced_effect(BuiltinEffectKind::Flanger, LfoSync::L4),
        synced_effect(BuiltinEffectKind::Phaser, LfoSync::L4),
        synced_effect(BuiltinEffectKind::Filter, LfoSync::L4),
    ];
    let mut samples = [0.0_f64; 5];
    for sample in &mut samples {
        let mut rack = EffectRack::prepare_with_tempo(&effects, RATE, opening_tempo());
        rack.set_modulation_timeline(Arc::clone(&timeline));
        let start = thread_cpu_time();
        let mut checksum = 0.0_f32;
        for frame in 0..48_000usize {
            if frame % 128 == 0 {
                rack.begin_block_at(frame as u64);
            }
            let output = rack.process(StereoFrame {
                left: ((frame as f32) * 0.05).sin() * 0.2,
                right: -((frame as f32) * 0.05).sin() * 0.2,
            });
            checksum += output.left + output.right;
        }
        black_box(checksum);
        *sample = (thread_cpu_time() - start).as_nanos() as f64 / 48_000.0;
    }
    samples.sort_by(f64::total_cmp);
    let median = samples[2];
    eprintln!(
        "MODULATION_TIMELINE_RAMP_COST rate={RATE} median_ns_per_frame={median:.1} budget_pct_of_128frame_deadline={:.2}",
        100.0 * median * 128.0 / (128.0 / RATE as f64 * 1e9),
    );
    assert!(
        median < 10_000.0,
        "timeline ramp processing median {median:.1} ns/frame exceeds 10 us/frame budget"
    );
}
