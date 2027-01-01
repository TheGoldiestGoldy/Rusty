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

pub(in crate::studio) struct Folder(pub(in crate::studio) PathBuf);

impl Folder {
    pub(in crate::studio) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rusty-saving-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(in crate::studio) fn allow_writing(&self, allowed: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if allowed { 0o755 } else { 0o555 };
        fs::set_permissions(&self.0, fs::Permissions::from_mode(mode)).unwrap();
    }

    pub(in crate::studio) fn song(&self) -> PathBuf {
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
pub(in crate::studio) struct Held {
    result: autosave_mpsc::Receiver<Result<SaveResult, String>>,
    tell: autosave_mpsc::Sender<Result<SaveResult, String>>,
}

pub(in crate::studio) fn hold(studio: &mut Studio) -> Held {
    let job = studio.save_job.as_mut().expect("a save runs");
    let (tell, rx) = autosave_mpsc::channel();
    let result = std::mem::replace(&mut job.rx, rx);
    Held { result, tell }
}

impl Held {
    pub(in crate::studio) fn end(self, ctx: &egui::Context, studio: &mut Studio) {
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
pub(in crate::studio) fn open_window(studio: &Studio) -> OpenFileWindow {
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
pub(in crate::studio) fn set_volume(studio: &mut Studio, volume: f32) {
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

pub(in crate::studio) fn status_line(ctx: &egui::Context, studio: &mut Studio) -> String {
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

/// An audio take does not hold a save back, also not one that had to wait for
/// another save first. The take itself follows when it is in the song.
#[test]
fn a_save_pressed_during_a_take_is_made_beside_it_and_again_with_it() {
    let folder = Folder::new("beside-take");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let first = hold(&mut studio);
    // The take starts while the disk is slow, and is still running when the
    // first save ends.
    studio.recorder = Some(audio_take(1));
    set_volume(&mut studio, 0.4);
    studio.save_project(false);
    first.end(&ctx, &mut studio);
    settle(&ctx, &mut studio);
    assert!(studio.recorder.is_some());
    assert_eq!(volume_in(&folder.song()), 0.4, "what was there is kept now");
    for _ in 0..3 {
        studio.poll_save(&ctx);
        assert!(studio.save_job.is_none(), "one save, not one per frame");
    }
    let line = status_line(&ctx, &mut studio);
    assert!(line.contains("rusty saves when the take ends"), "{line}");
    assert!(!line.contains("saved"), "{line}");
    assert_eq!(studio.error, None);

    studio.recorder = None;
    set_volume(&mut studio, 0.2);
    studio.poll_save(&ctx);
    hold(&mut studio).end(&ctx, &mut studio);
    assert!(studio.save_job.is_none(), "one more save, not two");
    assert!(!studio.save_waits());
    assert_eq!(volume_in(&folder.song()), 0.2, "what the take brought");
    assert!(!studio.dirty);
    assert!(status_line(&ctx, &mut studio).contains("saved"));
}

#[test]
fn a_second_press_in_the_same_take_saves_again() {
    let folder = Folder::new("press-twice");
    let (ctx, mut studio) = saved_song(&folder);
    studio.recorder = Some(audio_take(1));
    for volume in [0.5, 0.4] {
        set_volume(&mut studio, volume);
        press_ctrl_s(&ctx, &mut studio);
        settle(&ctx, &mut studio);
        assert_eq!(volume_in(&folder.song()), volume);
    }
    studio.recorder = None;
    set_volume(&mut studio, 0.3);
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.3);
}

/// The line says what the file has and what it lacks, and never "saved".
#[test]
fn the_line_tells_what_the_file_lacks_during_a_take() {
    let folder = Folder::new("take-line");
    let (ctx, mut studio) = saved_song(&folder);
    studio.recorder = Some(audio_take(1));
    let line = |studio: &mut Studio| {
        let line = status_line(&ctx, studio);
        assert!(!line.contains("saved"), "a take runs: {line}");
        line
    };
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let now = line(&mut studio);
    let says = "saving song.rusty… one more save follows when the take ends.";
    assert!(now.contains(says), "{now}");
    settle(&ctx, &mut studio);
    let now = line(&mut studio);
    let says = "song.rusty has everything but this take. rusty saves when the take ends.";
    assert!(now.contains(says), "{now}");

    set_volume(&mut studio, 0.4);
    let now = line(&mut studio);
    let says = "your newest changes and this take are not in the file yet. rusty saves when the take ends.";
    assert!(now.contains(says), "{now}");

    folder.allow_writing(false);
    studio.save_project(false);
    settle(&ctx, &mut studio);
    // Another message can take the place of the error, not of the failure.
    for error in [studio.error.clone(), None] {
        studio.error = error;
        let now = line(&mut studio);
        assert!(now.contains("not allowed to write there"), "{now}");
        let says = "rusty tries again when the take ends.";
        assert!(now.contains(says), "{now}");
        assert!(!now.contains("has everything"), "{now}");
    }
    folder.allow_writing(true);

    // The file is written, but something about it is not as it should be.
    fs::write(folder.0.join("manifest.json"), b"from elsewhere").unwrap();
    studio.save_project(false);
    settle(&ctx, &mut studio);
    let now = line(&mut studio);
    assert!(now.contains("media manifest was left untouched"), "{now}");
    assert!(now.contains("song.rusty has everything"), "{now}");

    studio.recorder = None;
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert!(status_line(&ctx, &mut studio).contains("saved"));
}

/// Put a sound from another folder into the song. Its place there.
fn add_sound_from(studio: &mut Studio, folder: &Folder) -> PathBuf {
    let source = folder.0.join("loop.wav");
    let mut wav = hound::WavWriter::create(
        &source,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for sample in 0..480 {
        wav.write_sample(sample as i16).unwrap();
    }
    wav.finalize().unwrap();
    studio.project.tracks[0].clips = vec![Clip {
        id: 900,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(AudioClip::new(source.clone())),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }];
    source
}

/// Copying every sound of the song is work for after the take. The song
/// itself does not wait for it, and neither does the next Ctrl+S.
#[test]
fn collect_all_during_an_audio_take_saves_now_and_copies_when_it_ends() {
    let folder = Folder::new("collect-take");
    let (ctx, mut studio) = saved_song(&folder);
    let sound = Folder::new("collect-sound");
    let source = add_sound_from(&mut studio, &sound);
    let copied = |folder: &Folder| {
        let song = fs::read_to_string(folder.song()).unwrap();
        !song.contains(source.to_str().unwrap())
    };
    studio.recorder = Some(audio_take(1));
    set_volume(&mut studio, 0.5);
    studio.collect_all_and_save();
    settle(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert_eq!(volume_in(&folder.song()), 0.5, "the song waits for nothing");
    assert!(!copied(&folder), "sounds are copied beside the take");
    let line = status_line(&ctx, &mut studio);
    let says = "song.rusty has everything but this take. rusty saves and copies the sounds when the take ends.";
    assert!(line.contains(says), "{line}");

    set_volume(&mut studio, 0.4);
    press_ctrl_s(&ctx, &mut studio);
    settle(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.4);
    assert!(!copied(&folder), "sounds are copied beside the take");

    studio.recorder = None;
    settle_all(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert!(copied(&folder), "collecting was forgotten");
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

fn start_session_performance(studio: &mut Studio) {
    let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
    studio.session_performance = Some(SessionPerformanceCapture {
        ticket: 1,
        telemetry: Arc::clone(control.telemetry()),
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

/// Neither a first save nor Save As asks for a place while the take that
/// `start` begins runs: the window would hold the keys that end it.
fn no_file_window_opens_during(kind: &str, start: fn(&mut Studio)) {
    for save_as in [false, true] {
        let folder = Folder::new(&format!("{kind}-{save_as}"));
        let (ctx, mut studio) = saved_song(&folder);
        if !save_as {
            studio.project_path = None;
        }
        start(&mut studio);
        studio.save_project(save_as);
        for _ in 0..3 {
            studio.poll_save(&ctx);
            assert!(studio.file_window.is_none(), "save as: {save_as}");
        }
        assert!(studio.save_waits(), "save as: {save_as}");
        let line = status_line(&ctx, &mut studio);
        assert!(
            line.contains("asks where to save when the take ends"),
            "save as: {save_as}: {line}"
        );
    }
}

#[test]
fn no_file_window_opens_over_a_midi_take() {
    no_file_window_opens_during("midi-ask", start_midi_take);
}

#[test]
fn no_file_window_opens_over_a_session_performance() {
    no_file_window_opens_during("session-ask", start_session_performance);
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

/// A saved song and another place for it, in a folder that can be locked.
fn song_and_other_place(name: &str) -> (Folder, egui::Context, Studio, Folder, PathBuf) {
    let folder = Folder::new(name);
    let (ctx, studio) = saved_song(&folder);
    let place = Folder::new(&format!("{name}-other"));
    let other = place.0.join("other.rusty");
    (folder, ctx, studio, place, other)
}

/// Save As failed. "ctrl+s tries again" means that file, not the first one.
#[test]
fn ctrl_s_after_a_failed_save_as_tries_the_new_file_again() {
    let (folder, ctx, mut studio, place, other) = song_and_other_place("as-again");
    set_volume(&mut studio, 0.5);
    place.allow_writing(false);
    studio.save_project_to(other.clone(), Some(false));
    settle_all(&ctx, &mut studio);
    for _ in 0..2 {
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("other.rusty is not saved"), "{line}");
        press_ctrl_s(&ctx, &mut studio);
        settle_all(&ctx, &mut studio);
        assert_eq!(volume_in(&folder.song()), 1.0, "the first song is left");
    }
    place.allow_writing(true);
    press_ctrl_s(&ctx, &mut studio);
    settle_all(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert_eq!(volume_in(&other), 0.5);
    assert_eq!(volume_in(&folder.song()), 1.0);
    assert_eq!(studio.project_path, Some(other));
}

/// Save As with copies failed. Ctrl+S in a take writes the new file at once,
/// and the copies he chose are made when the take ends.
#[test]
fn a_save_during_a_take_keeps_the_choice_to_copy_after_a_failed_save_as() {
    let (_folder, ctx, mut studio, place, other) = song_and_other_place("as-copies");
    let sound = Folder::new("as-copies-sound");
    let source = add_sound_from(&mut studio, &sound);
    let copied = || {
        let song = fs::read_to_string(&other).unwrap();
        !song.contains(source.to_str().unwrap())
    };
    place.allow_writing(false);
    studio.save_project_to(other.clone(), Some(true));
    settle_all(&ctx, &mut studio);
    assert!(!other.exists() && studio.error.is_some());

    place.allow_writing(true);
    studio.recorder = Some(audio_take(1));
    press_ctrl_s(&ctx, &mut studio);
    settle(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert!(other.exists(), "the song waits for nothing");
    assert!(!copied(), "sounds are copied beside the take");

    studio.recorder = None;
    settle_all(&ctx, &mut studio);
    assert_eq!(studio.error, None);
    assert!(copied(), "the choice to copy was forgotten");
}

/// The first file could not be written, but the new one holds everything.
#[test]
fn a_failure_is_over_when_a_later_file_holds_the_song() {
    let (folder, ctx, mut studio, _place, other) = song_and_other_place("as-over");
    set_volume(&mut studio, 0.5);
    folder.allow_writing(false);
    studio.save_project(false);
    let first = hold(&mut studio);
    studio.save_project_to(other.clone(), Some(false));
    first.end(&ctx, &mut studio);
    assert!(status_line(&ctx, &mut studio).contains("not allowed to write"));
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&other), 0.5);
    assert_eq!(studio.error, None);
    let line = status_line(&ctx, &mut studio);
    assert!(
        line.contains("saved ") && !line.contains("is not"),
        "{line}"
    );
}

/// Ctrl+S twice and then Save As on a slow disk. The window comes later, and
/// what the user changes before it belongs to the other file.
#[test]
fn a_change_after_save_as_never_reaches_the_first_file() {
    for in_take in [false, true] {
        let folder = Folder::new(if in_take { "as-take" } else { "as-slow" });
        let (ctx, mut studio) = saved_song(&folder);
        set_volume(&mut studio, 0.5);
        let first = if in_take {
            studio.recorder = Some(audio_take(1));
            studio.save_project(false);
            None
        } else {
            studio.save_project(false);
            let first = hold(&mut studio);
            set_volume(&mut studio, 0.4);
            studio.save_project(false);
            Some(first)
        };
        // Its question stays closed, so that this test opens no window.
        studio.file_window = Some(open_window(&studio));
        studio.save_project(true);
        let asked = if in_take { 0.5 } else { 0.4 };
        set_volume(&mut studio, 0.3);
        if let Some(first) = first {
            first.end(&ctx, &mut studio);
        }
        studio.recorder = None;
        studio.poll_save(&ctx);
        settle(&ctx, &mut studio);
        assert_eq!(volume_in(&folder.song()), asked, "in a take: {in_take}");
        assert!(studio.dirty, "the change is in no file yet");

        // Save As is cancelled. Ctrl+S during the take asked for all of it.
        studio.recovery.saves.next.clear();
        studio.file_window = None;
        settle_all(&ctx, &mut studio);
        let kept = if in_take { 0.3 } else { asked };
        assert_eq!(volume_in(&folder.song()), kept, "in a take: {in_take}");
    }
}

/// A Ctrl+S that came after Save As, whose window is then cancelled.
#[test]
fn a_save_after_a_cancelled_save_as_is_not_lost() {
    let folder = Folder::new("as-cancelled");
    let (ctx, mut studio) = saved_song(&folder);
    studio.file_window = Some(open_window(&studio));
    studio.save_project(true);
    set_volume(&mut studio, 0.5);
    press_save(&mut studio);
    studio.recovery.saves.next.clear();
    studio.file_window = None;
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 0.5);
}

fn press_save(studio: &mut Studio) {
    studio.menu_action(Some("save"));
}

#[test]
fn a_cancelled_save_as_keeps_the_failure_on_screen() {
    let folder = Folder::new("as-kept");
    let (ctx, mut studio) = saved_song(&folder);
    set_volume(&mut studio, 0.5);
    folder.allow_writing(false);
    studio.save_project(false);
    settle_all(&ctx, &mut studio);
    let before = status_line(&ctx, &mut studio);
    assert!(before.contains("song.rusty is not saved"), "{before}");
    studio.file_window = Some(open_window(&studio));
    studio.save_project(true);
    studio.recovery.saves.next.clear();
    studio.file_window = None;
    studio.poll_save(&ctx);
    assert_eq!(status_line(&ctx, &mut studio), before);
    assert!(studio.error.is_some());
}

#[test]
fn the_note_about_an_earlier_format_outlives_the_save_that_follows() {
    let folder = Folder::new("note");
    let (ctx, mut studio) = saved_song(&folder);
    let bytes = fs::read(folder.song()).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["schema_version"] = 18.into();
    fs::write(folder.song(), serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(
        studio.load_project_path(folder.song()),
        "{:?}",
        studio.error
    );
    set_volume(&mut studio, 0.5);
    studio.save_project(false);
    let first = hold(&mut studio);
    studio.save_project(false);
    first.end(&ctx, &mut studio);
    settle_all(&ctx, &mut studio);
    let line = status_line(&ctx, &mut studio);
    assert!(line.contains("kept as backups/song.v18.rusty"), "{line}");
}

/// New project > save, and Save As while that save runs. The window asks
/// about the song on screen, so the new one waits for its answer.
#[test]
fn a_new_song_waits_for_the_answer_of_save_as() {
    for answered in [true, false] {
        let (_folder, ctx, mut studio, _place, other) = song_and_other_place("as-new");
        set_volume(&mut studio, 0.5);
        studio.new_project_request(NewProjectTarget::Blank);
        studio.save_before_new_project();
        let first = hold(&mut studio);
        studio.file_window = Some(open_window(&studio));
        first.end(&ctx, &mut studio);
        assert!(!studio.project.tracks.is_empty(), "the song was replaced");
        if answered {
            studio.file_window = None;
            studio.save_project_to(other.clone(), Some(false));
            settle_all(&ctx, &mut studio);
            assert_eq!(volume_in(&other), 0.5);
            assert!(studio.project.tracks.is_empty(), "{:?}", studio.error);
        } else {
            studio.file_window.as_mut().unwrap().cancelled = true;
            studio.poll_file_window(&ctx);
            studio.poll_save(&ctx);
            assert!(!studio.project.tracks.is_empty());
            assert_eq!(studio.pending_after_save, None);
        }
    }
}

#[test]
fn only_a_failed_write_is_called_not_allowed() {
    let denied = |what: &str| plain_error(format!("{what}: Permission denied (os error 13)"));
    for write in ["create save tempfile /a/.b.tmp", "create project folder"] {
        assert!(denied(write).contains("not allowed to write"), "{write}");
    }
    for read in ["Open /a/take.wav", "Read media folder", "Hash /a/b.wav"] {
        assert!(denied(read).starts_with(read), "{read}");
    }
}

/// Save As failed, and the next one is cancelled after a Ctrl+S. That save
/// means the file that failed, not the first one.
#[test]
fn a_save_during_a_second_save_as_goes_to_the_file_that_failed() {
    let (folder, ctx, mut studio, place, other) = song_and_other_place("as-twice");
    set_volume(&mut studio, 0.5);
    place.allow_writing(false);
    studio.save_project_to(other.clone(), Some(false));
    settle_all(&ctx, &mut studio);
    place.allow_writing(true);
    studio.file_window = Some(open_window(&studio));
    studio.save_project(true);
    press_save(&mut studio);
    studio.recovery.saves.next.clear();
    studio.file_window = None;
    settle_all(&ctx, &mut studio);
    assert_eq!(volume_in(&folder.song()), 1.0, "the first song is left");
    assert_eq!(volume_in(&other), 0.5);
}

/// The desktop closes Rusty while Save As is still to ask.
#[test]
fn a_forced_close_makes_the_save_that_relied_on_save_as() {
    let folder = Folder::new("as-logout");
    let (_ctx, mut studio) = saved_song(&folder);
    studio.recorder = Some(audio_take(1));
    studio.save_project(false);
    studio.save_project(true);
    studio.recorder = None;
    set_volume(&mut studio, 0.5);
    studio.finish_saves();
    assert_eq!(volume_in(&folder.song()), 0.5);
}
