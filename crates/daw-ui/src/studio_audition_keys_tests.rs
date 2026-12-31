// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput, epaint::Shape};

/// Big enough for every device's keys to be on screen: the faces widen as the
/// Channel gets taller.
const WINDOW: Vec2 = Vec2::new(4000.0, 2400.0);

/// The whole interface with one instrument in the Channel and the Devices
/// window closed, over the private test output.
struct Keys {
    ctx: egui::Context,
    studio: Studio,
    focused: bool,
}

type Instrument = (&'static str, fn(&mut Studio));

fn piano(studio: &mut Studio) {
    studio.assign_native_device(BuiltinKind::Piano, 0);
}

/// One of each keyboard: the LNF strip under a built-in and under LNF-1, the
/// SoundFont mini keyboard and the Tines 73 keyboard.
const INSTRUMENTS: [Instrument; 5] = [
    ("LDR-3", |studio| {
        studio.assign_native_device(BuiltinKind::Ladder, 37);
    }),
    ("PNO-1", piano),
    ("LNF-1", |studio| {
        studio.project.tracks[0].instrument = Some(daw_core::BuiltinInstrument::new(
            daw_core::LNF1_BANK,
            "default",
        ));
    }),
    ("SoundFont", |studio| {
        studio.project.tracks[0].instrument = Some(daw_core::BuiltinInstrument::new(
            "absent.sf2",
            "Grand Piano",
        ));
    }),
    ("Tines 73", |studio| {
        studio.assign_native_device(BuiltinKind::Tines, 0);
    }),
];

impl Keys {
    fn new(instrument: fn(&mut Studio)) -> Self {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::Alsa;
        studio.settings.alsa_output = None;
        studio.project.tracks = vec![Track::new(7, "keys", TrackKind::Midi)];
        studio.selected_track = Some(7);
        instrument(&mut studio);
        studio.show_devices = false;
        studio.detail = Detail::Channel;
        studio.detail_height = 1800.0;
        let mut keys = Self {
            ctx,
            studio,
            focused: true,
        };
        keys.frame(vec![]);
        keys.frame(vec![]);
        keys.scroll_channel_to_the_end();
        keys
    }

    /// The SoundFont editor is longer than the Channel, with its keys last.
    fn scroll_channel_to_the_end(&mut self) {
        self.frame(vec![
            Event::PointerMoved(Pos2::new(700.0, WINDOW.y - 300.0)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -8000.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        for _ in 0..30 {
            self.frame(vec![]);
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, WINDOW)),
            focused: self.focused,
            events,
            ..Default::default()
        };
        let studio = &mut self.studio;
        self.ctx
            .run(input, |ctx| studio.update_with_drop_release(ctx, None))
            .shapes
    }

    /// Every painted "C4", lowest first, and whether it can be pressed. The
    /// mini keyboard also names its octave above the keys.
    fn c4_keys(&mut self) -> Vec<(Pos2, bool)> {
        fn find(shape: &Shape, found: &mut Vec<Pos2>) {
            match shape {
                Shape::Text(text) if text.galley.text() == "C4" => {
                    found.push(text.pos + text.galley.size() / 2.0);
                }
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| find(shape, found)),
                _ => {}
            }
        }
        let mut keys = Vec::new();
        for clipped in self.frame(vec![]) {
            let mut found = Vec::new();
            find(&clipped.shape, &mut found);
            keys.extend(
                found
                    .into_iter()
                    .map(|pos| (pos, clipped.clip_rect.contains(pos))),
            );
        }
        keys.sort_by(|a, b| b.0.y.total_cmp(&a.0.y));
        keys
    }

    fn pointer(&mut self, pos: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }

    fn held(&self) -> Option<u8> {
        self.studio.keyboard_mouse_note.map(|(_, note)| note)
    }

    /// Press `key`, keep it down for a few frames and report whether its note
    /// stayed down through all of them.
    fn hold(&mut self, key: Pos2) -> bool {
        self.pointer(key, true);
        (0..4).all(|_| {
            let held = self.held() == Some(60);
            self.frame(vec![]);
            held
        })
    }
}

#[test]
fn a_held_key_stays_down_in_the_channel_with_devices_closed() {
    let mut cut = Vec::new();
    for (name, instrument) in INSTRUMENTS {
        let mut keys = Keys::new(instrument);
        let (key, visible) = keys.c4_keys()[0];
        assert!(visible, "{name}: the keyboard is on screen");
        if !keys.hold(key) {
            cut.push(name);
        }
        keys.pointer(key, false);
        assert_eq!(keys.held(), None, "{name} after the button came up");
    }
    assert!(cut.is_empty(), "held keys were cut off on {cut:?}");
}

#[test]
fn visible_keys_audition_their_own_track_without_retargeting_live_midi() {
    for (name, instrument) in INSTRUMENTS {
        let mut keys = Keys::new(instrument);
        keys.studio
            .project
            .tracks
            .push(Track::new(8, "selected", TrackKind::Midi));
        keys.studio.click_track_header(8, false);
        keys.studio.arrange_drag.held_channel = Some((8, 7));
        let (key, visible) = keys.c4_keys()[0];
        assert!(visible && keys.hold(key), "{name}");
        assert_eq!(
            keys.studio.keyboard_mouse_note,
            Some((Studio::track_midi_node(7).unwrap(), 60)),
            "{name}"
        );
        assert_eq!(
            keys.studio.midi_selected_node(),
            Studio::track_midi_node(8).ok()
        );
        keys.pointer(key, false);
        assert_eq!(keys.held(), None);
    }
}

#[test]
fn a_held_key_is_released_when_nothing_holds_it_any_more() {
    for lose in [
        (|keys: &mut Keys| keys.studio.detail = Detail::Mixer) as fn(&mut Keys),
        |keys| keys.focused = false,
    ] {
        let mut keys = Keys::new(piano);
        let (key, _) = keys.c4_keys()[0];
        assert!(keys.hold(key));
        lose(&mut keys);
        keys.frame(vec![]);
        keys.frame(vec![]);
        assert_eq!(keys.held(), None);
    }
}

#[test]
fn switching_from_june_keeps_the_piano_keyboard_visible_without_scrolling() {
    for size in [Vec2::new(1024., 640.), Vec2::new(1600., 1000.)] {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut studio = Studio::with_sample_rate(48_000);
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        for kind in [
            BuiltinKind::June,
            BuiltinKind::Piano,
            BuiltinKind::Ladder,
            BuiltinKind::Piano,
        ] {
            studio.assign_native_device(kind, 0);
            let mut draw = || {
                ctx.run(
                    RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        studio
                            .device_window(screen)
                            .show(ctx, |ui| studio.device_editor_compact(ui));
                    },
                )
            };
            let _ = draw();
            let output = draw();
            if kind == BuiltinKind::Piano {
                assert!(
                    output.shapes.iter().any(|clipped| {
                        let Shape::Text(label) = &clipped.shape else {
                            return false;
                        };
                        label.galley.text() == "C4"
                            && clipped
                                .clip_rect
                                .intersect(screen)
                                .contains_rect(Rect::from_min_size(label.pos, label.galley.size()))
                    }),
                    "C4 clipped at {size:?}"
                );
            }
        }
    }
}

#[test]
fn a_second_view_of_the_instrument_does_not_cut_the_held_key() {
    let mut keys = Keys::new(piano);
    keys.studio.show_devices = true;
    keys.studio.device_tab = DeviceTab::Native;
    keys.frame(vec![]);
    let found = keys.c4_keys();
    assert_eq!(found.len(), 2, "the Channel and the Devices window");
    assert!(found.iter().any(|(_, visible)| *visible));
    for (key, _) in found.into_iter().filter(|(_, visible)| *visible) {
        assert!(keys.hold(key), "the key at {key:?} was cut off");
        keys.pointer(key, false);
        assert_eq!(keys.held(), None);
    }
}
