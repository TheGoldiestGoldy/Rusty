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

#[test]
fn every_device_shows_its_whole_face_in_its_box() {
    let mut cut = Vec::new();
    for (name, kind, add) in all_devices() {
        let mut strip = Strip::new(kind, 420.0, add);
        strip.frame(vec![]);
        let shapes = strip.frame(vec![]);
        let boxes = boxes(&shapes);
        assert!(!boxes.is_empty(), "{name} has no box");
        for (text, rect, clip) in texts(&shapes) {
            let inside = boxes.iter().any(|frame| frame.contains(rect.center()));
            // Half a unit of slack for the zoom.
            if inside && !clip.expand(1.0).contains_rect(rect) {
                cut.push(format!("{name}: {text:?} at {rect:?} in {clip:?}"));
            }
        }
    }
    assert!(cut.is_empty(), "cut off:\n{}", cut.join("\n"));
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
