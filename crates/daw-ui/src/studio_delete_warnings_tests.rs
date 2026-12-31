// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use egui::{Event, PointerButton, RawInput};

const WINDOW: Vec2 = Vec2::new(1200.0, 800.0);

fn clip(id: u64, bar: i64) -> Clip {
    Clip {
        id,
        start: MusicalTime::from_ticks(bar * 4 * PPQ),
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(MidiClip::new(Vec::new())),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    }
}

/// Two channels; `Keys` holds three clips.
struct Desk {
    ctx: egui::Context,
    studio: Studio,
}

impl Desk {
    fn new() -> Self {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut studio = Studio::with_sample_rate(48_000);
        let mut keys = Track::new(7, "Keys", TrackKind::Midi);
        keys.clips = vec![clip(70, 0), clip(71, 1), clip(72, 2)];
        studio.project.tracks = vec![keys, Track::new(8, "Bass", TrackKind::Midi)];
        studio.selected_track = Some(7);
        studio.history = ProjectHistory::new(&studio.project);
        Self { ctx, studio }
    }

    fn run(
        &mut self,
        events: Vec<Event>,
        draw: impl FnMut(&mut Studio, &egui::Context),
    ) -> Vec<(String, Rect)> {
        let mut draw = draw;
        let studio = &mut self.studio;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, WINDOW)),
            events,
            ..Default::default()
        };
        let output = self.ctx.run(input, |ctx| draw(studio, ctx));
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect()
    }

    /// One frame of the two delete questions.
    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Rect)> {
        self.run(events, |studio, ctx| {
            studio.draw_delete_window(ctx);
            studio.draw_clip_delete_window(ctx);
        })
    }

    /// One frame of the EDIT menu row and the Settings group.
    fn switches(&mut self, events: Vec<Event>) -> Vec<(String, Rect)> {
        self.run(events, |studio, ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                studio.delete_warnings_menu_row(ui);
                studio.settings_delete_warnings(ui);
            });
        })
    }

    /// Press and release on the text `label`, drawn by `frame`.
    fn click(
        &mut self,
        label: &str,
        mut frame: impl FnMut(&mut Self, Vec<Event>) -> Vec<(String, Rect)>,
    ) {
        // A window lays itself out in its first frame.
        frame(self, vec![]);
        let texts = frame(self, vec![]);
        let (_, rect) = texts
            .iter()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| panic!("{label} is not on screen: {texts:?}"));
        let pos = rect.center();
        for pressed in [true, false] {
            let button = Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(self, vec![Event::PointerMoved(pos), button]);
        }
    }

    /// Press a key and let it go.
    fn key(&mut self, key: egui::Key) {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![event(true), event(false)]);
    }

    fn delete_from_menu(&mut self, clip: u64) {
        self.studio
            .apply_clip_action(ClipAction::Delete { track: 7, clip });
    }

    fn clips(&self) -> Vec<u64> {
        let clips = self.studio.project.tracks[0].clips.iter();
        clips.map(|clip| clip.id).collect()
    }

    fn channels(&self) -> Vec<u64> {
        let tracks = self.studio.project.tracks.iter();
        tracks.map(|track| track.id).collect()
    }

    /// Record what changed so far as one undo step, as every frame does.
    fn observe(&mut self) {
        let selection = self.studio.editor_selection();
        let history = &mut self.studio.history;
        history.observe(&mut self.studio.project, selection, false);
    }

    fn undo(&mut self) {
        self.observe();
        self.studio.history_step(false);
    }
}

fn temp_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rustie-delete-warnings-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_ticked_box_stops_the_question_for_the_session_once_the_delete_went_ahead() {
    let config = temp_config("tick");
    let mut desk = Desk::new();
    desk.studio.settings.config_dir = Some(config.clone());
    let before = desk.studio.project.clone();

    // Ticked, then cancelled: nothing goes, and the menu still asks.
    desk.delete_from_menu(70);
    assert_eq!(desk.studio.clip_delete, [(7, 70)], "a menu asks first");
    desk.click("don't ask again this session", Desk::frame);
    desk.key(egui::Key::Escape);
    assert_eq!(desk.studio.clip_delete, []);
    assert!(desk.studio.project == before);
    desk.delete_from_menu(70);
    assert_eq!(
        desk.studio.clip_delete,
        [(7, 70)],
        "backing out left the question on, with an empty box"
    );

    // Ticked, then deleted: this clip goes, and the next one goes unasked.
    desk.click("don't ask again this session", Desk::frame);
    desk.click("delete", Desk::frame);
    assert_eq!(desk.studio.clip_delete, []);
    assert_eq!(desk.clips(), [71, 72]);
    let status = &desk.studio.status;
    assert!(
        status.contains("ctrl+z") && status.contains("until rusty closes"),
        "{status}"
    );
    desk.observe();
    desk.delete_from_menu(71);
    assert_eq!(desk.studio.clip_delete, [], "no question in this session");
    assert_eq!(desk.clips(), [72]);
    desk.undo();
    assert_eq!(desk.clips(), [71, 72], "one undo step per delete");

    // The channel question is off as well, and nothing was saved: the next
    // start of Rusty asks again.
    desk.studio.apply_track_action(TrackAction::Remove(8));
    assert!(desk.studio.track_delete.is_empty());
    assert_eq!(desk.channels(), [7]);
    assert!(!config.join("delete-warnings").exists());
    assert!(AppSettings::load(Some(config)).delete_warnings.ask());
}

#[test]
fn enter_deletes_the_clip_and_escape_keeps_it() {
    let mut desk = Desk::new();
    desk.delete_from_menu(71);
    desk.frame(vec![]);
    desk.key(egui::Key::Escape);
    assert_eq!(desk.clips(), [70, 71, 72]);
    assert_eq!(desk.studio.clip_delete, []);

    desk.delete_from_menu(71);
    desk.frame(vec![]);
    desk.key(egui::Key::Enter);
    assert_eq!(desk.clips(), [70, 72]);
    assert!(
        desk.studio.settings.delete_warnings.ask(),
        "an empty box keeps the question"
    );
}

#[test]
fn a_channel_menu_asks_until_the_warnings_are_off_for_good() {
    let config = temp_config("channel");
    let mut desk = Desk::new();
    desk.studio.settings.config_dir = Some(config.clone());
    let before = desk.studio.project.clone();

    desk.studio.apply_track_action(TrackAction::Remove(8));
    assert_eq!(desk.studio.track_delete, [8], "a menu asks first");
    desk.frame(vec![]);
    let question = desk.frame(vec![]);
    assert!(
        question
            .iter()
            .any(|(text, _)| text == "don't ask again this session"),
        "the channel question has the tick box too: {question:?}"
    );
    desk.key(egui::Key::Escape);
    assert!(desk.studio.track_delete.is_empty() && desk.studio.project == before);

    desk.studio.set_delete_warnings(false);
    let saved = |config: &Path| std::fs::read_to_string(config.join("delete-warnings")).unwrap();
    assert_eq!(saved(&config).trim(), "off");
    desk.studio.apply_track_action(TrackAction::Remove(8));
    assert!(desk.studio.track_delete.is_empty(), "no question");
    assert_eq!(desk.channels(), [7]);
    assert!(desk.studio.status.contains("‘Bass’"));
    desk.undo();
    assert!(
        desk.studio.project == before,
        "undo brings the channel back"
    );
    assert!(
        !AppSettings::load(Some(config.clone()))
            .delete_warnings
            .ask(),
        "off survives a restart"
    );

    // A take still holds its channel, asked or not.
    desk.studio.midi_take = Some(MidiTake::new(8, 0, 48_000, daw_core::TempoMap::default()));
    desk.studio.apply_track_action(TrackAction::Remove(8));
    assert!(desk.studio.project == before);
    assert!(desk.studio.error.take().unwrap().contains("take"));
    desk.studio.midi_take = None;

    desk.studio.set_delete_warnings(true);
    assert_eq!(saved(&config).trim(), "on");
    assert!(
        AppSettings::load(Some(config.clone()))
            .delete_warnings
            .ask()
    );
    desk.studio.apply_track_action(TrackAction::Remove(8));
    assert_eq!(desk.studio.track_delete, [8], "it asks again");
    let _ = std::fs::remove_dir_all(&config);
}

#[test]
fn the_edit_menu_row_and_the_settings_keys_show_and_switch_the_state() {
    let mut desk = Desk::new();
    let state = |desk: &mut Desk| -> String {
        let texts = desk.switches(vec![]);
        let row = texts
            .iter()
            .position(|(text, _)| text == "ask before deleting")
            .expect("the edit menu row");
        texts[row + 1].0.clone()
    };
    assert_eq!(state(&mut desk), "on");

    desk.click("ask before deleting", Desk::switches);
    assert_eq!(state(&mut desk), "off");
    assert!(!desk.studio.settings.delete_warnings.ask());

    desk.click("ON", Desk::switches);
    assert_eq!(state(&mut desk), "on");

    // Paused by a tick box: the row says so. The question sends him here "for
    // good", so the first click switches the questions off and the next on.
    desk.studio.settings.delete_warnings.paused = true;
    assert_eq!(state(&mut desk), "paused");
    desk.click("ask before deleting", Desk::switches);
    assert_eq!(state(&mut desk), "off");
    assert!(!desk.studio.settings.delete_warnings.ask());
    desk.click("ask before deleting", Desk::switches);
    assert_eq!(state(&mut desk), "on");
    assert!(desk.studio.settings.delete_warnings.ask());

    desk.click("OFF", Desk::switches);
    assert_eq!(state(&mut desk), "off");
}

/// What Delete and Backspace may not reach.
fn assert_keys_remove_nothing(
    desk: &mut Desk,
    why: &str,
    mut draw: impl FnMut(&mut Studio, &egui::Context),
) {
    let before = desk.studio.project.clone();
    for key in [egui::Key::Delete, egui::Key::Backspace] {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        desk.run(vec![event(true), event(false)], |studio, ctx| {
            studio.editor_shortcuts(ctx);
            draw(studio, ctx);
        });
        assert!(desk.studio.project == before, "{key:?} {why}");
        assert!(desk.studio.track_delete.is_empty(), "{key:?} {why}");
    }
}

fn delete_key() -> Vec<Event> {
    let event = |pressed| Event::Key {
        key: egui::Key::Delete,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    vec![event(true), event(false)]
}

/// With the questions off, a clip and a channel in turn: neither goes while
/// something in front of it has the keyboard, and both go once it is closed.
#[test]
fn the_keys_leave_the_song_alone_while_a_dialog_a_menu_or_a_field_is_open() {
    type Target = (&'static str, fn(&mut Studio));
    let targets: [Target; 2] = [
        ("clip", |studio| {
            studio.select_arrangement_clip(7, 71, false, false);
        }),
        ("channel", |studio| studio.click_track_header(8, false)),
    ];
    type Cover = (
        &'static str,
        fn(&mut Studio),
        fn(&mut Studio, &egui::Context),
        fn(&mut Studio),
    );
    let covers: [Cover; 5] = [
        (
            "while a delete question is open",
            |studio| studio.clip_delete = vec![(7, 70)],
            |studio, ctx| studio.draw_clip_delete_window(ctx),
            |studio| studio.clip_delete.clear(),
        ),
        (
            "while a channel is being renamed",
            |studio| studio.track_rename = Some((7, "Keys".into())),
            |studio, ctx| studio.draw_rename_window(ctx),
            |studio| studio.track_rename = None,
        ),
        (
            "while a menu is open",
            |_| {},
            |_, ctx| {
                egui::Popup::new(
                    egui::Id::new("a-menu"),
                    ctx.clone(),
                    Pos2::new(50.0, 50.0),
                    egui::LayerId::background(),
                )
                .open_memory(Some(egui::SetOpenCommand::Bool(true)))
                .show(|ui| ui.label("rows"));
            },
            |_| {},
        ),
        (
            "while a text field has the keyboard",
            |_| {},
            |_, ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut text = "Verse".to_owned();
                    ui.text_edit_singleline(&mut text).request_focus();
                });
            },
            |_| {},
        ),
        (
            "while a number is being typed",
            |_| {},
            |_, ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut number = 120.0;
                    ui.add(egui::DragValue::new(&mut number)).request_focus();
                });
            },
            |_| {},
        ),
    ];
    for (target, select) in targets {
        for (why, open, draw, close) in &covers {
            let mut desk = Desk::new();
            desk.studio.set_delete_warnings(false);
            select(&mut desk.studio);
            open(&mut desk.studio);
            desk.run(vec![], draw);
            desk.run(vec![], draw);
            assert_keys_remove_nothing(&mut desk, &format!("{target} {why}"), draw);

            close(&mut desk.studio);
            desk.ctx.memory_mut(egui::Memory::stop_text_input);
            egui::Popup::close_all(&desk.ctx);
            desk.run(vec![], |_, _| {});
            desk.run(vec![], |_, _| {});
            let before = desk.studio.project.clone();
            desk.run(delete_key(), |studio, ctx| studio.editor_shortcuts(ctx));
            assert!(
                desk.studio.project != before,
                "the {target} goes once nothing covers it ({why})"
            );
        }
        // Nothing highlighted: nothing to remove.
        let mut desk = Desk::new();
        desk.studio.set_delete_warnings(false);
        desk.studio.selected_track = None;
        desk.studio.selected_tracks.clear();
        desk.studio.clear_arrangement_selection();
        for focus in [EditFocus::Clips, EditFocus::Channel, EditFocus::Automation] {
            desk.studio.edit_focus = focus;
            assert_keys_remove_nothing(&mut desk, "with nothing highlighted", |_, _| {});
        }
    }
}

/// The history and the marker list stand beside the edit and ask nothing.
#[test]
fn the_keys_still_work_beside_the_history_window() {
    let mut desk = Desk::new();
    desk.studio.select_arrangement_clip(7, 71, false, false);
    desk.studio.history_panel_open = true;
    for _ in 0..2 {
        desk.run(vec![], |studio, ctx| studio.history_panel(ctx));
    }
    desk.run(delete_key(), |studio, ctx| {
        studio.editor_shortcuts(ctx);
        studio.history_panel(ctx);
    });
    assert_eq!(desk.clips(), [70, 72]);
}

/// A quick Ctrl+Z can press and let go of both keys within one frame. It
/// still brings the clip back and is not taken for a plain Z.
#[test]
fn a_quick_ctrl_z_within_one_frame_brings_the_clip_back() {
    let mut desk = Desk::new();
    desk.studio.select_arrangement_clip(7, 71, false, false);
    let zoom = desk.studio.zoom;
    desk.run(delete_key(), |studio, ctx| studio.editor_shortcuts(ctx));
    desk.observe();
    assert_eq!(desk.clips(), [70, 72]);
    let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    let event = |pressed| Event::Key {
        key: egui::Key::Z,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: ctrl,
    };
    // The frame ends with no key down.
    desk.run(vec![event(true), event(false)], |studio, ctx| {
        studio.editor_shortcuts(ctx);
    });
    assert_eq!(desk.clips(), [70, 71, 72]);
    assert_eq!(desk.studio.zoom, zoom, "no zoom to fit");
}

/// Enter answers a question the musician can have read: a new press, after
/// the question was on screen. A held key or an earlier press answers nothing.
#[test]
fn enter_answers_only_a_question_that_was_on_screen() {
    let enter = |pressed, repeat| Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat,
        modifiers: egui::Modifiers::NONE,
    };
    let mut desk = Desk::new();
    desk.delete_from_menu(71);
    // Pressed before the question was drawn, and still held.
    desk.frame(vec![enter(true, false)]);
    for _ in 0..3 {
        desk.frame(vec![enter(true, true)]);
    }
    assert_eq!(desk.clips(), [70, 71, 72], "not asked yet, or held");
    assert_eq!(desk.studio.clip_delete, [(7, 71)]);
    desk.frame(vec![enter(false, false)]);
    desk.frame(vec![enter(true, false)]);
    assert_eq!(desk.clips(), [70, 72]);

    // The next question starts again.
    desk.frame(vec![enter(false, false)]);
    desk.delete_from_menu(70);
    desk.frame(vec![enter(true, false)]);
    assert_eq!(desk.clips(), [70, 72]);
}

/// Folding a group hides its channels. A key removes none of them.
#[test]
fn the_keys_never_remove_a_channel_hidden_in_a_folded_group() {
    let mut desk = Desk::new();
    let mut child = Track::new(21, "Hidden", TrackKind::Audio);
    child.group_id = Some(20);
    desk.studio.project.tracks.extend([
        Track::new(20, "Group", TrackKind::Group),
        child,
        Track::new(22, "Last", TrackKind::Audio),
    ]);
    desk.studio.folded_arrangement_groups.insert(20);
    desk.studio.set_delete_warnings(false);
    desk.studio.click_track_header(22, false);
    let press = |desk: &mut Desk| {
        desk.run(delete_key(), |studio, ctx| studio.editor_shortcuts(ctx));
    };
    press(&mut desk);
    assert_eq!(desk.channels(), [7, 8, 20, 21]);
    assert_eq!(
        desk.studio.selected_channels(),
        [20],
        "the nearest channel on screen"
    );
    desk.studio.click_track_header(21, false);
    press(&mut desk);
    assert_eq!(desk.channels(), [7, 8, 20, 21]);
    desk.studio.click_track_header(8, false);
    desk.studio.click_track_header(21, true);
    press(&mut desk);
    assert_eq!(desk.channels(), [7, 20, 21], "only the one on screen");
    // The mixer shows every channel.
    desk.studio.click_track_header(21, false);
    desk.studio.detail = Detail::Mixer;
    press(&mut desk);
    assert_eq!(desk.channels(), [7, 20]);
}

/// A menu that is about several clips asks once, about all of them.
#[test]
fn the_question_counts_the_clips_it_is_about() {
    let mut desk = Desk::new();
    desk.studio.view = View::Arrangement;
    desk.studio.select_arrangement_clip(7, 70, false, false);
    desk.studio.select_arrangement_clip(7, 72, true, false);
    desk.delete_from_menu(72);
    desk.frame(vec![]);
    let texts = desk.frame(vec![]);
    let asked = texts
        .iter()
        .any(|(text, _)| text == "delete these 2 clips?");
    assert!(asked, "{texts:?}");
    desk.key(egui::Key::Enter);
    assert_eq!(desk.clips(), [71]);
}

/// The first pass of a new window is laid out but not painted. Enter counts
/// only once the question itself was in an earlier frame.
#[test]
fn enter_waits_until_the_question_was_painted() {
    let mut desk = Desk::new();
    desk.delete_from_menu(71);
    let mut painted = false;
    for frame in 0..6 {
        let enter = |pressed| Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let texts = desk.frame(vec![enter(true), enter(false)]);
        if desk.clips().len() == 2 {
            assert!(painted, "answered in frame {frame}, before it was painted");
            return;
        }
        painted = texts.iter().any(|(text, _)| text == "delete this clip?");
    }
    panic!("Enter never answered");
}
