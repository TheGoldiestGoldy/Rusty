// SPDX-License-Identifier: GPL-3.0-or-later
//! An export, a bounce and a freeze sound as the plug-ins are set.

use super::*;
use daw_core::plugin_state::PendingPluginValues;

/// What the test plug-in plays at a Level of 0 to 1: that value, as it is, in
/// every sample.
fn heard(level: f64) -> f32 {
    (level * 2.0 - 1.0) as f32
}

/// Two beats of the song, which each of these jobs renders.
fn bracket(studio: &mut Studio) {
    studio.project.arrangement_loop = Some(ArrangementLoop {
        start: MusicalTime::ZERO,
        end: MusicalTime::from_ticks(2 * PPQ),
        enabled: false,
    });
}

fn mix() -> ExportOptions {
    ExportOptions {
        range: ExportRange::Loop,
        ..ExportOptions::default()
    }
}

fn stems(tracks: &[u64]) -> ExportOptions {
    ExportOptions {
        content: ExportContent::Stems,
        tracks: tracks.iter().copied().collect(),
        ..mix()
    }
}

/// A folder of its own for one export.
fn target(folder: &Folder) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let target = folder.0.join(format!("export-{count}"));
    fs::create_dir(&target).unwrap();
    target
}

fn samples(path: &Path) -> Vec<f32> {
    let reader = hound::WavReader::open(path).unwrap();
    reader.into_samples::<f32>().map(Result::unwrap).collect()
}

/// The left and right samples of every file of an export, in the order of the
/// channels. The new plug-ins may start, whatever the next Play has to wait for.
fn export(studio: &mut Studio, folder: &Folder, options: ExportOptions) -> Vec<Vec<f32>> {
    export_while(studio, folder, options, |_| ())
}

/// The same with something that happens after the export began.
fn export_while(
    studio: &mut Studio,
    folder: &Folder,
    options: ExportOptions,
    meanwhile: impl FnOnce(&mut Studio),
) -> Vec<Vec<f32>> {
    let held = folder.hold().exists();
    if held {
        folder.release();
    }
    let target = target(folder);
    studio
        .start_arrangement_export(options, Some(target.clone()))
        .unwrap();
    let names: Vec<String> = studio
        .export_job
        .as_ref()
        .unwrap()
        .outputs
        .iter()
        .map(|output| output.name.clone())
        .collect();
    meanwhile(studio);
    wait_until("the export never ended", || {
        studio.poll_arrangement_export();
        studio.export_job.is_none()
    });
    assert_eq!(studio.error, None);
    if held {
        fs::write(folder.hold(), "").unwrap();
    }
    names
        .iter()
        .map(|name| samples(&target.join(name)))
        .collect()
}

/// Every sample from the very first, which a value taken late would miss.
fn assert_plays(file: &[f32], level: f64, what: &str) {
    assert!(file.len() > 10_000, "{what}: {} samples", file.len());
    let wrong = file
        .iter()
        .position(|sample| (sample - heard(level)).abs() > 0.001);
    assert_eq!(
        wrong.map(|at| (at, file[at])),
        None,
        "{what}: a sample that is not {}",
        heard(level)
    );
}

/// The song, its undo steps and whether it counts as changed.
fn song_as_it_is(studio: &mut Studio) -> (Project, usize, bool) {
    note_history(studio);
    let steps = studio.history.undo_len();
    (studio.project.clone(), steps, studio.dirty)
}

fn assert_song_is(studio: &mut Studio, before: &(Project, usize, bool)) {
    let now = song_as_it_is(studio);
    assert!(now.0 == before.0, "the song was changed");
    assert_eq!(now.1, before.1, "an undo step");
    assert_eq!(now.2, before.2, "the mark of a changed song");
}

/// `job` changes nothing in the open song: not the song, not its undo steps, not
/// whether it counts as changed, and not what the plug-ins still have to hand over.
fn leaves_the_song_alone<T>(studio: &mut Studio, job: impl FnOnce(&mut Studio) -> T) -> T {
    let unsaved = |studio: &Studio| {
        let mut changed: Vec<_> = studio
            .live_plugin_runtimes
            .values()
            .map(|runtime| (runtime.uid, runtime.changed_by_itself()))
            .collect();
        changed.sort_unstable();
        (studio.pending_plugin_values(), changed)
    };
    let before = (song_as_it_is(studio), unsaved(studio));
    let done = job(studio);
    assert_song_is(studio, &before.0);
    assert_eq!(unsaved(studio), before.1, "what is not saved yet");
    done
}

/// A clip without sound over the two beats, so that the channel can be rendered.
fn with_clip(studio: &mut Studio, folder: &Folder, track: u64) -> u64 {
    let wav = folder.0.join("silence.wav");
    if !wav.exists() {
        let pcm = vec![0.0; 48_000 * 2];
        write_export_wav(
            &wav,
            48_000,
            None,
            DitherMode::Truncation,
            std::iter::once(Ok(pcm)),
        )
        .unwrap();
    }
    let id = studio.next_id.max(1_000);
    studio.next_id = id + 1;
    let clip = printed_clip(id, wav, 0, 2 * PPQ);
    studio.project.track_mut(track).unwrap().clips.push(clip);
    id
}

/// What a bounce or a freeze of channel 1 wrote.
fn print(studio: &mut Studio, folder: &Folder, purpose: TrackPrint) -> Vec<f32> {
    let held = folder.hold().exists();
    let file = print_while(studio, folder, 1, purpose, |_| ()).unwrap();
    if held {
        fs::write(folder.hold(), "").unwrap();
    }
    file
}

/// What a render of `track` wrote, with something that happens after it began. Or
/// what Rusty said instead, and then no file is left.
fn print_while(
    studio: &mut Studio,
    folder: &Folder,
    track: u64,
    purpose: TrackPrint,
    meanwhile: impl FnOnce(&mut Studio),
) -> Result<Vec<f32>, String> {
    if folder.hold().exists() {
        folder.release();
    }
    studio.print_track(track, purpose).unwrap();
    let wav = studio.track_print_job.as_ref().unwrap().wav.clone();
    meanwhile(studio);
    assert_eq!(studio.error, None, "before the render ended");
    wait_until("the render never ended", || {
        studio.poll_track_print();
        studio.track_print_job.is_none()
    });
    match studio.error.take() {
        Some(error) => {
            assert!(!wav.exists(), "{error}: a file is left");
            Err(error)
        }
        None => Ok(samples(&wav)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Engine {
    Parked,
    /// It runs beside the stopped song, as with a MIDI keyboard connected.
    Beside,
    Plays,
}

/// Bring the engine there, with the plug-in's window open.
fn with_engine(studio: &mut Studio, folder: &Folder, engine: Engine) {
    match engine {
        Engine::Parked => return,
        Engine::Beside => studio.start_monitor_driver(),
        Engine::Plays => studio.start_playback(),
    }
    until_it_runs(studio, folder);
    assert!(studio.driver.is_some());
    assert_eq!(studio.playing, engine == Engine::Plays);
    let control = studio.plugin_control(1, 0).unwrap();
    control.set_editor_state(EditorState::Open);
}

/// Play, and wait until the song has everything that Play takes over. The new
/// plug-in starts only after the old one has answered.
fn play_and_store(studio: &mut Studio, folder: &Folder) {
    fs::write(folder.hold(), "").unwrap();
    press_play(studio);
    until_answered(studio);
    until_it_runs(studio, folder);
    let ctx = egui::Context::default();
    wait_until("the song never got the values", || {
        studio.poll_native_plugin_edits();
        studio.poll_plugin_starts(&ctx);
        studio.pending_plugin_values().is_empty()
    });
    assert!(studio.playing, "{:?}", studio.error);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Undone {
    /// A knob dragged in the window. The song holds only which knob it was.
    Drag,
    /// A preset of the window that a save had put into the song.
    SavedPreset,
}

const UNDONE: [(Undone, Engine); 5] = [
    (Undone::Drag, Engine::Parked),
    (Undone::Drag, Engine::Beside),
    (Undone::Drag, Engine::Plays),
    (Undone::SavedPreset, Engine::Beside),
    (Undone::SavedPreset, Engine::Plays),
];

/// Set something in the window and take it back with one undo. The song has Level
/// 0.2 then, and the plug-in still has the other sound.
fn set_and_undo(studio: &mut Studio, folder: &Folder, what: Undone) {
    note_history(studio);
    let steps = studio.history.undo_len();
    if what == Undone::SavedPreset {
        choose(studio, folder, "0.8 preset says", 0.9);
        saved_file(studio, folder);
        assert_level(project_level(&studio.project), 0.9, "the saved preset");
    } else {
        choose(studio, folder, "0.2 0.5 0.8 end", 0.9);
    }
    note_history(studio);
    assert_eq!(studio.history.undo_len(), steps + 1, "{what:?}");
    studio.history_step(false);
    assert_level(project_level(&studio.project), 0.2, "after the undo");
}

/// Run `render` after each undo, and name every case whose file has another sound
/// than Level 0.2, or whose song has one then.
fn with_undone(render: impl Fn(&mut Studio, &Folder) -> Vec<f32>) {
    let wrong = std::cell::RefCell::new(Vec::new());
    for (what, engine) in UNDONE {
        with_open_window(|studio, folder| {
            bracket(studio);
            with_clip(studio, folder, 1);
            with_engine(studio, folder, engine);
            set_and_undo(studio, folder, what);
            let file = render(studio, folder);
            assert!(file.len() > 10_000, "{} samples", file.len());
            let other = file
                .iter()
                .find(|sample| (*sample - heard(0.2)).abs() > 0.001);
            let song = project_level(&studio.project).unwrap();
            if other.is_some() || (song - 0.2).abs() > 0.001 {
                let case = format!("{what:?}, {engine:?}: file {other:?}, song {song:.2}");
                wrong.borrow_mut().push(case);
            }
        });
    }
    let wrong = wrong.into_inner();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_export_after_stop_has_the_preset_of_the_window() {
    with_open_window(|studio, folder| {
        bracket(studio);
        choose(studio, folder, "0.8 preset says", 0.9);
        let file = leaves_the_song_alone(studio, |studio| export(studio, folder, mix()));
        assert_plays(&file[0], 0.9, "the mix");
        let file = export(studio, folder, stems(&[1]));
        assert_plays(&file[0], 0.9, "the stem");
        let whole = ExportOptions {
            until_silence: false,
            ..ExportOptions::default()
        };
        let file = export(studio, folder, whole);
        assert_plays(&file[0], 0.9, "the whole song");
        // Play still asks for the preset: the export has not taken it away.
        press_play(studio);
        heard_and_saved(studio, folder, 0.9, "after the export");
    });
}

#[test]
fn an_export_while_playing_has_the_preset_of_the_window_and_leaves_the_song_alone() {
    with_open_window(|studio, folder| {
        bracket(studio);
        press_play(studio);
        until_it_runs(studio, folder);
        let control = studio.plugin_control(1, 0).unwrap();
        control.set_editor_state(EditorState::Open);
        // The worker of the window before this one stays behind it.
        choose(studio, folder, "0.8 preset says", 0.9);
        let file = leaves_the_song_alone(studio, |studio| export(studio, folder, mix()));
        assert_plays(&file[0], 0.9, "the mix");
    });
}

/// Two knobs turned in the window, then a preset chosen there. The file has the
/// preset, not a knob from before it.
#[test]
fn an_export_has_a_preset_chosen_after_knobs_in_the_window() {
    with_open_window(|studio, folder| {
        bracket(studio);
        let control = studio.plugin_control(1, 0).expect("a parked plug-in");
        turn_in_window(folder, "0.8 end");
        wait_until("the card never showed the first knob", || {
            card_shows(&control, 0.9)
        });
        turn_in_window(folder, "f0.4");
        wait_until("the card never showed the second knob", || {
            card_shows_param(&control, 8, 0.7)
        });
        studio.poll_native_plugin_edits();
        assert!(!studio.pending_plugin_values().is_empty());
        turn_in_window(folder, "-0.2 preset");
        let before = song_as_it_is(studio);
        let file = export(studio, folder, mix());
        assert_song_is(studio, &before);
        assert_plays(&file[0], 0.4, "the preset");
        // Asked for the file, the plug-in has told Rusty of the preset. Play and a
        // save take it over as they do without an export.
        press_play(studio);
        heard_and_saved(studio, folder, 0.4, "after the export");
    });
}

/// With a MIDI keyboard connected the engine goes on after Stop, with plug-ins of
/// its own. An export is the same before it runs, while its plug-ins load and after.
#[test]
fn an_export_beside_the_monitor_has_what_was_set_last() {
    for loading in [true, false] {
        with_open_window(|studio, folder| {
            bracket(studio);
            let window = window_of(folder);
            if !loading {
                studio.start_monitor_driver();
                until_it_runs(studio, folder);
                assert!(!studio.playing && studio.driver.is_some());
                let control = studio.plugin_control(1, 0).unwrap();
                control.set_editor_state(EditorState::Open);
                choose(studio, folder, "0.8 preset says", 0.9);
            } else {
                choose_in(studio, &window, "0.8 preset says", 0.9);
                studio.start_monitor_driver();
                assert!(studio.plugin_starts.pending().is_some());
            }
            let file = leaves_the_song_alone(studio, |studio| export(studio, folder, mix()));
            assert_plays(&file[0], 0.9, &format!("loading {loading}: the preset"));
            turn_knob(studio, Place::Channel, &[0.5, 0.7]);
            let file = export(studio, folder, mix());
            assert_plays(&file[0], 0.7, &format!("loading {loading}: the knob"));
            if folder.hold().exists() {
                folder.release();
            }
            wait_for_plugin_starts(studio);
        });
    }
}

/// The knob is in no state: a stopped plug-in takes nothing from Rusty's card.
/// The second stem has a plug-in that does not run at all, as after a start that
/// failed.
#[test]
fn an_export_after_stop_has_the_knob_turned_on_the_card() {
    for place in [Place::Channel, Place::Group, Place::Rack] {
        with_stopped(place, |studio, folder| {
            bracket(studio);
            let track = &studio.project.tracks[0];
            let mut plugin = track.live_inserts.first().cloned();
            for rack in &track.racks {
                rack.visit_plugins(&mut |insert, _| plugin = Some(insert.clone()));
            }
            let mut plugin = plugin.expect("the plug-in of channel 1");
            plugin.uid = 43;
            studio.plugin_starts.kept.restore(vec![PendingPluginValues {
                track: 2,
                insert: 43,
                bundle: plugin.bundle.clone(),
                class_id: plugin.class_id.clone(),
                values: vec![(7, 0.7)],
            }]);
            let mut other = Track::new(2, "Other", TrackKind::Audio);
            other.live_inserts.push(plugin);
            studio.project.tracks.push(other);
            studio.next_id = 100;
            turn_knob(studio, place, &[0.5, 0.9]);
            let files =
                leaves_the_song_alone(studio, |studio| export(studio, folder, stems(&[1, 2])));
            assert_plays(&files[0], 0.9, &format!("{place:?}: the first stem"));
            assert_plays(&files[1], 0.7, &format!("{place:?}: the second stem"));
            studio.project.tracks.pop();
            plays_and_saves(studio, folder, 0.9);
            assert_plays(
                &export(studio, folder, mix())[0],
                0.9,
                &format!("{place:?}: playing"),
            );
        });
    }
}

/// On a MIDI channel too, for the instrument and for the effect behind it.
#[test]
fn an_exported_instrument_has_the_knob_turned_on_the_card() {
    let ran = super::super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        for (turned_one, turned) in [(42, 0.9), (43, 0.7)] {
            let bundle = held(&folder, &clap, "midi");
            folder.release();
            let mut inserts = vec![insert(bundle.clone()), insert(bundle.clone())];
            inserts[0].uid = 42;
            inserts[1].uid = 43;
            inserts[1].enabled = turned_one == 43;
            let class_id = inserts[0].class_id.clone();
            let mut studio = studio_with(inserts);
            studio.project.tracks[0].kind = TrackKind::Midi;
            bracket(&mut studio);
            studio.plugin_starts.kept.restore(vec![PendingPluginValues {
                track: 1,
                insert: turned_one,
                bundle,
                class_id,
                values: vec![(7, turned)],
            }]);
            let file = export(&mut studio, &folder, mix());
            assert_plays(&file[0], turned, &format!("plug-in {turned_one}"));
        }
    });
    assert!(ran);
}

/// One plug-in with `env` in its worker's environment, and values that only
/// Rusty has.
fn exported_with(env: &str, values: Vec<(u32, f64)>, lane: Option<f32>) -> Vec<f32> {
    let mut file = Vec::new();
    let ran = super::super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let worker = std::env::var("RUSTY_PLUGIN_WORKER").expect("fixture worker");
        let bundle = folder.bundle(
            "special",
            &format!(
                "shift 2; {env} exec '{worker}' \"$mode\" '{}' \"$@\"",
                clap.display()
            ),
        );
        let mut plugin = insert(bundle.clone());
        plugin.uid = 42;
        let class_id = plugin.class_id.clone();
        let mut studio = studio_with(vec![plugin]);
        bracket(&mut studio);
        if let Some(value) = lane {
            let mut lane = AutomationLane::new(AutomationTarget::PluginParam {
                insert_uid: 42,
                param_id: 7,
            });
            lane.set_point(MusicalTime::ZERO, value);
            studio.project.tracks[0].automation.push(lane);
        }
        studio.plugin_starts.kept.restore(vec![PendingPluginValues {
            track: 1,
            insert: 42,
            bundle,
            class_id,
            values: values.clone(),
        }]);
        file = export(&mut studio, &folder, mix()).remove(0);
    });
    assert!(ran);
    file
}

/// Many plug-ins glide to a value that arrives while they play. The file starts
/// where the knob is, as it does once the song's state holds the value.
#[test]
fn a_plugin_that_glides_starts_at_the_turned_knob() {
    let file = exported_with("RUSTY_TEST_CLAP_GLIDE=1", vec![(7, 0.9)], None);
    assert_plays(&file, 0.9, "from the first sample");
}

#[test]
fn a_plugin_that_keeps_no_state_is_exported_with_the_turned_knob() {
    let file = exported_with("RUSTY_TEST_CLAP_NO_STATE=1", vec![(7, 0.9)], None);
    assert_plays(&file, 0.9, "from the first sample");
}

/// More than one block takes, and more than the queue to the plug-in holds.
#[test]
fn an_export_has_every_one_of_very_many_values() {
    let mut values: Vec<_> = (1_000..1_400).map(|id| (id, 0.5)).collect();
    values.push((7, 0.9));
    for env in ["", "RUSTY_TEST_CLAP_NO_STATE=1"] {
        assert_plays(&exported_with(env, values.clone(), None), 0.9, env);
    }
}

/// As in the song that plays, automation moves the knob away from where a hand
/// left it, from the first sample on.
#[test]
fn automation_wins_over_a_turned_knob_in_an_export() {
    for env in ["", "RUSTY_TEST_CLAP_NO_STATE=1"] {
        assert_plays(&exported_with(env, vec![(7, 0.9)], Some(0.6)), 0.6, env);
    }
}

#[test]
fn a_bounce_and_a_freeze_after_stop_have_the_preset_of_the_window() {
    for purpose in [
        TrackPrint::Bounce,
        TrackPrint::BounceSelection,
        TrackPrint::Freeze,
    ] {
        with_open_window(|studio, folder| {
            bracket(studio);
            with_clip(studio, folder, 1);
            choose(studio, folder, "0.8 preset says", 0.9);
            let file = print(studio, folder, purpose);
            assert_plays(&file, 0.9, &format!("{purpose:?}"));
        });
    }
}

#[test]
fn a_bounce_and_a_freeze_after_stop_have_the_knob_turned_on_the_card() {
    for place in [Place::Channel, Place::Rack] {
        for purpose in [TrackPrint::Bounce, TrackPrint::Freeze] {
            with_stopped(place, |studio, folder| {
                with_clip(studio, folder, 1);
                turn_knob(studio, place, &[0.5, 0.9]);
                let file = print(studio, folder, purpose);
                assert_plays(&file, 0.9, &format!("{place:?} {purpose:?}"));
            });
        }
    }
}

/// The plug-in ends with the freeze. Without it the channel sounds as the frozen
/// one did, also when the plug-in had told nobody of its change.
#[test]
fn a_channel_unfrozen_sounds_like_the_frozen_one() {
    for playing in [false, true] {
        with_open_window(|studio, folder| {
            with_clip(studio, folder, 1);
            if playing {
                press_play(studio);
                until_it_runs(studio, folder);
                let control = studio.plugin_control(1, 0).unwrap();
                control.set_editor_state(EditorState::Open);
            }
            choose(studio, folder, "0.8 preset", 0.9);
            if playing {
                // As if no frame had seen it move.
                studio.forget_moved_plugin_params();
                let runtime = studio.live_plugin_runtimes.values().next().unwrap();
                runtime.hand_set.borrow_mut().announced = None;
            }
            print(studio, folder, TrackPrint::Freeze);
            if folder.hold().exists() {
                folder.release();
            }
            let ctx = egui::Context::default();
            wait_until("the frozen channel never played", || {
                automated_frame(studio, &ctx);
                studio.plugin_starts.pending().is_none() && studio.publication_rebuild_job.is_none()
            });
            if !playing {
                press_play(studio);
                until_answered(studio);
                until_it_runs(studio, folder);
            }
            studio.change_frozen_track(1, false).unwrap();
            studio.stop_playback();
            assert_level(
                project_level(&studio.project),
                0.9,
                &format!("playing {playing}: the unfrozen channel"),
            );
        });
    }
}

/// It renders the clips alone, so no plug-in has a say in it.
#[test]
fn consolidate_asks_no_plugin() {
    with_open_window(|studio, folder| {
        let clip = with_clip(studio, folder, 1);
        studio.arrangement_selection = vec![clip];
        studio.selected_clip = Some(clip);
        choose(studio, folder, "0.8 preset says", 0.9);
        let worker = folder.pids()[0];
        let asked = times_asked(folder, worker);
        let silent = silence(folder);
        let started = folder.pids().len();
        let file = print(studio, folder, TrackPrint::Consolidate);
        assert_plays(&file, 0.5, "the clip alone");
        assert_eq!(times_asked(folder, worker), asked);
        assert_eq!(folder.pids().len(), started);
        fs::remove_file(silent).unwrap();
    });
}

/// Nothing is left of the export: no file, no folder, no job.
#[test]
fn an_export_after_stop_with_a_silent_plugin_is_refused_by_name() {
    silent_beside_healthy(|studio, folder, _silent| {
        bracket(studio);
        let target = target(folder);
        let error = leaves_the_song_alone(studio, |studio| {
            studio
                .start_arrangement_export(mix(), Some(target.clone()))
                .unwrap_err()
        });
        // The healthy one beside it answered and is not named.
        assert_eq!(
            error,
            "can't export: silent on Audio did not answer. press play and try again, or turn it off."
        );
        assert!(studio.export_job.is_none());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);

        with_clip(studio, folder, 1);
        studio.project_path = Some(target.join("song.rusty"));
        for (purpose, job) in [
            (TrackPrint::Bounce, "bounce"),
            (TrackPrint::Freeze, "freeze"),
        ] {
            let error = studio.print_track(1, purpose).unwrap_err();
            let said = format!("can't {job}: silent on Audio did not answer.");
            assert!(error.starts_with(&said), "{job}");
            assert!(studio.track_print_job.is_none());
        }
        // Neither answers.
        let mut runtimes = studio.live_plugin_runtimes.values();
        let healthy = runtimes.find(|runtime| runtime.uid == 42).unwrap();
        let window = window_in(folder, healthy.pid.load(Ordering::Relaxed));
        fs::write(window.join("silent"), "").unwrap();
        let error = studio
            .start_arrangement_export(mix(), Some(target.clone()))
            .unwrap_err();
        assert_eq!(
            error,
            "can't export: window on Audio and silent on Audio did not answer. press play and try again, or turn them off."
        );
        fs::remove_file(window.join("silent")).unwrap();
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        // What the line names helps at once.
        studio.project.tracks[0].live_inserts[1].enabled = false;
        wait_until("the healthy one never answered again", || {
            let control = studio.plugin_control(1, 0).unwrap();
            control.capture_state(Duration::from_millis(500)).is_ok()
        });
        assert_plays(&export(studio, folder, mix())[0], 0.9, "the silent one off");
    });
}

/// While a Delete waits for the plug-ins' settings, they answer nobody else. The
/// export says that, and blames no plug-in.
#[test]
fn an_export_waits_its_turn_behind_a_delete_that_asks() {
    let ran = super::super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        let folder = Folder::new();
        let (mut studio, _hold) = silent_plugins(&folder, &clap, 2, true);
        bracket(&mut studio);
        remove_first(&mut studio, false);
        assert!(studio.plugin_starts.removals.waiting());
        let target = target(&folder);
        let error = studio
            .start_arrangement_export(mix(), Some(target.clone()))
            .unwrap_err();
        assert!(
            error.contains("still keeping your plug-in settings"),
            "{error}"
        );
        assert!(studio.export_job.is_none());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        studio.stop_playback();
    });
    assert!(ran);
}

/// An empty answer is none when the song holds settings of the plug-in.
#[test]
fn an_export_with_a_plugin_that_hands_over_nothing_is_refused_by_name() {
    with_open_window(|studio, folder| {
        bracket(studio);
        fs::write(window_of(folder).join("empty"), "").unwrap();
        let error = studio
            .start_arrangement_export(mix(), Some(target(folder)))
            .unwrap_err();
        assert!(error.contains("window on Audio"), "{error}");
    });
}

/// A plug-in that is not heard in the file has no say in it.
#[test]
fn a_silent_plugin_that_is_not_heard_stops_no_export() {
    for how in ["another stem", "a bounce", "muted", "off", "solo", "frozen"] {
        silent_beside_healthy(|studio, folder, _silent| {
            let project = &mut studio.project;
            project
                .tracks
                .push(Track::new(2, "Other", TrackKind::Audio));
            bracket(studio);
            with_clip(studio, folder, 1);
            with_clip(studio, folder, 2);
            let mut options = mix();
            let track = &mut studio.project.tracks[0];
            match how {
                "another stem" => options = stems(&[2]),
                "muted" => track.muted = true,
                "off" => track.live_inserts[1].enabled = false,
                "solo" => studio.project.tracks[1].solo = true,
                "frozen" => {
                    track.frozen = Some(daw_core::FrozenRender {
                        path: folder.0.join("silence.wav"),
                        frames: 48_000,
                    });
                }
                _ => {
                    folder.release();
                    studio.project_path = Some(folder.0.join("song.rusty"));
                    studio.print_track(2, TrackPrint::Bounce).unwrap();
                    return;
                }
            }
            export(studio, folder, options);
        });
    }
}

/// A muted channel is heard through a send before its fader and as the key of a
/// sidechain, and a stem of a return holds the channels that feed it.
#[test]
fn a_channel_heard_only_through_others_is_asked() {
    let ids = |project: &Project, channel| {
        let mut ids: Vec<u64> = sounding_channels(project, channel).into_iter().collect();
        ids.sort_unstable();
        ids
    };
    let mut project = Studio::empty_project();
    for (id, kind) in [
        (1, TrackKind::Audio),
        (2, TrackKind::Audio),
        (3, TrackKind::Return),
        (4, TrackKind::Group),
        (5, TrackKind::Audio),
    ] {
        project.tracks.push(Track::new(id, format!("{id}"), kind));
    }
    project.tracks[0].muted = true;
    assert_eq!(ids(&project, None), [2, 3, 4, 5]);
    project.tracks[0].sends.push(daw_core::TrackSend {
        return_id: 3,
        level: 0.5,
        pre_fader: true,
    });
    assert_eq!(ids(&project, None), [1, 2, 3, 4, 5]);
    assert_eq!(ids(&project, Some(3)), [1, 3]);
    project.tracks[0].sends.clear();
    let mut keyed: ClapLiveInsert = insert("/nowhere/Duck.clap".into());
    keyed.uid = 9;
    keyed.sidechain =
        Some(serde_json::from_value(serde_json::json!({ "source_track": 1 })).unwrap());
    project.tracks[1].live_inserts.push(keyed);
    assert_eq!(ids(&project, None), [1, 2, 3, 4, 5]);
    assert_eq!(ids(&project, Some(2)), [1, 2]);
    project.tracks[4].group_id = Some(4);
    assert_eq!(ids(&project, Some(4)), [4, 5]);
    assert_eq!(ids(&project, Some(5)), [5]);
    // The same key for a plug-in inside a rack.
    let keyed = project.tracks[1].live_inserts.pop().unwrap();
    assert_eq!(ids(&project, Some(2)), [2]);
    rack_with(&mut project.tracks[1], keyed);
    assert_eq!(ids(&project, None), [1, 2, 3, 4, 5]);
    assert_eq!(ids(&project, Some(2)), [1, 2]);
}

#[test]
fn an_export_after_an_undo_has_the_undone_sound() {
    with_open_window(|studio, folder| {
        bracket(studio);
        note_history(studio);
        choose(studio, folder, "0.8 preset says", 0.9);
        saved_file(studio, folder);
        assert_level(project_level(&studio.project), 0.9, "the saved preset");
        studio.history_step(false);
        assert_level(project_level(&studio.project), 0.2, "the undone preset");
        assert_plays(&export(studio, folder, mix())[0], 0.2, "a preset undone");
        studio.history_step(true);
        assert_plays(&export(studio, folder, mix())[0], 0.9, "and redone");
    });
    for place in [Place::Channel, Place::Rack] {
        with_stopped(place, |studio, folder| {
            bracket(studio);
            note_history(studio);
            turn_knob(studio, place, &[0.5, 0.9]);
            studio.project.tracks[0]
                .live_inserts
                .iter_mut()
                .for_each(|insert| {
                    insert.last_touched = Some(7);
                });
            note_history(studio);
            if place == Place::Rack {
                // A rack marks no knob as touched, so its turn is no step yet.
                studio.forget_unsaved_plugin_values(1, 42);
            } else {
                studio.history_step(false);
            }
            let file = export(studio, folder, mix());
            assert_plays(&file[0], 0.2, &format!("{place:?}: a knob undone"));
            turn_knob(studio, place, &[0.7]);
            let file = export(studio, folder, mix());
            assert_plays(&file[0], 0.7, &format!("{place:?}: turned after the undo"));
        });
    }
}

/// The plug-in goes on with what was undone, parked or running. The file has what
/// the next Play has.
#[test]
fn what_was_undone_in_the_window_is_not_in_an_export() {
    with_undone(|studio, folder| {
        let mut files = leaves_the_song_alone(studio, |studio| export(studio, folder, mix()));
        files.remove(0)
    });
}

#[test]
fn what_was_undone_in_the_window_is_not_in_a_bounce() {
    with_undone(|studio, folder| print(studio, folder, TrackPrint::Bounce));
}

/// The song must not take it over from the running plug-in either: unfreeze would
/// bring it back.
#[test]
fn what_was_undone_in_the_window_is_not_in_a_freeze() {
    with_undone(|studio, folder| print(studio, folder, TrackPrint::Freeze));
}

/// With the engine running, a saved preset is undone and another one chosen in the
/// window. He hears that one, so every render has it, and the song too once a
/// freeze has ended the plug-in.
#[test]
fn a_preset_chosen_after_an_undone_one_is_in_every_render() {
    let wrong = std::cell::RefCell::new(Vec::new());
    for engine in [Engine::Beside, Engine::Plays] {
        for job in [None, Some(TrackPrint::Bounce), Some(TrackPrint::Freeze)] {
            with_open_window(|studio, folder| {
                bracket(studio);
                with_clip(studio, folder, 1);
                with_engine(studio, folder, engine);
                set_and_undo(studio, folder, Undone::SavedPreset);
                choose(studio, folder, "0 preset says", 0.5);
                let file = match job {
                    None => export(studio, folder, mix()).remove(0),
                    Some(purpose) => print(studio, folder, purpose),
                };
                assert!(file.len() > 10_000, "{} samples", file.len());
                let other = file
                    .iter()
                    .find(|sample| (*sample - heard(0.5)).abs() > 0.001);
                let song = project_level(&studio.project).unwrap();
                let lost = job == Some(TrackPrint::Freeze) && (song - 0.5).abs() > 0.001;
                if other.is_some() || lost {
                    let case = format!("{job:?}, {engine:?}: file {other:?}, song {song:.2}");
                    wrong.borrow_mut().push(case);
                }
            });
        }
    }
    let wrong = wrong.into_inner();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What Play and Ctrl+S put into the song while it renders is the sound that the
/// render has. He has edited nothing.
#[test]
fn a_bounce_and_a_freeze_survive_play_and_a_save() {
    let refused = std::cell::RefCell::new(Vec::new());
    for engine in [Engine::Parked, Engine::Beside] {
        for (purpose, save) in [
            (TrackPrint::Bounce, false),
            (TrackPrint::Bounce, true),
            (TrackPrint::Freeze, false),
            (TrackPrint::Consolidate, false),
        ] {
            with_open_window(|studio, folder| {
                let clip = with_clip(studio, folder, 1);
                studio.arrangement_selection = vec![clip];
                studio.selected_clip = Some(clip);
                with_engine(studio, folder, engine);
                choose(studio, folder, "0.2 0.5 0.8 end", 0.9);
                let what = format!("{purpose:?}, save {save}, {engine:?}");
                let file = print_while(studio, folder, 1, purpose, |studio| {
                    if save {
                        saved_file(studio, folder);
                    } else {
                        play_and_store(studio, folder);
                    }
                    assert_level(project_level(&studio.project), 0.9, &what);
                });
                // Consolidate renders the silent clip without the plug-in.
                let level = if purpose == TrackPrint::Consolidate {
                    0.5
                } else {
                    0.9
                };
                match file {
                    Ok(file) => assert_plays(&file, level, &what),
                    Err(error) => refused.borrow_mut().push(format!("{what}: {error}")),
                }
                assert_level(project_level(&studio.project), 0.9, &what);
            });
        }
    }
    let refused = refused.into_inner();
    assert!(refused.is_empty(), "{refused:#?}");
}

/// The plug-in sits on a channel that the bounce does not hold.
#[test]
fn a_bounce_survives_what_play_stores_on_another_channel() {
    with_open_window(|studio, folder| {
        studio
            .project
            .tracks
            .push(Track::new(2, "Other", TrackKind::Audio));
        with_clip(studio, folder, 2);
        choose(studio, folder, "0.8 preset says", 0.9);
        let file = print_while(studio, folder, 2, TrackPrint::Bounce, |studio| {
            play_and_store(studio, folder);
            assert_level(project_level(&studio.project), 0.9, "stored meanwhile");
        });
        assert_plays(&file.unwrap(), 0.5, "the clip alone");
    });
}

/// A stopped plug-in takes nothing from Rusty's card. Play hands the value to the
/// new one, and from there it gets into the song.
#[test]
fn a_bounce_and_a_freeze_survive_a_card_knob_that_play_hands_over() {
    for place in [Place::Channel, Place::Rack] {
        for purpose in [TrackPrint::Bounce, TrackPrint::Freeze] {
            with_stopped(place, |studio, folder| {
                with_clip(studio, folder, 1);
                turn_knob(studio, place, &[0.5, 0.9]);
                let what = format!("{place:?} {purpose:?}");
                let file = print_while(studio, folder, 1, purpose, |studio| {
                    play_and_store(studio, folder);
                    assert_level(project_level(&studio.project), 0.9, &what);
                });
                let file = file.unwrap_or_else(|error| panic!("{what}: {error}"));
                assert_plays(&file, 0.9, &what);
            });
        }
    }
}

/// What he does to the plug-in while it renders still counts, also when only its
/// state tells of it: the same knob again, a preset that Play took over, undone, or
/// a preset of Rusty's own and a save after it.
#[test]
fn a_bounce_is_refused_when_he_sets_the_plugin_meanwhile() {
    for what in ["window", "card", "undo", "preset"] {
        for engine in [Engine::Parked, Engine::Beside] {
            with_open_window(|studio, folder| {
                with_clip(studio, folder, 1);
                with_engine(studio, folder, engine);
                let window = window_of(folder);
                note_history(studio);
                let plugin = &studio.project.tracks[0].live_inserts[0];
                let preset = daw_core::plugin_preset(plugin, &[(7, 0.2)], "before");
                let first = if what == "undo" {
                    "0.8 preset says"
                } else {
                    "0.2 0.5 0.8 end"
                };
                choose(studio, folder, first, 0.9);
                let file = print_while(studio, folder, 1, TrackPrint::Bounce, |studio| {
                    match what {
                        "window" => choose_in(studio, &window, "0.2 0.4 end", 0.7),
                        "card" => turn_knob(studio, Place::Channel, &[0.5, 0.7]),
                        _ => {}
                    }
                    play_and_store(studio, folder);
                    note_history(studio);
                    let mut level = 0.2;
                    match what {
                        "undo" => studio.history_step(false),
                        "preset" => {
                            let target = PresetTarget::Plugin { track: 1, index: 0 };
                            studio.apply_device_preset(target, &preset).unwrap();
                            saved_file(studio, folder);
                        }
                        _ => level = 0.7,
                    }
                    assert_level(project_level(&studio.project), level, what);
                });
                assert_eq!(
                    file.map(|file| file.len()),
                    Err(
                        "the project changed while the track was rendering. render it again."
                            .into()
                    ),
                    "{what}, {engine:?}"
                );
                assert_eq!(studio.project.tracks.len(), 1, "{what}");
            });
        }
    }
}

/// An export works on a copy of its own, and its plug-ins start only after Play
/// here.
#[test]
fn play_and_a_save_during_an_export_change_nothing_in_it() {
    for engine in [Engine::Parked, Engine::Beside] {
        with_open_window(|studio, folder| {
            bracket(studio);
            with_engine(studio, folder, engine);
            choose(studio, folder, "0.2 0.5 0.8 end", 0.9);
            let files = export_while(studio, folder, stems(&[1]), |studio| {
                play_and_store(studio, folder);
                saved_file(studio, folder);
            });
            assert_plays(&files[0], 0.9, &format!("{engine:?}"));
        });
    }
}

/// Whole way of one format: Play, Stop, a knob on Rusty's card, export. The file
/// is the one that Play, Stop and a save give, sample by sample.
fn a_turned_knob_is_exported(bundle: PathBuf, class_id: &str, param: u32) {
    let folder = Folder::new();
    let wav = folder.0.join("tone.wav");
    let pcm = (0..96_000)
        .map(|at| 0.1 + (at / 2 % 100) as f32 / 1_000.0)
        .collect();
    write_export_wav(
        &wav,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(pcm)),
    )
    .unwrap();
    let mut plugin = insert(bundle);
    plugin.class_id = class_id.into();
    plugin.uid = 42;
    let mut studio = studio_with(vec![plugin]);
    studio.backend = Backend::Alsa;
    studio.next_id = 100;
    let clip = printed_clip(50, wav, 0, 2 * PPQ);
    studio.project.tracks[0].clips.push(clip);
    bracket(&mut studio);
    let ctx = egui::Context::default();
    let play_and_stop = |studio: &mut Studio| {
        press_play(studio);
        until_it_runs(studio, &folder);
        assert!(studio.playing, "{:?}", studio.error);
        wait_until("the plug-in never took the value", || {
            automated_frame(studio, &ctx);
            studio.pending_plugin_values().is_empty()
        });
        studio.stop_playback();
    };
    play_and_stop(&mut studio);
    let before = export(&mut studio, &folder, mix()).remove(0);
    let control = studio.plugin_control(1, 0).expect("a parked plug-in");
    studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Move(param, 0.3));
    studio.apply_param_gesture(&ctx, 1, 0, &control, ParamGesture::Commit(param, 0.4));
    assert!(!studio.pending_plugin_values().is_empty());
    let turned = export(&mut studio, &folder, mix()).remove(0);
    play_and_stop(&mut studio);
    let file = saved_file(&mut studio, &folder);
    assert!(file.pending_plugin_values.is_empty());
    let saved = export(&mut studio, &folder, mix()).remove(0);
    assert!(turned.iter().any(|sample| sample.abs() > 0.01), "silence");
    assert!(turned != before, "the knob is not in the file");
    assert!(turned == saved, "not the file that a save gives");
    studio.stop_playback();
}

#[test]
fn a_clap_knob_is_exported_as_a_save_would_have_it() {
    let ran = super::super::super::plugin_param_tests::with_fixture(|clap| {
        use_fake_worker();
        use_test_host(None);
        a_turned_knob_is_exported(clap, "org.rusty.test.dc-param", 7);
    });
    assert!(ran);
}

#[test]
fn an_lv2_knob_is_exported_as_a_save_would_have_it() {
    let Some((_worker, bundle)) = super::super::super::live_clap_tests::lv2_fixture() else {
        eprintln!("skipped: the LV2 fixture needs the worker and development headers");
        return;
    };
    use_fake_worker();
    use_test_host(None);
    a_turned_knob_is_exported(bundle, "urn:rusty:test:lv2:stereo-gain", 4);
}

#[test]
#[ignore = "requires RUSTY_TEST_VST3_BUNDLE built by the VST3 fixture harness, and RUSTY_VST3_TEST_GATE"]
fn a_vst3_knob_is_exported_as_a_save_would_have_it() {
    assert!(
        std::env::var_os("RUSTY_VST3_TEST_GATE").is_some(),
        "without a folder in RUSTY_VST3_TEST_GATE the fixture hands over no state"
    );
    super::super::super::plugin_param_tests::with_required_fixture(|_| {
        use_fake_worker();
        use_test_host(None);
        let bundle = std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle");
        a_turned_knob_is_exported(bundle.into(), "", 0);
    });
}
