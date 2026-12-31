// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::studio::studio_drum_kits::drum_kits_tests::audio_take;

const CTRL: egui::Modifiers = egui::Modifiers {
    alt: false,
    ctrl: true,
    shift: false,
    mac_cmd: false,
    command: true,
};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rusty-saving-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn allow_writing(&self, allowed: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if allowed { 0o755 } else { 0o555 };
        fs::set_permissions(&self.0, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn song(&self) -> PathBuf {
        self.0.join("song.rusty")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.allow_writing(true);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A song with a file of its own, which holds all of it.
fn saved_song(folder: &Folder) -> (egui::Context, Studio) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.recovery.set_state_root(folder.0.join("state"));
    studio.settings.config_dir = Some(folder.0.join("config"));
    studio.start_save(folder.song());
    studio.wait_for_save();
    assert_eq!(studio.error, None);
    assert!(!studio.dirty);
    (eg_test_context(), studio)
}

/// A save whose disk is slow: Rusty hears of its end only when it is let go.
struct Held {
    result: autosave_mpsc::Receiver<Result<SaveResult, String>>,
    tell: autosave_mpsc::Sender<Result<SaveResult, String>>,
}

fn hold(studio: &mut Studio) -> Held {
    let job = studio.save_job.as_mut().expect("a save runs");
    let (tell, rx) = autosave_mpsc::channel();
    let result = std::mem::replace(&mut job.rx, rx);
    Held { result, tell }
}

impl Held {
    fn end(self, ctx: &egui::Context, studio: &mut Studio) {
        let result = self.result.recv_timeout(Duration::from_secs(20)).unwrap();
        self.tell.send(result).unwrap();
        studio.poll_save(ctx);
    }
}

fn settle(ctx: &egui::Context, studio: &mut Studio) {
    let started = Instant::now();
    while studio.save_job.is_some() {
        assert!(started.elapsed() < Duration::from_secs(20));
        studio.poll_save(ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A file window that nobody answers.
fn open_window(studio: &Studio) -> OpenFileWindow {
    OpenFileWindow {
        window: FileWindow::open(Command::new("sleep").arg("30")).unwrap(),
        project: studio.project_generation,
        cancelled: false,
        answered: Box::new(|_, _| {}),
    }
}

/// Until every save that was asked for is done.
fn settle_all(ctx: &egui::Context, studio: &mut Studio) {
    studio.poll_save(ctx);
    settle(ctx, studio);
    assert!(!studio.save_waits());
}

/// One frame's close handling. Whether the window was told to close.
fn close_frame(ctx: &egui::Context, studio: &mut Studio, request: bool) -> bool {
    let mut input = egui::RawInput::default();
    if request {
        let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        root.events.push(egui::ViewportEvent::Close);
    }
    let output = ctx.run(input, |ctx| {
        studio.poll_save(ctx);
        studio.poll_close(ctx);
    });
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    commands.contains(&egui::ViewportCommand::Close)
}

/// An edit, as the end of a frame records it.
fn set_volume(studio: &mut Studio, volume: f32) {
    studio.project.tracks[0].volume = volume;
    studio.dirty = true;
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
}

fn volume_in(path: &Path) -> f32 {
    let bytes = fs::read(path).unwrap();
    daw_core::load_project_bytes(&bytes).unwrap().project.tracks[0].volume
}

fn status_line(ctx: &egui::Context, studio: &mut Studio) -> String {
    let output = ctx.run(egui::RawInput::default(), |ctx| studio.footer(ctx));
    let texts = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        });
    texts.collect::<Vec<_>>().join("|")
}

fn press_ctrl_s(ctx: &egui::Context, studio: &mut Studio) {
    let events = [true, false].map(|pressed| egui::Event::Key {
        key: egui::Key::S,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: CTRL,
    });
    let input = egui::RawInput {
        focused: true,
        events: events.into(),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| studio.editor_shortcuts(ctx));
}

#[test]
fn a_save_pressed_during_a_save_is_made_when_that_one_ends() {
    type Press = fn(&egui::Context, &mut Studio);
    let ways: [(&str, Press); 2] = [
        ("key", press_ctrl_s),
        // The SAVE button and FILE > save.
        ("menu", |_, studio| studio.menu_action(Some("save"))),
    ];
    for (name, press) in ways {
        let folder = Folder::new(name);
        let (ctx, mut studio) = saved_song(&folder);
        set_volume(&mut studio, 0.5);
        press(&ctx, &mut studio);
        let first = hold(&mut studio);
        for volume in [0.4, 0.3] {
            set_volume(&mut studio, volume);
            press(&ctx, &mut studio);
        }
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("one more save follows"), "{name}: {line}");

        first.end(&ctx, &mut studio);
        assert!(studio.save_job.is_some(), "{name}: the press was dropped");
        let line = status_line(&ctx, &mut studio);
        assert!(!line.contains("saved"), "{name}: {line}");
        let second = hold(&mut studio);
        second.end(&ctx, &mut studio);
        assert!(studio.save_job.is_none(), "{name}: one more save, not two");
        assert_eq!(volume_in(&folder.song()), 0.3, "{name}");
        assert!(!studio.dirty && studio.error.is_none(), "{name}");
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("saved"), "{name}: {line}");
    }
}

#[test]
fn saved_is_not_said_while_the_file_lacks_something() {
    let folder = Folder::new("said");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let line = status_line(&ctx, &mut studio);
    assert!(!line.contains("saved"), "during the save: {line}");
    let save = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    save.end(&ctx, &mut studio);
    let line = status_line(&ctx, &mut studio);
    assert!(!line.contains("saved"), "an edit came during it: {line}");
    assert!(line.contains("not in the file yet"), "{line}");

    studio.save_project(false);
    settle(&ctx, &mut studio);
    assert!(status_line(&ctx, &mut studio).contains("saved"));
    set_volume(&mut studio, 0.3);
    let line = status_line(&ctx, &mut studio);
    assert!(!line.contains("saved"), "an edit came after it: {line}");
}

fn start_midi_take(studio: &mut Studio) {
    let map = daw_core::TempoMap::default();
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, map));
}

#[test]
fn a_save_pressed_during_a_take_waits_for_it_and_holds_it() {
    let folder = Folder::new("take");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let first = hold(&mut studio);
    // The take starts while the disk is slow, and is still running when the
    // first save ends.
    studio.recorder = Some(audio_take(1));
    studio.save_project(false);
    first.end(&ctx, &mut studio);
    for _ in 0..3 {
        studio.poll_save(&ctx);
        assert!(studio.save_job.is_none(), "no save during a take");
    }
    let line = status_line(&ctx, &mut studio);
    assert!(line.contains("rusty saves when the take ends"), "{line}");
    assert!(!line.contains("saved"), "{line}");
    assert_eq!(studio.error, None);

    studio.recorder = None;
    set_volume(&mut studio, 0.2);
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.2, "what the take brought");
    assert!(!studio.dirty);
    assert!(status_line(&ctx, &mut studio).contains("saved"));
}

/// Notes are recorded into the song only when the take ends. What is there
/// goes into the file at once, and the take follows.
#[test]
fn a_save_during_a_midi_take_saves_now_and_again_with_the_take() {
    let folder = Folder::new("midi-take");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    start_midi_take(&mut studio);
    studio.save_project(false);
    settle(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.5, "what was there is kept now");
    for _ in 0..3 {
        studio.poll_save(&ctx);
        assert!(studio.save_job.is_none(), "one save, not one per frame");
    }
    assert!(!status_line(&ctx, &mut studio).contains("saved"));

    studio.midi_take = None;
    set_volume(&mut studio, 0.3);
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.3);
    assert!(status_line(&ctx, &mut studio).contains("saved"));
}

/// Both saves fail: the second press gets one more try, and that is all.
#[test]
fn a_failed_save_stays_visible_and_is_not_repeated_for_ever() {
    let folder = Folder::new("failed");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    folder.allow_writing(false);
    studio.save_project(false);
    let first = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    studio.save_project(false);
    first.end(&ctx, &mut studio);
    assert!(studio.save_job.is_some(), "the second press still counts");
    assert!(status_line(&ctx, &mut studio).contains("not allowed to write there"));
    hold(&mut studio).end(&ctx, &mut studio);
    for _ in 0..3 {
        studio.poll_save(&ctx);
        assert!(studio.save_job.is_none(), "it repeats");
    }
    assert!(studio.dirty);
    // A take that starts clears the last error, not this one.
    for error in [studio.error.clone(), None] {
        studio.error = error;
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("not allowed to write there"), "{line}");
        assert!(line.contains("song.rusty is not saved"), "{line}");
    }

    folder.allow_writing(true);
    studio.save_project(false);
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert_eq!(studio.error, None);
    let line = status_line(&ctx, &mut studio);
    assert!(
        !line.contains("not saved") && line.contains("saved"),
        "{line}"
    );
}

#[test]
fn a_save_that_works_after_a_failed_one_ends_its_error() {
    let folder = Folder::new("second-try");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    folder.allow_writing(false);
    studio.save_project(false);
    let first = hold(&mut studio);
    studio.save_project(false);
    let result = first.result.recv_timeout(Duration::from_secs(20)).unwrap();
    folder.allow_writing(true);
    first.tell.send(result).unwrap();
    studio.poll_save(&ctx);
    assert!(
        studio.error.is_some(),
        "it stays until the next save is done"
    );
    settle_all(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert!(!studio.dirty && volume_in(&folder.song()) == 0.5);
}

/// Save As to another file while the first save runs. Ctrl+S then means the
/// new file, also when the first try to write it fails.
#[test]
fn a_save_after_save_as_goes_to_the_new_file() {
    for fails in [false, true] {
        let folder = Folder::new(if fails { "as-failed" } else { "as" });
        let (ctx, mut studio) = saved_song(&folder);
        let other = folder.0.join("other.rusty");
        set_volume(&mut studio, 0.5);
        studio.save_project(false);
        let first = hold(&mut studio);
        studio.save_project_to(other.clone(), Some(false));
        set_volume(&mut studio, 0.4);
        first.end(&ctx, &mut studio);
        assert_eq!(studio.save_job.as_ref().unwrap().path, other);
        let second = hold(&mut studio);
        set_volume(&mut studio, 0.3);
        press_ctrl_s(&ctx, &mut studio);
        if fails {
            let _ = second.result.recv_timeout(Duration::from_secs(20)).unwrap();
            fs::remove_file(&other).unwrap();
            second.tell.send(Err("disk full".into())).unwrap();
            studio.poll_save(&ctx);
        } else {
            second.end(&ctx, &mut studio);
        }
        assert_eq!(studio.save_job.as_ref().unwrap().path, other);
        settle_all(&ctx, &mut studio);
        assert_eq!(studio.project_path.as_ref(), Some(&other));
        assert_eq!(volume_in(&other), 0.3);
        assert_eq!(volume_in(&folder.song()), 0.5, "the first song is left");
        assert!(
            !studio.dirty && studio.error.is_none(),
            "{:?}",
            studio.error
        );
    }
}

/// A song that has no file yet: Ctrl+S during its first save means that file.
#[test]
fn a_save_during_the_first_save_asks_nothing() {
    let folder = Folder::new("first");
    let ctx = eg_test_context();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.recovery.set_state_root(folder.0.join("state"));
    studio.save_project_to(folder.song(), Some(false));
    let first = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    press_ctrl_s(&ctx, &mut studio);
    studio.collect_all_and_save();
    assert!(studio.file_window.is_none());
    first.end(&ctx, &mut studio);
    settle_all(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert_eq!(volume_in(&folder.song()), 0.4);
}

#[test]
fn another_song_can_not_open_before_the_last_save() {
    let folder = Folder::new("open");
    let (ctx, mut studio) = saved_song(&folder);
    let next = folder.0.join("next.rusty");
    fs::copy(folder.song(), &next).unwrap();
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let first = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    studio.save_project(false);
    let requests = [
        NewProjectTarget::Blank,
        NewProjectTarget::File(next.clone()),
        NewProjectTarget::Autosave(next.clone()),
    ];
    for target in requests {
        studio.new_project_request(target);
        assert_eq!(studio.error.take().as_deref(), Some(STILL_SAVING));
        assert_eq!(studio.new_project_prompt, None);
    }
    studio.open_project();
    assert!(studio.file_window.is_none());
    first.end(&ctx, &mut studio);
    settle_all(&ctx, &mut studio);
    assert_eq!(studio.error, None, "it is not still saving");
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert_ne!(volume_in(&next), 0.4);
}

/// Save in the question before a new song, and Ctrl+S during that save.
#[test]
fn a_new_song_waits_for_the_last_save() {
    let folder = Folder::new("new");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    studio.new_project_request(NewProjectTarget::Blank);
    studio.save_before_new_project();
    let first = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    studio.save_project(false);
    first.end(&ctx, &mut studio);
    assert!(!studio.project.tracks.is_empty(), "the song is still open");
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert_eq!(studio.project_path, None, "{:?}", studio.error);
    assert!(studio.project.tracks.is_empty());
}

#[test]
fn an_autosave_during_the_wait_changes_nothing() {
    let folder = Folder::new("autosave");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let first = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    studio.save_project(false);
    studio.start_autosave();
    let autosave = studio
        .recovery
        .wait_for_autosave(Duration::from_secs(20))
        .unwrap();
    assert_eq!(volume_in(&autosave), 0.4);
    first.end(&ctx, &mut studio);
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert!(!studio.dirty && studio.error.is_none());
}

/// The window closes only after the save that follows, and a desktop that ends
/// Rusty at once still gets it.
#[test]
fn closing_waits_for_the_save_that_follows() {
    for forced in [false, true] {
        let folder = Folder::new(if forced { "logout" } else { "close" });
        let (ctx, mut studio) = saved_song(&folder);
        set_volume(&mut studio, 0.5);
        studio.save_project(false);
        let first = hold(&mut studio);
        set_volume(&mut studio, 0.4);
        studio.save_project(false);
        if forced {
            let result = first.result.recv_timeout(Duration::from_secs(20)).unwrap();
            first.tell.send(result).unwrap();
            studio.finish_saves();
        } else {
            assert!(!close_frame(&ctx, &mut studio, true), "it asks to close");
            let line = status_line(&ctx, &mut studio);
            assert!(line.contains("rusty closes when"), "{line}");
            first.end(&ctx, &mut studio);
            assert!(!close_frame(&ctx, &mut studio, false), "one save is left");
            let started = Instant::now();
            while !close_frame(&ctx, &mut studio, false) {
                assert!(started.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(volume_in(&folder.song()), 0.4);
        assert!(!studio.has_unsaved_work() && !studio.save_unfinished());
    }
}

/// A take that the desktop cut off, and a save that waited for it.
#[test]
fn closing_makes_the_save_that_waited_for_a_take() {
    let folder = Folder::new("logout-take");
    let (_ctx, mut studio) = saved_song(&folder);
    studio.recorder = Some(audio_take(1));
    studio.save_project(false);
    assert!(studio.save_waits());
    studio.recorder = None;
    set_volume(&mut studio, 0.4);
    studio.finish_saves();
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert!(!studio.has_unsaved_work());
}

/// A file that another program changed is never replaced without a yes, also
/// by the save that follows.
#[test]
fn a_changed_file_is_asked_about_once() {
    let folder = Folder::new("changed");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let first = hold(&mut studio);
    set_volume(&mut studio, 0.4);
    studio.save_project(false);
    let result = first.result.recv_timeout(Duration::from_secs(20)).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    fs::write(folder.song(), b"{ \"another\": 1 }").unwrap();
    first.tell.send(result).unwrap();
    // The question is on screen already, so that this test opens no window.
    studio.file_window = Some(open_window(&studio));
    studio.poll_save(&ctx);
    studio.poll_save(&ctx);
    assert!(studio.save_job.is_none() && studio.save_waits());
    assert_eq!(fs::read(folder.song()).unwrap(), b"{ \"another\": 1 }");

    let now = studio.changed_on_disk(&folder.song()).unwrap();
    studio.file_window = None;
    studio.finish_replace_choice(folder.song(), None, now, Answer::Cancelled);
    assert!(!studio.save_waits() && studio.dirty);
    assert_eq!(fs::read(folder.song()).unwrap(), b"{ \"another\": 1 }");
    studio.finish_replace_choice(folder.song(), None, now, Answer::Confirmed(Vec::new()));
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.4);
}

/// Ctrl+O and then a key for the song, both in one slow frame: the window is
/// open when the second one is looked at.
#[test]
fn no_key_reaches_the_song_while_a_file_window_is_open() {
    let folder = Folder::new("held-keys");
    let (ctx, mut studio) = saved_song(&folder);
    studio.view = View::Arrangement;
    let frame = |studio: &mut Studio| {
        let key = |pressed| egui::Event::Key {
            key: egui::Key::M,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let input = egui::RawInput {
            focused: true,
            events: vec![key(true), egui::Event::Text("m".into()), key(false)],
            ..Default::default()
        };
        let mut left = Vec::new();
        let _ = ctx.run(input, |ctx| {
            studio.editor_shortcuts(ctx);
            left = ctx.input(|input| input.events.clone());
        });
        (left, key(false))
    };
    studio.file_window = Some(open_window(&studio));
    let (left, release) = frame(&mut studio);
    assert!(studio.project.markers.is_empty());
    assert_eq!(left, [release], "nothing for the rest of the frame either");
    studio.file_window = None;
    frame(&mut studio);
    assert_eq!(studio.project.markers.len(), 1, "M does add one");
}
