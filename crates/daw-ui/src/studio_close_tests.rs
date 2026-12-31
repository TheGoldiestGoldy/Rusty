// SPDX-License-Identifier: GPL-3.0-or-later
// Closing the window: nothing unsaved is lost without an explicit discard.

use super::*;
use crate::studio::backup_tests::finish_autosave;

fn root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusty-close-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn unsaved_studio(root: &Path) -> Studio {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.recovery.set_state_root(root.join("state"));
    studio.settings.config_dir = Some(root.join("config"));
    studio.dirty = true;
    studio
}

/// One frame's close handling. Returns what the window was told.
fn frame(
    ctx: &egui::Context,
    studio: &mut Studio,
    close: bool,
    answer: Option<UnsavedChoice>,
) -> Vec<egui::ViewportCommand> {
    let mut input = egui::RawInput::default();
    if close {
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
    }
    let mut answer = answer;
    let mut output = ctx.run(input, |ctx| {
        if let Some(choice) = answer.take() {
            studio.answer_close(ctx, choice);
        }
        studio.close_window(ctx);
        studio.poll_file_window(ctx);
        studio.poll_save(ctx);
        studio.poll_close(ctx);
    });
    let root = output
        .viewport_output
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap();
    std::mem::take(&mut root.commands)
}

fn told(commands: &[egui::ViewportCommand], command: egui::ViewportCommand) -> bool {
    commands.contains(&command)
}

fn exit(studio: Studio) -> Box<Studio> {
    let mut app = RustyApp {
        phase: AppPhase::Running(Box::new(studio)),
        last_size: None,
        startup: StartupTrace::new(Instant::now()),
    };
    eframe::App::on_exit(&mut app, None);
    let AppPhase::Running(studio) = std::mem::replace(&mut app.phase, AppPhase::Switching) else {
        panic!("studio phase changed");
    };
    studio
}

#[test]
fn closing_with_unsaved_work_asks_and_closes_only_after_the_save() {
    let dir = root("save");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    let song = dir.join("Song/Song.rusty");
    studio.project_path = Some(song.clone());

    let commands = frame(&ctx, &mut studio, true, None);
    assert!(told(&commands, egui::ViewportCommand::CancelClose));
    assert_eq!(studio.recovery.closing(), Closing::Asking);
    // A second request is no answer.
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(told(&commands, egui::ViewportCommand::CancelClose));
    assert_eq!(studio.recovery.closing(), Closing::Asking);

    let mut commands = frame(&ctx, &mut studio, false, Some(UnsavedChoice::Save));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !told(&commands, egui::ViewportCommand::Close) {
        assert!(
            Instant::now() < deadline,
            "never closed: {:?}",
            studio.error
        );
        std::thread::sleep(Duration::from_millis(2));
        commands = frame(&ctx, &mut studio, false, None);
    }
    assert!(song.is_file() && !studio.dirty);
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(!told(&commands, egui::ViewportCommand::CancelClose));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_save_keeps_the_window_open_and_says_why() {
    let dir = root("failed");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    fs::write(dir.join("blocker"), b"a file, not a folder").unwrap();
    studio.project_path = Some(dir.join("blocker/Song.rusty"));
    frame(&ctx, &mut studio, true, None);
    let mut commands = frame(&ctx, &mut studio, false, Some(UnsavedChoice::Save));
    let deadline = Instant::now() + Duration::from_secs(10);
    while studio.recovery.closing() != Closing::No {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
        commands.extend(frame(&ctx, &mut studio, false, None));
    }
    assert!(!told(&commands, egui::ViewportCommand::Close));
    assert!(studio.dirty && studio.error.is_some());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_cancelled_save_dialog_keeps_the_window_open() {
    let dir = root("dialog");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    studio.file_window = Some(OpenFileWindow {
        window: FileWindow::open(Command::new("sh").args(["-c", "exit 1"])).unwrap(),
        project: studio.project_generation,
        cancelled: false,
        answered: Box::new(|_, _| {}),
    });
    studio.recovery.set_closing(Closing::Saving);
    let mut commands = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while studio.recovery.closing() != Closing::No {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
        commands.extend(frame(&ctx, &mut studio, false, None));
    }
    assert!(!told(&commands, egui::ViewportCommand::Close));
    assert!(studio.dirty);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn closing_waits_for_a_save_that_already_runs() {
    let dir = root("in-flight");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    let (tx, rx) = autosave_mpsc::channel();
    studio.save_job = Some(SaveJob {
        path: dir.join("Song.rusty"),
        revision: studio.history.revision(),
        started: Instant::now(),
        rx,
        uncaptured: Vec::new(),
    });
    studio.pending_after_save = Some(NewProjectTarget::Blank);
    for _ in 0..2 {
        let commands = frame(&ctx, &mut studio, true, None);
        assert!(told(&commands, egui::ViewportCommand::CancelClose));
        assert_eq!(studio.recovery.closing(), Closing::Saving);
    }
    assert_eq!(studio.pending_after_save, None);
    tx.send(Err("disk full".into())).unwrap();
    let commands = frame(&ctx, &mut studio, false, None);
    assert!(!told(&commands, egui::ViewportCommand::Close));
    assert_eq!(studio.recovery.closing(), Closing::No);
    assert_eq!(studio.error.as_deref(), Some("disk full"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_running_take_is_never_closed_away() {
    let dir = root("take");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(told(&commands, egui::ViewportCommand::CancelClose));
    assert!(studio.error.as_deref().unwrap().contains("stop recording"));
    assert!(studio.midi_take_present());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_forced_close_leaves_an_autosave_and_the_lock() {
    let dir = root("forced");
    let mut studio = unsaved_studio(&dir);
    studio.write_own_lock();
    let studio = exit(studio);
    let folder = studio.autosave_dir();
    assert_eq!(list_autosaves(&folder).len(), 1);
    assert!(lock_is_ours(&folder), "the next start would offer nothing");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_discard_leaves_nothing_to_recover() {
    let dir = root("discard");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    studio.write_own_lock();
    assert!(studio.autosave_before_exit());
    let folder = studio.autosave_dir();
    assert_eq!(list_autosaves(&folder).len(), 1);
    frame(&ctx, &mut studio, true, None);
    let commands = frame(&ctx, &mut studio, false, Some(UnsavedChoice::Discard));
    assert!(told(&commands, egui::ViewportCommand::Close));
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(!told(&commands, egui::ViewportCommand::CancelClose));
    drop(exit(studio));
    assert!(!folder.exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_edit_after_a_discard_asks_again() {
    let dir = root("late-edit");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    frame(&ctx, &mut studio, true, None);
    frame(&ctx, &mut studio, false, Some(UnsavedChoice::Discard));
    studio.project.tracks[0].volume = 0.25;
    studio
        .history
        .observe(&mut studio.project, EditorSelection::default(), false);
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(told(&commands, egui::ViewportCommand::CancelClose));
    assert_eq!(studio.recovery.closing(), Closing::Asking);
    fs::remove_dir_all(dir).unwrap();
}

/// An insert whose plug-in is not running, and values its state lacks.
fn with_a_stopped_plugin(studio: &mut Studio) -> Vec<daw_core::plugin_state::PendingPluginValues> {
    let insert: daw_core::ClapLiveInsert = serde_json::from_value(serde_json::json!({
        "uid": 42, "bundle": "/nowhere/Synth.clap", "class_id": "test.synth"
    }))
    .unwrap();
    let track = studio.project.tracks[0].id;
    studio.project.tracks[0].live_inserts.push(insert);
    let values = vec![daw_core::plugin_state::PendingPluginValues {
        track,
        insert: 42,
        bundle: "/nowhere/Synth.clap".into(),
        class_id: "test.synth".into(),
        values: vec![(7, 0.9), (11, 0.25)],
    }];
    studio.plugin_starts.kept.restore(values.clone());
    studio.dirty = false;
    values
}

#[test]
fn a_forced_close_keeps_values_of_a_plugin_that_is_not_running() {
    let dir = root("pending-exit");
    let mut studio = unsaved_studio(&dir);
    let values = with_a_stopped_plugin(&mut studio);
    assert!(!studio.dirty && studio.has_unsaved_work());
    let studio = exit(studio);
    let saved = studio.recovery.last_autosave_file().expect("no autosave");

    let mut next = unsaved_studio(&dir);
    assert!(next.recover_from(saved), "{:?}", next.error);
    finish_autosave(&mut next);
    assert_eq!(next.pending_plugin_values(), values);
    assert!(next.project.pending_plugin_values.is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_save_holds_values_of_a_plugin_that_is_not_running() {
    let dir = root("pending-save");
    let ctx = eg_test_context();
    let song = dir.join("Song.rusty");
    let mut studio = unsaved_studio(&dir);
    let values = with_a_stopped_plugin(&mut studio);
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(told(&commands, egui::ViewportCommand::CancelClose));
    studio.recovery.set_closing(Closing::No);
    studio.start_save(song.clone());
    studio.wait_for_save();
    assert_eq!(studio.error, None);
    assert!(!studio.has_unsaved_work(), "the file holds them now");

    let mut next = unsaved_studio(&dir);
    next.dirty = false;
    assert!(next.load_project_path(song), "{:?}", next.error);
    assert_eq!(next.pending_plugin_values(), values);
    assert!(!next.has_unsaved_work(), "opening a song is no edit");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn opening_or_recovering_another_song_asks_first() {
    let dir = root("replace");
    let other = dir.join("Other.rusty");
    let project = Project::new("Other", Tempo::default());
    fs::write(&other, daw_core::project_to_json(&project, true).unwrap()).unwrap();
    for target in [
        NewProjectTarget::File(other.clone()),
        NewProjectTarget::Autosave(other.clone()),
    ] {
        let mut studio = unsaved_studio(&dir);
        studio.project.name = "Mine".into();
        studio.new_project_request(target.clone());
        assert_eq!(studio.project.name, "Mine", "replaced without asking");
        assert_eq!(studio.new_project_prompt, Some(target.clone()));
        // Discard is the only answer that drops it unsaved.
        let target = studio.new_project_prompt.take().unwrap();
        studio.perform_new_project(target);
        assert_eq!(studio.project.name, "Other", "{:?}", studio.error);
        if studio.project_path.is_none() {
            finish_autosave(&mut studio);
        }

        let mut saved = unsaved_studio(&dir);
        saved.dirty = false;
        saved.new_project_request(NewProjectTarget::File(other.clone()));
        assert_eq!(saved.project.name, "Other", "nothing to ask about");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_new_project_asks_about_plugin_values_alone() {
    let dir = root("values-new");
    let mut studio = unsaved_studio(&dir);
    let values = with_a_stopped_plugin(&mut studio);
    assert!(!studio.dirty);
    studio.new_project_request(NewProjectTarget::Blank);
    assert_eq!(studio.new_project_prompt, Some(NewProjectTarget::Blank));
    assert_eq!(studio.pending_plugin_values(), values);
    fs::remove_dir_all(dir).unwrap();
}

fn values_of_other_channels(studio: &Studio, original: u64) -> Vec<Vec<(u32, f64)>> {
    let pending = studio.pending_plugin_values().into_iter();
    pending
        .filter(|entry| entry.track != original)
        .map(|entry| entry.values)
        .collect()
}

#[test]
fn a_copied_channel_keeps_the_plugin_values_of_the_moment_it_was_copied() {
    let dir = root("values-copy");
    let mut studio = unsaved_studio(&dir);
    let mut values = with_a_stopped_plugin(&mut studio);
    let id = studio.project.tracks[0].id;
    let copied = values[0].values.clone();
    studio.duplicate_channels(&[id]);
    assert_eq!(
        values_of_other_channels(&studio, id),
        std::slice::from_ref(&copied)
    );

    let mut studio = unsaved_studio(&dir);
    with_a_stopped_plugin(&mut studio);
    studio.copy_channels(&[id]);
    // Turned after the copy: the original's business.
    values[0].values = vec![(7, 0.1)];
    studio.plugin_starts.kept.restore(values.clone());
    studio.paste_channel(None);
    assert_eq!(values_of_other_channels(&studio, id), [copied]);
    assert!(studio.pending_plugin_values().contains(&values[0]));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_channel_pasted_into_another_song_takes_none_of_its_plugin_values() {
    let dir = root("values-paste");
    let mut studio = unsaved_studio(&dir);
    let mut values = with_a_stopped_plugin(&mut studio);
    let id = studio.project.tracks[0].id;
    // Copied while its state holds everything.
    studio.plugin_starts.kept.restore(Vec::new());
    studio.copy_channels(&[id]);
    // Another version of the song: same ids, and a knob turned there.
    let other = studio.project.clone();
    assert!(studio.install_unsaved_project(other));
    values[0].values = vec![(7, 0.1)];
    studio.plugin_starts.kept.restore(values);
    studio.paste_channel(None);
    assert_eq!(values_of_other_channels(&studio, id), Vec::<Vec<_>>::new());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_hanging_save_does_not_keep_the_window_for_ever() {
    let dir = root("hanging");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    let (_tx, rx) = autosave_mpsc::channel();
    studio.save_job = Some(SaveJob {
        path: dir.join("Song.rusty"),
        revision: studio.history.revision(),
        started: Instant::now(),
        rx,
        uncaptured: Vec::new(),
    });
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(told(&commands, egui::ViewportCommand::CancelClose));
    studio.save_job.as_mut().unwrap().started -= Duration::from_secs(31);
    let commands = frame(&ctx, &mut studio, true, None);
    assert!(!told(&commands, egui::ViewportCommand::CancelClose));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn marker_keys_wait_behind_the_close_question() {
    let dir = root("markers");
    let ctx = eg_test_context();
    let mut studio = unsaved_studio(&dir);
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    assert!(!marker_shortcuts_blocked(&studio, &ctx));
    studio.recovery.set_closing(Closing::Asking);
    assert!(marker_shortcuts_blocked(&studio, &ctx));
    assert!(marker_external_keyboard_owner(&studio, &ctx));
    fs::remove_dir_all(dir).unwrap();
}
