// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::device_rack::{DeviceRack, RackChain, RackDevice, RackKind};
use egui::{Event, Key, Modifiers, PointerButton};

const TRACK: u64 = 7;

/// The whole app, one frame after the other, with a clock that the test turns.
struct App {
    ctx: egui::Context,
    studio: Studio,
    frame: eframe::Frame,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
    /// Comes from the file manager with the next frame.
    dropped: Vec<egui::DroppedFile>,
    /// The title of a window to draw as well.
    another_window: Option<&'static str>,
    /// The width of the window.
    width: f32,
}

impl App {
    fn new(kind: TrackKind, edit: impl FnOnce(&mut Track)) -> Self {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut studio = Studio::with_project(48_000, Studio::empty_project());
        // No look for the MIDI keyboards of this computer.
        studio.midi_last_scan = Some(Instant::now() + Duration::from_secs(86_400));
        studio.midi_ports.clear();
        studio.view = View::Arrangement;
        let mut track = Track::new(TRACK, "T", kind);
        edit(&mut track);
        studio.project.tracks = vec![track];
        studio.project.ensure_insert_uids();
        studio.next_id = 1_000;
        studio.selected_track = Some(TRACK);
        studio.detail = Detail::Channel;
        studio.detail_height = 420.0;
        let mut app = Self {
            ctx,
            studio,
            frame: eframe::Frame::_new_kittest(),
            time: 0.0,
            shapes: Vec::new(),
            dropped: Vec::new(),
            another_window: None,
            width: 2400.0,
        };
        app.wait(1.0);
        app.studio.history = ProjectHistory::new(&app.studio.project);
        app.wait(1.0);
        app
    }

    fn drums() -> Self {
        Self::new(TrackKind::Midi, |track| {
            track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
        })
    }

    fn step(&mut self, modifiers: Modifiers, events: Vec<Event>) {
        self.time += 0.02;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(self.width, 1100.0),
            )),
            time: Some(self.time),
            focused: true,
            modifiers,
            events,
            dropped_files: std::mem::take(&mut self.dropped),
            ..Default::default()
        };
        let (studio, frame) = (&mut self.studio, &mut self.frame);
        let another_window = self.another_window;
        let output = self.ctx.run(input, |ctx| {
            eframe::App::update(studio, ctx, frame);
            if let Some(title) = another_window {
                eg_window(title).show(ctx, |ui| ui.label("new"));
            }
        });
        self.shapes = output.shapes;
    }

    fn events(&mut self, events: Vec<Event>) {
        self.step(Modifiers::NONE, events);
    }

    /// A few frames without input, over `seconds`.
    fn wait(&mut self, seconds: f64) {
        for _ in 0..3 {
            self.time += seconds / 3.0;
            self.events(vec![]);
        }
    }

    fn button(&mut self, pos: Pos2, pressed: bool) {
        let button = Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.events(vec![Event::PointerMoved(pos), button]);
    }

    fn click(&mut self, pos: Pos2) {
        self.events(vec![Event::PointerMoved(pos)]);
        self.button(pos, true);
        self.button(pos, false);
    }

    /// Hold the button at `from` and move it up by `up` in four frames.
    fn drag(&mut self, from: Pos2, up: f32) {
        self.events(vec![Event::PointerMoved(from)]);
        self.button(from, true);
        let at = |part: f32| from - Vec2::new(0.0, up * part);
        for part in 1..=4 {
            self.events(vec![Event::PointerMoved(at(part as f32 / 4.0))]);
        }
        self.button(at(1.0), false);
    }

    fn press(&mut self, key: Key, modifiers: Modifiers, repeat: bool) {
        self.step(modifiers, vec![key_event(key, true, repeat, modifiers)]);
    }

    fn release(&mut self, key: Key) {
        self.events(vec![key_event(key, false, false, Modifiers::NONE)]);
    }

    fn tap(&mut self, key: Key, modifiers: Modifiers) {
        self.press(key, modifiers, false);
        self.release(key);
    }

    fn drop_file(&mut self, path: &Path) {
        self.dropped = vec![egui::DroppedFile {
            path: Some(path.to_path_buf()),
            ..Default::default()
        }];
        self.events(vec![]);
        let started = Instant::now();
        while self.studio.library.pad_load.drop_classify.outstanding > 0 {
            assert!(started.elapsed() < Duration::from_secs(5), "no drop");
            std::thread::sleep(Duration::from_millis(2));
            self.events(vec![]);
        }
    }

    fn type_text(&mut self, text: &str) {
        for letter in text.chars() {
            self.events(vec![Event::Text(letter.into())]);
        }
    }

    fn undo(&mut self) {
        self.tap(Key::Z, Modifiers::COMMAND);
    }

    fn redo(&mut self) {
        self.tap(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    }

    fn texts(&self) -> Vec<(String, Rect)> {
        let mut found = Vec::new();
        for clipped in &self.shapes {
            let mut stack = vec![&clipped.shape];
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::Shape::Text(text) => {
                        let rect = text.visual_bounding_rect();
                        if clipped.clip_rect.contains(rect.center()) {
                            found.push((text.galley.text().to_owned(), rect));
                        }
                    }
                    egui::Shape::Vec(shapes) => stack.extend(shapes),
                    _ => {}
                }
            }
        }
        found
    }

    fn text(&self, legend: &str) -> Rect {
        let texts = self.texts();
        let found = texts.iter().find(|(text, _)| text == legend);
        found
            .unwrap_or_else(|| panic!("no {legend:?} in {texts:?}"))
            .1
    }

    /// The middle of the knob that `legend` names: the nearest one above or
    /// below it.
    fn knob(&self, legend: &str) -> Pos2 {
        let at = self.text(legend).center();
        let circles = self
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Circle(circle) if (circle.center.x - at.x).abs() < 4.0 => {
                    Some(circle.center)
                }
                _ => None,
            });
        circles
            .min_by(|a, b| (a.y - at.y).abs().total_cmp(&(b.y - at.y).abs()))
            .unwrap_or_else(|| panic!("no knob at {legend:?}"))
    }

    /// The volume knob on the channel's header.
    fn channel_volume(&self) -> Pos2 {
        let head = egui::Id::new(("arrangement_track_head", TRACK));
        let head = self.ctx.read_response(head).expect("a header").rect;
        head.min + Vec2::new(25.0, 53.0)
    }

    fn click_pad(&mut self, pad: usize) {
        let geometry = self.studio.drum_ui.pad_drop_geometry.as_ref();
        let rect = geometry.expect("a drum rack").visible_pad_rects[pad];
        assert!(rect.is_positive(), "pad {pad} is visible");
        self.click(rect.center());
        self.wait(0.1);
        assert!(self.studio.drum_ui.keyboard_focus, "the pads have the keys");
    }

    fn clear_pad(&mut self, pad: usize) {
        self.click_pad(pad);
        self.tap(Key::Delete, Modifiers::NONE);
    }

    fn turn(&mut self, knob: &str, up: f32) {
        let at = self.knob(knob);
        self.drag(at, up);
    }

    /// Click the grip of the first effect, which then has the keyboard.
    fn focus_grip(&mut self) {
        let uid = self.studio.project.tracks[0].effects[0].uid;
        let id = egui::Id::new(("grip", TrackEffectRef::Builtin(uid)));
        let grip = self.ctx.data(|data| data.get_temp::<Rect>(id));
        self.click(grip.expect("a grip").center());
        self.wait(0.1);
        assert!(self.ctx.wants_keyboard_input(), "the grip has the keys");
        assert!(!text_field_has_keyboard(&self.ctx));
    }

    /// Each edit is one step: Ctrl+Z takes them back one at a time, the last
    /// one first, and Ctrl+Shift+Z brings them back one at a time.
    fn one_step_each(&mut self, edits: &mut [&mut dyn FnMut(&mut Self)]) {
        let mut states = vec![self.studio.project.clone()];
        for (index, edit) in edits.iter_mut().enumerate() {
            edit(self);
            self.wait(1.0);
            let after = self.studio.project.clone();
            assert!(after != states[index], "edit {index} changed nothing");
            states.push(after);
        }
        for index in (0..edits.len()).rev() {
            self.undo();
            let same = self.studio.project == states[index];
            assert!(same, "ctrl+z takes back edit {index} and nothing else");
        }
        for index in 0..edits.len() {
            self.redo();
            let same = self.studio.project == states[index + 1];
            assert!(same, "ctrl+shift+z repeats edit {index} and nothing else");
        }
    }
}

fn key_event(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers,
    }
}

fn effect(kind: BuiltinEffectKind, uid: u64) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(kind);
    effect.uid = uid;
    effect
}

// ------------------------------------------------- separate edits, pads focused

#[test]
fn two_deleted_pads_are_two_steps() {
    let mut app = App::drums();
    app.one_step_each(&mut [&mut |app| app.clear_pad(2), &mut |app| app.clear_pad(3)]);
}

#[test]
fn a_turned_knob_and_a_deleted_pad_are_two_steps() {
    let mut app = App::drums();
    app.click_pad(3);
    app.one_step_each(&mut [&mut |app| app.turn("TUNE", 30.0), &mut |app| {
        app.tap(Key::Delete, Modifiers::NONE)
    }]);
}

#[test]
fn two_drags_of_a_pad_knob_and_clear_are_three_steps() {
    let mut app = App::drums();
    app.click_pad(3);
    app.one_step_each(&mut [
        &mut |app| app.turn("TUNE", 30.0),
        &mut |app| app.turn("TUNE", 20.0),
        &mut |app| {
            let clear = app.text("CLEAR").center();
            app.click(clear);
        },
    ]);
}

#[test]
fn two_drags_of_a_channel_volume_are_two_steps() {
    let mut app = App::drums();
    app.click_pad(3);
    let volume = app.channel_volume();
    app.one_step_each(&mut [&mut |app| app.drag(volume, -30.0), &mut |app| {
        app.drag(volume, -20.0)
    }]);
}

#[test]
fn two_drags_of_an_effect_knob_are_two_steps() {
    let mut app = App::new(TrackKind::Audio, |track| {
        track.effects = vec![effect(BuiltinEffectKind::Delay, 11)];
    });
    app.focus_grip();
    app.one_step_each(&mut [&mut |app| app.turn("WET", 30.0), &mut |app| {
        app.turn("WET", -50.0)
    }]);
}

#[test]
fn two_drags_of_a_knob_inside_a_rack_are_two_steps() {
    let mut app = App::new(TrackKind::Audio, |track| {
        track.effects = vec![effect(BuiltinEffectKind::Delay, 11)];
        let mut chain = RackChain::new(101);
        let inner = effect(BuiltinEffectKind::Gate, 102);
        chain.devices = vec![RackDevice::Builtin(Box::new(inner))];
        track.racks.push(DeviceRack {
            uid: 100,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![TrackEffectRef::Builtin(11), TrackEffectRef::Rack(100)],
            ..Default::default()
        });
    });
    let chain = app.text("Chain 1").center();
    app.click(chain);
    app.wait(0.5);
    app.focus_grip();
    app.one_step_each(&mut [&mut |app| app.turn("level", 30.0), &mut |app| {
        app.turn("level", -20.0)
    }]);
}

// ------------------------------------------------- what stays one step

/// An audio clip whose numbers can be typed.
fn clip_editor() -> App {
    let mut app = App::new(TrackKind::Audio, |track| {
        track.clips.push(Clip {
            id: 20,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip::new("nowhere.wav".into())),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        });
    });
    app.studio.select_arrangement_clip(TRACK, 20, false, false);
    app.studio.detail = Detail::Clip;
    app.wait(0.5);
    app
}

#[test]
fn a_typed_number_is_one_step() {
    let mut app = clip_editor();
    let gain = app.text("clip gain").right_center() + Vec2::new(24.0, 0.0);
    app.one_step_each(&mut [&mut |app| {
        app.click(gain);
        app.wait(0.1);
        assert!(text_field_has_keyboard(&app.ctx), "a number is typed");
        app.type_text("1");
        app.wait(2.0);
        app.type_text("50");
        app.tap(Key::Enter, Modifiers::NONE);
    }]);
}

#[test]
fn a_typed_name_is_one_step() {
    let mut app = App::drums();
    app.click_pad(3);
    let name = app.text("Untitled").center();
    app.one_step_each(&mut [&mut |app| {
        app.click(name);
        app.type_text("my ");
        app.wait(2.0);
        // A click that only moves the caret does not end the name.
        app.click(name);
        app.type_text("song");
        app.tap(Key::Enter, Modifiers::NONE);
    }]);
}

#[test]
fn a_tap_burst_is_one_step_while_the_pads_have_the_keys() {
    let mut app = App::drums();
    app.click_pad(3);
    let tap = app.text("TAP").center();
    app.one_step_each(&mut [&mut |app| {
        for gap in [0, 400, 600, 500] {
            for tap in &mut app.studio.tap.taps {
                *tap -= Duration::from_millis(gap);
            }
            app.click(tap);
        }
        // The pause that ends the burst.
        for tap in &mut app.studio.tap.taps {
            *tap -= Duration::from_secs(3);
        }
    }]);
}

#[test]
fn an_automation_write_is_one_step_while_the_pads_have_the_keys() {
    for mode in [AutomationRecordMode::Touch, AutomationRecordMode::Latch] {
        let mut app = App::drums();
        app.click_pad(3);
        app.studio.automation_record_mode = mode;
        let volume = app.channel_volume();
        app.one_step_each(&mut [&mut |app| {
            app.studio.playing = true;
            app.studio.playback_view = View::Arrangement;
            app.studio.automation_armed = true;
            app.button(volume, true);
            let mut at = volume;
            for part in 1..=6 {
                app.studio.playhead_frame = app.studio.tick_to_frame(part * 500);
                at.y += 8.0;
                app.events(vec![Event::PointerMoved(at)]);
            }
            app.button(at, false);
            app.wait(0.5);
            app.studio.stop_playback();
            app.studio.automation_armed = false;
            let track = &app.studio.project.tracks[0];
            assert_eq!(track.automation.len(), 1, "the turn was written");
        }]);
    }
}

/// The step grid with the volume knob of its first drum in focus.
fn drum_volume() -> App {
    let mut app = App::new(TrackKind::Midi, |track| {
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
        track.clips.push(Clip {
            id: 20,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        });
    });
    app.studio.select_arrangement_clip(TRACK, 20, false, false);
    app.studio.detail = Detail::DrumSequencer;
    app.wait(0.5);
    let ClipKind::Midi(_) = app.studio.project.tracks[0].clips[0].kind else {
        panic!("a MIDI clip")
    };
    let gain = pad_volume(&app);
    let legend = format!("{:.0}%", gain * 100.0);
    // The knob stands left of its percentage in the drum's row.
    let texts = app.texts();
    let row = texts
        .iter()
        .filter(|(text, _)| *text == legend)
        .min_by(|a, b| a.1.top().total_cmp(&b.1.top()))
        .unwrap_or_else(|| panic!("no {legend:?} in {texts:?}"));
    let knob = Pos2::new(row.1.right() - 35.0, row.1.center().y);
    app.click(knob);
    app.wait(1.0);
    assert!(app.ctx.wants_keyboard_input(), "the knob has the keys");
    assert!(!text_field_has_keyboard(&app.ctx));
    app
}

fn pad_volume(app: &App) -> f32 {
    let instrument = app.studio.project.tracks[0].instrument.as_ref();
    instrument.unwrap().drum_rack.as_ref().unwrap().pads[0].gain
}

/// As X sends it: a pause after the press, then the repeats.
fn hold_arrow(app: &mut App) {
    app.press(Key::ArrowDown, Modifiers::NONE, false);
    app.wait(0.7);
    for _ in 0..5 {
        app.press(Key::ArrowDown, Modifiers::NONE, true);
        app.events(vec![]);
    }
    app.release(Key::ArrowDown);
}

#[test]
fn a_held_arrow_key_is_one_step() {
    let mut app = drum_volume();
    let before = pad_volume(&app);
    app.one_step_each(&mut [&mut hold_arrow]);
    assert!(pad_volume(&app) < before - 0.25, "every repeat counted");
}

#[test]
fn an_arrow_key_pressed_quickly_is_one_step() {
    let mut app = drum_volume();
    app.one_step_each(&mut [&mut |app| {
        for _ in 0..4 {
            app.tap(Key::ArrowDown, Modifiers::NONE);
            app.wait(0.2);
        }
    }]);
}

/// The wheel over a knob makes the steps it always made, whether or not
/// something has the keyboard.
#[test]
fn the_wheel_makes_the_same_steps_with_and_without_the_keyboard() {
    let steps = |pads_have_keys: bool| {
        let mut app = App::drums();
        app.click_pad(3);
        if !pads_have_keys {
            let pads = app.ctx.memory(|memory| memory.focused()).unwrap();
            app.ctx.memory_mut(|memory| memory.surrender_focus(pads));
            app.wait(0.5);
        }
        assert_eq!(app.ctx.wants_keyboard_input(), pads_have_keys);
        let knob = app.knob("TUNE");
        app.events(vec![Event::PointerMoved(knob)]);
        for _ in 0..3 {
            app.events(vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: Vec2::new(0.0, 1.0),
                modifiers: Modifiers::NONE,
            }]);
            app.wait(1.0);
        }
        app.studio.history.undo_len()
    };
    let free = steps(false);
    assert!(free > 0);
    assert_eq!(steps(true), free);
}

// ------------------------------------------------- where one step ends

/// A burst ends with a pause, and another key or a press of the mouse ends it
/// at once.
#[test]
fn arrow_bursts_and_what_follows_them_are_separate_steps() {
    let mut app = drum_volume();
    let knob = app.ctx.input(|input| input.pointer.latest_pos()).unwrap();
    app.one_step_each(&mut [&mut hold_arrow, &mut hold_arrow]);

    let mut app = drum_volume();
    let before = app.studio.project.clone();
    app.tap(Key::ArrowDown, Modifiers::NONE);
    let turned = app.studio.project.clone();
    app.drag(knob, -20.0);
    assert!(app.studio.project != turned);
    app.undo();
    assert!(app.studio.project == turned, "only the drag goes back");
    app.undo();
    assert!(app.studio.project == before);
}

/// Without a pause in between: one number ends when the next field or another
/// control is used.
#[test]
fn a_typed_number_and_the_next_edit_are_separate_steps() {
    let mut app = clip_editor();
    let gain = app.text("clip gain").right_center() + Vec2::new(24.0, 0.0);
    let volume = app.channel_volume();
    app.one_step_each(&mut [
        &mut |app| {
            app.click(gain);
            app.type_text("150");
        },
        &mut |app| {
            app.tap(Key::Tab, Modifiers::NONE);
            app.wait(0.1);
            app.type_text("25");
        },
        &mut |app| app.drag(volume, -30.0),
    ]);
}

/// Pad 3 of a drum rack whose sample can be edited, at a panel height that
/// gives the device strip a zoom of its own.
fn pad_editor(height: f32) -> App {
    let mut app = App::drums();
    app.studio.detail_height = height;
    app.wait(0.5);
    app.click_pad(3);
    for _ in 0..500 {
        if app.texts().iter().any(|(text, _)| text == NO_FADE) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
        app.events(vec![]);
    }
    app
}

const NO_FADE: &str = "fade in 0 ms";
const PANELS: [f32; 3] = [300.0, 420.0, 700.0];

fn type_fade(app: &mut App, text: &str) {
    let fade = app.text(NO_FADE).center();
    app.click(fade);
    app.wait(0.1);
    assert!(text_field_has_keyboard(&app.ctx), "a number is typed");
    app.type_text(text);
}

fn pad(app: &App) -> DrumPad {
    let instrument = app.studio.project.tracks[0].instrument.as_ref();
    instrument.unwrap().drum_rack.as_ref().unwrap().pads[3].clone()
}

/// The fade of a pad is stored when its box loses the keyboard, here to CLEAR.
#[test]
fn a_typed_fade_and_clear_are_separate_steps() {
    for height in PANELS {
        let mut app = pad_editor(height);
        let before = app.studio.project.clone();
        type_fade(&mut app, "25");
        let clear = app.text("CLEAR").center();
        app.click(clear);
        assert!(pad(&app).sample.is_none(), "cleared");
        app.undo();
        assert_eq!(pad(&app).fade_in_ms, 25, "{height}: the typed fade stays");
        assert!(pad(&app).sample.is_some(), "the sound is back");
        app.undo();
        assert!(app.studio.project == before);
    }
}

/// A press between the digits only moves the caret, whatever the zoom.
#[test]
fn a_press_inside_a_number_box_keeps_the_number_open() {
    for height in PANELS {
        let mut app = pad_editor(height);
        type_fade(&mut app, "125");
        // Two clicks in a row would select the whole number.
        app.wait(1.0);
        let digits = app.text("125");
        let after_one = digits.left_center() + Vec2::new(digits.width() * 0.36, 0.0);
        app.click(after_one);
        assert!(text_field_has_keyboard(&app.ctx), "{height}: still typing");
        app.type_text("0");
        assert_eq!(pad(&app).fade_in_ms, 0, "{height}: not stored yet");
        app.tap(Key::Enter, Modifiers::NONE);
        assert_eq!(pad(&app).fade_in_ms, 1025, "{height}");
        app.undo();
        assert_eq!(pad(&app).fade_in_ms, 0, "{height}: one step");
    }
}

/// A drag over the digits selects them and turns nothing.
#[test]
fn a_drag_inside_a_number_box_selects_its_digits() {
    for height in PANELS {
        let mut app = pad_editor(height);
        type_fade(&mut app, "125");
        let digits = app.text("125");
        app.events(vec![Event::PointerMoved(digits.left_center())]);
        app.button(digits.left_center(), true);
        for part in [0.5, 1.0] {
            let at = digits.left_center() + Vec2::new(digits.width() * part, 0.0);
            app.events(vec![Event::PointerMoved(at)]);
        }
        app.button(digits.right_center(), false);
        app.type_text("7");
        app.tap(Key::Enter, Modifiers::NONE);
        assert_eq!(pad(&app).fade_in_ms, 7, "{height}");
    }
}

// ------------------------------------------------- slow frames

fn press_event(pos: Pos2) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }
}

fn clip_gain(app: &App) -> f32 {
    let ClipKind::Audio(audio) = &app.studio.project.tracks[0].clips[0].kind else {
        panic!("an audio clip")
    };
    audio.gain
}

/// A number typed in the clip editor, and its last key in the frame in which
/// the channel's volume knob is pressed. The knob is then turned.
fn last_key_with_the_press(typed: &str, last: Vec<Event>) -> App {
    let mut app = clip_editor();
    let gain = app.text("clip gain").right_center() + Vec2::new(24.0, 0.0);
    let knob = app.channel_volume();
    app.click(gain);
    app.wait(0.1);
    app.type_text(typed);
    let mut events = last;
    events.extend([Event::PointerMoved(knob), press_event(knob)]);
    app.events(events);
    for part in 1..=4 {
        let at = knob + Vec2::new(0.0, 8.0 * part as f32);
        app.events(vec![Event::PointerMoved(at)]);
    }
    app.button(knob + Vec2::new(0.0, 32.0), false);
    app.wait(0.5);
    app
}

#[test]
fn a_digit_in_the_frame_of_the_press_belongs_to_the_number() {
    let mut app = last_key_with_the_press("15", vec![Event::Text("0".into())]);
    assert_eq!(clip_gain(&app), 1.5, "150 was typed");
    assert_ne!(app.studio.project.tracks[0].volume, 1.0);
    app.undo();
    assert_eq!(clip_gain(&app), 1.5, "only the knob goes back");
    assert_eq!(app.studio.project.tracks[0].volume, 1.0);
    app.undo();
    assert_eq!(clip_gain(&app), 1.0);
}

#[test]
fn a_backspace_in_the_frame_of_the_press_deletes_a_digit_and_no_clip() {
    let key = key_event(Key::Backspace, true, false, Modifiers::NONE);
    let app = last_key_with_the_press("155", vec![key]);
    assert_eq!(app.studio.project.tracks[0].clips.len(), 1, "no clip went");
    assert_eq!(clip_gain(&app), 0.15, "a digit went");
}

#[test]
fn a_space_in_the_frame_of_the_press_does_not_start_playback() {
    let key = key_event(Key::Space, true, false, Modifiers::NONE);
    let app = last_key_with_the_press("150", vec![key, Event::Text(" ".into())]);
    let studio = &app.studio;
    assert!(
        !studio.playing && studio.error.is_none(),
        "{:?}",
        studio.error
    );
    assert_eq!(studio.status, "ready");
}

/// The same for a number that is stored only when its box is left.
#[test]
fn a_fade_finished_in_the_frame_of_the_press_is_stored_whole() {
    let mut app = pad_editor(700.0);
    let before = app.studio.project.clone();
    type_fade(&mut app, "2");
    let knob = app.knob("TUNE");
    let last = Event::Text("5".into());
    app.events(vec![last, Event::PointerMoved(knob), press_event(knob)]);
    app.events(vec![]);
    for part in 1..=4 {
        let at = knob - Vec2::new(0.0, 8.0 * part as f32);
        app.events(vec![Event::PointerMoved(at)]);
    }
    app.button(knob - Vec2::new(0.0, 32.0), false);
    assert_eq!(pad(&app).fade_in_ms, 25);
    assert!(pad(&app).tune_st > 0.0);
    app.undo();
    assert_eq!((pad(&app).fade_in_ms, pad(&app).tune_st), (25, 0.0));
    app.undo();
    assert!(app.studio.project == before);
}

/// Tab, and the first digit in the very next frame.
#[test]
fn a_digit_right_after_tab_belongs_to_the_next_number() {
    for shift in [false, true] {
        let mut app = clip_editor();
        let boxes = [("clip gain", "150"), ("fade in", "25")];
        let order = if shift { [1, 0] } else { [0, 1] };
        let at = |app: &App, index: usize| {
            app.text(boxes[index].0).right_center() + Vec2::new(24.0, 0.0)
        };
        let first = at(&app, order[0]);
        let start = app.studio.project.clone();
        app.click(first);
        app.wait(0.1);
        app.type_text(boxes[order[0]].1);
        let after_first = app.studio.project.clone();
        let with = if shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        app.press(Key::Tab, with, false);
        app.type_text(boxes[order[1]].1);
        app.tap(Key::Enter, Modifiers::NONE);
        assert!(app.studio.project != after_first, "the second number");
        app.undo();
        assert!(app.studio.project == after_first, "shift: {shift}");
        app.undo();
        assert!(app.studio.project == start, "shift: {shift}");
    }
}

/// Shift+Tab from one fade to the other: the first is stored when the second
/// already has the keyboard.
#[test]
fn a_fade_left_with_shift_tab_is_a_step_of_its_own() {
    let mut app = pad_editor(700.0);
    let before = app.studio.project.clone();
    let fade = app.text("fade out 0 ms").center();
    app.click(fade);
    app.wait(0.1);
    app.type_text("40");
    app.press(Key::Tab, Modifiers::SHIFT, false);
    // egui selects the whole number in this frame.
    app.events(vec![]);
    app.type_text("25");
    app.tap(Key::Enter, Modifiers::NONE);
    let fades = |app: &App| (pad(app).fade_in_ms, pad(app).fade_out_ms);
    assert_eq!(fades(&app), (25, 40));
    app.undo();
    assert_eq!(fades(&app), (0, 40));
    app.undo();
    assert!(app.studio.project == before);
}

/// Ctrl+Z does not wait for the pause that ends a turn with the keys.
#[test]
fn ctrl_z_right_after_an_arrow_key_takes_back_that_turn() {
    let mut app = drum_volume();
    let start = app.studio.project.clone();
    hold_arrow(&mut app);
    app.wait(1.0);
    let first = app.studio.project.clone();
    hold_arrow(&mut app);
    app.undo();
    assert!(app.studio.project == first, "the second turn only");
    app.undo();
    assert!(app.studio.project == start);
}

/// The BPM of a tempo point is stored when its box loses the keyboard, here to
/// a knob that is turned at once.
#[test]
fn a_typed_tempo_and_a_turned_knob_are_separate_steps() {
    let mut app = App::drums();
    let show = egui::Id::new("show_arrangement_tempo");
    app.ctx.data_mut(|data| data.insert_temp(show, true));
    app.wait(0.5);
    let point = egui::Id::new(("arrangement_tempo_point", 0_i64));
    let point = app.ctx.read_response(point).expect("a tempo point").rect;
    let bpm = |app: &App| {
        let tempo = app.studio.project.tempo_map.tempo_at(MusicalTime::ZERO);
        tempo.unwrap().bpm()
    };
    let before = app.studio.project.clone();
    app.click(point.center());
    app.click(point.center());
    app.wait(0.5);
    let number = app.text(&format!("{:.1} BPM", bpm(&app))).center();
    app.click(number);
    app.wait(0.1);
    assert!(text_field_has_keyboard(&app.ctx), "a number is typed");
    app.type_text("140");
    app.drag(app.channel_volume(), -30.0);
    app.wait(0.5);
    assert_eq!(bpm(&app), 140.0);
    assert_ne!(app.studio.project.tracks[0].volume, 1.0);
    // The box of the tempo is a menu, and a drag leaves it open.
    app.tap(Key::Escape, Modifiers::NONE);
    app.undo();
    assert_eq!(bpm(&app), 140.0, "the typed tempo stays");
    assert_eq!(app.studio.project.tracks[0].volume, 1.0);
    app.undo();
    assert!(app.studio.project == before);
}

#[path = "studio_keys_after_click_tests.rs"]
mod keys_after_click_tests;

/// Sound files that are gone again after the test.
struct Sounds(PathBuf);

impl Sounds {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rusty-{tag}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&path, spec).unwrap();
        for frame in 0..2_400_i16 {
            wav.write_sample(frame).unwrap();
        }
        wav.finalize().unwrap();
        path
    }
}

impl Drop for Sounds {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A new track goes above the return. That move belongs to the import.
#[test]
fn sounds_dropped_on_empty_space_above_a_return_are_one_step_each() {
    let sounds = Sounds::new("above-a-return");
    let (one, two, three) = (
        sounds.file("one.wav"),
        sounds.file("two.wav"),
        sounds.file("three.wav"),
    );
    let mut app = App::new(TrackKind::Audio, |_| {});
    let room = Track::new(8, "Room", TrackKind::Return);
    app.studio.project.tracks.push(room);
    app.studio.history = ProjectHistory::new(&app.studio.project);
    let from_library = |app: &mut App, path: &Path| {
        let sound = LibraryItem::Sample(path.to_path_buf());
        app.studio.apply_library_drop(None, sound);
    };
    app.one_step_each(&mut [
        &mut |app| from_library(app, &one),
        &mut |app| {
            app.studio.selected_track = None;
            app.drop_file(&two);
        },
        &mut |app| from_library(app, &three),
    ]);
    let tracks = &app.studio.project.tracks;
    assert_eq!(tracks.len(), 5);
    assert_eq!(tracks[4].name, "Room");
}

/// The cursor in the search field holds no step open for a dropped file.
#[test]
fn files_dropped_while_the_search_field_has_the_cursor_are_one_step_each() {
    let sounds = Sounds::new("drop-while-searching");
    let mut app = App::new(TrackKind::Audio, |_| {});
    let clips = |app: &App| app.studio.project.tracks[0].clips.len();
    app.tap(Key::F, Modifiers::COMMAND);
    app.wait(0.1);
    for (index, name) in ["one.wav", "two.wav", "three.wav"].iter().enumerate() {
        assert!(text_field_has_keyboard(&app.ctx), "the cursor is there");
        app.drop_file(&sounds.file(name));
        assert_eq!(clips(&app), index + 1);
    }
    // Ctrl+Z in the field is for the field.
    let empty = Pos2::new(2_000.0, 300.0);
    app.click(empty);
    assert!(!text_field_has_keyboard(&app.ctx));
    for left in [2, 1, 0] {
        app.undo();
        assert_eq!(clips(&app), left);
    }
}
