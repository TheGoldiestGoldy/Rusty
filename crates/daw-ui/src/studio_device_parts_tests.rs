// SPDX-License-Identifier: GPL-3.0-or-later

use super::super::studio_device_strip::device_strip_tests::{Strip, boxes, center, orange, texts};
use super::*;
use daw_core::device_rack::RackMacro;
use egui::{Event, PointerButton};

const KEYS: [egui::Key; 2] = [egui::Key::Delete, egui::Key::Backspace];

/// A drum rack on a MIDI channel. Pad 3 has a tune and layers of its own.
fn drum_strip() -> Strip {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |track| {
        let mut rack = default_drum_rack();
        let pad = &mut rack.pads[2];
        pad.tune_st = -3.0;
        pad.choke = Some(2);
        let mut layers = DrumLayers::default();
        layers.slots[0] = pad.sample.clone().map(|sample| DrumLayer {
            sample,
            gain: 0.5,
            tune_st: 0.0,
            start_frame: 0,
            min_velocity: 1,
            max_velocity: 127,
        });
        pad.layers = Some(Box::new(layers));
        track.instrument = Some(BuiltinInstrument::drum_rack(rack));
    });
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    strip
}

fn pads(strip: &Strip) -> &[DrumPad] {
    let instrument = strip.studio.project.tracks[0].instrument.as_ref();
    &instrument.unwrap().drum_rack.as_ref().unwrap().pads
}

fn click_pad(strip: &mut Strip, pad: usize) {
    strip.frame(vec![]);
    let geometry = strip.studio.drum_ui.pad_drop_geometry.as_ref();
    let rect = geometry.unwrap().visible_pad_rects[pad];
    assert!(rect.is_positive(), "pad {pad} is visible");
    strip.frame(vec![Event::PointerMoved(rect.center())]);
    strip.click(rect.center());
    strip.frame(vec![]);
}

/// What changed since the last step is one undo step, and undo takes it back.
fn one_undo(strip: &mut Strip) {
    let selection = strip.studio.editor_selection();
    let history = &mut strip.studio.history;
    history.observe(&mut strip.studio.project, selection, false);
    assert_eq!(strip.studio.history.undo_len(), 1, "one undo step");
    strip.studio.history_step(false);
}

/// The key empties the pad as CLEAR does: its sound and layers go, its
/// settings and every other pad stay, and one undo brings all of it back.
#[test]
fn delete_and_backspace_empty_the_highlighted_pad_and_one_undo_brings_it_back() {
    for key in KEYS {
        let mut strip = drum_strip();
        let before = strip.studio.project.clone();
        assert!(pads(&strip)[2].sample.is_some(), "the kit fills the pad");
        click_pad(&mut strip, 2);
        assert_eq!(orange(&strip.frame(vec![])), [false], "only the pad is lit");
        strip.key(key);
        let (now, then) = (pads(&strip), pads_of(&before));
        assert!(
            now[2].sample.is_none() && now[2].layers.is_none(),
            "{key:?}"
        );
        assert_eq!((now[2].tune_st, now[2].choke), (-3.0, Some(2)), "{key:?}");
        for pad in (0..DRUM_PADS).filter(|pad| *pad != 2) {
            assert_eq!(now[pad], then[pad], "{key:?}: pad {pad} stays");
        }
        assert_eq!(strip.channels(), [7], "{key:?}");
        assert!(
            strip.studio.status.starts_with("cleared pad 03"),
            "{}",
            strip.studio.status
        );
        one_undo(&mut strip);
        assert!(strip.studio.project == before, "{key:?}: undo");
    }
}

/// A click on a pad gives the pads the keyboard, and they keep it. Ctrl+Z
/// must still undo then: only a text field keeps that key for itself.
#[test]
fn ctrl_z_brings_the_pad_back_while_the_pads_have_the_keyboard() {
    let mut strip = drum_strip();
    let before = strip.studio.project.clone();
    click_pad(&mut strip, 2);
    strip.key(egui::Key::Delete);
    assert!(pads(&strip)[2].sample.is_none());
    assert!(
        strip.studio.drum_ui.keyboard_focus,
        "the pads have the keys"
    );
    strip.ctrl_z();
    assert!(strip.studio.project == before, "ctrl+z did nothing");
}

fn pads_of(project: &Project) -> &[DrumPad] {
    let instrument = project.tracks[0].instrument.as_ref();
    &instrument.unwrap().drum_rack.as_ref().unwrap().pads
}

/// A knob, a key or a label of the pad belongs to the pad. Delete after one
/// of them means the pad, never the drum rack around it. The rack's own name
/// row means the rack.
#[test]
fn delete_after_something_of_the_pad_means_the_pad() {
    for legend in ["TUNE", "CHOKE", "MUTE"] {
        let mut strip = drum_strip();
        click_pad(&mut strip, 2);
        let at = center(&strip.frame(vec![]), legend);
        strip.click(at);
        assert_eq!(orange(&strip.frame(vec![])), [false], "{legend}");
        strip.key(egui::Key::Delete);
        assert!(
            strip.studio.project.tracks[0].instrument.is_some(),
            "{legend}: the drum rack went"
        );
        assert!(strip.studio.track_delete.is_empty(), "{legend}");
        assert!(pads(&strip)[2].sample.is_none(), "{legend}");
    }
    let mut strip = drum_strip();
    click_pad(&mut strip, 2);
    let name = center(&strip.frame(vec![]), "DRUM RACK");
    strip.click(name);
    assert_eq!(orange(&strip.frame(vec![])), [true]);
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.tracks[0].instrument.is_none());
}

/// An empty pad has nothing to give: no undo step, and Rusty says so.
#[test]
fn delete_on_an_empty_pad_changes_nothing() {
    let mut strip = drum_strip();
    click_pad(&mut strip, 2);
    strip.key(egui::Key::Delete);
    assert!(pads(&strip)[2].sample.is_none());
    let selection = strip.studio.editor_selection();
    let history = &mut strip.studio.history;
    history.observe(&mut strip.studio.project, selection, false);
    let before = strip.studio.project.clone();
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before);
    assert_eq!(strip.studio.status, "pad 03 is empty.");
    one_undo(&mut strip);
}

fn filter(uid: u64) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Filter);
    effect.uid = uid;
    effect
}

fn cutoff(uid: u64) -> MacroMapping {
    MacroMapping {
        target: MacroTarget::Native {
            uid,
            param: daw_core::params::EffectParam::Cutoff as u16,
        },
        min: 0.0,
        max: 1.0,
    }
}

/// An audio channel with rack 100. "Chain 1" holds a filter (102) and a
/// delay (103), "Chain 2" a compressor (105). Macro 1 moves the filter.
fn rack_strip(chains: usize) -> Strip {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |track| {
        let mut first = RackChain::new(101);
        let mut delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
        delay.uid = 103;
        first.devices = vec![
            RackDevice::Builtin(Box::new(filter(102))),
            RackDevice::Builtin(Box::new(delay)),
        ];
        let mut second = RackChain::new(104);
        second.name = "Chain 2".into();
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.uid = 105;
        second.devices = vec![RackDevice::Builtin(Box::new(comp))];
        let mut macros: [RackMacro; MACRO_COUNT] = Default::default();
        macros[0].value = 0.25;
        macros[0].mappings.push(cutoff(102));
        let mut chains_of = vec![first, second];
        chains_of.truncate(chains);
        track.racks.push(DeviceRack {
            uid: 100,
            kind: RackKind::Audio,
            selector: 0,
            chains: chains_of,
            macros,
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![TrackEffectRef::Rack(100)],
            ..Default::default()
        });
    });
    strip.studio.project.validate_racks().unwrap();
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    strip
}

fn rack(strip: &Strip) -> &DeviceRack {
    &strip.studio.project.tracks[0].racks[0]
}

/// Where `legend` can be clicked, after scrolling the last box until it shows.
fn reach(strip: &mut Strip, legend: &str) -> Pos2 {
    for _ in 0..16 {
        let shapes = strip.frame(vec![]);
        let found = texts(&shapes)
            .into_iter()
            .find(|(text, rect, clip)| text == legend && clip.contains_rect(*rect));
        if let Some((_, rect, _)) = found {
            return rect.center();
        }
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -40.0),
            modifiers: egui::Modifiers::NONE,
        };
        let over = boxes(&shapes).last().expect("a box").center();
        strip.frame(vec![Event::PointerMoved(over), wheel]);
    }
    panic!("{legend:?} never came into view");
}

/// Whether something smaller than a box that holds `legend` wears the edge of
/// a selected box. The strip is zoomed, so the edge has no fixed width here.
fn lit_around(strip: &mut Strip, legend: &str) -> bool {
    lit_rect(strip, legend).is_some()
}

/// The lit part that holds `legend`: the innermost one.
fn lit_rect(strip: &mut Strip, legend: &str) -> Option<Rect> {
    let at = reach(strip, legend);
    let shapes = strip.frame(vec![]);
    let lit = shapes.iter().filter_map(|clipped| match &clipped.shape {
        egui::Shape::Rect(shape)
            if shape.stroke.color == EG_EMBER
                && shape.stroke.width > 1.0
                && shape.rect.contains(at)
                && shape.rect.height() < 300.0 =>
        {
            Some(shape.rect)
        }
        _ => None,
    });
    lit.min_by(|a, b| a.height().total_cmp(&b.height()))
}

/// A click on a chain lights the chain, not the rack's box, and the keys
/// remove that chain alone. One undo brings it back as it was.
#[test]
fn delete_and_backspace_remove_the_highlighted_chain_and_undo_brings_it_back() {
    for key in KEYS {
        let mut strip = rack_strip(2);
        let before = strip.studio.project.clone();
        let at = reach(&mut strip, "Chain 2");
        strip.click(at);
        assert_eq!(
            orange(&strip.frame(vec![])),
            [false, false],
            "only the chain"
        );
        assert!(lit_around(&mut strip, "Chain 2"));
        assert!(!lit_around(&mut strip, "Chain 1"));
        strip.key(key);
        assert_eq!(strip.channels(), [7], "{key:?}");
        assert!(strip.studio.track_delete.is_empty(), "{key:?}");
        assert_eq!(
            rack(&strip).chains,
            [rack_of(&before).chains[0].clone()],
            "{key:?}"
        );
        assert_eq!(rack(&strip).macros, rack_of(&before).macros, "{key:?}");
        assert_eq!(
            strip.studio.status,
            "removed chain 2. ctrl+z brings it back."
        );
        one_undo(&mut strip);
        assert!(strip.studio.project == before, "{key:?}: undo");
    }
}

fn rack_of(project: &Project) -> &DeviceRack {
    &project.tracks[0].racks[0]
}

/// A device inside a chain goes alone, with the macro that moved it. Undo
/// brings the device, its values and the macro back.
#[test]
fn delete_removes_the_highlighted_device_of_a_chain_with_its_macro() {
    let mut strip = rack_strip(2);
    let before = strip.studio.project.clone();
    let chain = reach(&mut strip, "Chain 1");
    strip.click(chain);
    let device = reach(&mut strip, "FILTER");
    strip.click(device);
    assert!(lit_around(&mut strip, "FILTER"));
    assert_eq!(orange(&strip.frame(vec![])), [false, false]);
    strip.key(egui::Key::Delete);
    let left: Vec<_> = rack(&strip).chains[0]
        .devices
        .iter()
        .map(RackDevice::uid)
        .collect();
    assert_eq!(left, [103], "the delay stays");
    assert_eq!(rack(&strip).chains[1], rack_of(&before).chains[1]);
    assert!(rack(&strip).macros[0].mappings.is_empty());
    assert_eq!(rack(&strip).macros[0].value, 0.25);
    assert_eq!(
        strip.studio.status,
        "removed FILTER. ctrl+z brings it back."
    );
    one_undo(&mut strip);
    assert!(strip.studio.project == before);
}

/// The only chain of a rack stays, and Rusty says why. The rack's own name
/// still means the rack.
#[test]
fn the_only_chain_of_a_rack_stays_and_rusty_says_why() {
    let mut strip = rack_strip(1);
    let before = strip.studio.project.clone();
    let at = reach(&mut strip, "Chain 1");
    strip.click(at);
    for key in KEYS {
        strip.key(key);
        assert!(strip.studio.project == before, "{key:?}");
        assert_eq!(strip.studio.status, daw_core::device_rack::LAST_RACK_CHAIN);
    }
    let name = center(&strip.frame(vec![]), "rack");
    strip.click(name);
    assert_eq!(orange(&strip.frame(vec![])), [false, true]);
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.tracks[0].racks.is_empty());
}

/// A chain's instrument goes back to the sine, which can be replaced again.
#[test]
fn delete_on_a_chain_instrument_leaves_the_sine() {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |track| {
        let mut project = Project::new("rack", Tempo::default());
        project.tracks = vec![track.clone()];
        let uid = project.create_instrument_rack(track.id).unwrap();
        let piano = BuiltinInstrument::native(
            daw_core::instruments::PNO1_BANK,
            "Grand Test",
            vec![0.25, 0.75],
        );
        project
            .edit_rack(track.id, uid, |rack| {
                rack.chains[0].instrument = Some(RackInstrument::Native(Box::new(piano)));
                Ok(())
            })
            .unwrap();
        *track = project.tracks.remove(0);
    });
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let before = strip.studio.project.clone();
    let chain = reach(&mut strip, "Chain 1");
    strip.click(chain);
    let instrument = reach(&mut strip, "Grand Test");
    strip.click(instrument);
    assert!(lit_around(&mut strip, "Grand Test"));
    strip.key(egui::Key::Delete);
    assert_eq!(
        rack(&strip).chains[0].instrument,
        Some(RackInstrument::Sine)
    );
    assert_eq!(strip.channels(), [7]);
    assert_eq!(strip.studio.project.tracks[0].racks.len(), 1);
    one_undo(&mut strip);
    assert!(strip.studio.project == before);
}

fn right_click(strip: &mut Strip, pos: Pos2) {
    for pressed in [true, false] {
        let button = Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        strip.frame(vec![Event::PointerMoved(pos), button]);
    }
}

fn has_rows(shapes: &[egui::epaint::ClippedShape], rows: &[&str]) {
    let shown: Vec<_> = texts(shapes).into_iter().map(|(text, ..)| text).collect();
    for row in rows {
        assert!(shown.iter().any(|text| text == row), "{row} in {shown:?}");
    }
}

/// The pad's menu shows the key that empties it, and its row does the same.
#[test]
fn the_pad_menu_shows_the_key_that_empties_the_pad() {
    let mut strip = drum_strip();
    strip.frame(vec![]);
    let geometry = strip.studio.drum_ui.pad_drop_geometry.as_ref();
    let pad = geometry.unwrap().visible_pad_rects[2].center();
    right_click(&mut strip, pad);
    let shapes = strip.frame(vec![]);
    assert_eq!(orange(&shapes), [false], "the pad is the target");
    has_rows(&shapes, &["pad", "clear pad", "DEL"]);
    strip.click(center(&shapes, "clear pad"));
    assert!(pads(&strip)[2].sample.is_none());
    assert!(strip.studio.status.starts_with("cleared pad 03"));
}

/// A chain and a device in it have the menu every other thing has, with the
/// key, and an X at the end of their row as a box has.
#[test]
fn a_rack_part_has_a_menu_with_its_key_and_an_x() {
    let mut strip = rack_strip(2);
    let before = strip.studio.project.clone();
    let at = reach(&mut strip, "Chain 2");
    right_click(&mut strip, at);
    let shapes = strip.frame(vec![]);
    has_rows(&shapes, &["chain", "remove", "DEL"]);
    assert!(
        lit_around(&mut strip, "Chain 2"),
        "a right-click highlights"
    );
    assert_eq!(orange(&shapes), [false, false]);
    strip.click(center(&shapes, "remove"));
    assert_eq!(rack(&strip).chains.len(), 1);
    one_undo(&mut strip);
    assert!(strip.studio.project == before);

    // The X at the end of a row removes that row.
    let at = reach(&mut strip, "Chain 1");
    strip.click(at);
    let at = reach(&mut strip, "DELAY");
    strip.click(at);
    let row = reach(&mut strip, "DELAY");
    let lit = lit_rect(&mut strip, "DELAY").expect("the delay is lit");
    let frame = boxes(&strip.frame(vec![]))[1];
    let zoom = frame.height() / DEVICE_HEIGHT;
    strip.click(Pos2::new(lit.right() - 16.0 * zoom, row.y));
    let left: Vec<_> = rack(&strip).chains[0]
        .devices
        .iter()
        .map(RackDevice::uid)
        .collect();
    assert_eq!(left, [102], "the filter stays");
    assert_eq!(rack(&strip).chains.len(), 2);
}

/// A click elsewhere ends the part's turn: Delete then means what was clicked.
#[test]
fn a_box_clicked_after_a_chain_is_what_delete_removes() {
    let mut strip = rack_strip(2);
    let at = reach(&mut strip, "Chain 2");
    strip.click(at);
    let frame = boxes(&strip.frame(vec![]))[1];
    strip.pick(frame);
    assert_eq!(orange(&strip.frame(vec![])), [false, true]);
    assert!(!lit_around(&mut strip, "Chain 2"));
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.tracks[0].racks.is_empty());
}

/// CLEAR resets every pad that has something to reset. Here the layers were
/// applied empty over the sample the pad kept, so the pad plays nothing.
#[test]
fn clear_resets_a_pad_with_empty_layers_over_a_kept_sample() {
    for by_key in [true, false] {
        let mut strip = drum_strip();
        let instrument = strip.studio.project.tracks[0].instrument.as_mut();
        let rack = instrument.unwrap().drum_rack.as_mut().unwrap();
        rack.pads[2].layers = Some(Box::new(DrumLayers::default()));
        assert!(rack.pads[2].sample.is_some() && rack.pads[2].audible_sample().is_none());
        strip.studio.history = ProjectHistory::new(&strip.studio.project);
        let before = strip.studio.project.clone();
        click_pad(&mut strip, 2);
        if by_key {
            strip.key(egui::Key::Delete);
        } else {
            let geometry = strip.studio.drum_ui.pad_drop_geometry.as_ref();
            let pad = geometry.unwrap().visible_pad_rects[2].center();
            right_click(&mut strip, pad);
            let shapes = strip.frame(vec![]);
            strip.click(center(&shapes, "clear pad"));
        }
        let pad = &pads(&strip)[2];
        let status = &strip.studio.status;
        assert!(pad.sample.is_none() && pad.layers.is_none(), "{status}");
        assert!(status.starts_with("cleared pad 03"), "{status}");
        one_undo(&mut strip);
        assert!(strip.studio.project == before);
    }
}

/// Once the lit chain is gone, EDIT still speaks of a chain and offers
/// nothing: this channel has no pad to clear.
#[test]
fn edit_delete_names_the_chain_after_it_went() {
    let mut strip = rack_strip(2);
    let at = reach(&mut strip, "Chain 2");
    strip.click(at);
    let (label, _, enabled) = strip.studio.delete_target(&strip.ctx, false);
    assert_eq!((label, enabled), ("delete chain", true));
    strip.key(egui::Key::Delete);
    assert_eq!(rack(&strip).chains.len(), 1);
    strip.frame(vec![]);
    let (label, _, enabled) = strip.studio.delete_target(&strip.ctx, false);
    assert_eq!((label, enabled), ("delete chain", false));
}
