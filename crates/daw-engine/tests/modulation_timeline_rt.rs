// SPDX-License-Identifier: GPL-3.0-or-later
//! Realtime allocation and cost checks for timeline-synced modulation.

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::time::{MusicalTime, Tempo, TempoMap, TimeSignature};
use daw_core::{AutoPanMode, BuiltinEffect, BuiltinEffectKind, LfoSync, ModShape};
use daw_engine::StereoFrame;
use daw_engine::beat_effects::{RackTempo, RackTimeline};
use daw_engine::effects::EffectRack;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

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
        let start = Instant::now();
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
        *sample = start.elapsed().as_nanos() as f64 / 48_000.0;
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
