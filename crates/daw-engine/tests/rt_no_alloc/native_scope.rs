// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn native_scope_observes_stopped_monitor_without_allocating_or_changing_audio() {
    use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};
    for kind in [NativeKind::June, NativeKind::Ladder] {
        let run = |observe: bool| {
            let store = NativeParamStore::new(kind.presets()[0].values);
            let mut node = NodeSpec::midi(1);
            node.set_native_scope(&store);
            node.source = Source::SoundFont {
                instrument: build_native_instrument(kind, 48000, store.clone()),
            };
            let mut builder = GraphBuilder::new(48000);
            builder
                .add_node(node)
                .add_node(NodeSpec::master(2))
                .route(1, 2, 1.0);
            let (mut control, mut engine) = create_engine(builder.build().unwrap());
            control
                .immediate(EngineCommand::SetMonitoring(true))
                .unwrap();
            control
                .immediate(EngineCommand::NoteOn {
                    node: 1,
                    note: 60,
                    velocity: 100,
                })
                .unwrap();
            let telemetry = control.telemetry();
            let request = observe.then(|| telemetry.request_native_scope(&store));
            let mut data = [0.0; 2048];
            assert_no_alloc(|| engine.process_interleaved(&mut data, 2));
            if let Some(request) = request {
                let mut trace = [0.0; 256];
                assert!(telemetry.read_native_scope(request, &mut trace).is_some());
                assert!(trace.iter().any(|x| x.abs() > 0.0001));
                telemetry.clear_native_scope(request);
            }
            data
        };
        assert_eq!(run(false), run(true));
    }
}
