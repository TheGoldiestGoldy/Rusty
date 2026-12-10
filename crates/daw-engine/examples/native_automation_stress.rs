// SPDX-License-Identifier: GPL-3.0-or-later
//! Compare 64 native effects with and without automation; no audio device used.
use daw_core::{AutomationSegment, BuiltinEffect, BuiltinEffectKind, EffectParam};
use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam, EngineCommand,
    GraphBuilder, NodeSpec, Source, create_engine, effects::EffectRack,
};
use std::time::Instant;

fn run(label: &str, shape: Option<AutomationSegment>) {
    let mut builder = GraphBuilder::new(48_000);
    builder.add_node(NodeSpec::master(100));
    let mut curves = Vec::new();
    for node in 1..=64 {
        let (kind, param) = match node % 3 {
            0 => (BuiltinEffectKind::Filter, EffectParam::Resonance),
            1 => (BuiltinEffectKind::Bitcrusher, EffectParam::Wet),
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
        source.gain = 0.005;
        source.effects = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
        builder.add_node(source).route(node, 100, 1.0);
        if let Some(shape) = shape {
            curves.push(AutomationCurve {
                segments: vec![shape; 120],
                node,
                param: AutomationParam::NativeEffect {
                    device: effect.uid,
                    param: param as u16,
                },
                points: (0..=120)
                    .map(|i| (i * 12_000, if i % 2 == 0 { 0.2 } else { 0.8 }))
                    .collect(),
            });
        }
    }
    let mut graph = builder.build().unwrap();
    graph.set_sequencer(ArrangementSequencer::new(&ArrangementSchedule::new(
        vec![],
        curves,
    )));
    let (mut control, mut engine) = create_engine(graph);
    control.immediate(EngineCommand::Play).unwrap();
    let mut output = [0.0; 256];
    let mut samples = Vec::with_capacity(11_250);
    for _ in 0..11_250 {
        let start = Instant::now();
        engine.process_interleaved(&mut output, 2);
        samples.push(start.elapsed().as_nanos());
        assert!(output.iter().all(|sample| sample.is_finite()));
    }
    samples.sort_unstable();
    let deadline = 128.0 / 48_000.0 * 1e9;
    println!(
        "{}: p50 {:.2}%, p99 {:.2}%, max {:.2}%, over deadline {}/{}",
        label,
        samples[samples.len() / 2] as f64 / deadline * 100.0,
        samples[samples.len() * 99 / 100] as f64 / deadline * 100.0,
        samples[samples.len() - 1] as f64 / deadline * 100.0,
        samples.iter().filter(|&&n| n as f64 > deadline).count(),
        samples.len()
    );
}
fn main() {
    run("manual baseline", None);
    run("64 linear lanes", Some(AutomationSegment::Linear));
    run(
        "64 curved lanes",
        Some(AutomationSegment::Curve {
            bend: 0.75.try_into().unwrap(),
        }),
    );
}
