// SPDX-License-Identifier: GPL-3.0-or-later
//! Compare callback costs with 16 loaded Drum Rack pads sounding.
use daw_core::{AutomationSegment, BuiltinInstrument, DrumRackState, rack_params::DrumField};
use daw_engine::drum_rack::{DrumRackInstrument, DrumRackParams, DrumRackShared};
use daw_engine::graph::StereoFrame;
use daw_engine::instruments::AutomatedInstrument;
use daw_engine::{ArrangementAction, ArrangementSchedule, AutomationCurve, AutomationParam};
use std::{sync::Arc, time::Instant};

const SAMPLE_RATE: usize = 48_000;
const BLOCK: usize = 128;
const CALLBACKS: usize = 11_250;

fn run(label: &str, segment: Option<AutomationSegment>, lanes: usize) {
    let mut state = DrumRackState::default();
    for (index, pad) in state.pads.iter_mut().enumerate() {
        pad.pan = (index as f32 - 7.5) / 8.0;
        pad.tune_st = (index as f32 - 7.5) * 0.1;
        pad.decay_s = 8.0;
    }
    let spec = BuiltinInstrument::drum_rack(state.clone());
    let sample: Arc<[StereoFrame]> = (0..SAMPLE_RATE * 2)
        .map(|frame| {
            let pulse = (frame as f32 * 0.04).sin() * 0.03;
            StereoFrame {
                left: pulse,
                right: pulse,
            }
        })
        .collect();
    let shared = DrumRackShared::new(DrumRackParams::from_state(&state));
    let pads = core::array::from_fn(|_| Some(Arc::clone(&sample)));
    let rack = DrumRackInstrument::new(SAMPLE_RATE as u32, pads, shared);
    let mut instrument = AutomatedInstrument::wrap(&spec, Box::new(rack));
    let param = DrumField::Gain.index(0).unwrap();
    let schedule = segment
        .filter(|segment| *segment != AutomationSegment::Linear)
        .map(|segment| {
            ArrangementSchedule::new(
                vec![],
                vec![AutomationCurve {
                    node: 1,
                    param: AutomationParam::NativeEffect {
                        device: spec.uid,
                        param,
                    },
                    points: vec![(0, 0.2), ((CALLBACKS * BLOCK) as u64, 0.8)],
                    segments: vec![segment],
                }],
            )
        });
    if segment == Some(AutomationSegment::Linear) {
        for pad in 0..lanes {
            let gain = DrumField::Gain.index(pad).unwrap();
            instrument.automate_native_parameter(spec.uid, gain, 0.2, 0);
            instrument.automate_native_parameter(spec.uid, gain, 0.8, (CALLBACKS * BLOCK) as u32);
        }
    }
    if let Some(schedule) = &schedule {
        let ArrangementAction::Curve { span, .. } = schedule.events()[0].1 else {
            panic!("expected a gain automation curve");
        };
        for pad in 0..lanes {
            instrument.curve_native_parameter(spec.uid, DrumField::Gain.index(pad).unwrap(), span);
        }
    }
    let mut times = Vec::with_capacity(CALLBACKS);
    let mut peak = 0.0_f32;
    let mut left = [0.0; BLOCK];
    let mut right = [0.0; BLOCK];
    for callback in 0..CALLBACKS {
        let start = Instant::now();
        if callback.is_multiple_of(SAMPLE_RATE / BLOCK) {
            for pad in &state.pads {
                instrument.note_on(pad.note, 96);
            }
        }
        instrument.render(&mut left, &mut right);
        times.push(start.elapsed().as_nanos());
        for sample in left.iter().chain(&right) {
            assert!(sample.is_finite());
            peak = peak.max(sample.abs());
        }
    }
    assert!(peak > 0.05, "expected active rack audio");
    times.sort_unstable();
    let deadline = BLOCK as f64 / SAMPLE_RATE as f64 * 1e9;
    let missed = times.iter().filter(|&&time| time as f64 > deadline).count();
    println!(
        "{label}: p50 {:.2}%, p99 {:.2}%, max {:.2}%, over deadline {missed}/{CALLBACKS}, peak {peak:.3}",
        times[CALLBACKS / 2] as f64 / deadline * 100.0,
        times[CALLBACKS * 99 / 100] as f64 / deadline * 100.0,
        times[CALLBACKS - 1] as f64 / deadline * 100.0,
    );
}

fn main() {
    run("manual", None, 0);
    run("linear pad gain", Some(AutomationSegment::Linear), 1);
    run(
        "curved pad gain",
        Some(AutomationSegment::Curve {
            bend: 0.75.try_into().unwrap(),
        }),
        1,
    );
    run(
        "16 curved pad gains",
        Some(AutomationSegment::Curve {
            bend: 0.75.try_into().unwrap(),
        }),
        daw_core::DRUM_PADS,
    );
}
