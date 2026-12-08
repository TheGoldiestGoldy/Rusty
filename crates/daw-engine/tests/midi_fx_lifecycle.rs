// SPDX-License-Identifier: GPL-3.0-or-later
use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::{MidiEffect, MidiEffectKind};
use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AudioGraph, Controller, EngineCommand, GraphBuilder,
    MidiFxChain, NodeSpec, RenderEngine, Source, create_engine,
    engine::LIVE_SWAP_FADE_FRAMES,
    live_plugin::{LIVE_BLOCK, LiveMidiMessage, live_plugin_pair},
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const TRACK: u32 = 1;
const MASTER: u32 = 2;
const NOTE: u8 = 60;

fn note_on() -> EngineCommand {
    EngineCommand::NoteOn {
        node: TRACK,
        note: NOTE,
        velocity: 100,
    }
}

fn note_off() -> EngineCommand {
    EngineCommand::NoteOff {
        node: TRACK,
        note: NOTE,
    }
}

fn graph(effects: &[MidiEffect], notes: &[(u64, EngineCommand)]) -> AudioGraph {
    let mut track = NodeSpec::midi(TRACK);
    track.midi_fx = MidiFxChain::from_effects(effects, 15);
    graph_with_track(track, notes)
}

fn graph_with_track(track: NodeSpec, notes: &[(u64, EngineCommand)]) -> AudioGraph {
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(track)
        .add_node(NodeSpec::master(MASTER))
        .route(TRACK, MASTER, 1.0);
    let mut graph = builder.build().unwrap();
    let schedule = ArrangementSchedule::new(notes.to_vec(), Vec::new());
    graph.set_sequencer(ArrangementSequencer::new(&schedule));
    graph
}

fn play(graph: AudioGraph) -> (Controller, RenderEngine) {
    let (mut controller, engine) = create_engine(graph);
    controller.immediate(EngineCommand::Play).unwrap();
    (controller, engine)
}

fn render(engine: &mut RenderEngine, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    for block in out.chunks_mut(127) {
        assert_no_alloc(|| engine.process_interleaved(block, 1));
    }
    out
}

fn assert_silent(samples: &[f32]) {
    assert!(
        samples.iter().all(|&sample| sample == 0.0),
        "first nonzero sample: {:?}",
        samples.iter().position(|&sample| sample != 0.0)
    );
}

fn assert_same_pcm(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    let first_difference = actual
        .iter()
        .zip(expected)
        .position(|(a, b)| a.to_bits() != b.to_bits());
    assert_eq!(first_difference, None, "first differing frame");
}

#[test]
fn stop_releases_latched_midi_and_discards_pending_strums() {
    let mut arp = MidiEffect::new(MidiEffectKind::Arp);
    arp.params[8] = 1.0; // Latch.
    let mut chord = MidiEffect::new(MidiEffectKind::Chord);
    chord.params[7] = 20.0; // At 48 kHz, the additional tones are due at 960 and 1920.
    let effects = &[arp, chord];
    for in_crossfade in [false, true] {
        let (mut controller, mut engine) = play(graph(effects, &[]));
        controller
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        controller.immediate(note_on()).unwrap();
        assert!(
            render(&mut engine, 127)
                .iter()
                .any(|sample| sample.abs() > 0.01)
        );
        controller.immediate(note_off()).unwrap();
        assert!(
            render(&mut engine, 127)
                .iter()
                .any(|sample| sample.abs() > 0.01)
        );
        if in_crossfade {
            assert!(controller.replace_graph_live(graph(&[], &[]), 2).is_ok());
            assert_ne!(render(&mut engine, 1)[0], 0.0, "the old graph still sounds");
        }

        controller.immediate(EngineCommand::Stop).unwrap();
        assert_silent(&render(&mut engine, 257));
        // The clock advances past both strums and the next arp tick on resume.
        controller.immediate(EngineCommand::Play).unwrap();
        assert_silent(&render(&mut engine, 8_000));
    }
}

#[test]
fn loop_wrap_clears_latched_notes_and_pending_strums_from_the_previous_lap() {
    const LOOP_END: usize = 4_096;
    const ONSET: usize = 3_073;
    let mut arp = MidiEffect::new(MidiEffectKind::Arp);
    arp.params[8] = 1.0;
    let mut chord = MidiEffect::new(MidiEffectKind::Chord);
    chord.params[7] = 12.0; // The second strum would be due after the wrap.
    let notes = [(ONSET as u64, note_on()), (3_500, note_off())];
    let (mut controller, mut engine) = play(graph(&[arp, chord], &notes));
    controller
        .immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: LOOP_END as u64,
            enabled: true,
        })
        .unwrap();

    let out = render(&mut engine, LOOP_END * 2);
    assert_silent(&out[..ONSET]);
    assert!(
        out[ONSET..LOOP_END]
            .iter()
            .any(|sample| sample.abs() > 0.01)
    );
    assert_same_pcm(&out[LOOP_END..], &out[..LOOP_END]);
}

#[test]
fn live_graph_edit_preserves_the_arp_voice_and_its_pending_gate_off() {
    let mut arp = MidiEffect::new(MidiEffectKind::Arp);
    arp.params[2] = 0.5; // Half of the 6,000-frame interval at 120 BPM.
    let effects = &[arp];
    let notes = [(0, note_on()), (7_000, note_off())];
    let (_, mut reference) = play(graph(effects, &notes));
    let expected = render(&mut reference, 8_000);
    assert!(expected[..3_000].iter().any(|sample| sample.abs() > 0.01));
    assert_silent(&expected[3_000..6_000]);
    assert_silent(&expected[7_000..]);

    let (mut controller, mut engine) = play(graph(effects, &notes));
    assert_same_pcm(&render(&mut engine, 601), &expected[..601]);
    assert!(
        controller
            .replace_graph_live(graph(effects, &notes), 2)
            .is_ok()
    );
    assert_same_pcm(&render(&mut engine, 7_399), &expected[601..]);
}

#[test]
fn live_chord_edit_keeps_pending_strums_and_releases_the_original_pitches() {
    let mut chord = MidiEffect::new(MidiEffectKind::Chord);
    chord.params[7] = 20.0;
    let notes = [
        (0, note_on()),
        (2_400, note_off()),
        (3_000, note_on()),
        (4_000, note_off()),
    ];
    let (_, mut reference) = play(graph(std::slice::from_ref(&chord), &notes));
    let expected = render(&mut reference, 5_000);
    let (mut controller, mut engine) = play(graph(std::slice::from_ref(&chord), &notes));
    assert_same_pcm(&render(&mut engine, 512), &expected[..512]);

    chord.params[0] = 3.0; // A minor third applies to the next NoteOn.
    chord.params[7] = 0.0;
    assert!(
        controller
            .replace_graph_live(graph(&[chord], &notes), 2)
            .is_ok()
    );
    let out = render(&mut engine, 4_488);
    assert_same_pcm(&out[..3_000 - 512], &expected[512..3_000]);
    assert_ne!(&out[3_000 - 512..4_000 - 512], &expected[3_000..4_000]);
    assert_silent(&out[4_000 - 512..]);
}

fn assert_live_remap_releases_original_pitch(
    mut effect: MidiEffect,
    edit: impl FnOnce(&mut MidiEffect),
) {
    let notes = [
        (0, note_on()),
        (2_400, note_off()),
        (3_000, note_on()),
        (4_000, note_off()),
    ];
    let (_, mut reference) = play(graph(std::slice::from_ref(&effect), &notes));
    let expected = render(&mut reference, 5_000);
    assert!(expected[..2_400].iter().any(|sample| sample.abs() > 0.01));
    assert_silent(&expected[2_400..3_000]);

    let (mut controller, mut engine) = play(graph(std::slice::from_ref(&effect), &notes));
    assert_same_pcm(&render(&mut engine, 512), &expected[..512]);
    edit(&mut effect);
    assert!(
        controller
            .replace_graph_live(graph(&[effect], &notes), 2)
            .is_ok()
    );
    let out = render(&mut engine, 4_488);
    assert_same_pcm(&out[..3_000 - 512], &expected[512..3_000]);
    let next_note = &out[3_000 - 512..4_000 - 512];
    assert!(next_note.iter().any(|sample| sample.abs() > 0.01));
    assert_ne!(next_note, &expected[3_000..4_000]);
    assert_silent(&out[4_000 - 512..]);
}

#[test]
fn live_scale_edit_releases_original_pitch() {
    let mut scale = MidiEffect::new(MidiEffectKind::Scale);
    scale.params[2] = 1.0; // Fold.
    assert_live_remap_releases_original_pitch(scale, |edited| {
        edited.params[0] = 2.0; // D.
        edited.params[1] = 1.0; // Major.
    });
}

#[test]
fn live_pitch_range_edit_releases_original_pitch() {
    let mut pitch = MidiEffect::new(MidiEffectKind::Pitch);
    pitch.params[0] = 12.0;
    assert_live_remap_releases_original_pitch(pitch, |edited| {
        edited.params[1] = f32::from(NOTE + 1);
    });
}

#[test]
fn removing_chord_during_a_held_note_leaves_only_the_dry_note() {
    const SWAP_FRAME: usize = 1_200;
    const RELEASE_FRAME: usize = 2_781;
    let mut chord = MidiEffect::new(MidiEffectKind::Chord);
    chord.params[7] = 20.0; // One generated tone sounding, another still queued.
    let notes = [(0, note_on()), (RELEASE_FRAME as u64, note_off())];
    let (mut controller, mut engine) = play(graph(&[chord], &notes));
    assert!(
        render(&mut engine, SWAP_FRAME)
            .iter()
            .any(|sample| sample.abs() > 0.01)
    );
    assert!(controller.replace_graph_live(graph(&[], &notes), 2).is_ok());
    let out = render(&mut engine, 3_000);
    let (mut dry_controller, mut dry) = play(graph(&[], &notes));
    dry_controller
        .seek_arrangement(SWAP_FRAME as u64, 1)
        .unwrap();
    let expected = render(&mut dry, out.len());
    let fade = LIVE_SWAP_FADE_FRAMES as usize;
    assert!(
        expected[fade..RELEASE_FRAME - SWAP_FRAME]
            .iter()
            .any(|sample| sample.abs() > 0.01)
    );
    assert_same_pcm(&out[fade..], &expected[fade..]);
    assert_silent(&out[RELEASE_FRAME - SWAP_FRAME..]);
}

#[test]
fn removing_chord_releases_its_notes_on_the_adopted_plugin_worker() {
    let notes = [(0, note_on())];
    let plugin_graph = |effects: &[MidiEffect]| {
        let (mut effect, worker) = live_plugin_pair();
        effect.set_runtime_key(17);
        let mut track = NodeSpec::midi(TRACK);
        track.source = Source::Silence;
        track.midi_fx = MidiFxChain::from_effects(effects, 15);
        track.effects.add_live(effect);
        (graph_with_track(track, &notes), worker)
    };
    let (with_chord, mut worker) = plugin_graph(&[MidiEffect::new(MidiEffectKind::Chord)]);
    let (mut controller, mut engine) = play(with_chord);
    render(&mut engine, LIVE_BLOCK);
    let first = worker.recv().unwrap();
    assert!(
        first.midi[..usize::from(first.midi_count)]
            .iter()
            .any(|event| event.message() == LiveMidiMessage::NoteOn(64, 100))
    );

    let (without_chord, _replacement_worker) = plugin_graph(&[]);
    assert!(controller.replace_graph_live(without_chord, 2).is_ok());
    render(&mut engine, LIVE_BLOCK);
    let next = worker.recv().unwrap();
    assert_eq!(
        next.sequence,
        first.sequence + 1,
        "the running bridge was adopted"
    );
    let messages: Vec<_> = next.midi[..usize::from(next.midi_count)]
        .iter()
        .map(|event| event.message())
        .collect();
    assert_eq!(
        messages,
        [LiveMidiMessage::Panic, LiveMidiMessage::NoteOn(NOTE, 100)]
    );
}
