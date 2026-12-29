// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded MIDI dependencies between a track's clip/monitor lane and its instruments.
use super::{MAX_BLOCK, NodeSpec, Source, deliver_live_input_midi, deliver_live_midi};
use crate::live_plugin::{LIVE_MIDI_CAPACITY, LiveMidiMessage};

// Match the worker's per-block MIDI capacity end-to-end. One extra slot keeps
// the fail-closed panic when the first excess event is rejected, without
// letting any stage frame/block allocation grow beyond the effective limit.
const PENDING_EVENTS: usize = LIVE_MIDI_CAPACITY + 1;
const BLOCK_EVENTS: usize = LIVE_MIDI_CAPACITY + 1;

#[derive(Clone, Copy, Debug)]
pub(super) enum MidiRackMessage {
    Midi(u8, LiveMidiMessage),
    /// Ordinary live hardware/input provenance retained through nested racks
    /// so only the native SYN-1 leaf applies its legacy CC74 translation.
    LiveMidi(u8, LiveMidiMessage),
    Program(u8, u8),
}

impl MidiRackMessage {
    const PANIC: Self = Self::Midi(0, LiveMidiMessage::Panic);
}

#[derive(Debug)]
pub struct RackMidiSource {
    messages: Vec<MidiRackMessage>,
    overflow: bool,
}

impl RackMidiSource {
    pub(super) fn is_shared(&self) -> bool {
        crate::process::is_shared(self)
            && (self.messages.capacity() == 0 || crate::process::is_shared(self.messages.as_ptr()))
    }

    pub(super) fn new() -> Self {
        Self {
            messages: Vec::with_capacity(PENDING_EVENTS),
            overflow: false,
        }
    }

    pub(super) fn push(&mut self, message: MidiRackMessage) {
        if self.messages.len() < PENDING_EVENTS - 1 && !self.overflow {
            self.messages.push(message);
        } else if !self.overflow {
            // A dropped release must not leave a stuck voice. Keep a slot for
            // panic and discard the remaining events in this frame.
            self.messages.push(MidiRackMessage::PANIC);
            self.overflow = true;
        }
    }

    pub(super) fn clear(&mut self) {
        self.messages.clear();
        self.overflow = false;
    }
}

pub(super) struct MidiRackBlock {
    events: Vec<MidiRackMessage>,
    starts: [usize; MAX_BLOCK + 1],
    gates: [f32; MAX_BLOCK],
    overflow: bool,
}

impl MidiRackBlock {
    pub(super) fn new() -> Self {
        Self {
            events: Vec::with_capacity(BLOCK_EVENTS),
            starts: [0; MAX_BLOCK + 1],
            gates: [0.0; MAX_BLOCK],
            overflow: false,
        }
    }

    pub(super) fn clear(&mut self) {
        self.events.clear();
        self.overflow = false;
    }

    pub(super) fn record(&mut self, source: &mut RackMidiSource, frame: usize, gate: f32) {
        self.starts[frame] = self.events.len();
        self.gates[frame] = gate;
        if !self.overflow {
            let remaining = BLOCK_EVENTS - self.events.len() - 1;
            let count = source.messages.len().min(remaining);
            self.events.extend_from_slice(&source.messages[..count]);
            if count != source.messages.len() {
                self.events.push(MidiRackMessage::PANIC);
                self.overflow = true;
            }
        }
        self.starts[frame + 1] = self.events.len();
        source.clear();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct MidiRackZone {
    keys: [u8; 2],
    velocities: [u8; 2],
}

impl Default for MidiRackZone {
    fn default() -> Self {
        Self {
            keys: [0, 127],
            velocities: [1, 127],
        }
    }
}

impl MidiRackZone {
    pub(super) fn with_chain(self, chain: &daw_core::device_rack::RackChain) -> Self {
        let intersect = |[a, b]: [u8; 2], zone: Option<[u8; 2]>| {
            zone.map_or([a, b], |[start, end]| [a.max(start), b.min(end)])
        };
        Self {
            keys: intersect(self.keys, chain.key_zone),
            velocities: intersect(self.velocities, chain.velocity_zone),
        }
    }

    fn allows(self, message: LiveMidiMessage) -> bool {
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity != 0 => {
                (self.keys[0]..=self.keys[1]).contains(&note)
                    && (self.velocities[0]..=self.velocities[1]).contains(&velocity)
            }
            LiveMidiMessage::NoteOn(note, 0) | LiveMidiMessage::NoteOff(note) => {
                (self.keys[0]..=self.keys[1]).contains(&note)
            }
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MidiRackRoute {
    Instrument(MidiRackZone),
    Gate,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MidiRackLink {
    pub(super) from: usize,
    pub(super) block: usize,
    pub(super) route: MidiRackRoute,
}

impl MidiRackLink {
    pub(super) fn next_event(self, block: &MidiRackBlock, first: usize, end: usize) -> usize {
        if let MidiRackRoute::Instrument(_) = self.route {
            for frame in first..end {
                if block.starts[frame] != block.starts[frame + 1] {
                    return frame;
                }
            }
        }
        end
    }

    pub(super) fn gate_at(self, block: &MidiRackBlock, frame: usize) -> f32 {
        match self.route {
            MidiRackRoute::Instrument(_) => 1.0,
            MidiRackRoute::Gate => block.gates[frame],
        }
    }

    pub(super) fn deliver(
        self,
        block: &MidiRackBlock,
        node: &mut NodeSpec,
        frame: usize,
        rate: u32,
    ) -> f32 {
        let MidiRackRoute::Instrument(zone) = self.route else {
            return block.gates[frame];
        };
        for &event in &block.events[block.starts[frame]..block.starts[frame + 1]] {
            match event {
                MidiRackMessage::Midi(channel, message) if zone.allows(message) => {
                    deliver_live_midi(&mut node.source, &mut node.effects, channel, message, rate);
                }
                MidiRackMessage::LiveMidi(channel, message) if zone.allows(message) => {
                    let channel = if node.legacy_syn1_cc74
                        && channel > 0
                        && matches!(message, LiveMidiMessage::ControlChange(74, _))
                    {
                        0
                    } else {
                        channel
                    };
                    deliver_live_input_midi(
                        &mut node.source,
                        &mut node.effects,
                        channel,
                        message,
                        rate,
                    );
                }
                MidiRackMessage::Program(channel, program) => {
                    node.source.midi_message(channel, 0xC0, program, 0, rate);
                }
                MidiRackMessage::LiveMidi(_, _) | MidiRackMessage::Midi(_, _) => {}
            }
        }
        1.0
    }
}

impl NodeSpec {
    /// Keep a single performance lane and MIDI-FX chain ahead of the rack.
    pub fn rack_midi(id: u32) -> Self {
        Self {
            source: Source::RackMidi(Box::new(RackMidiSource::new())),
            ..Self::midi(id)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineCommand, GraphBuilder, StereoFrame, create_engine};
    use daw_core::device_rack::{DeviceRack, RackChain, RackInstrument, RackKind};

    fn rack() -> DeviceRack {
        let mut bass = RackChain::new(4);
        bass.key_zone = Some([0, 60]);
        bass.instrument = Some(RackInstrument::Sine);
        bass.pan = -1.0;
        let mut treble = RackChain::new(5);
        treble.velocity_zone = Some([80, 127]);
        treble.key_zone = Some([55, 127]);
        treble.instrument = Some(RackInstrument::Sine);
        treble.pan = 1.0;
        let nested = DeviceRack {
            uid: 3,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![bass, treble],
            macros: Default::default(),
        };
        let mut root = RackChain::new(2);
        root.key_zone = Some([53, 90]);
        root.instrument = Some(RackInstrument::Rack(Box::new(nested)));
        DeviceRack {
            uid: 1,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![root],
            macros: Default::default(),
        }
    }

    fn graph(input: NodeSpec) -> crate::AudioGraph {
        graph_with_leaf_key(input, None)
    }

    fn graph_with_leaf_key(input: NodeSpec, last_key: Option<u64>) -> crate::AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(input).add_node(NodeSpec::master(20));
        let mut prepared = 0;
        let rack = builder
            .add_instrument_rack(
                10,
                &rack(),
                &mut |_, id| {
                    prepared += 1;
                    let mut node = NodeSpec::midi(id);
                    if prepared == 2
                        && let Some(key) = last_key
                    {
                        node.state_key = key;
                    }
                    Ok(node)
                },
                &mut |_, _| unreachable!(),
            )
            .unwrap();
        builder
            .add_node(NodeSpec::returns(11))
            .route(rack.output, 11, 1.0)
            .gate_with_midi_rack(10, 11)
            .route(11, 20, 1.0);
        builder.build().unwrap()
    }

    #[test]
    fn nested_key_velocity_layers_use_inclusive_bounds_and_release() {
        let mut graph = graph(NodeSpec::rack_midi(10));
        let mut samples = [StereoFrame::ZERO; 16];
        for (note, velocity, left, right) in [
            (52, 127, false, false),
            (53, 127, true, false),
            (55, 79, true, false),
            (55, 80, true, true),
            (60, 127, true, true),
            (61, 127, false, true),
            (90, 127, false, true),
            (91, 127, false, false),
        ] {
            graph.note_on(10, note, velocity);
            graph.render_midi_block(0, &mut samples);
            assert_eq!(samples.iter().any(|frame| frame.left != 0.0), left);
            assert_eq!(samples.iter().any(|frame| frame.right != 0.0), right);
            graph.note_off(10, note);
            graph.render_midi_block(0, &mut samples);
            assert_eq!(samples, [StereoFrame::ZERO; 16]);
        }
        graph.note_on(10, 55, 127);
        graph.render_frame(0);
        assert_ne!(graph.render_frame(1), StereoFrame::ZERO);
        graph.all_notes_off(10);
        assert_eq!(graph.render_frame(2), StereoFrame::ZERO);
    }

    #[test]
    fn live_fanout_keeps_the_engine_event_offset_with_render_workers() {
        let (mut control, mut engine) = create_engine(graph(NodeSpec::rack_midi(10)));
        let pool = crate::parallel::RenderPool::start_offline(2).unwrap();
        engine.set_render_pool(Some(pool));
        control
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        control
            .schedule(crate::ScheduledCommand {
                at_engine_frame: 17,
                command: EngineCommand::NoteOn {
                    node: 10,
                    note: 55,
                    velocity: 127,
                },
            })
            .unwrap();
        control
            .schedule(crate::ScheduledCommand {
                at_engine_frame: 31,
                command: EngineCommand::NoteOff { node: 10, note: 55 },
            })
            .unwrap();
        let mut out = [0.0; 128];
        engine.process_interleaved(&mut out, 2);
        assert!(out[..36].iter().all(|sample| *sample == 0.0));
        assert!(
            out[36..62]
                .chunks_exact(2)
                .all(|pair| pair[0] == pair[1] && pair[0] != 0.0)
        );
        assert!(out[62..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn session_fanout_matches_one_flat_lane_with_the_same_gate() {
        use crate::session::{SessionClock, SessionLane, SessionVoice};
        use daw_core::{Clip, ClipKind, MidiClip, MidiNote, MusicalTime, TempoMap};
        use std::sync::Arc;

        let timeline = TempoMap::default();
        let clock = Arc::new(SessionClock::new(&timeline, 48_000).unwrap());
        let clip = Clip {
            id: 11,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(960),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 55,
                start: MusicalTime::from_ticks(1),
                duration: MusicalTime::from_ticks(6),
                velocity: 127,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let lane = || {
            SessionLane::new(
                Arc::clone(&clock),
                0,
                vec![SessionVoice::new(&clip)],
                Some((11, 0)),
            )
        };
        let mut input = NodeSpec::rack_midi(10);
        input.session = Some(lane());
        let mut routed = graph(input);
        let mut flat = NodeSpec::midi(10);
        flat.session = Some(lane());
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(flat)
            .add_node(NodeSpec::master(20))
            .route(10, 20, 1.0);
        let mut reference = builder.build().unwrap();
        let mut actual = [StereoFrame::ZERO; MAX_BLOCK];
        let mut expected = [StereoFrame::ZERO; MAX_BLOCK];
        let mut ran = false;
        for start in [0, 128, 256] {
            routed.render_block(start, &mut actual);
            reference.render_block(start, &mut expected);
            assert_eq!(actual, expected);
            ran |= actual.iter().any(|frame| *frame != StereoFrame::ZERO);
        }
        assert!(ran, "the Session note must run through both racks");
    }

    #[test]
    fn replacing_the_upstream_midi_fx_does_not_inherit_stale_transposed_voices() {
        let mut root = NodeSpec::rack_midi(10);
        root.state_key = 13;
        let mut transpose = daw_core::MidiEffect::new(daw_core::MidiEffectKind::Pitch);
        transpose.params[0] = 12.0;
        root.midi_fx = Some(Box::new(crate::MidiFxChain::from_effects(&[transpose], 0)));
        let (mut control, mut engine) = create_engine(graph(root));
        control
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        control
            .immediate(EngineCommand::NoteOn {
                node: 10,
                note: 55,
                velocity: 127,
            })
            .unwrap();
        let mut out = [0.0; 1024];
        engine.process_interleaved(&mut out, 2);
        assert!(out.chunks_exact(2).all(|pair| pair[0] == 0.0));
        assert!(out.chunks_exact(2).any(|pair| pair[1] != 0.0));
        let mut root = NodeSpec::rack_midi(10);
        root.state_key = 13;
        assert!(control.replace_graph_live(graph(root), 1).is_ok());
        control
            .immediate(EngineCommand::NoteOff { node: 10, note: 55 })
            .unwrap();
        assert_no_alloc::assert_no_alloc(|| engine.process_interleaved(&mut out, 2));
        assert!(out[512..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn replacing_one_leaf_chases_both_arrangement_branches_exactly_once() {
        let scheduled = |key| {
            let mut input = NodeSpec::rack_midi(10);
            input.state_key = 13;
            let mut graph = graph_with_leaf_key(input, Some(key));
            let schedule = crate::ArrangementSchedule::new(
                vec![
                    (
                        0,
                        EngineCommand::NoteOn {
                            node: 10,
                            note: 55,
                            velocity: 127,
                        },
                    ),
                    (2048, EngineCommand::NoteOff { node: 10, note: 55 }),
                ],
                Vec::new(),
            );
            graph.set_sequencer(crate::ArrangementSequencer::new(&schedule));
            graph
        };
        let (mut control, mut engine) = create_engine(scheduled(14));
        control.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 1024];
        engine.process_interleaved(&mut out, 2);
        assert!(out.chunks_exact(2).any(|pair| pair[0] != 0.0));
        assert!(control.replace_graph_live(scheduled(15), 1).is_ok());
        assert_no_alloc::assert_no_alloc(|| engine.process_interleaved(&mut out, 2));
        assert!(out[512..].chunks_exact(2).all(|pair| pair[0] == pair[1]));
        assert!(out[512..].chunks_exact(2).any(|pair| pair[0] != 0.0));
    }
    #[test]
    fn live_input_syn1_cc74_compatibility_reaches_only_the_rack_syn1_leaf() {
        use std::sync::{Arc, Mutex};
        type Log = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;
        #[derive(Debug)]
        struct Recorder {
            log: Log,
        }
        impl crate::instruments::Instrument for Recorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {}
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.log
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        let logs = [
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(Mutex::new(Vec::new())),
        ];
        let mut low = RackChain::new(4);
        low.key_zone = Some([0, 60]);
        low.instrument = Some(RackInstrument::Sine);
        let mut high = RackChain::new(5);
        high.key_zone = Some([61, 127]);
        high.instrument = Some(RackInstrument::Sine);
        let def = DeviceRack {
            uid: 7,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![low, high],
            macros: Default::default(),
        };
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::rack_midi(10));
        let mut leaf = 0usize;
        let prepared = builder
            .add_instrument_rack(
                10,
                &def,
                &mut |_, id| {
                    let index = leaf;
                    leaf += 1;
                    let mut node = NodeSpec::midi(id);
                    node.source = Source::SoundFont {
                        instrument: Box::new(Recorder {
                            log: Arc::clone(&logs[index]),
                        }),
                    };
                    if index == 0 {
                        node.set_legacy_syn1_cc74(true);
                    }
                    Ok(node)
                },
                &mut |_, _| unreachable!(),
            )
            .unwrap();
        builder
            .add_node(NodeSpec::returns(11))
            .route(prepared.output, 11, 1.0)
            .route(11, 20, 1.0)
            .add_node(NodeSpec::master(20));
        let mut graph = builder.build().unwrap();
        graph.live_input_midi_at(0, 10, 2, LiveMidiMessage::ControlChange(74, 127));
        let mut block = [StereoFrame::ZERO; 16];
        graph.render_midi_block(0, &mut block);
        let syn1 = logs[0].lock().unwrap().clone();
        let raw = logs[1].lock().unwrap().clone();
        assert!(
            syn1.contains(&(0, 0xB0, 74, 127)),
            "rack SYN-1 leaf must receive legacy channel-0 CC74: {syn1:?}"
        );
        assert!(
            raw.contains(&(2, 0xB0, 74, 127)),
            "raw rack leaf must keep its original channel: {raw:?}"
        );
        assert!(
            !raw.iter().any(|&(channel, command, controller, _)| {
                channel == 0 && command == 0xB0 && controller == 74
            }),
            "rack compatibility leaked into an unrelated raw branch: {raw:?}"
        );
    }
    fn capacity_graph_with_midi_fx_and_nested_rack()
    -> (crate::AudioGraph, crate::live_plugin::LivePluginWorker) {
        use crate::graph::{GraphBuilder, NodeSpec, Source};
        use crate::live_plugin::live_plugin_pair;
        let (plugin_effect, worker) = live_plugin_pair();
        let mut nested_chain = RackChain::new(4);
        nested_chain.instrument = Some(RackInstrument::Sine);
        let nested = DeviceRack {
            uid: 2,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![nested_chain],
            macros: Default::default(),
        };
        let mut root_chain = RackChain::new(3);
        root_chain.instrument = Some(RackInstrument::Rack(Box::new(nested)));
        let definition = DeviceRack {
            uid: 1,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![root_chain],
            macros: Default::default(),
        };
        let mut builder = GraphBuilder::new(48_000);
        let mut input = NodeSpec::rack_midi(10);
        let pitch = daw_core::MidiEffect::new(daw_core::MidiEffectKind::Pitch);
        input.midi_fx = Some(Box::new(crate::MidiFxChain::from_effects(&[pitch], 0)));
        builder.add_node(input);
        let mut leaf_effect = Some(plugin_effect);
        let prepared = builder
            .add_instrument_rack(
                10,
                &definition,
                &mut |_, id| {
                    let mut node = NodeSpec::midi(id);
                    node.source = Source::Silence;
                    node.effects
                        .set_input_instrument(leaf_effect.take().unwrap(), 0);
                    Ok(node)
                },
                &mut |_, _| unreachable!(),
            )
            .unwrap();
        builder
            .add_node(NodeSpec::returns(11))
            .route(prepared.output, 11, 1.0)
            .route(11, 20, 1.0)
            .add_node(NodeSpec::master(20));
        (builder.build().unwrap(), worker)
    }

    fn send_capacity_controllers(graph: &mut crate::AudioGraph, count: usize) {
        for index in 0..count {
            let channel = (index % 15 + 1) as u8;
            let slot = (index / 15) % 118;
            let controller = (if slot >= 63 { slot + 2 } else { slot + 1 }) as u8;
            let mut value = 20 + (index % 80) as u8;
            if value == 64 {
                value = 65;
            }
            graph.live_input_midi_at(
                0,
                10,
                channel,
                LiveMidiMessage::ControlChange(controller, value),
            );
        }
    }

    #[test]
    fn rack_staging_delivers_exact_worker_capacity_through_midi_fx_and_nested_rack() {
        use crate::live_plugin::LIVE_MIDI_CAPACITY;
        let (mut graph, mut worker) = capacity_graph_with_midi_fx_and_nested_rack();
        send_capacity_controllers(&mut graph, LIVE_MIDI_CAPACITY);
        let (mut controller, mut engine) = crate::create_engine(graph);
        controller
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        let mut block = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut block, 2);
        let sent = worker.recv().expect("worker receives the capacity block");
        assert_eq!(
            usize::from(sent.midi_count),
            LIVE_MIDI_CAPACITY,
            "exactly 4096 ordinary controllers must reach the leaf"
        );
        assert_eq!(worker.missed_blocks(), 0);
        assert!(
            sent.midi[..LIVE_MIDI_CAPACITY]
                .iter()
                .all(|event| event.kind == 6),
            "no overflow panic may replace a valid controller at the limit"
        );
    }

    #[test]
    fn rack_staging_first_excess_event_becomes_panic_and_stays_bounded() {
        use crate::live_plugin::LIVE_MIDI_CAPACITY;
        let (mut graph, mut worker) = capacity_graph_with_midi_fx_and_nested_rack();
        send_capacity_controllers(&mut graph, LIVE_MIDI_CAPACITY + 1);
        let (mut controller, mut engine) = crate::create_engine(graph);
        controller
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        let mut block = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut block, 2);
        let sent = worker.recv().expect("worker receives the overflow block");
        let count = usize::from(sent.midi_count);
        assert!(
            count <= LIVE_MIDI_CAPACITY,
            "packet grew past capacity: {count}"
        );
        assert_eq!(count, LIVE_MIDI_CAPACITY);
        assert!(
            sent.midi[..count].iter().any(|event| event.kind == 2),
            "first excess event must fail closed with a panic"
        );
        assert!(worker.missed_blocks() > 0, "overflow must be counted");
    }
}
