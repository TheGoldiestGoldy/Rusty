// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput};

const WINDOW: Vec2 = Vec2::new(2400.0, 1100.0);

struct Strip {
    ctx: egui::Context,
    studio: Studio,
    track: u64,
}

impl Strip {
    fn new(kind: TrackKind, height: f32, edit: impl FnOnce(&mut Track)) -> Self {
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
        };
        strip.frame(vec![]);
        strip
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, WINDOW)),
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        self.ctx.run(input, |ctx| studio.detail_panel(ctx)).shapes
    }

    fn click(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.frame(vec![Event::PointerMoved(pos), button(pos, pressed)]);
        }
    }

    fn effects(&self) -> &[BuiltinEffect] {
        &self.studio.project.tracks[0].effects
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn effects(kinds: &[BuiltinEffectKind]) -> impl FnOnce(&mut Track) + use<> {
    let effects: Vec<_> = kinds.iter().map(|kind| BuiltinEffect::new(*kind)).collect();
    move |track| track.effects = effects
}

/// The boxes, from left to right. Only a box has a header band.
fn boxes(shapes: &[egui::epaint::ClippedShape]) -> Vec<Rect> {
    let rects = |fill: Color32| {
        shapes
            .iter()
            .filter_map(move |clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.fill == fill => Some(shape.rect),
                _ => None,
            })
    };
    let mut boxes: Vec<_> = rects(EG_GRAPHITE)
        .filter_map(|band| {
            rects(EG_CARBON).find(|rect| {
                (rect.min - band.min).length() < 0.5 && (rect.right() - band.right()).abs() < 0.5
            })
        })
        .collect();
    boxes.sort_by(|a, b| a.left().total_cmp(&b.left()));
    boxes
}

fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect, Rect)> {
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

fn center(shapes: &[egui::epaint::ClippedShape], legend: &str) -> Pos2 {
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
        opened.insert(name.clone(), pages.len());
        for page in pages {
            if page != "first page" {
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
            kind.pages().len() + 1,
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
