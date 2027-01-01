// SPDX-License-Identifier: GPL-3.0-or-later
//! Play hears what was chosen in a plug-in's own window.

use super::*;

/// What starts the transport or the monitor, each with plug-ins of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Start {
    Play,
    Session,
    Record,
    SessionTake,
    Monitor,
}

fn start(studio: &mut Studio, how: Start) {
    if matches!(how, Start::Record | Start::SessionTake) {
        studio.computer_keyboard = true;
        let mut keys = Track::new(2, "Keys", TrackKind::Midi);
        keys.armed = true;
        studio.project.tracks.push(keys);
        studio.next_id = 100;
    }
    if matches!(how, Start::Session | Start::SessionTake) {
        studio.project.session = Some(daw_core::session::Session {
            scenes: vec![30],
            ..Default::default()
        });
    }
    match how {
        Start::Play => studio.start_playback(),
        Start::Session => {
            studio.view = View::Session;
            studio.start_playback();
        }
        Start::Record => studio.toggle_recording(),
        Start::SessionTake => studio.toggle_session_take(2, 30),
        Start::Monitor => studio.start_monitor_driver(),
    }
}

/// `with_window`, and the window is open. Rusty then looks at it ten times a
/// second.
fn with_open_window(test: impl Fn(&mut Studio, &Folder)) {
    with_window(|studio, folder| {
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        control.set_editor_state(EditorState::Open);
        studio.poll_native_plugin_edits();
        test(studio, folder);
    });
}

/// Choose something in the window and wait until Rusty's card shows `level`.
fn choose(studio: &mut Studio, folder: &Folder, what: &str, level: f64) {
    choose_in(studio, &window_of(folder), what, level);
}

/// The same while a new plug-in has started, and the old one has the window.
fn choose_in(studio: &mut Studio, window: &Path, what: &str, level: f64) {
    let control = studio.plugin_control(1, 0).expect("a plug-in");
    window_order_in(window, "turn", what);
    wait_until("the card never followed the window", || {
        card_shows(&control, level)
    });
    studio.poll_native_plugin_edits();
}

/// Frames until every plug-in asked has answered. The new ones are still held, so
/// no test depends on which of the two is faster.
fn until_answered(studio: &mut Studio) {
    let ctx = egui::Context::default();
    wait_until("a plug-in never answered", || {
        studio.poll_native_plugin_edits();
        studio.poll_plugin_starts(&ctx);
        !studio.plugin_starts.asking.waiting()
    });
}

/// Frames until the request has run and its stream plays.
fn until_it_runs(studio: &mut Studio, folder: &Folder) {
    if folder.hold().exists() {
        folder.release();
    }
    let ctx = egui::Context::default();
    wait_until("it never started", || {
        studio.poll_native_plugin_edits();
        studio.poll_plugin_starts(&ctx);
        studio.plugin_starts.pending().is_none() && studio.driver.is_some()
    });
    wait_until("a plug-in was never let go", || {
        studio.poll_plugin_starts(&ctx);
        !studio.plugin_starts.keeps_settings()
    });
}

fn running_level(studio: &Studio, index: usize) -> f64 {
    worker_level(&studio.plugin_control(1, index).expect("a running plug-in"))
}

/// The plug-in that plays now has `level`, and so has the song once saved.
fn heard_and_saved(studio: &mut Studio, folder: &Folder, level: f64, what: &str) {
    until_answered(studio);
    until_it_runs(studio, folder);
    assert_level(
        Some(running_level(studio, 0)),
        level,
        &format!("{what}: heard"),
    );
    let project = project_level(&studio.project);
    assert_level(project, level, &format!("{what}: in the song"));
    let file = saved_file(studio, folder);
    assert_level(project_level(&file), level, &format!("{what}: in the file"));
    assert!(
        file.pending_plugin_values.is_empty(),
        "{what}: an older value lies beside it"
    );
    assert_eq!(studio.error, None, "{what}");
}

/// How often the plug-in of this worker was asked for its state.
fn times_asked(folder: &Folder, worker: u32) -> usize {
    fs::read(window_in(folder, worker).join("saves")).map_or(0, |log| log.len())
}

/// From now on the plug-in does not answer, until the file goes.
fn silence(folder: &Folder) -> PathBuf {
    let silent = window_of(folder).join("silent");
    fs::write(&silent, "").unwrap();
    silent
}

#[test]
fn a_preset_chosen_while_stopped_is_heard_after_play() {
    for how in [
        Start::Play,
        Start::Session,
        Start::Record,
        Start::SessionTake,
        Start::Monitor,
    ] {
        for preset in ["0.8 preset", "0.8 preset says"] {
            with_open_window(|studio, folder| {
                choose(studio, folder, preset, 0.9);
                assert!(studio.dirty, "the file does not have the preset");
                start(studio, how);
                wait_until("the new one never started", || folder.pids().len() == 2);
                heard_and_saved(studio, folder, 0.9, &format!("{how:?}, {preset}"));
                // The first one, one for the press and one from the answer.
                assert_eq!(folder.pids().len(), 3, "{how:?}, {preset}");
            });
        }
    }
}

/// Play `studio`, choose something in the window while it plays, and stop.
fn chosen_while_playing(studio: &mut Studio, folder: &Folder, what: &str) {
    press_play(studio);
    until_it_runs(studio, folder);
    fs::write(folder.hold(), "").unwrap();
    choose(studio, folder, what, 0.9);
    studio.stop_playback();
}

#[test]
fn a_preset_chosen_while_playing_is_heard_after_stop_and_play() {
    for how in [Start::Play, Start::Record, Start::Monitor] {
        with_window(|studio, folder| {
            chosen_while_playing(studio, folder, "0.8 preset");
            start(studio, how);
            heard_and_saved(studio, folder, 0.9, &format!("{how:?}"));
        });
    }
}

/// The wheel, a double-click, a button or a menu: LSP's CLAP tells only the
/// value of it while the song plays.
#[test]
fn a_click_in_the_window_while_playing_is_heard_after_stop_and_play() {
    with_window(|studio, folder| {
        chosen_while_playing(studio, folder, "0.8 click");
        press_play(studio);
        heard_and_saved(studio, folder, 0.9, "a click");
    });
}

/// Nobody has seen the value yet when Play is pressed.
#[test]
fn what_was_set_right_before_play_is_heard() {
    for what in ["0.8 preset", "0.8 click", "0.2 0.5 0.8 end"] {
        with_open_window(|studio, folder| {
            turn_in_window(folder, what);
            press_play(studio);
            heard_and_saved(studio, folder, 0.9, what);
        });
    }
}

/// Stopped, two things within about 0.2 s: a click or a wheel notch on one
/// control, then the whole drag of another, or the drag at once.
#[test]
fn a_drag_right_after_a_click_on_another_control_is_heard_after_play() {
    for drag in [
        &["0.2 0.5 0.8 end"][..],
        &["0.2", "0.8 end"],
        &["0.5", "0.8", "end"],
    ] {
        for pause in [0, 30, 60, 110] {
            with_open_window(|studio, folder| {
                let rest = Duration::from_millis(pause);
                turn_in_window(folder, "f0.4");
                for step in drag {
                    std::thread::sleep(rest);
                    turn_in_window(folder, step);
                }
                // He sees the window, not the card, and plays a moment later.
                std::thread::sleep(Duration::from_millis(350));
                press_play(studio);
                let what = format!("{drag:?} after {pause} ms");
                heard_and_saved(studio, folder, 0.9, &what);
            });
        }
    }
}

/// What the state holds behind the three values of the test plug-in.
fn hidden(insert: &ClapLiveInsert) -> Vec<u8> {
    let state = insert.state.as_ref().unwrap().decode(FORMAT_CLAP).unwrap();
    state[24..].to_vec()
}

/// A sample loaded in the window, say: no value moves, nothing is said.
#[test]
fn a_hidden_change_is_kept_while_the_window_is_open() {
    for closed_before_play in [false, true] {
        with_open_window(|studio, folder| {
            turn_in_window(folder, "h5");
            if closed_before_play {
                let control = studio.plugin_control(1, 0).unwrap();
                control.set_editor_state(EditorState::Closed);
                studio.poll_native_plugin_edits();
            }
            assert!(!studio.dirty, "Rusty cannot know of it yet");
            note_history(studio);
            let steps = studio.history.undo_len();
            press_play(studio);
            until_answered(studio);
            until_it_runs(studio, folder);
            assert_eq!(hidden(&studio.project.tracks[0].live_inserts[0]), [5]);
            let control = studio.plugin_control(1, 0).unwrap();
            let heard = control.capture_state(Duration::from_secs(2)).unwrap();
            assert_eq!(heard[24..], [5], "the new plug-in lacks it");
            assert!(studio.dirty, "closing would lose it without a question");
            note_history(studio);
            assert_eq!(studio.history.undo_len(), steps, "no step of his");
            assert_eq!(studio.error, None);
        });
    }
}

#[test]
fn play_with_an_open_window_and_no_change_keeps_redo() {
    with_open_window(|studio, folder| {
        note_history(studio);
        studio.project.tracks[0].name = "Renamed".into();
        note_history(studio);
        studio.history_step(false);
        studio.dirty = false;
        assert!(studio.history.can_redo());
        press_play(studio);
        until_it_runs(studio, folder);
        note_history(studio);
        assert!(studio.history.can_redo(), "Play emptied redo");
        assert!(!studio.dirty);
        assert_eq!(folder.pids().len(), 2, "started again for nothing");
    });
}

#[test]
fn a_preset_that_play_hears_is_one_undo_step() {
    with_open_window(|studio, folder| {
        note_history(studio);
        let steps = studio.history.undo_len();
        choose(studio, folder, "0.8 preset", 0.9);
        // An edit before Play stays a step of its own.
        studio.project.tracks[0].name = "Renamed".into();
        press_play(studio);
        until_answered(studio);
        until_it_runs(studio, folder);
        note_history(studio);
        assert_eq!(studio.history.undo_len(), steps + 2);
        studio.stop_playback();
        studio.history_step(false);
        assert_level(project_level(&studio.project), 0.2, "after undo");
        assert_eq!(studio.project.tracks[0].name, "Renamed");
    });
}

/// The plug-in that plays keeps what was undone until Stop, and its window is
/// open. Play does not take it from there again.
#[test]
fn what_was_undone_while_playing_does_not_come_back_with_play() {
    for (by_card, then) in [
        (false, None),
        (true, None),
        (false, Some(("0 preset", 0.5))),
        (false, Some(("0 click", 0.5))),
    ] {
        with_open_window(|studio, folder| {
            if !by_card {
                choose(studio, folder, "0.8 preset", 0.9);
            }
            press_play(studio);
            until_answered(studio);
            until_it_runs(studio, folder);
            let control = studio.plugin_control(1, 0).unwrap();
            control.set_editor_state(EditorState::Open);
            studio.poll_native_plugin_edits();
            note_history(studio);
            if by_card {
                let ctx = egui::Context::default();
                let knob = ParamGesture::Commit(7, 0.9);
                studio.apply_param_gesture(&ctx, 1, 0, &control, knob);
                wait_until("the knob was not kept", || {
                    studio.poll_native_plugin_edits();
                    studio.poll_plugin_starts(&ctx);
                    project_level(&studio.project).is_some_and(|level| level > 0.8)
                });
                note_history(studio);
            }
            assert_level(project_level(&studio.project), 0.9, "before undo");
            studio.history_step(false);
            assert!(studio.playing);
            assert_level(project_level(&studio.project), 0.2, "after undo");
            fs::write(folder.hold(), "").unwrap();
            if let Some((what, level)) = then {
                choose(studio, folder, what, level);
            }
            studio.stop_playback();
            press_play(studio);
            let level = then.map_or(0.2, |(_, level)| level);
            let what = format!("by card {by_card}, then {then:?}");
            heard_and_saved(studio, folder, level, &what);
        });
    }
}

/// The step of a knob dragged in the window holds only which knob it was: the
/// value is not in the song yet.
#[test]
fn a_drag_in_the_window_undone_while_stopped_does_not_come_back_with_play() {
    with_open_window(|studio, folder| {
        note_history(studio);
        choose(studio, folder, "0.2 0.5 0.8 end", 0.9);
        assert_level(project_level(&studio.project), 0.2, "not stored yet");
        note_history(studio);
        studio.history_step(false);
        press_play(studio);
        heard_and_saved(studio, folder, 0.2, "the drag was undone");
    });
}

/// Only a step that changes the sound takes the preset back.
#[test]
fn undoing_a_bypass_keeps_the_preset_chosen_before() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        note_history(studio);
        studio.project.tracks[0].live_inserts[0].enabled = false;
        note_history(studio);
        studio.history_step(false);
        assert!(studio.project.tracks[0].live_inserts[0].enabled);
        press_play(studio);
        heard_and_saved(studio, folder, 0.9, "the preset");
    });
}

/// Its window is open, and automation has moved Level while it played. Stopped,
/// the next plug-in is held.
fn played_with_automation(studio: &mut Studio, folder: &Folder) {
    let mut lane = AutomationLane::new(AutomationTarget::PluginParam {
        insert_uid: studio.project.tracks[0].live_inserts[0].uid,
        param_id: 7,
    });
    for beat in 0..1_000 {
        lane.set_point(MusicalTime::from_ticks(beat * PPQ), (beat % 2) as f32);
    }
    studio.project.tracks[0].automation.push(lane);
    press_play(studio);
    until_answered(studio);
    until_it_runs(studio, folder);
    let control = studio.plugin_control(1, 0).unwrap();
    wait_until("automation never moved the plug-in", || {
        control.has_automation()
    });
    control.set_editor_state(EditorState::Open);
    studio.poll_native_plugin_edits();
    fs::write(folder.hold(), "").unwrap();
    studio.stop_playback();
}

/// Play waits for something slow. He chooses, saves, chooses again and saves
/// again: the song must not hold one and the plug-in play the other.
#[test]
fn two_saves_while_play_waits_keep_the_song_and_the_sound_together() {
    two_saves_while_play_waits([("0.8 preset h5", Some(0.9)), ("0 preset h6", Some(0.5))]);
}

/// Two samples loaded, say: the plug-in tells only that it changed.
#[test]
fn two_saves_of_what_no_knob_shows_keep_the_song_and_the_sound_together() {
    two_saves_while_play_waits([("h5 says", None), ("h6 says", None)]);
}

/// What he does in the window, and what the card shows then. The state holds 5
/// after the first and 6 after the second.
fn two_saves_while_play_waits(choices: [(&str, Option<f64>); 2]) {
    with_open_window(|studio, folder| {
        played_with_automation(studio, folder);
        let window = window_of(folder);
        press_play(studio);
        until_answered(studio);
        let ctx = egui::Context::default();
        for ((what, level), byte) in choices.into_iter().zip([5, 6]) {
            if let Some(level) = level {
                choose_in(studio, &window, what, level);
            } else {
                window_order_in(&window, "turn", what);
                wait_until("the plug-in never said so", || {
                    studio.poll_native_plugin_edits();
                    let mut running = studio.live_plugin_runtimes.values();
                    running.any(LivePluginRuntime::has_announced_state)
                });
            }
            let file = saved_file(studio, folder);
            assert_eq!(hidden(&file.tracks[0].live_inserts[0]), [byte], "{what}");
            // A new one starts from what was just saved.
            for _ in 0..10 {
                studio.poll_plugin_starts(&ctx);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!studio.playing, "nothing held it");
        }
        until_it_runs(studio, folder);
        assert_eq!(hidden(&studio.project.tracks[0].live_inserts[0]), [6]);
        let control = studio.plugin_control(1, 0).unwrap();
        let heard = control.capture_state(Duration::from_secs(2)).unwrap();
        assert_eq!(heard[24..], [6], "the plug-in plays the preset before");
    });
}

/// Play then asks it every time, as its window can hold more than Rusty knows.
#[test]
fn an_automated_plugin_with_an_open_window_makes_no_undo_step() {
    with_open_window(|studio, folder| {
        played_with_automation(studio, folder);
        note_history(studio);
        let steps = studio.history.undo_len();
        let started = folder.pids().len();
        press_play(studio);
        until_answered(studio);
        until_it_runs(studio, folder);
        assert!(studio.playing, "{:?}", studio.error);
        note_history(studio);
        assert_eq!(studio.history.undo_len(), steps);
        assert!(folder.pids().len() <= started + 2, "started over and over");
        assert_eq!(studio.error, None);
    });
}

/// Play ends the old worker of a bypassed plug-in too, and starts none for it.
#[test]
fn a_preset_chosen_in_a_bypassed_plugin_is_kept() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        studio.project.tracks[0].live_inserts[0].enabled = false;
        press_play(studio);
        until_answered(studio);
        until_it_runs(studio, folder);
        assert!(studio.live_plugin_runtimes.is_empty());
        assert_level(project_level(&studio.project), 0.9, "the song");
        assert_eq!(studio.error, None);
    });
}

#[test]
fn a_plugin_that_did_not_change_is_not_asked() {
    with_window(|studio, folder| {
        let worker = folder.pids()[0];
        let asked = times_asked(folder, worker);
        press_play(studio);
        until_it_runs(studio, folder);
        assert_eq!(times_asked(folder, worker), asked);
        assert_eq!(folder.pids().len(), 2);
    });
}

/// Track 1 holds two plug-ins with a window: 42, and behind it 43, which does
/// not answer until the file given is gone. A preset was chosen in both.
fn silent_beside_healthy(test: impl Fn(&mut Studio, &Folder, &Path)) {
    let ran = super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let healthy = windowed(&folder, &clap);
        let silent = folder.0.join("silent.clap");
        fs::copy(&healthy, &silent).unwrap();
        folder.release();
        let mut inserts = vec![insert(healthy)];
        inserts[0].uid = 42;
        let mut studio = studio_with(inserts);
        studio.backend = Backend::Alsa;
        studio.next_id = 100;
        studio.set_delete_warnings(false);
        // One after the other, so that the workers are known.
        press_play(&mut studio);
        until_it_runs(&mut studio, &folder);
        studio.stop_playback();
        let mut second = insert(silent);
        second.uid = 43;
        studio.project.tracks[0].live_inserts.push(second);
        press_play(&mut studio);
        until_it_runs(&mut studio, &folder);
        move_level(&studio, 1, 0, 0.2);
        move_level(&studio, 1, 1, 0.2);
        studio.capture_live_plugin_states(None);
        studio.stop_playback();
        studio.history = ProjectHistory::new(&studio.project);
        std::thread::sleep(Duration::from_millis(400));
        fs::write(folder.hold(), "").unwrap();
        let windows: Vec<PathBuf> = (0..2)
            .map(|index| {
                let control = studio.plugin_control(1, index).unwrap();
                control.set_editor_state(EditorState::Open);
                let runtimes = &studio.live_plugin_runtimes;
                let runtime = runtimes
                    .values()
                    .find(|runtime| runtime.control.worker_id() == control.worker_id());
                window_in(&folder, runtime.unwrap().pid.load(Ordering::Relaxed))
            })
            .collect();
        for window in &windows {
            window_order_in(window, "turn", "0.8 preset says");
        }
        for index in 0..2 {
            let control = studio.plugin_control(1, index).unwrap();
            wait_until("the card never followed", || card_shows(&control, 0.9));
        }
        studio.poll_native_plugin_edits();
        let silent = windows[1].join("silent");
        fs::write(&silent, "").unwrap();
        test(&mut studio, &folder, &silent);
        let _ = fs::remove_file(&silent);
        studio.stop_playback();
    });
    assert!(ran);
}

#[test]
fn a_silent_plugin_does_not_cost_its_neighbours_preset() {
    silent_beside_healthy(|studio, folder, _silent| {
        press_play(studio);
        let ctx = egui::Context::default();
        wait_until("the healthy one never answered", || {
            studio.poll_plugin_starts(&ctx);
            project_level(&studio.project).is_some_and(|level| level > 0.8)
        });
        assert!(!studio.playing && studio.plugin_starts.keeps_settings());
        until_it_runs(studio, folder);
        assert!(studio.playing);
        assert_level(Some(running_level(studio, 0)), 0.9, "the healthy one");
        assert_level(Some(running_level(studio, 1)), 0.2, "the silent one");
        let file = saved_file(studio, folder);
        let saved = |index: usize| saved_level(&file.tracks[0].live_inserts[index]);
        assert_level(saved(0), 0.9, "the healthy one in the file");
        // The song never holds what the plug-in does not play.
        assert_level(saved(1), 0.2, "the silent one in the file");
        assert_eq!(
            studio.error.as_deref(),
            Some(
                "silent on Audio answered too late. it plays its earlier settings. set it again in its window."
            )
        );
    });
}

#[test]
fn play_waits_for_a_silent_plugin_no_longer_than_for_its_new_one() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let _silent = silence(folder);
        let pressed = Instant::now();
        assert!(press_play(studio) < Duration::from_millis(250));
        let ctx = egui::Context::default();
        // Past the time in which answers usually come.
        while pressed.elapsed() < Duration::from_millis(100) {
            studio.poll_plugin_starts(&ctx);
            assert!(studio.plugin_starts.pending().is_some());
            std::thread::sleep(Duration::from_millis(5));
        }
        folder.release();
        wait_until("the new plug-in never started", || {
            studio.plugin_starts.slots.iter_mut().all(Slot::poll)
        });
        studio.poll_plugin_starts(&ctx);
        assert!(studio.playing, "the silent one held Play up");
        assert_level(Some(running_level(studio, 0)), 0.2, "its earlier sound");
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("answered too late"), "{error}");
    });
}

/// The old plug-in answers only after Play has started without it: the song
/// and the sound stay as they are.
#[test]
fn an_answer_after_play_has_started_changes_nothing() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        until_it_runs(studio, folder);
        let worker = studio.plugin_control(1, 0).unwrap().worker_id();
        let song = studio.project.clone();
        fs::remove_file(&silent).unwrap();
        let ctx = egui::Context::default();
        for _ in 0..40 {
            automated_frame(studio, &ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(studio.playing && studio.project == song);
        assert_eq!(studio.plugin_control(1, 0).unwrap().worker_id(), worker);
        assert_level(Some(running_level(studio, 0)), 0.2, "the sound");
        assert_level(project_level(&studio.project), 0.2, "the song");
        assert_eq!(folder.pids().len(), 2);
    });
}

/// Save, and go on with frames until the file holds `level`.
fn save_waits_for(studio: &mut Studio, folder: &Folder, level: f64, then: impl FnOnce()) {
    let path = folder.0.join("saved.rusty");
    studio.save_project_to(path.clone(), Some(false));
    then();
    let ctx = egui::Context::default();
    wait_until("the song was never saved with it", || {
        studio.poll_plugin_starts(&ctx);
        studio.poll_save(&ctx);
        let bytes = fs::read(&path).unwrap();
        let file = daw_core::load_project_bytes(&bytes).unwrap().project;
        studio.save_job.is_none()
            && project_level(&file).is_some_and(|found| (found - level).abs() < 0.01)
    });
    assert_eq!(studio.error, None);
}

#[test]
fn a_save_while_play_asks_holds_the_preset() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        assert!(studio.plugin_starts.keeps_settings(), "nobody is asked");
        save_waits_for(studio, folder, 0.9, || fs::remove_file(&silent).unwrap());
        assert!(!studio.playing, "the new plug-in is still held");
        heard_and_saved(studio, folder, 0.9, "then Play");
    });
}

/// Play, then Stop before the plug-in has answered, then Ctrl+S.
#[test]
fn a_dropped_question_leaves_the_change_marked() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        studio.stop_playback();
        assert!(studio.plugin_starts.pending().is_none());
        assert_level(project_level(&studio.project), 0.2, "nobody answered");
        save_waits_for(studio, folder, 0.9, || fs::remove_file(&silent).unwrap());
    });
    // And without a save, the next Play asks again.
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        studio.stop_playback();
        fs::remove_file(&silent).unwrap();
        press_play(studio);
        heard_and_saved(studio, folder, 0.9, "the second Play");
    });
}

#[test]
fn a_delete_while_play_asks_follows_and_undo_brings_the_preset_back() {
    with_open_window(|studio, folder| {
        studio.set_delete_warnings(false);
        studio.history = ProjectHistory::new(&studio.project);
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        remove_first(studio, false);
        remove_first(studio, false);
        let ctx = egui::Context::default();
        for _ in 0..10 {
            studio.poll_plugin_starts(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(first_is_here(studio), "gone before it was asked");
        assert!(!studio.delete_question_open());
        fs::remove_file(&silent).unwrap();
        until_gone(studio, false);
        folder.release();
        until_it_plays(studio);
        studio.stop_playback();
        studio.history_step(false);
        let insert = &studio.project.tracks[0].live_inserts[0];
        assert_level(saved_level(insert), 0.9, "after undo");
    });
}

fn until_it_plays(studio: &mut Studio) {
    let ctx = egui::Context::default();
    wait_until("it never played", || {
        studio.poll_plugin_starts(&ctx);
        studio.playing
    });
}

/// Undo takes a Delete back that waits for Play's question, and nothing else.
#[test]
fn undo_takes_back_a_delete_that_waits_for_plays_question() {
    with_open_window(|studio, folder| {
        studio.set_delete_warnings(false);
        studio.history = ProjectHistory::new(&studio.project);
        studio.project.tracks[0].volume = 0.25;
        note_history(studio);
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        remove_first(studio, false);
        studio.history_step(false);
        fs::remove_file(&silent).unwrap();
        heard_and_saved(studio, folder, 0.9, "the plug-in that stays");
        assert!(first_is_here(studio));
        assert_eq!(studio.project.tracks[0].volume, 0.25);
    });
}

/// Undo during the asking brings older settings back. They win over the answer
/// that is still on its way, in the song and in what plays.
#[test]
fn undo_while_play_asks_wins() {
    with_open_window(|studio, folder| {
        studio.history = ProjectHistory::new(&studio.project);
        choose(studio, folder, "0 preset", 0.5);
        saved_file(studio, folder);
        note_history(studio);
        assert_level(project_level(&studio.project), 0.5, "the step");
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        studio.history_step(false);
        assert_level(project_level(&studio.project), 0.2, "undone");
        fs::remove_file(&silent).unwrap();
        // Long enough for the answer to be in before the new one is ready.
        let ctx = egui::Context::default();
        for _ in 0..20 {
            studio.poll_plugin_starts(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        heard_and_saved(studio, folder, 0.2, "after undo");
    });
}

/// A Delete waits for the plug-ins of its channel. Play is pressed meanwhile
/// and starts the neighbour from the old song; then its answer brings the
/// preset. The neighbour keeps its place in the chain, so nothing else starts
/// it again.
#[test]
fn play_during_a_removal_hears_the_neighbours_preset() {
    silent_beside_healthy(|studio, folder, silent| {
        let second = StripDevice::Insert(TrackEffectRef::Plugin(43));
        studio.remove_devices(1, &[second]);
        press_play(studio);
        wait_until("the new ones never started", || folder.pids().len() == 5);
        fs::remove_file(silent).unwrap();
        let ctx = egui::Context::default();
        wait_until("the other one never went", || {
            studio.poll_plugin_starts(&ctx);
            studio.project.tracks[0].live_inserts.len() == 1
        });
        until_it_runs(studio, folder);
        assert_eq!(studio.project.tracks[0].live_inserts[0].uid, 42);
        let heard = Some(running_level(studio, 0));
        let song = saved_level(&studio.project.tracks[0].live_inserts[0]);
        assert_level(song, 0.9, "the song");
        assert_level(heard, 0.9, "what plays");
        assert_eq!(studio.error, None);
    });
}

/// The desktop closes Rusty while Play asks. The last autosave asks again.
#[test]
fn closing_while_play_asks_frees_the_plugin_for_the_last_autosave() {
    with_open_window(|studio, folder| {
        studio.recovery.set_state_root(folder.0.join("state"));
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        let control = studio.plugin_control(1, 0).unwrap();
        assert!(control.request_state().is_err(), "it is being asked");
        fs::remove_file(&silent).unwrap();
        assert!(studio.autosave_before_exit());
        let file = studio.recovery.last_autosave_file().unwrap();
        let file = daw_core::load_project_bytes(&fs::read(file).unwrap()).unwrap();
        assert_level(project_level(&file.project), 0.9, "the autosave");
    });
}

#[test]
fn a_lost_sound_device_while_play_asks_keeps_the_preset() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        press_play(studio);
        assert!(studio.plugin_starts.keeps_settings(), "nobody is asked");
        studio.drop_all_drivers();
        assert!(studio.plugin_starts.closing.is_some());
        fs::remove_file(&silent).unwrap();
        let ctx = egui::Context::default();
        wait_until("the closing plug-in never answered", || {
            studio.poll_plugin_starts(&ctx);
            studio.plugin_starts.closing.is_none()
        });
        assert!(
            studio.audio_health.unkept_plugins.is_empty(),
            "{:?}",
            studio.audio_health.unkept_plugins
        );
        heard_and_saved(studio, folder, 0.9, "the Play that waited");
    });
}

/// An external clock waits for nobody. It takes an answer that is in, and
/// names a plug-in that it starts without.
#[test]
fn an_external_clock_start_does_not_wait() {
    use daw_engine::midi_clock::ClockMessage;
    for (waiting, answered) in [(true, true), (true, false), (false, false)] {
        with_open_window(|studio, folder| {
            let clock = clock_input(studio);
            choose(studio, folder, "0.8 preset", 0.9);
            let silent = silence(folder);
            if waiting {
                press_play(studio);
                wait_until("the new one never started", || folder.pids().len() == 2);
            }
            if answered {
                fs::remove_file(&silent).unwrap();
                std::thread::sleep(Duration::from_millis(200));
            }
            folder.release();
            let pressed = Instant::now();
            clock.send((ClockMessage::Start, 0)).unwrap();
            studio.poll_midi_events();
            assert!(pressed.elapsed() < Duration::from_millis(900), "it waited");
            assert!(studio.playing, "{:?}", studio.error);
            let level = if answered { 0.9 } else { 0.2 };
            let what = format!("waiting {waiting}, answered {answered}");
            assert_level(Some(running_level(studio, 0)), level, &what);
            assert_level(project_level(&studio.project), level, &what);
            let error = studio.error.as_deref().unwrap_or_default();
            let named = error.contains("window on Audio answered too late");
            assert_eq!(named, !answered, "{what}: {error}");
        });
    }
}

/// An empty answer is no answer: what the song holds stays.
#[test]
fn an_empty_answer_does_not_replace_a_stored_state() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        fs::write(window_of(folder).join("empty"), "").unwrap();
        press_play(studio);
        until_it_runs(studio, folder);
        assert_level(project_level(&studio.project), 0.2, "the song");
        assert_level(Some(running_level(studio, 0)), 0.2, "what plays");
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("answered too late"), "{error}");
    });
}

/// A plug-in that says at every moment that it changed, and has: Play starts
/// it again twice at most.
#[test]
fn a_plugin_that_never_stops_changing_does_not_hold_play() {
    for how in [Start::Play, Start::Record] {
        with_open_window(|studio, folder| {
            fs::write(window_of(folder).join("restless"), "").unwrap();
            std::thread::sleep(Duration::from_millis(50));
            studio.poll_native_plugin_edits();
            start(studio, how);
            until_it_runs(studio, folder);
            let starts = folder.pids().len() - 1;
            assert!((2..=3).contains(&starts), "{how:?}: {starts} starts");
            let song = hidden(&studio.project.tracks[0].live_inserts[0]);
            let control = studio.plugin_control(1, 0).unwrap();
            let heard = control.capture_state(Duration::from_secs(2)).unwrap();
            assert_eq!(heard[24..], song, "the song holds what it does not play");
        });
    }
}

/// A new plug-in that starts faster than the old one answers waits for it a
/// moment: the time in which Rusty did not look before either.
#[test]
fn a_plugin_that_starts_faster_than_the_old_one_answers_keeps_the_preset() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        let silent = silence(folder);
        folder.release();
        press_play(studio);
        wait_until("the new plug-in never started", || {
            studio.plugin_starts.slots.iter_mut().all(Slot::poll)
        });
        studio
            .plugin_starts
            .asking
            .pressed_in(Duration::from_secs(5));
        let ctx = egui::Context::default();
        studio.poll_plugin_starts(&ctx);
        assert!(!studio.playing, "it did not wait");
        fs::remove_file(&silent).unwrap();
        heard_and_saved(studio, folder, 0.9, "the preset");
    });
}

/// A plug-in that answers too late does not hide what else went wrong.
#[test]
fn what_went_wrong_is_said_beside_the_late_plugin() {
    use daw_engine::midi_clock::ClockMessage;
    with_open_window(|studio, folder| {
        let clock = clock_input(studio);
        choose(studio, folder, "0.8 preset", 0.9);
        silence(folder);
        start(studio, Start::Record);
        wait_until("the new one never started", || folder.pids().len() == 2);
        folder.release();
        clock.send((ClockMessage::Start, 0)).unwrap();
        studio.poll_midi_events();
        assert!(studio.playing, "{:?}", studio.error);
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("recording not started"), "{error}");
        assert!(
            error.contains("window on Audio answered too late"),
            "{error}"
        );
    });
    with_open_window(|studio, folder| {
        let broken = folder.0.join("broken.wav");
        fs::write(&broken, b"not audio at all").unwrap();
        let mut track = Track::new(2, "Loop", TrackKind::Audio);
        track.clips.push(broken_clip(&broken));
        studio.project.tracks.push(track);
        choose(studio, folder, "0.8 preset", 0.9);
        silence(folder);
        press_play(studio);
        until_it_runs(studio, folder);
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("broken.wav"), "{error}");
        assert!(
            error.contains("window on Audio answered too late"),
            "{error}"
        );
    });
}

fn broken_clip(source: &Path) -> Clip {
    Clip {
        id: 9,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(AudioClip {
            source: source.to_path_buf(),
            warped: false,
            warp: None,
            source_offset_frames: 0,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }
}

/// A computer that cannot start another thread: Play starts all the same.
#[test]
fn play_starts_when_no_question_can_be_put() {
    with_open_window(|studio, folder| {
        choose(studio, folder, "0.8 preset", 0.9);
        TEST_NO_STATE_THREAD.with(|refuse| refuse.set(true));
        press_play(studio);
        until_it_runs(studio, folder);
        TEST_NO_STATE_THREAD.with(|refuse| refuse.set(false));
        assert!(studio.playing, "{:?}", studio.error);
        assert_level(Some(running_level(studio, 0)), 0.2, "what plays");
        assert_level(project_level(&studio.project), 0.2, "the song");
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(
            error.contains("window on Audio answered too late"),
            "{error}"
        );
    });
}

/// Record is called off while a plug-in is still asked. A knob let go on
/// Rusty's own card meanwhile is kept, and nothing is reported as failed.
#[test]
fn a_knob_let_go_while_record_asked_is_kept_when_record_is_called_off() {
    with_open_window(|studio, folder| {
        folder.release();
        start(studio, Start::Monitor);
        until_it_runs(studio, folder);
        assert!(studio.driver.is_some(), "{:?}", studio.error);
        choose(studio, folder, "0.8", 0.9);
        let silent = silence(folder);
        start(studio, Start::Record);
        assert!(studio.plugin_starts.asking.waiting());
        let ctx = egui::Context::default();
        let control = studio.plugin_control(1, 0).unwrap();
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Move(7, 0.3));
        studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::End(7));
        studio.toggle_recording();
        studio.poll_plugin_starts(&ctx);
        assert_eq!(studio.error, None);
        fs::remove_file(&silent).unwrap();
        wait_until("the knob was not kept", || {
            studio.poll_native_plugin_edits();
            studio.poll_plugin_starts(&ctx);
            project_level(&studio.project).is_some_and(|level| level < 0.5)
        });
        assert_eq!(studio.error, None);
    });
}

/// Record asks a plug-in whose window is open, and Ctrl+S follows in the first
/// second of the take, or while it still asks. Neither waits for the end of the
/// take, and the file has the preset when the plug-in told it in time.
#[test]
fn ctrl_s_right_after_record_saves_beside_the_take() {
    for (audio, silent, while_it_asks) in [
        (true, false, false),
        (true, false, true),
        (true, true, false),
        (true, true, true),
        (false, false, false),
        (false, true, false),
    ] {
        let what = format!("audio {audio}, silent {silent}, while it asks {while_it_asks}");
        with_open_window(|studio, folder| {
            saved_file(studio, folder);
            choose(studio, folder, "0.8 preset", 0.9);
            let _silent = silent.then(|| silence(folder));
            start(studio, Start::Record);
            assert!(studio.plugin_starts.asking.waiting(), "{what}: not asked");
            studio.project.tracks[0].volume = 0.25;
            note_history(studio);
            if while_it_asks {
                studio.save_project(false);
                assert!(studio.save_job.is_none(), "{what}: it asks as well");
            }
            if !silent {
                until_answered(studio);
            }
            folder.release();
            let ctx = egui::Context::default();
            wait_until("the take never started", || {
                studio.poll_native_plugin_edits();
                studio.poll_plugin_starts(&ctx);
                studio.midi_take_present()
            });
            if audio {
                // The same moment, with a take of sound.
                studio.midi_take = None;
                studio.recorder = Some(
                    super::super::studio_drum_kits::drum_kits_tests::audio_take(2),
                );
            }
            if !while_it_asks {
                studio.save_project(false);
            }
            if silent {
                // Its question was dropped a moment ago and has to end first.
                assert!(studio.plugin_starts.keeps_settings(), "{what}");
                let line = studio.save_line().unwrap_or_default();
                assert!(line.contains("then it saves"), "{what}: {line}");
            }
            let pressed = Instant::now();
            let path = folder.0.join("saved.rusty");
            let in_file = || {
                let bytes = fs::read(&path).unwrap();
                daw_core::load_project_bytes(&bytes).unwrap().project
            };
            wait_until("the save waited for the take", || {
                studio.poll_native_plugin_edits();
                studio.poll_plugin_starts(&ctx);
                studio.poll_save(&ctx);
                studio.save_job.is_none() && in_file().tracks[0].volume == 0.25
            });
            assert!(pressed.elapsed() < Duration::from_secs(2), "{what}");
            assert!(studio.audio_take_active(), "{what}: the take ended");
            let level = if silent { 0.2 } else { 0.9 };
            assert_level(project_level(&in_file()), level, &what);
            assert_level(Some(running_level(studio, 0)), level, &what);
            // One that was asked for before the take does not wait for it.
            assert_eq!(studio.save_waits(), !while_it_asks, "{what}");

            studio.recorder = None;
            studio.midi_take = None;
            studio.project.tracks[0].volume = 0.5;
            note_history(studio);
            if !while_it_asks {
                wait_until("the last save never came", || {
                    studio.poll_plugin_starts(&ctx);
                    studio.poll_save(&ctx);
                    !studio.save_unfinished()
                });
                assert_eq!(in_file().tracks[0].volume, 0.5, "{what}");
            }
        });
    }
}
