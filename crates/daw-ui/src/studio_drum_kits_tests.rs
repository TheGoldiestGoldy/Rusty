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
    let mut hat = pads[6].clone();
    assert_eq!(pad_reset_gain(&hat), closed_hat);
    hat.sample = own_sample();
    assert_eq!(pad_reset_gain(&hat), 1.0);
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
    let kit = pack_kit([(36, "k.wav"), (42, "h.wav")]);
    let library = library(&kit);
    studio.load_drum_kit(track, DrumBank::B, &KitChoice::Pack("pack".into(), kit));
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

fn pack_kit(paths: [(u8, &str); 2]) -> KitDef {
    KitDef {
        name: "Room".into(),
        pads: paths
            .map(|(note, path)| daw_core::content::KitPadDef {
                note,
                path: path.into(),
                role: String::new(),
                choke: None,
            })
            .to_vec(),
        mapping: String::new(),
        preview_role: String::new(),
    }
}

fn library(kit: &KitDef) -> ContentLibrary {
    ContentLibrary {
        root: PathBuf::new(),
        packs: vec![daw_core::content::InstalledPack {
            dir: PathBuf::new(),
            manifest: daw_core::content::PackManifest {
                id: "pack".into(),
                kits: vec![kit.clone()],
                ..Default::default()
            },
            assets: Vec::new(),
        }],
        errors: Vec::new(),
    }
}

pub(in crate::studio) fn audio_take(track_id: u64) -> ActiveRecording {
    ActiveRecording {
        input_stream: None,
        #[cfg(feature = "native-pipewire")]
        native: None,
        tap: None,
        timing: None,
        stop: Arc::new(AtomicBool::new(false)),
        worker: None,
        dropped: Arc::new(AtomicU64::new(0)),
        path: PathBuf::new(),
        track_id,
        start_frame: 0,
        arm_frame: 0,
        armed_ns: 0,
        clock: Arc::new(CaptureClock::default()),
        output_delay_frames: 0,
        calibration: None,
        preview: Arc::new(CapturePreview::new()),
        alignment: RecordingAlignment::default(),
        progress_frames: 0,
        progress_at: Instant::now(),
        passes: None,
    }
}

fn begin_take(studio: &mut Studio, take: &str, track: u64) {
    match take {
        "audio" => studio.recorder = Some(audio_take(track)),
        "midi" => {
            studio.midi_take = Some(MidiTake::new(
                track,
                0,
                48_000,
                daw_core::TempoMap::default(),
            ));
        }
        _ => {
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
        }
    }
}

fn end_take(studio: &mut Studio) {
    studio.recorder = None;
    studio.midi_take = None;
    studio.session_performance = None;
}

/// Every way to put another kit or sound on a rack, in every kind of take.
/// None may change the project: the rack could not follow until the take ends.
#[test]
fn kits_and_pad_sounds_wait_for_every_kind_of_take() {
    let (mut studio, ctx, track) = sequencer();
    let kit = pack_kit([(36, "k.wav"), (42, "h.wav")]);
    studio.factory.library = Some(Arc::new(library(&kit)));
    let dropped = LibraryItem::FactoryKit("pack".into(), 0);
    let menu = KitChoice::Factory(&factory_kits()[1]);
    let punch = BuiltinInstrument::drum_rack(drum_rack_from_kit(&factory_kits()[1]));
    let preset = daw_core::instrument_preset(&punch, "Punch");
    let before = serde_json::to_value(&studio.project).unwrap();
    for take in ["audio", "midi", "session"] {
        begin_take(&mut studio, take, track);
        studio.soundfont_rebuild_pending = false;
        let mut refused = |way: &str, act: &mut dyn FnMut(&mut Studio)| {
            studio.status.clear();
            act(&mut studio);
            assert!(
                studio.status.contains("finish the take"),
                "{take} {way}: {}",
                studio.status
            );
            let after = serde_json::to_value(&studio.project).unwrap();
            assert_eq!(after, before, "{take} {way}");
            assert!(!studio.soundfont_rebuild_pending, "{take} {way}");
        };
        refused("menu", &mut |s| s.load_drum_kit(track, DrumBank::A, &menu));
        refused("drop", &mut |s| {
            s.apply_library_drop(Some(track), dropped.clone());
        });
        refused("loader", &mut |s| {
            assert!(!s.load_factory_kit(Some(track), "pack", &kit));
        });
        refused("device", &mut |s| {
            s.load_native_device(Some(track), DRUM_RACK_BANK);
        });
        refused("preset", &mut |s| {
            let target = PresetTarget::Instrument { track };
            s.status = s.apply_device_preset(target, &preset).unwrap_err();
        });
        // The rack's own CLEAR key.
        refused("clear", &mut |s| {
            s.select_detail_tab(Detail::Channel, false);
            s.detail_height = 800.0;
            draw(&ctx, s, vec![]);
            let output = draw(&ctx, s, vec![]);
            let clear = text_centers(&output, "CLEAR")[0];
            click(&ctx, s, clear);
        });
        end_take(&mut studio);
    }
    studio.apply_library_drop(Some(track), dropped);
    assert_eq!(rack(&studio, track).kit.as_deref(), Some("Room"));
}

/// Undo, redo and a click in the history wait for the take, whichever kind it
/// is, and lose nothing: the same steps work once it has ended.
#[test]
fn undo_waits_for_every_kind_of_take() {
    let (mut studio, _ctx, track) = sequencer();
    let kits = factory_kits();
    studio.load_drum_kit(track, DrumBank::A, &KitChoice::Factory(&kits[1]));
    studio.history_step(false);
    studio.history_step(true);
    studio.load_drum_kit(track, DrumBank::A, &KitChoice::Factory(&kits[2]));
    let newest = serde_json::to_value(&studio.project).unwrap();
    studio.history_step(false);
    let state = |studio: &Studio| {
        let project = serde_json::to_value(&studio.project).unwrap();
        (
            project,
            studio.history.position(),
            studio.history.redo.len(),
        )
    };
    let middle = state(&studio);
    assert!(middle.1 > 0 && middle.2 > 0 && middle.0 != newest);
    for take in ["audio", "midi", "session"] {
        begin_take(&mut studio, take, track);
        type Way<'a> = (&'a str, &'a dyn Fn(&mut Studio));
        let ways: [Way; 4] = [
            ("undo", &|s| s.history_step(false)),
            ("redo", &|s| s.history_step(true)),
            ("jump back", &|s| s.history_jump_to(0)),
            ("jump ahead", &|s| s.history_jump_to(middle.1 + middle.2)),
        ];
        for (way, act) in ways {
            studio.error = None;
            act(&mut studio);
            let error = studio.error.clone().unwrap_or_default();
            assert!(error.contains("finish recording"), "{take} {way}: {error}");
            assert_eq!(state(&studio), middle, "{take} {way}");
        }
        end_take(&mut studio);
    }
    studio.history_step(true);
    assert_eq!(state(&studio).0, newest);
    studio.history_step(false);
    assert_eq!(state(&studio), middle);
}

/// Replacing the drum that limits a pack kit's level must not make its other
/// pads look as if the user had set them.
#[test]
fn pack_pads_and_layered_pads_keep_their_place_when_a_neighbour_changes() {
    let levels: daw_engine::drum_mix::DrumLevels =
        serde_json::from_str(include_str!("../../daw-engine/src/drum_levels.json")).unwrap();
    let pack = &levels.content["phazite-sounds"];
    let mut quiet: Vec<_> = pack
        .iter()
        .filter(|(_, level)| level.kick < -13.0)
        .collect();
    quiet.sort_by_key(|(path, _)| path.as_str());
    let find = |role| {
        let (path, _) = quiet.iter().find(|(_, level)| level.role == role).unwrap();
        path.as_str()
    };
    use daw_engine::drum_mix::DrumRole;
    let kit = pack_kit([(36, find(DrumRole::Kick)), (38, find(DrumRole::Snare))]);
    let mut rack = drum_rack_from_content_kit("phazite-sounds", &kit);
    let snare = rack.pads[2].gain;
    assert!(snare < 0.9, "{snare}");
    replace_pad_sound(&mut rack, DrumBank::A, 0, own_sample());
    assert_eq!(pad_reset_gain(&rack.pads[2]), snare);
    replace_pad_sound(&mut rack, DrumBank::A, 2, own_sample());
    assert_eq!(rack.pads[2].gain, 1.0);

    let mut rack = default_drum_rack();
    let hat = rack.pads[6].gain;
    let mut layers = daw_core::drum_rack::DrumLayers::default();
    layers.slots[0] = Some(daw_core::drum_rack::DrumLayer {
        sample: rack.pads[6].sample.clone().unwrap(),
        gain: 1.0,
        tune_st: 0.0,
        start_frame: 0,
        min_velocity: 1,
        max_velocity: 127,
    });
    rack.pads[6].layers = Some(Box::new(layers));
    assert_eq!(pad_reset_gain(&rack.pads[6]), hat);
    replace_pad_sound(&mut rack, DrumBank::A, 6, own_sample());
    assert_eq!(rack.pads[6].gain, 1.0);
}

#[test]
fn undoing_a_new_pad_sound_brings_back_its_volume() {
    let (mut studio, _, track) = sequencer();
    let selection = EditorSelection::default;
    studio.history = ProjectHistory::new(&studio.project);
    let before = rack(&studio, track);
    studio.edit_drum_rack(track, true, |rack| {
        replace_pad_sound(rack, DrumBank::A, 6, own_sample());
    });
    studio
        .history
        .observe(&mut studio.project, selection(), false);
    assert_ne!(rack(&studio, track), before);
    studio.history.undo(&mut studio.project, selection());
    assert_eq!(rack(&studio, track), before);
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
