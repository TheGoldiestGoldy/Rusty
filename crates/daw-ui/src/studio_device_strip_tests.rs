// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput};

const WINDOW: Vec2 = Vec2::new(2400.0, 1100.0);

pub(in crate::studio) struct Strip {
    pub(in crate::studio) ctx: egui::Context,
    pub(in crate::studio) studio: Studio,
    track: u64,
    pub(in crate::studio) modifiers: egui::Modifiers,
}

impl Strip {
    pub(in crate::studio) fn new(
        kind: TrackKind,
        height: f32,
        edit: impl FnOnce(&mut Track),
    ) -> Self {
        let ctx = eg_test_context();
        // The spacing of the app decides what fits.
        install_midnight_ember_theme(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut studio = Studio::with_sample_rate(48_000);
        let mut track = Track::new(7, "T", kind);
        edit(&mut track);
        studio.project.tracks = vec![track];
        studio.project.ensure_insert_uids();
        studio.selected_track = Some(7);
        studio.detail = Detail::Channel;
        studio.detail_height = height;
        let mut strip = Self {
            ctx,
            studio,
            track: 7,
            modifiers: egui::Modifiers::NONE,
        };
        strip.frame(vec![]);
        strip
    }

    pub(in crate::studio) fn frame(
        &mut self,
        events: Vec<Event>,
    ) -> Vec<egui::epaint::ClippedShape> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, WINDOW)),
            modifiers: self.modifiers,
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        let run = |ctx: &egui::Context| {
            studio.editor_shortcuts(ctx);
            studio.draw_delete_window(ctx);
            studio.detail_panel(ctx);
        };
        self.ctx.run(input, run).shapes
    }

    pub(in crate::studio) fn click(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.frame(vec![Event::PointerMoved(pos), button(pos, pressed)]);
        }
    }

    /// Press a key and let it go, as a tap on a keyboard does. egui calls a
    /// press of a key that is still down a repeat.
    pub(in crate::studio) fn key(&mut self, key: egui::Key) {
        self.frame(vec![key_event(key, true), key_event(key, false)]);
    }

    /// Press a key without letting go. Each further call is the key repeating.
    fn hold(&mut self, key: egui::Key) {
        self.frame(vec![key_event(key, true)]);
    }

    fn release(&mut self, key: egui::Key) {
        self.frame(vec![key_event(key, false)]);
    }

    pub(in crate::studio) fn channels(&self) -> Vec<u64> {
        let tracks = self.studio.project.tracks.iter();
        tracks.map(|track| track.id).collect()
    }

    /// Record what changed as one undo step, then undo it.
    pub(in crate::studio) fn undo(&mut self) {
        let selection = self.studio.editor_selection();
        let history = &mut self.studio.history;
        history.observe(&mut self.studio.project, selection, false);
        self.studio.history_step(false);
    }

    /// Press Ctrl+Z on the keyboard, after what changed became one undo step.
    pub(in crate::studio) fn ctrl_z(&mut self) {
        let selection = self.studio.editor_selection();
        let history = &mut self.studio.history;
        history.observe(&mut self.studio.project, selection, false);
        let z = |pressed| Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        self.modifiers = egui::Modifiers::COMMAND;
        self.frame(vec![z(true), z(false)]);
        self.modifiers = egui::Modifiers::NONE;
    }

    /// Click a box beside its controls.
    pub(in crate::studio) fn pick(&mut self, frame: Rect) {
        self.click(frame.left_center() + Vec2::new(4.0, 0.0));
    }

    fn effects(&self) -> &[BuiltinEffect] {
        &self.studio.project.tracks[0].effects
    }
}

pub(in crate::studio) fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(in crate::studio) fn key_event(key: egui::Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn effects(kinds: &[BuiltinEffectKind]) -> impl FnOnce(&mut Track) + use<> {
    let effects: Vec<_> = kinds.iter().map(|kind| BuiltinEffect::new(*kind)).collect();
    move |track| track.effects = effects
}

/// The boxes, from left to right. Only a box has a header band.
pub(in crate::studio) fn boxes(shapes: &[egui::epaint::ClippedShape]) -> Vec<Rect> {
    let rects = |fill: Color32| {
        shapes
            .iter()
            .filter_map(move |clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.fill == fill => Some(shape.rect),
                _ => None,
            })
    };
    let mut boxes: Vec<_> = rects(EG_GRAPHITE)
        .chain(rects(EG_EMBER_LO))
        .filter_map(|band| {
            rects(EG_CARBON).find(|rect| {
                (rect.min - band.min).length() < 0.5 && (rect.right() - band.right()).abs() < 0.5
            })
        })
        .collect();
    boxes.sort_by(|a, b| a.left().total_cmp(&b.left()));
    boxes
}

/// Which boxes are orange, from left to right.
pub(in crate::studio) fn orange(shapes: &[egui::epaint::ClippedShape]) -> Vec<bool> {
    let edges: Vec<_> = shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(shape) if shape.stroke.color == EG_EMBER => Some(shape.rect),
            _ => None,
        })
        .collect();
    let is_edge = |frame: &Rect| {
        edges
            .iter()
            .any(|edge| (edge.min - frame.min).length() < 0.5)
    };
    boxes(shapes).iter().map(is_edge).collect()
}

/// The X of a box, wherever the strip's zoom has put it.
fn close_key(frame: Rect) -> Pos2 {
    let zoom = frame.height() / DEVICE_HEIGHT;
    frame.right_top() + Vec2::new(-18.0, 17.0) * zoom
}

pub(in crate::studio) fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect, Rect)> {
    let mut found = Vec::new();
    for clipped in shapes {
        let mut stack = vec![&clipped.shape];
        while let Some(shape) = stack.pop() {
            match shape {
                egui::Shape::Text(text) => found.push((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect(),
                    clipped.clip_rect,
                )),
                egui::Shape::Vec(shapes) => stack.extend(shapes),
                _ => {}
            }
        }
    }
    found
}

pub(in crate::studio) fn center(shapes: &[egui::epaint::ClippedShape], legend: &str) -> Pos2 {
    let texts = texts(shapes);
    let found = texts.iter().find(|(text, ..)| text == legend);
    found
        .unwrap_or_else(|| panic!("no {legend:?} in {texts:?}"))
        .1
        .center()
}

type Device = (String, TrackKind, Box<dyn FnOnce(&mut Track)>);

/// Every instrument, MIDI effect and effect that Rusty has.
fn all_devices() -> Vec<Device> {
    let mut devices: Vec<Device> = Vec::new();
    for kind in BUILTIN_EFFECTS {
        let name = format!("{kind:?}");
        devices.push((name, TrackKind::Audio, Box::new(effects(&[kind]))));
    }
    for kind in MidiEffectKind::ALL {
        let add = move |track: &mut Track| track.midi_effects.push(MidiEffect::new(kind));
        devices.push((format!("{kind:?}"), TrackKind::Midi, Box::new(add)));
    }
    let mut instruments = vec![
        BuiltinInstrument::drum_rack(default_drum_rack()),
        BuiltinInstrument::sampler(SamplerState::default()),
        BuiltinInstrument::multisampler(MultiSamplerState::default()),
        BuiltinInstrument::lnf1(*daw_engine::Lnf1Params::default().values()),
    ];
    for kind in daw_engine::NativeKind::ALL {
        let preset = &kind.presets()[0];
        let values = preset.values.to_vec();
        instruments.push(BuiltinInstrument::native(kind.bank(), preset.name, values));
    }
    for instrument in instruments {
        let name = instrument.bank.clone();
        let add = move |track: &mut Track| track.instrument = Some(instrument);
        devices.push((name, TrackKind::Midi, Box::new(add)));
    }
    devices
}

/// Labels of the pages that some devices have.
const PAGES: [&str; 14] = [
    "time",
    "key",
    "low",
    "low out",
    "mid",
    "mid out",
    "high",
    "high out",
    "shape",
    "hall",
    "timing",
    "expression",
    "velocities",
    "options",
];

/// Whether `text` names a page. Most devices number theirs, as in "2 filter".
fn is_page(text: &str) -> bool {
    let numbered = text.split_once(' ').is_some_and(|(number, name)| {
        matches!(number.as_bytes(), [b'1'..=b'9'])
            && name != "ms"
            && name.chars().all(|c| c.is_ascii_lowercase())
    });
    numbered || PAGES.contains(&text)
}

impl Strip {
    /// How far the contents of any box reach past it in the next frame.
    fn overflow(&mut self) -> Vec<Vec2> {
        let id = egui::Id::new("device-overflow");
        self.ctx.data_mut(|data| data.remove::<Vec<Vec2>>(id));
        self.frame(vec![]);
        self.ctx
            .data(|data| data.get_temp::<Vec<Vec2>>(id))
            .unwrap_or_default()
    }
}

#[test]
fn every_device_shows_its_whole_face_in_its_box() {
    let mut cut = Vec::new();
    let mut opened = HashMap::new();
    for (name, kind, add) in all_devices() {
        let mut strip = Strip::new(kind, 420.0, add);
        let mut pages = vec!["first page".to_owned()];
        let shapes = strip.frame(vec![]);
        assert!(!boxes(&shapes).is_empty(), "{name} has no box");
        let shown = texts(&shapes);
        pages.extend(
            shown
                .into_iter()
                .map(|(text, ..)| text)
                .filter(|text| is_page(text)),
        );
        // LDR-3 has seven named tabs, some with a second row of controls.
        // Click every route in the real strip, including its initial page.
        let ladder = name == daw_core::LDR3_BANK;
        if ladder {
            pages.extend(
                [
                    "filter tone",
                    "filter sweep",
                    "osc one",
                    "osc two",
                    "osc three",
                    "mix levels",
                    "mix output",
                    "amp",
                    "mod lfo",
                    "mod glide",
                    "arp notes",
                    "arp clock",
                    "fx",
                ]
                .map(str::to_owned),
            );
        }
        opened.insert(name.clone(), pages.len());
        for page in pages {
            if ladder && page != "first page" {
                for key in page.split_whitespace() {
                    let at = center(&strip.frame(vec![]), key);
                    strip.click(at);
                }
                let actual = strip.studio.native_panels[&strip.track].page;
                let expected = match page.as_str() {
                    "filter tone" => "filter",
                    "filter sweep" => "sweep",
                    "osc one" => "osc 1",
                    "osc two" => "osc 2",
                    "osc three" => "osc 3",
                    "mix levels" => "mix",
                    "mix output" => "output",
                    "mod lfo" => "mod",
                    "mod glide" => "glide",
                    "arp notes" => "arp",
                    "arp clock" => "timing",
                    v => v,
                };
                assert_eq!(BuiltinKind::Ladder.pages()[actual].label, expected);
            } else if page != "first page" {
                let shown = texts(&strip.frame(vec![]));
                // A knob can have a page's name and leave with its own page.
                let Some((_, rect, _)) = shown.iter().find(|(text, ..)| *text == page) else {
                    continue;
                };
                strip.click(rect.center());
                strip.frame(vec![]);
            }
            for past in strip.overflow() {
                cut.push(format!("{name}, {page}: {past:?} past its box"));
            }
            for (text, rect, clip) in texts(&strip.frame(vec![])) {
                let in_strip = strip.studio.detail_rect.contains(clip.center());
                // Slack for the zoom.
                if in_strip && !clip.expand(1.0).contains_rect(rect) {
                    cut.push(format!("{name}, {page}: {text:?} at {rect:?} in {clip:?}"));
                }
            }
        }
    }
    for kind in daw_engine::NativeKind::ALL {
        assert_eq!(
            opened[kind.bank()],
            // JUNE-6 uses one fixed face and a dedicated full-panel editor.
            if kind == daw_engine::NativeKind::June {
                1
            } else {
                kind.pages().len() + 1
            },
            "{}",
            kind.bank()
        );
    }
    assert!(cut.is_empty(), "cut off:\n{}", cut.join("\n"));
}

/// Layers are longer than the box, so the pad's column must scroll to them.
#[test]
fn pad_layers_scroll_into_reach() {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |track| {
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
    });
    let shapes = strip.frame(vec![]);
    let layers = center(&shapes, "layers");
    strip.click(layers);
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -200.0),
        modifiers: egui::Modifiers::NONE,
    };
    for _ in 0..8 {
        strip.frame(vec![Event::PointerMoved(layers), wheel.clone()]);
    }
    let shapes = strip.frame(vec![]);
    let texts = texts(&shapes);
    let (_, rect, clip) = texts
        .iter()
        .find(|(text, ..)| text == "apply layers")
        .expect("the layer keys are drawn");
    assert!(clip.contains_rect(*rect), "{rect:?} in {clip:?}");
    strip.click(rect.center());
    let track = &strip.studio.project.tracks[0];
    let rack = track
        .instrument
        .as_ref()
        .unwrap()
        .drum_rack
        .as_ref()
        .unwrap();
    assert!(rack.pads[0].layers.is_some());
}

/// The fallback is what sounds while a plug-in is off, so a take must not
/// disable it, and it has a box of its own.
#[test]
fn a_bypassed_plugin_instrument_leaves_its_fallback_playable_in_a_take() {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |track| {
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
        let mut plugin = super::plugin_param_tests::fixture_insert("synth.clap".into());
        plugin.enabled = false;
        track.live_inserts.push(plugin);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            instrument: Some(0),
            instrument_rack: None,
            effects: Vec::new(),
        });
    });
    strip.studio.project.ensure_insert_uids();
    let uid = strip.studio.project.tracks[0].live_inserts[0].uid;
    let chain = strip.studio.project.tracks[0]
        .device_chain
        .as_mut()
        .unwrap();
    chain.instrument = Some(uid);
    assert!(
        strip.studio.project.tracks[0]
            .live_instrument_index()
            .is_some()
    );
    strip.studio.midi_take = Some(MidiTake::new(7, 0, 48_000, daw_core::TempoMap::default()));
    strip.frame(vec![]);
    let shapes = strip.frame(vec![]);
    assert_eq!(boxes(&shapes).len(), 2, "plug-in and fallback");
    assert_ne!(strip.studio.drum_ui.selected_pad, 2);
    let snare = center(&shapes, "SNARE");
    strip.click(snare);
    assert_eq!(strip.studio.drum_ui.selected_pad, 2);
}

#[test]
fn boxes_share_one_height_and_grow_in_proportion_with_the_panel() {
    use BuiltinEffectKind::{Compressor, Eq8, Tuner, VocalReverb};
    let mut before: Option<Vec<Rect>> = None;
    for height in [420.0, 560.0, 700.0, 900.0] {
        let mut strip = Strip::new(
            TrackKind::Midi,
            height,
            effects(&[Eq8, Compressor, VocalReverb, Tuner]),
        );
        let shapes = strip.frame(vec![]);
        let boxes = boxes(&shapes);
        assert!(boxes.len() >= 3, "{height}: {boxes:?}");
        let first = boxes[0];
        for rect in &boxes {
            assert!(
                (rect.top() - first.top()).abs() < 0.5,
                "{height}: {boxes:?}"
            );
            assert!(
                (rect.height() - first.height()).abs() < 0.5,
                "{height}: {boxes:?}"
            );
        }
        // No dead space: only the scroll bar fits under the boxes.
        let left = strip.studio.detail_rect.bottom() - first.bottom();
        assert!(
            (0.0..40.0).contains(&left),
            "{height}: {left} below the boxes"
        );
        // EQ8 and COMP keep their shape. One zoom step is the most they differ.
        if let Some(before) = &before {
            for (old, new) in before.iter().zip(&boxes) {
                assert!(new.height() > old.height() * 1.15, "{height}");
                let shape = (new.width() / new.height()) / (old.width() / old.height());
                assert!((shape - 1.0).abs() < 0.08, "{height}: {shape}");
            }
        }
        before = Some(boxes);
    }
}

#[test]
fn a_low_panel_keeps_readable_boxes_and_scrolls_them() {
    let kinds = [BuiltinEffectKind::Compressor];
    let mut strip = Strip::new(TrackKind::Audio, 180.0, effects(&kinds));
    let shapes = strip.frame(vec![]);
    let height = boxes(&shapes)[0].height();
    assert!(height >= DEVICE_HEIGHT * MIN_ZOOM - 1.0, "{height}");
    let title = center(&shapes, "COMP");
    let over = Pos2::new(title.x, title.y + 40.0);
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -60.0),
        modifiers: egui::Modifiers::NONE,
    };
    for _ in 0..6 {
        strip.frame(vec![Event::PointerMoved(over), wheel.clone()]);
    }
    let shapes = strip.frame(vec![]);
    assert!(
        boxes(&shapes)[0].top() < title.y - 40.0,
        "the wheel must scroll"
    );
}

/// At twice the size the pointer must still hit what it points at.
#[test]
fn clicks_wheel_and_drops_land_on_what_a_zoomed_strip_shows() {
    use BuiltinEffectKind::{Compressor, Eq3, Eq8, Utility};
    let kinds = [Compressor, Eq3, Eq8, Utility, Compressor, Eq8];
    let mut strip = Strip::new(TrackKind::Audio, 860.0, effects(&kinds));
    let shapes = strip.frame(vec![]);
    assert!(boxes(&shapes)[0].height() > DEVICE_HEIGHT * 1.9);

    let power = center(&shapes, "on");
    strip.click(power);
    let off: Vec<_> = strip
        .effects()
        .iter()
        .map(|effect| !effect.enabled)
        .collect();
    assert_eq!(off.iter().filter(|off| **off).count(), 1, "{off:?}");

    // Drop a new device in the gap before EQ3.
    let shapes = strip.frame(vec![]);
    let eq3 = boxes(&shapes)
        .into_iter()
        .find(|frame| frame.contains(center(&shapes, "EQ3")))
        .unwrap();
    let gap = Pos2::new(eq3.left() - 12.0, eq3.center().y);
    let start = Pos2::new(20.0, 20.0);
    strip.frame(vec![Event::PointerMoved(start), button(start, true)]);
    egui::DragAndDrop::set_payload(&strip.ctx, LibraryItem::Effect(BuiltinEffectKind::Limiter));
    strip.frame(vec![Event::PointerMoved(gap)]);
    strip.frame(vec![button(gap, false)]);
    let track = &strip.studio.project.tracks[0];
    let order = track.resolved_device_chain().effects;
    let kind = |entry: &TrackEffectRef| match entry {
        TrackEffectRef::Builtin(uid) => {
            track
                .effects
                .iter()
                .find(|effect| effect.uid == *uid)
                .unwrap()
                .kind
        }
        _ => panic!("only built-in effects"),
    };
    let order: Vec<_> = order.iter().map(kind).collect();
    assert_eq!(order[..3], [Compressor, BuiltinEffectKind::Limiter, Eq3]);

    // The wheel moves the strip sideways.
    let id = ChannelStrip::id(strip.track);
    // Over a header, because a knob takes the wheel for itself.
    let shapes = strip.frame(vec![]);
    let over = boxes(&shapes)[1].center_top() + Vec2::new(0.0, 20.0);
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(-120.0, 0.0),
        modifiers: egui::Modifiers::NONE,
    };
    strip.ctx.data_mut(|data| data.remove::<ChannelStrip>(id));
    strip.frame(vec![]);
    let left = |strip: &mut Strip| boxes(&strip.frame(vec![]))[0].left();
    let before = left(&mut strip);
    for _ in 0..6 {
        strip.frame(vec![Event::PointerMoved(over), wheel.clone()]);
    }
    assert!(left(&mut strip) < before - 100.0, "the wheel must scroll");
}

#[test]
fn zoomed_text_is_laid_out_at_the_size_it_is_shown() {
    let kinds = [BuiltinEffectKind::Compressor];
    let size_of = |height: f32| {
        let mut strip = Strip::new(TrackKind::Audio, height, effects(&kinds));
        let shapes = strip.frame(vec![]);
        let zoom = boxes(&shapes)[0].height() / DEVICE_HEIGHT;
        let size = shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == "COMP" => {
                Some(text.galley.job.sections[0].format.font_id.size)
            }
            _ => None,
        });
        (zoom, size.unwrap())
    };
    let (zoom, size) = size_of(860.0);
    assert!(zoom > 1.9);
    assert!((size / 16.0 / zoom - 1.0).abs() < 0.05, "{size} at {zoom}");
}

/// Everything that can be removed, also plug-ins and racks.
fn removable_devices() -> Vec<Device> {
    let insert = |uid| ClapLiveInsert {
        uid,
        bundle: "/nowhere/Echo.clap".into(),
        class_id: String::new(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    };
    let mut devices = all_devices();
    let soundfont = |track: &mut Track| {
        track.instrument = Some(BuiltinInstrument::new("Piano.sf2", "Grand"));
    };
    devices.push(("soundfont".into(), TrackKind::Midi, Box::new(soundfont)));
    let plugin = move |track: &mut Track| track.live_inserts.push(insert(41));
    devices.push(("plug-in".into(), TrackKind::Audio, Box::new(plugin)));
    let synth = move |track: &mut Track| track.live_inserts.push(insert(42));
    devices.push(("plug-in synth".into(), TrackKind::Midi, Box::new(synth)));
    let rack = |track: &mut Track| {
        let mut project = Project::new("rack", Tempo::default());
        track.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Delay)];
        let effect = TrackEffectRef::Builtin(track.effects[0].uid);
        project.tracks = vec![track.clone()];
        project.group_effects(track.id, &[effect]).unwrap();
        *track = project.tracks.remove(0);
    };
    devices.push(("rack".into(), TrackKind::Audio, Box::new(rack)));
    let synth_rack = |track: &mut Track| {
        let mut project = Project::new("rack", Tempo::default());
        project.tracks = vec![track.clone()];
        project.create_instrument_rack(track.id).unwrap();
        *track = project.tracks.remove(0);
    };
    devices.push(("synth rack".into(), TrackKind::Midi, Box::new(synth_rack)));
    devices
}

fn device_total(track: &Track) -> usize {
    track.effects.len()
        + track.midi_effects.len()
        + track.live_inserts.len()
        + track.racks.len()
        + usize::from(track.instrument.is_some())
}

/// The X and the Delete key, for each kind of device, with undo after each.
#[test]
fn every_device_goes_with_its_x_or_the_delete_key_and_comes_back_with_undo() {
    for (name, kind, add) in removable_devices() {
        let mut strip = Strip::new(kind, 420.0, add);
        strip.studio.history = ProjectHistory::new(&strip.studio.project);
        let before = strip.studio.project.clone();
        // An audio track starts with its input, which stays.
        let place = usize::from(kind == TrackKind::Audio);
        let frame = |strip: &mut Strip| boxes(&strip.frame(vec![]))[place];
        assert!(!orange(&strip.frame(vec![])).contains(&true), "{name}");

        // Other keys and labels leave the X its place.
        let shapes = strip.frame(vec![]);
        let key = Rect::from_center_size(close_key(boxes(&shapes)[place]), Vec2::splat(24.0));
        for (text, rect, clip) in texts(&shapes) {
            let under = clip.contains(key.center()) && rect.intersects(key);
            assert!(!under, "{name}: {text:?} is under the x");
        }

        // Nothing is selected yet, so the key has nothing to remove.
        strip.studio.edit_focus = EditFocus::Clips;
        strip.key(egui::Key::Delete);
        assert!(strip.studio.project == before, "{name}");

        let shown = frame(&mut strip);
        strip.pick(shown);
        let lit = orange(&strip.frame(vec![]));
        assert_eq!(lit.iter().position(|lit| *lit), Some(place), "{name}");
        assert_eq!(lit.iter().filter(|lit| **lit).count(), 1, "{name}");
        strip.key(egui::Key::Delete);
        let track = &strip.studio.project.tracks[0];
        assert_eq!(device_total(track), 0, "{name}: {}", strip.studio.status);
        assert!(strip.studio.status.contains("ctrl+z"), "{name}");
        // A second press must not reach another device or the channel.
        let removed = strip.studio.project.clone();
        strip.key(egui::Key::Delete);
        assert!(strip.studio.project == removed, "{name}");
        assert!(strip.studio.track_delete.is_empty(), "{name}");
        strip.undo();
        assert!(strip.studio.project == before, "{name}: undo");
        assert!(orange(&strip.frame(vec![]))[place], "{name}: undo selects");

        strip.studio.edit_focus = EditFocus::Clips;
        let shown = frame(&mut strip);
        strip.click(close_key(shown));
        let track = &strip.studio.project.tracks[0];
        assert_eq!(device_total(track), 0, "{name}: x");
        strip.undo();
        assert!(strip.studio.project == before, "{name}: x undo");
    }
}

#[test]
fn the_input_and_the_default_voice_have_no_x_and_cant_be_selected() {
    for kind in [TrackKind::Audio, TrackKind::Midi] {
        let mut strip = Strip::new(kind, 420.0, |_| {});
        let before = strip.studio.project.clone();
        let frame = boxes(&strip.frame(vec![]))[0];
        strip.pick(frame);
        assert_eq!(orange(&strip.frame(vec![])), [false], "{kind:?}");
        if kind == TrackKind::Midi {
            strip.click(close_key(frame));
        }
        strip.key(egui::Key::Delete);
        assert!(strip.studio.project == before);
    }
}

#[test]
fn shift_selects_a_range_and_delete_removes_it_in_one_step() {
    use BuiltinEffectKind::{Compressor, Delay, Eq3, Limiter};
    let mut strip = Strip::new(
        TrackKind::Audio,
        420.0,
        effects(&[Eq3, Compressor, Delay, Limiter]),
    );
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let before = strip.studio.project.clone();
    let shown = boxes(&strip.frame(vec![]));
    strip.pick(shown[2]);
    strip.modifiers = egui::Modifiers::SHIFT;
    strip.pick(shown[4]);
    strip.modifiers = egui::Modifiers::NONE;
    let lit = orange(&strip.frame(vec![]));
    assert_eq!(lit, [false, false, true, true, true]);
    strip.key(egui::Key::Backspace);
    let kinds: Vec<_> = strip.effects().iter().map(|effect| effect.kind).collect();
    assert_eq!(kinds, [Eq3]);
    strip.undo();
    assert!(strip.studio.project == before);
}

/// Delete only acts on what is orange on the screen.
#[test]
fn delete_leaves_devices_alone_when_they_are_locked_hidden_or_not_in_focus() {
    let mut strip = Strip::new(
        TrackKind::Audio,
        420.0,
        effects(&[BuiltinEffectKind::Compressor]),
    );
    strip
        .studio
        .project
        .tracks
        .push(Track::new(8, "Other", TrackKind::Audio));
    let before = strip.studio.project.clone();
    let frame = boxes(&strip.frame(vec![]))[1];
    strip.pick(frame);
    let picked = strip.studio.edit_focus;
    assert!(picked.is_device_of(7));

    strip.studio.midi_take = Some(MidiTake::new(8, 0, 48_000, daw_core::TempoMap::default()));
    strip.key(egui::Key::Delete);
    strip.click(close_key(frame));
    assert!(strip.studio.project == before, "a take locks devices");
    strip.studio.midi_take = None;

    strip.studio.edit_focus = picked;
    strip.studio.selected_track = Some(8);
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before, "another channel is shown");
    strip.studio.selected_track = Some(7);
    strip.studio.detail = Detail::Mixer;
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before, "the mixer is shown");
    strip.studio.detail = Detail::Channel;
    strip.studio.edit_focus = EditFocus::Automation;
    assert!(!orange(&strip.frame(vec![])).contains(&true));
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before, "automation has the key");
    assert!(strip.studio.track_delete.is_empty());

    strip.studio.edit_focus = picked;
    strip.key(egui::Key::Delete);
    assert!(strip.effects().is_empty());
}

/// The Devices window edits the channel whose strip is below it. An orange
/// box there still goes with the key; nothing else behind a window does.
#[test]
fn delete_reaches_a_selected_device_beside_the_devices_window_and_nothing_else() {
    let mut strip = Strip::new(
        TrackKind::Audio,
        420.0,
        effects(&[BuiltinEffectKind::Compressor]),
    );
    strip
        .studio
        .project
        .tracks
        .push(Track::new(8, "Other", TrackKind::Audio));
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let before = strip.studio.project.clone();
    let frame = boxes(&strip.frame(vec![]))[1];

    strip.studio.show_devices = true;
    strip.studio.click_track_header(8, false);
    for key in [egui::Key::Delete, egui::Key::Backspace] {
        strip.key(key);
        assert!(
            strip.studio.project == before && strip.studio.track_delete.is_empty(),
            "{key:?}: a channel behind the window stays, unasked"
        );
    }
    strip.studio.click_track_header(7, false);
    // The strip shows this channel again from the next frame.
    strip.frame(vec![]);
    strip.pick(frame);
    assert!(strip.studio.edit_focus.is_device_of(7));
    assert!(orange(&strip.frame(vec![])).contains(&true));
    strip.key(egui::Key::Backspace);
    assert!(strip.effects().is_empty(), "the orange box goes");
    strip.undo();
    assert!(strip.studio.project == before);

    // Settings covers the strip: nothing goes while it is open.
    strip.studio.show_devices = false;
    strip.studio.settings.open = true;
    strip.pick(frame);
    assert!(strip.studio.edit_focus.is_device_of(7));
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before, "settings keeps the device");
    strip.studio.settings.open = false;
    strip.key(egui::Key::Delete);
    assert!(strip.effects().is_empty());
}

#[test]
fn a_master_effect_goes_with_its_x_or_the_delete_key() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    strip.studio.project.master.effects = [BuiltinEffectKind::Eq3, BuiltinEffectKind::Limiter]
        .map(BuiltinEffect::new)
        .to_vec();
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    strip.studio.select_master();
    let before = strip.studio.project.clone();
    let shown = boxes(&strip.frame(vec![]));
    assert_eq!(shown.len(), 3);
    strip.pick(shown[0]);
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before, "the master itself stays");
    assert!(strip.studio.track_delete.is_empty());
    strip.click(close_key(shown[1]));
    let kinds = |strip: &Strip| -> Vec<_> {
        let effects = strip.studio.project.master.effects.iter();
        effects.map(|effect| effect.kind).collect()
    };
    assert_eq!(kinds(&strip), [BuiltinEffectKind::Limiter]);
    let frame = boxes(&strip.frame(vec![]))[1];
    strip.pick(frame);
    assert_eq!(orange(&strip.frame(vec![])), [false, true]);
    strip.key(egui::Key::Delete);
    assert!(kinds(&strip).is_empty());
    strip.undo();
    assert!(strip.studio.project == before);
}

/// A channel takes its clips along, so the key only opens the question.
#[test]
fn delete_asks_before_it_removes_the_selected_channels() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    let mut song = Track::new(8, "Song", TrackKind::Midi);
    song.clips.push(Clip {
        id: 80,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::new(Vec::new())),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    });
    strip.studio.project.tracks.push(song);
    strip
        .studio
        .project
        .tracks
        .push(Track::new(9, "Last", TrackKind::Audio));
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let before = strip.studio.project.clone();
    let left = |strip: &Strip| -> Vec<_> {
        let tracks = strip.studio.project.tracks.iter();
        tracks.map(|track| track.id).collect()
    };
    strip.studio.click_track_header(8, false);
    strip.key(egui::Key::Delete);
    assert_eq!(strip.studio.track_delete, [8]);
    assert!(strip.studio.project == before, "nothing goes unasked");
    strip.key(egui::Key::Escape);
    assert!(strip.studio.track_delete.is_empty() && strip.studio.project == before);

    strip.key(egui::Key::Delete);
    strip.key(egui::Key::Enter);
    assert_eq!(left(&strip), [7, 9]);
    strip.undo();
    assert!(strip.studio.project == before, "undo restores its clips");

    strip.studio.click_track_header(9, false);
    strip.studio.click_track_header(8, true);
    strip.key(egui::Key::Delete);
    assert_eq!(strip.studio.track_delete, [8, 9]);
    strip.key(egui::Key::Enter);
    assert_eq!(left(&strip), [7]);
    strip.undo();
    assert!(strip.studio.project == before);

    strip.studio.click_track_header(8, false);
    strip.studio.midi_take = Some(MidiTake::new(8, 0, 48_000, daw_core::TempoMap::default()));
    strip.key(egui::Key::Delete);
    assert!(
        strip.studio.track_delete.is_empty(),
        "a take holds its channels"
    );
}

/// With the delete questions off the keys remove the highlighted channels at
/// once, and undo brings each back with its clips.
#[test]
fn with_the_questions_off_delete_and_backspace_remove_the_highlighted_channels_at_once() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    let mut song = Track::new(8, "Song", TrackKind::Midi);
    song.clips.push(Clip {
        id: 80,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::new(Vec::new())),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    });
    strip.studio.project.tracks.push(song);
    strip
        .studio
        .project
        .tracks
        .push(Track::new(9, "Last", TrackKind::Audio));
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let before = strip.studio.project.clone();
    strip.studio.set_delete_warnings(false);

    for key in [egui::Key::Delete, egui::Key::Backspace] {
        strip.studio.click_track_header(8, false);
        strip.key(key);
        assert!(strip.studio.track_delete.is_empty(), "{key:?} asks nothing");
        assert_eq!(strip.channels(), [7, 9], "{key:?}");
        let status = &strip.studio.status;
        assert!(
            status.contains("‘Song’") && status.contains("ctrl+z"),
            "{status}"
        );
        assert_eq!(
            strip.studio.selected_track,
            Some(9),
            "the channel that moved up is selected, not the first one"
        );
        strip.undo();
        assert!(strip.studio.project == before, "undo restores its clips");
    }

    strip.studio.click_track_header(9, false);
    strip.studio.click_track_header(8, true);
    strip.key(egui::Key::Delete);
    assert_eq!(strip.channels(), [7]);
    assert!(strip.studio.status.contains("2 channels"));
    strip.undo();
    assert!(strip.studio.project == before);

    // A key that stays down repeats. It must not go on to the next channel.
    strip.studio.click_track_header(8, false);
    for _ in 0..3 {
        strip.hold(egui::Key::Delete);
    }
    assert_eq!(strip.channels(), [7, 9], "a held key removes one selection");
    strip.release(egui::Key::Delete);
    strip.undo();
    assert!(strip.studio.project == before);

    strip.studio.click_track_header(8, false);
    strip.studio.midi_take = Some(MidiTake::new(8, 0, 48_000, daw_core::TempoMap::default()));
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project == before, "a take holds its channels");
    assert!(strip.studio.error.take().unwrap().contains("take"));
}

/// Two presses that arrive in one slow frame: the second came before the
/// next highlight could be seen, so it removes nothing.
#[test]
fn two_deletes_in_one_frame_remove_one_channel() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    for (id, name) in [(8, "Song"), (9, "Last")] {
        let track = Track::new(id, name, TrackKind::Audio);
        strip.studio.project.tracks.push(track);
    }
    strip.studio.set_delete_warnings(false);
    strip.studio.click_track_header(8, false);
    let tap = [egui::Key::Delete, egui::Key::Backspace]
        .into_iter()
        .flat_map(|key| [key_event(key, true), key_event(key, false)]);
    strip.frame(tap.collect());
    assert_eq!(strip.channels(), [7, 9]);
    // In the next frame the neighbour is lit, and the key means it.
    strip.key(egui::Key::Delete);
    assert_eq!(strip.channels(), [7]);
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

fn row_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    texts(shapes).into_iter().map(|(text, ..)| text).collect()
}

/// A box has the right-click menu that a clip and a channel have: it
/// highlights the box, names it and shows the key beside what a key does.
#[test]
fn a_right_click_on_a_box_highlights_it_and_its_menu_removes_it() {
    use BuiltinEffectKind::{Compressor, Eq3};
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&[Eq3, Compressor]));
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let shown = boxes(&strip.frame(vec![]));
    right_click(&mut strip, shown[2].left_center() + Vec2::new(4.0, 0.0));
    let shapes = strip.frame(vec![]);
    assert_eq!(orange(&shapes), [false, false, true]);
    let rows = row_texts(&shapes);
    for row in ["effect", "turn off", "remove", "DEL"] {
        assert!(rows.iter().any(|text| text == row), "{row} in {rows:?}");
    }
    strip.click(center(&shapes, "remove"));
    let left: Vec<_> = strip.effects().iter().map(|effect| effect.kind).collect();
    assert_eq!(left, [Eq3]);
    strip.undo();
    assert_eq!(strip.effects().len(), 2);
}

/// On one of several highlighted boxes the menu means all of them, as the
/// keys do. A box alone can be turned off and on from its menu.
#[test]
fn the_box_menu_acts_on_every_highlighted_device() {
    use BuiltinEffectKind::{Compressor, Delay, Eq3};
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&[Eq3, Compressor, Delay]));
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let shown = boxes(&strip.frame(vec![]));
    strip.pick(shown[1]);
    strip.modifiers = egui::Modifiers::SHIFT;
    strip.pick(shown[2]);
    strip.modifiers = egui::Modifiers::NONE;
    right_click(&mut strip, shown[2].left_center() + Vec2::new(4.0, 0.0));
    let shapes = strip.frame(vec![]);
    assert_eq!(orange(&shapes), [false, true, true, false], "both stay");
    let rows = row_texts(&shapes);
    for row in ["2 devices", "group", "remove"] {
        assert!(rows.iter().any(|text| text == row), "{row} in {rows:?}");
    }
    strip.click(center(&shapes, "remove"));
    let left: Vec<_> = strip.effects().iter().map(|effect| effect.kind).collect();
    assert_eq!(left, [Delay]);
    strip.undo();
    assert_eq!(strip.effects().len(), 3);

    let shown = boxes(&strip.frame(vec![]));
    right_click(&mut strip, shown[3].left_center() + Vec2::new(4.0, 0.0));
    let shapes = strip.frame(vec![]);
    strip.click(center(&shapes, "turn off"));
    assert!(!strip.effects()[2].enabled);
    assert!(strip.effects()[0].enabled && strip.effects()[1].enabled);
    strip.frame(vec![]);
    right_click(&mut strip, shown[3].left_center() + Vec2::new(4.0, 0.0));
    let shapes = strip.frame(vec![]);
    strip.click(center(&shapes, "turn on"));
    assert!(strip.effects()[2].enabled);
}

/// A click beside a mixer strip's controls selects that channel alone.
#[test]
fn a_mixer_strip_is_selected_by_a_click_anywhere_on_it() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    strip
        .studio
        .project
        .tracks
        .push(Track::new(8, "Other", TrackKind::Audio));
    strip.studio.selected_tracks = vec![7, 8];
    strip.studio.edit_focus = EditFocus::Clips;
    strip.studio.detail = Detail::Mixer;
    strip.frame(vec![]);
    let shapes = strip.frame(vec![]);
    let name = center(&shapes, "Other");
    strip.click(name - Vec2::new(63.0, 0.0));
    assert_eq!(strip.studio.selected_track, Some(8));
    assert_eq!(strip.studio.edit_focus, EditFocus::Channel);
    strip.key(egui::Key::Delete);
    assert_eq!(strip.studio.track_delete, [8]);
}

/// The grip keeps the keyboard for its arrow keys. Ctrl+Z is not one of them.
#[test]
fn ctrl_z_reaches_the_song_while_a_grip_has_the_keyboard() {
    let kinds = [BuiltinEffectKind::Eq3, BuiltinEffectKind::Compressor];
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&kinds));
    let before = strip.studio.project.clone();
    let frame = boxes(&strip.frame(vec![]))[2];
    let zoom = frame.height() / DEVICE_HEIGHT;
    strip.click(frame.left_top() + Vec2::new(17.0, 17.0) * zoom);
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    strip.studio.project.tracks[0].volume = 0.5;
    strip.frame(vec![]);
    assert!(
        strip.ctx.wants_keyboard_input(),
        "the grip has the keyboard"
    );
    strip.ctrl_z();
    assert!(strip.studio.project == before, "ctrl+z did nothing");
}

/// The grip takes the keyboard for its arrow keys, and Delete must still work.
#[test]
fn delete_works_after_the_grip_selected_the_device_but_not_in_a_text_field() {
    let kinds = [BuiltinEffectKind::Eq3, BuiltinEffectKind::Compressor];
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&kinds));
    let frame = boxes(&strip.frame(vec![]))[2];
    let zoom = frame.height() / DEVICE_HEIGHT;
    strip.click(frame.left_top() + Vec2::new(17.0, 17.0) * zoom);
    assert!(
        strip.ctx.wants_keyboard_input(),
        "the grip has the keyboard"
    );
    assert_eq!(orange(&strip.frame(vec![])), [false, false, true]);
    strip.key(egui::Key::Delete);
    assert_eq!(strip.effects().len(), 1);

    let frame = boxes(&strip.frame(vec![]))[1];
    strip.pick(frame);
    let picked = strip.studio.edit_focus;
    let mut words = String::from("name");
    let id = egui::Id::new("a text field");
    for events in [
        vec![],
        vec![Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    ] {
        let input = RawInput {
            events,
            ..Default::default()
        };
        let _ = strip.ctx.run(input, |ctx| {
            strip.studio.editor_shortcuts(ctx);
            egui::Area::new(id.with("area")).show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut words).id(id));
            });
            ctx.memory_mut(|memory| memory.request_focus(id));
        });
    }
    assert_eq!(strip.studio.edit_focus, picked);
    assert_eq!(strip.effects().len(), 1, "typing keeps its own key");
}

/// The track's own instrument stays behind a plug-in instrument, without a
/// box unless it is asked for. Delete must not reach it there.
#[test]
fn delete_cannot_reach_an_instrument_behind_a_plugin() {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |track| {
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
    });
    let frame = boxes(&strip.frame(vec![]))[0];
    strip.pick(frame);
    let rack = strip.studio.edit_focus;
    strip.studio.project.tracks[0]
        .live_inserts
        .push(ClapLiveInsert {
            uid: 42,
            bundle: "/nowhere/Synth.clap".into(),
            class_id: String::new(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
    // The plug-in that was just added is selected instead.
    assert_eq!(orange(&strip.frame(vec![])), [true]);
    let plugin = StripDevice::Insert(TrackEffectRef::Plugin(42));
    assert_eq!(strip.studio.selected_devices(&strip.ctx).1, [plugin]);
    // Even if the hidden rack were still in focus, it is out of reach.
    strip.studio.edit_focus = rack;
    strip.key(egui::Key::Delete);
    let track = &strip.studio.project.tracks[0];
    assert!(track.instrument.is_some() && track.live_inserts.len() == 1);
    // Removing the plug-in brings the rack back into view. The same key, held
    // or pressed again, must not take the rack too.
    let both = strip.studio.project.clone();
    strip.studio.edit_focus = EditFocus::Device {
        owner: 7,
        device: plugin,
    };
    strip.key(egui::Key::Delete);
    strip.key(egui::Key::Delete);
    let track = &strip.studio.project.tracks[0];
    assert!(track.instrument.is_some() && track.live_inserts.is_empty());
    assert_eq!(orange(&strip.frame(vec![])), [false]);
    strip.studio.project = both;
    strip.frame(vec![]);
    strip.studio.edit_focus = rack;
    // With its box open it is shown, and can go.
    let open = egui::Id::new(("channel_native_fallback", 7_u64));
    strip.ctx.data_mut(|data| data.insert_temp(open, true));
    assert_eq!(orange(&strip.frame(vec![])), [false, true]);
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.tracks[0].instrument.is_none());
}

#[test]
fn group_takes_the_device_that_was_just_added() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&[BuiltinEffectKind::Eq3]));
    let frame = boxes(&strip.frame(vec![]))[1];
    strip.pick(frame);
    let delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
    let added = StripDevice::Insert(TrackEffectRef::Builtin(delay.uid));
    strip.studio.project.tracks[0].effects.push(delay);
    strip.frame(vec![]);
    assert_eq!(strip.studio.selected_devices(&strip.ctx).1, [added]);
    let ctx = strip.ctx.clone();
    strip.studio.group_selected_native_devices(&ctx, 7);
    let track = &strip.studio.project.tracks[0];
    assert_eq!(track.racks.len(), 1);
    let kinds: Vec<_> = track.effects.iter().map(|effect| effect.kind).collect();
    assert_eq!(kinds, [BuiltinEffectKind::Eq3], "the other one stays out");
}

/// A take belongs to its channel, so the channel stays until it has ended,
/// whichever way it is asked to go.
#[test]
fn a_channel_stays_while_a_take_runs_on_it() {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |_| {});
    let take = || MidiTake::new(7, 0, 48_000, daw_core::TempoMap::default());
    let before = strip.studio.project.clone();
    strip.studio.midi_take = Some(take());
    strip.studio.apply_track_action(TrackAction::Remove(7));
    assert!(
        strip.studio.track_delete.is_empty(),
        "the menu asks nothing"
    );
    assert!(strip.studio.error.take().unwrap().contains("take"));

    strip.studio.midi_take = None;
    strip.studio.apply_track_action(TrackAction::Remove(7));
    assert_eq!(strip.studio.track_delete, [7]);
    // Enter answers only a question that is on screen, which a new window is
    // from its second frame on.
    strip.frame(vec![]);
    strip.frame(vec![]);
    strip.studio.midi_take = Some(take());
    strip.key(egui::Key::Enter);
    assert!(strip.studio.project == before, "a take started meanwhile");
    assert!(strip.studio.error.take().unwrap().contains("take"));
}

/// Moving across another row must not redirect a multitrack deletion.
#[test]
fn delete_means_the_clicked_channels_after_the_pointer_crossed_another() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    for id in [8, 9] {
        let track = Track::new(id, "Other", TrackKind::Audio);
        strip.studio.project.tracks.push(track);
    }
    strip.studio.click_track_header(7, false);
    strip.studio.click_track_header(8, true);
    let mut arrange = |events| {
        let _ = strip.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, WINDOW)),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| strip.studio.studio_arrangement(ui));
            },
        );
    };
    arrange(vec![]);
    for id in [9_u64, 8, 9] {
        let head = strip
            .ctx
            .read_response(egui::Id::new(("arrangement_track_head", id)))
            .unwrap();
        arrange(vec![Event::PointerMoved(head.rect.center())]);
    }
    assert_eq!(strip.studio.selected_track, Some(8));
    strip.key(egui::Key::Delete);
    assert_eq!(strip.studio.track_delete, [7, 8]);
    strip.key(egui::Key::Escape);
    strip.studio.click_track_header(9, false);
    assert_eq!(strip.studio.selected_channels(), [9]);
    strip.studio.selected_track = Some(7);
    strip.studio.select_detail_tab(Detail::Mixer, false);
    assert_eq!(strip.studio.selected_channels(), [7]);
}

/// A channel's menu chooses that channel, for Delete as for the other keys.
#[test]
fn delete_means_the_channel_whose_menu_was_used_last() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    for id in [8, 9] {
        let track = Track::new(id, "Other", TrackKind::Audio);
        strip.studio.project.tracks.push(track);
    }
    strip.studio.click_track_header(7, false);
    strip.studio.apply_track_action(TrackAction::CopyChannel(9));
    assert_eq!(strip.studio.selected_channels(), [9]);
    strip.studio.click_track_header(8, true);
    strip.studio.apply_track_action(TrackAction::CopyChannel(9));
    assert_eq!(strip.studio.selected_channels(), [8, 9], "both stay");
}

/// Creating a channel replaces the menu's selection, including after Shift.
#[test]
fn creating_a_channel_does_not_leave_the_source_selected() {
    for kind in ["group", "midi", "audio"] {
        let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
        strip.studio.next_id = 100;
        strip
            .studio
            .project
            .tracks
            .push(Track::new(8, "Other", TrackKind::Audio));
        strip.studio.click_track_header(7, false);
        match kind {
            "group" => strip
                .studio
                .apply_track_action(TrackAction::NewGroup(Some(7))),
            "midi" => {
                strip.studio.project.tracks[0].kind = TrackKind::Group;
                strip
                    .studio
                    .apply_track_action(TrackAction::AddMidiToGroup(7));
            }
            "audio" => strip.studio.add_audio_track(),
            _ => unreachable!(),
        }
        let created = strip.studio.selected_track.unwrap();
        assert_ne!(created, 7, "{kind} creates a different channel");
        strip.studio.click_track_header(8, true);
        strip.key(egui::Key::Delete);
        let expected: Vec<_> = strip
            .studio
            .project
            .tracks
            .iter()
            .map(|track| track.id)
            .filter(|id| *id == created || *id == 8)
            .collect();
        assert_eq!(
            strip.studio.track_delete, expected,
            "only the new channel and the shift-clicked channel: {kind}"
        );
    }
}

/// After a click on a pad the keyboard plays pads. Delete empties that pad and
/// leaves the rack.
#[test]
fn delete_after_playing_a_pad_keeps_the_drum_rack() {
    let mut strip = Strip::new(TrackKind::Midi, 420.0, |track| {
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
    });
    let frame = boxes(&strip.frame(vec![]))[0];
    strip.pick(frame);
    strip.frame(vec![]);
    let pad = strip
        .studio
        .drum_ui
        .pad_drop_geometry
        .as_ref()
        .unwrap()
        .visible_pad_rects[0];
    assert!(pad.is_positive(), "the pad is visible");
    strip.frame(vec![Event::PointerMoved(pad.center())]);
    strip.click(pad.center());
    strip.frame(vec![]);
    assert!(
        strip.studio.drum_ui.keyboard_focus,
        "the pads have the keys"
    );
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.tracks[0].instrument.is_some());
    // A click on the box itself means the rack again.
    strip.pick(frame);
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.tracks[0].instrument.is_none());
}

#[test]
fn channel_keys_leave_other_channels_alone_while_a_master_effect_is_selected() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    strip.studio.project.master.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Eq3)];
    strip.studio.select_master();
    let frame = boxes(&strip.frame(vec![]))[1];
    strip.pick(frame);
    let before = strip.studio.project.clone();
    strip.studio.edit_shortcut(true, false, false, false);
    strip.studio.edit_shortcut(false, false, false, true);
    assert!(strip.studio.project == before);
    assert!(strip.studio.channel_clipboard.is_none());
}

/// The middle of the first of `legends` in the header of `frame`.
fn header_text(strip: &mut Strip, frame: Rect, legends: &[&str]) -> Option<Pos2> {
    let band = frame.with_max_y(frame.top() + 34.0 * frame.height() / DEVICE_HEIGHT);
    texts(&strip.frame(vec![]))
        .into_iter()
        .find(|(text, rect, _)| band.contains(rect.center()) && legends.contains(&text.as_str()))
        .map(|(_, rect, _)| rect.center())
}

/// A click on the name, the format or a control of a device highlights that
/// device. Delete then takes it, never the channel around it.
#[test]
fn a_click_on_the_name_or_a_control_of_a_device_is_a_click_on_the_device() {
    let mut names: Vec<_> = BUILTIN_EFFECTS.iter().map(|kind| kind.label()).collect();
    names.extend(MidiEffectKind::ALL.iter().map(|kind| midi_fx_title(*kind)));
    names.extend(["instrument", "ECHO", "rack", "instrument rack"]);
    for (name, kind, add) in removable_devices() {
        let mut strip = Strip::new(kind, 420.0, add);
        strip.studio.history = ProjectHistory::new(&strip.studio.project);
        let place = usize::from(kind == TrackKind::Audio);
        let targets: [(&str, &[&str]); 3] = [
            ("name", &names),
            ("format", &["CLAP"]),
            ("control", &["on", "ON", "swap"]),
        ];
        for (what, legends) in targets {
            let frame = boxes(&strip.frame(vec![]))[place];
            let Some(at) = header_text(&mut strip, frame, legends) else {
                assert_ne!(what, "name", "{name} shows no name");
                continue;
            };
            strip.studio.edit_focus = EditFocus::Channel;
            strip.click(at);
            assert!(orange(&strip.frame(vec![]))[place], "{name}: {what}");
            strip.key(egui::Key::Delete);
            assert_eq!(strip.channels(), [7], "{name}: {what}");
            assert!(strip.studio.track_delete.is_empty(), "{name}: {what}");
            let track = &strip.studio.project.tracks[0];
            assert_eq!(device_total(track), 0, "{name}: {what}");
            strip.undo();
        }
    }
}

/// A control is dragged, so its device is highlighted from the press on. It
/// leaves a range that contains the device as it is.
#[test]
fn a_press_on_a_knob_highlights_its_device_and_keeps_a_range() {
    use BuiltinEffectKind::{Compressor, Delay, Eq3};
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&[Eq3, Compressor, Delay]));
    let shown = boxes(&strip.frame(vec![]));
    // Pressed and then dragged away, as a knob is. That is no click.
    let knob = header_text(&mut strip, shown[2], &["on"]).unwrap();
    strip.frame(vec![Event::PointerMoved(knob), button(knob, true)]);
    let to = knob - Vec2::new(0.0, 60.0);
    strip.frame(vec![Event::PointerMoved(to)]);
    strip.frame(vec![button(to, false)]);
    assert_eq!(orange(&strip.frame(vec![])), [false, false, true, false]);

    strip.modifiers = egui::Modifiers::SHIFT;
    let name = header_text(&mut strip, shown[3], &[Delay.label()]).unwrap();
    strip.click(name);
    strip.modifiers = egui::Modifiers::NONE;
    let range = [false, false, true, true];
    assert_eq!(orange(&strip.frame(vec![])), range);
    let input = center(&strip.frame(vec![]), "INPUT");
    strip.click(input);
    let power = header_text(&mut strip, shown[3], &["on"]).unwrap();
    strip.click(power);
    assert_eq!(orange(&strip.frame(vec![])), range, "both stay selected");
}

#[test]
fn a_click_on_the_name_of_a_master_effect_highlights_it() {
    let mut strip = Strip::new(TrackKind::Audio, 420.0, |_| {});
    strip.studio.project.master.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Limiter)];
    strip.studio.select_master();
    for legends in [&[BuiltinEffectKind::Limiter.label()][..], &["on"]] {
        let frame = boxes(&strip.frame(vec![]))[1];
        strip.studio.edit_focus = EditFocus::Channel;
        let at = header_text(&mut strip, frame, legends).unwrap();
        strip.click(at);
        assert_eq!(orange(&strip.frame(vec![])), [false, true], "{legends:?}");
    }
    strip.key(egui::Key::Delete);
    assert!(strip.studio.project.master.effects.is_empty());
}

/// While a menu is open, Ctrl+Z is not meant for the song behind it, as
/// Delete is not.
#[test]
fn ctrl_z_leaves_the_song_alone_while_a_menu_is_open() {
    use BuiltinEffectKind::{Compressor, Eq3};
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&[Eq3, Compressor]));
    strip.studio.history = ProjectHistory::new(&strip.studio.project);
    let before = strip.studio.project.tracks[0].volume;
    strip.studio.project.tracks[0].volume = 0.5;
    let shown = boxes(&strip.frame(vec![]));
    right_click(&mut strip, shown[2].left_center() + Vec2::new(4.0, 0.0));
    strip.frame(vec![]);
    assert!(egui::Popup::is_any_open(&strip.ctx), "the menu is open");
    strip.ctrl_z();
    assert_eq!(strip.studio.project.tracks[0].volume, 0.5);
    strip.key(egui::Key::Escape);
    strip.frame(vec![]);
    assert!(!egui::Popup::is_any_open(&strip.ctx), "the menu is closed");
    strip.ctrl_z();
    assert_eq!(strip.studio.project.tracks[0].volume, before);
}

/// A MIDI channel whose instrument is the first preset of `kind`.
fn synth_strip(kind: BuiltinKind) -> Strip {
    Strip::new(TrackKind::Midi, 420.0, move |track| {
        let preset = &kind.presets()[0];
        let values = preset.values.to_vec();
        track.instrument = Some(BuiltinInstrument::native(kind.bank(), preset.name, values));
    })
}

/// The lines across a menu between its head and the row `row`.
fn rules_above(shapes: &[egui::epaint::ClippedShape], head: &str, row: &str) -> usize {
    let texts = texts(shapes);
    // The menu is painted last.
    let place = |legend: &str| {
        let found = texts.iter().rev().find(|(text, ..)| text == legend);
        found.unwrap_or_else(|| panic!("no {legend:?}")).1
    };
    let (head, row) = (place(head), place(row));
    let mut lines = 0;
    let mut stack: Vec<_> = shapes.iter().map(|clipped| &clipped.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            egui::Shape::LineSegment { points, .. } => {
                let [a, b] = *points;
                let level = (a.y - b.y).abs() < 0.5;
                let between = a.y > head.bottom() && a.y < row.top();
                let across = a.x.min(b.x) <= row.left() && a.x.max(b.x) >= row.right();
                lines += usize::from(level && between && across);
            }
            egui::Shape::Vec(shapes) => stack.extend(shapes),
            _ => {}
        }
    }
    lines
}

/// A rule parts rows that differ. A menu with the one row "remove" has only
/// the rule under its head.
#[test]
fn a_box_menu_with_one_row_has_no_rule_above_it() {
    let mut strip = synth_strip(BuiltinKind::Poly);
    let shapes = strip.frame(vec![]);
    right_click(&mut strip, center(&shapes, "instrument"));
    let shapes = strip.frame(vec![]);
    assert!(row_texts(&shapes).iter().any(|text| text == "remove"));
    assert_eq!(rules_above(&shapes, "instrument", "remove"), 1);

    let kinds = [BuiltinEffectKind::Eq3, BuiltinEffectKind::Compressor];
    let mut strip = Strip::new(TrackKind::Audio, 420.0, effects(&kinds));
    let shown = boxes(&strip.frame(vec![]));
    right_click(&mut strip, shown[2].left_center() + Vec2::new(4.0, 0.0));
    let shapes = strip.frame(vec![]);
    assert!(row_texts(&shapes).iter().any(|text| text == "turn off"));
    assert_eq!(rules_above(&shapes, "effect", "remove"), 2);
}

/// JUNE-6, LDR-3 and Rusty Tines 73 keep their faces to themselves. A
/// right-click anywhere on the face does what it did before there was a box
/// menu: the menu does not open and the box is not highlighted. The menu
/// opens from the header band and the edge of the box.
#[test]
fn the_box_menu_of_june_ldr_and_tines_opens_only_from_the_header_or_the_edge() {
    for kind in [BuiltinKind::June, BuiltinKind::Ladder, BuiltinKind::Tines] {
        let mut strip = synth_strip(kind);
        let focus = strip.studio.edit_focus;
        let frame = boxes(&strip.frame(vec![]))[0];
        let zoom = frame.height() / DEVICE_HEIGHT;
        let top = frame.min + Vec2::new(BOX_PAD, HEADER_HEIGHT) * zoom;
        let face = Rect::from_min_max(top, frame.max - Vec2::splat(BOX_PAD * zoom));
        let bank = kind.bank();
        let mut from_header = 0;
        let mut y = frame.top() + 3.0;
        while y < frame.bottom() {
            let mut x = frame.left() + 3.0;
            while x < frame.right() {
                let at = Pos2::new(x, y);
                let on_face = face.shrink(2.0).contains(at);
                right_click(&mut strip, at);
                let lit = strip.studio.edit_focus != focus;
                assert!(!(on_face && lit), "{bank}: {at:?} highlighted the box");
                if egui::Popup::is_any_open(&strip.ctx) {
                    let rows = row_texts(&strip.frame(vec![]));
                    let ours = rows.iter().any(|text| text == "remove")
                        && rows.iter().any(|text| text == "DEL");
                    assert!(!(on_face && ours), "{bank}: the box menu opened at {at:?}");
                    from_header += usize::from(ours);
                    strip.key(egui::Key::Escape);
                    strip.frame(vec![]);
                }
                strip.studio.edit_focus = focus;
                x += 18.0;
            }
            y += 18.0;
        }
        assert!(from_header > 0, "{bank}: the header opens the menu");
    }
}
