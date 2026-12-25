// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput};

/// Where `label` is drawn, topmost first.
fn text_centers(output: &egui::FullOutput, label: &str) -> Vec<Pos2> {
    let mut found = Vec::new();
    let mut stack: Vec<_> = output.shapes.iter().map(|clipped| &clipped.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                found.push(text.pos + text.galley.size() / 2.0);
            }
            egui::Shape::Vec(children) => stack.extend(children.iter()),
            _ => {}
        }
    }
    found.sort_by(|a, b| a.y.total_cmp(&b.y));
    found
}

fn draw(ctx: &egui::Context, studio: &mut Studio, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| studio.detail_panel(ctx))
}

fn click(ctx: &egui::Context, studio: &mut Studio, pos: Pos2) -> egui::FullOutput {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    draw(ctx, studio, vec![Event::PointerMoved(pos)]);
    draw(ctx, studio, vec![button(true)]);
    draw(ctx, studio, vec![button(false)]);
    draw(ctx, studio, vec![])
}

/// A drum track with a one-hit clip, open in the DRUM SEQUENCER tab.
fn sequencer() -> (Studio, egui::Context, u64) {
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.load_native_device(None, DRUM_RACK_BANK);
    let track = studio.selected_track.unwrap();
    let clip = studio.project.track_mut(track).unwrap().clips[0].id;
    let ClipKind::Midi(midi) = &mut studio.project.track_mut(track).unwrap().clips[0].kind else {
        panic!("midi clip")
    };
    midi.notes.push(MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 36,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 4),
        velocity: 100,
        muted: false,
    });
    studio.select_arrangement_clip(track, clip, false, false);
    studio.select_detail_tab(Detail::DrumSequencer, false);
    (studio, ctx, track)
}

fn rack(studio: &Studio, track: u64) -> DrumRackState {
    let track = studio.project.tracks.iter().find(|t| t.id == track);
    let instrument = track.unwrap().instrument.as_ref().unwrap();
    instrument.drum_rack.clone().unwrap()
}

#[test]
fn the_sequencer_changes_the_kit_beside_the_bank_and_keeps_the_steps() {
    let (mut studio, ctx, track) = sequencer();
    let output = draw(&ctx, &mut studio, vec![]);
    let kit = text_centers(&output, "Boom Kit")[0];
    let bank = text_centers(&output, "bank A")[0];
    assert!(
        kit.x < bank.x && (kit.y - bank.y).abs() < 4.0,
        "{kit} {bank}"
    );

    let steps = serde_json::to_value(&studio.project.tracks[0].clips).unwrap();
    let popup = click(&ctx, &mut studio, kit);
    let punch = text_centers(&popup, "Punch Kit")[0];
    let output = click(&ctx, &mut studio, punch);
    let loaded = rack(&studio, track);
    assert_eq!(loaded.kit.as_deref(), Some("Punch Kit"));
    assert!(loaded.pads.iter().all(|pad| matches!(&pad.sample,
        Some(SampleRef::Factory { kit, .. }) if kit == "Punch Kit")));
    assert!(!text_centers(&output, "Punch Kit").is_empty());
    let after = serde_json::to_value(&studio.project.tracks[0].clips).unwrap();
    assert_eq!(after, steps, "a kit change must not touch the beat");
}

#[test]
fn a_kit_loads_mixed_and_a_pad_reset_returns_to_that_volume() {
    let pads = default_drum_rack().pads;
    let gain = |note: u8| pads.iter().find(|pad| pad.note == note).unwrap().gain;
    let (kick, snare, closed_hat) = (gain(36), gain(38), gain(42));
    assert!(
        closed_hat < kick && closed_hat < snare,
        "{kick} {snare} {closed_hat}"
    );
    assert_eq!(pad_reset_gain(&pads, 6), closed_hat);

    let mut own = pads;
    own[6].sample = Some(SampleRef::File {
        path: "own.wav".into(),
    });
    assert_eq!(pad_reset_gain(&own, 6), 1.0);
}

#[test]
fn a_kit_on_bank_b_leaves_bank_a_and_pad_outputs_alone() {
    let (mut studio, _, track) = sequencer();
    studio.edit_drum_rack(track, false, |rack| {
        rack.set_output_track(DrumBank::B, 2, Some(99));
    });
    let before = rack(&studio, track);
    let kit = &factory_kits()[1];
    studio.load_drum_kit(track, DrumBank::B, &KitChoice::Factory(kit));
    let after = rack(&studio, track);
    assert_eq!((&after.pads, &after.kit), (&before.pads, &before.kit));
    assert_eq!(after.pad_outputs, before.pad_outputs);
    let name = |rack: &DrumRackState, library| {
        let pads = editable_bank(rack, DrumBank::B);
        assert_eq!(pads[0].note, 52);
        bank_kit_name(rack, DrumBank::B, &pads, library)
    };
    assert_eq!(name(&after, None), kit.name);

    // A pack's kit is named by its sounds, and only while they all belong to it.
    let pads = [(36, "k.wav"), (42, "h.wav")].map(|(note, path)| daw_core::content::KitPadDef {
        note,
        path: path.into(),
        role: String::new(),
        choke: None,
    });
    let pack_kit = KitDef {
        name: "Room".into(),
        pads: pads.to_vec(),
        mapping: String::new(),
        preview_role: String::new(),
    };
    let library = ContentLibrary {
        root: PathBuf::new(),
        packs: vec![daw_core::content::InstalledPack {
            dir: PathBuf::new(),
            manifest: daw_core::content::PackManifest {
                id: "pack".into(),
                kits: vec![pack_kit.clone()],
                ..Default::default()
            },
            assets: Vec::new(),
        }],
        errors: Vec::new(),
    };
    studio.load_drum_kit(
        track,
        DrumBank::B,
        &KitChoice::Pack("pack".into(), pack_kit),
    );
    let mut loaded = rack(&studio, track);
    assert_eq!(name(&loaded, Some(&library)), "Room");
    replace_pad_sound(&mut loaded, DrumBank::B, 0, own_sample());
    assert_eq!(name(&loaded, Some(&library)), "custom kit");

    studio.load_drum_kit(track, DrumBank::B, &KitChoice::Empty);
    let after = rack(&studio, track);
    assert_eq!(name(&after, None), "empty");
    assert_eq!(after.pads, before.pads);
}

fn own_sample() -> Option<SampleRef> {
    Some(SampleRef::File {
        path: "own.wav".into(),
    })
}

#[test]
fn a_kit_change_is_one_undo_step() {
    let (mut studio, _, track) = sequencer();
    let selection = EditorSelection::default;
    studio.history = ProjectHistory::new(&studio.project);
    let before = rack(&studio, track);
    let steps = studio.history.undo_len();
    let kit = KitChoice::Factory(&factory_kits()[2]);
    studio.load_drum_kit(track, DrumBank::A, &kit);
    studio
        .history
        .observe(&mut studio.project, selection(), false);
    assert_eq!(studio.history.undo_len(), steps + 1);
    studio.history.undo(&mut studio.project, selection());
    assert_eq!(rack(&studio, track), before);
}

#[test]
fn a_kit_waits_for_every_kind_of_take() {
    let (mut studio, _, track) = sequencer();
    let before = rack(&studio, track);
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 0,
        telemetry: Arc::default(),
        graph_swaps: 0,
        awaiting_fresh_graph: false,
        interrupted_end: None,
        tracks: Vec::new(),
        mix: None,
        ending: false,
        return_to_arrangement: false,
        failure: None,
    });
    let kit = KitChoice::Factory(&factory_kits()[1]);
    studio.load_drum_kit(track, DrumBank::A, &kit);
    assert_eq!(rack(&studio, track), before);
    assert_eq!(studio.status, "finish the take before changing kits");
    studio.session_performance = None;
    studio.load_drum_kit(track, DrumBank::A, &kit);
    assert_eq!(rack(&studio, track).kit.as_deref(), Some("Punch Kit"));
}

#[test]
fn a_new_sound_on_a_pad_gets_its_own_volume_unless_the_user_set_one() {
    let mut rack = default_drum_rack();
    assert!(rack.pads[6].gain < 0.7, "the hat sits low in the mix");
    let others = |rack: &DrumRackState| {
        let mut pads = rack.pads.clone();
        pads.remove(6);
        pads
    };
    let before = others(&rack);
    replace_pad_sound(&mut rack, DrumBank::A, 6, own_sample());
    assert_eq!((rack.pads[6].gain, &rack.kit), (1.0, &None));
    // Another kit's hat goes to its own place in the mix.
    let dust = drum_rack_from_kit(&factory_kits()[3]).pads[6].clone();
    replace_pad_sound(&mut rack, DrumBank::A, 6, dust.sample.clone());
    assert_eq!(rack.pads[6].gain, dust.gain);
    rack.pads[6].gain = 0.33;
    replace_pad_sound(&mut rack, DrumBank::A, 6, own_sample());
    assert_eq!(rack.pads[6].gain, 0.33);
    assert_eq!(others(&rack), before);
}
