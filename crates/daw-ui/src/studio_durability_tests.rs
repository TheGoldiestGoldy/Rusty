// SPDX-License-Identifier: GPL-3.0-or-later
// Maturity 5 checks: undo round trips over every edit area, read-only
// newer files, rotating autosaves, save blocking time, and the large-project
// benchmark (ignored; run with --release --ignored history_benchmark).

#[cfg(test)]
mod durability_tests {
    use super::*;
    use daw_core::{AutomationLane, AutomationTarget, ClipGroove, GrooveTemplate};

    /// 80 tracks, 400 clips, 50,000 notes, automation on every track.
    /// Larger than the editor opens today (48 tracks / 48 clips, see
    /// SESSION_ENGINE.md), so it measures the data layer: history, save and
    /// parse.
    pub(crate) fn large_project() -> Project {
        let mut project = Project::new("Large", Tempo::from_bpm(120.0).unwrap());
        let mut next_id = 1;
        for t in 0..80u64 {
            let mut track = Track::new(next_id, format!("Track {t}"), TrackKind::Midi);
            next_id += 1;
            for c in 0..5i64 {
                let notes = (0..125i64).map(|n| MidiNote { expression: None,
                    step: Default::default(),
                    pitch: 36 + ((n * 7 + t as i64) % 48) as u8,
                    start: MusicalTime::from_ticks(n * PPQ / 4),
                    duration: MusicalTime::from_ticks(PPQ / 4),
                    velocity: 100,
                    muted: false,
                }).collect();
                track.clips.push(Clip {
                    id: next_id, start: MusicalTime::from_ticks(c * PPQ * 32),
                    duration: MusicalTime::from_ticks(PPQ * 32),
                    kind: ClipKind::Midi(MidiClip::new(notes)),
                    scale_override: None, groove: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    color: None,
                });
                next_id += 1;
            }
            let mut lane = AutomationLane::new(AutomationTarget::Volume);
            for p in 0..64 { lane.set_point(MusicalTime::from_ticks(p * PPQ), (p % 8) as f32 / 8.0); }
            track.automation.push(lane);
            track.effects.push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
            project.tracks.push(track);
        }
        project
    }

    /// Tiny deterministic generator so the test needs no extra crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n.max(1)
        }
    }

    /// One random edit from one of the areas the brief lists.
    fn random_edit(project: &mut Project, rng: &mut Rng, area: usize, next_id: &mut u64) {
        let t = rng.next(project.tracks.len());
        let track = &mut project.tracks[t];
        match area {
            0 => if let Some(ClipKind::Midi(midi)) = track.clips.first_mut().map(|c| &mut c.kind) {
                let n = rng.next(midi.notes.len());
                midi.notes[n].start = MusicalTime::from_ticks(rng.next(4000) as i64);
            },
            1 => if let Some(clip) = track.clips.first_mut() {
                clip.start = MusicalTime::from_ticks(rng.next(100_000) as i64);
            },
            2 => track.name = format!("Renamed {}", rng.next(1000)),
            3 => if let Some(lane) = track.automation.first_mut() { lane.set_point(MusicalTime::from_ticks(rng.next(9000) as i64), 0.3); }
            4 => if let Some(effect) = track.effects.first_mut() { effect.wet = rng.next(100) as f32 / 100.0; },
            5 => track.volume = rng.next(100) as f32 / 100.0,
            6 => if let Some(clip) = track.clips.first_mut() {
                clip.groove = Some(ClipGroove::new(GrooveTemplate::Swing16, 60.0, rng.next(10) as u32));
            },
            7 => {
                *next_id += 1;
                let clip = Clip { id: *next_id, start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ), kind: ClipKind::Midi(MidiClip::default()),
                        color: None,
                    scale_override: None, envelopes: Vec::new(), session_capture: None, take_id: None, groove: None };
                track.session_slots.insert(rng.next(8) as u64, clip);
            }
            8 => { track.muted = !track.muted; track.group_id = None; }
            9 => {
                *next_id += 1;
                project.tracks.push(Track::new(*next_id, "Added", TrackKind::Audio));
            }
            10 => if project.tracks.len() > 2 { project.tracks.remove(t); },
            _ => project.metronome_volume = rng.next(100) as f32 / 100.0,
        }
    }

    #[test]
    fn random_edits_undo_to_the_original_and_redo_to_the_edited_project() {
        for seed in 1..=4 {
            let mut project = large_project();
            project.tracks.truncate(12);
            let original = project.clone();
            let mut history = ProjectHistory::new(&project);
            let mut rng = Rng(seed);
            let mut next_id = 1_000_000;
            let none = EditorSelection::default();
            let mut steps = 0;
            for _ in 0..60 {
                let before = project.clone();
                let area = rng.next(12);
                random_edit(&mut project, &mut rng, area, &mut next_id);
                history.observe(&mut project, none.clone(), false);
                if project != before { steps += 1; }
            }
            assert_eq!(history.undo_len(), steps);
            let edited = project.clone();
            while history.undo(&mut project, none.clone()).is_some() {}
            assert_eq!(project, original, "seed {seed}: undo all");
            while history.redo(&mut project, none.clone()).is_some() {}
            assert_eq!(project, edited, "seed {seed}: redo all");
        }
    }

    #[test]
    fn a_knob_drag_and_a_fader_move_are_one_undo_step_each() {
        let mut project = large_project();
        let original = project.clone();
        let mut history = ProjectHistory::new(&project);
        let none = EditorSelection::default();
        for step in 0..40 {
            project.tracks[3].effects[0].wet = step as f32 / 40.0;
            history.observe(&mut project, none.clone(), true);
        }
        history.observe(&mut project, none.clone(), false);
        for step in 0..40 {
            project.tracks[5].volume = step as f32 / 40.0;
            history.observe(&mut project, none.clone(), true);
        }
        history.observe(&mut project, none.clone(), false);
        assert_eq!(history.undo_len(), 2);
        history.undo(&mut project, none.clone());
        assert_eq!(project.tracks[5].volume, 1.0);
        assert_eq!(project.tracks[3].effects[0].wet, 0.975, "knob untouched by fader undo");
        history.undo(&mut project, none);
        assert_eq!(project, original);
    }

    #[test]
    fn idle_frames_do_not_compare_the_project() {
        let mut project = large_project();
        let mut history = ProjectHistory::new(&project);
        let none = EditorSelection::default();
        history.observe(&mut project, none.clone(), false);
        let checked = history.checked;
        // A programmatic edit on a frame without input waits for the timer.
        project.tracks[0].volume = 0.2;
        history.observe_frame(&mut project, none.clone(), false, false);
        assert_eq!(history.checked, checked, "no input, timer not due");
        assert_eq!(history.revision(), 0);
        history.checked -= HISTORY_IDLE_CHECK;
        history.observe_frame(&mut project, none, false, false);
        assert_eq!(history.revision(), 1);
        assert_eq!(history.undo_len(), 1);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustie-m5-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_from_a_newer_rusty_opens_read_only_and_save_does_not_overwrite_it() {
        let dir = temp_dir("newer");
        let path = dir.join("future.rusty");
        // Within the editor's 48-track / 48-clip limit so the loader accepts it.
        let mut project = large_project();
        project.tracks.truncate(8);
        let mut value: serde_json::Value =
            serde_json::from_slice(&daw_core::project_to_json(&project, false).unwrap()).unwrap();
        value["schema_version"] = 99.into();
        value["future_field"] = "keep me".into();
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&path, &bytes).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_project_path(path.clone());
        assert!(studio.read_only.is_some(), "{:?}", studio.error);
        assert!(studio.error.as_deref().unwrap_or("").contains("newer Rusty"));
        assert!(studio.error.as_deref().unwrap_or("").contains("only the fields"));
        assert_eq!(studio.project.tracks.len(), 8, "known data still loads");
        studio.error = None;
        studio.project.tracks[0].name = "Edited".into();
        studio.save_project(false);
        studio.wait_for_save();
        assert!(studio.error.as_deref().unwrap_or("").contains("did not overwrite"));
        assert_eq!(fs::read(&path).unwrap(), bytes, "file untouched");

        // The Save As picker can return the original file or a path alias.
        let subdir = dir.join("subdir");
        fs::create_dir(&subdir).unwrap();
        for destination in [path.clone(), subdir.join("..").join("future.rusty")] {
            studio.error = None;
            studio.start_save(destination);
            studio.wait_for_save();
            assert!(
                fs::read(&path).unwrap() == bytes,
                "Save As replaced the original"
            );
            assert!(
                studio.error.as_deref().unwrap_or("").contains("did not overwrite")
            );
        }

        studio.error = None;
        let copy = dir.join("copy.rusty");
        studio.start_save(copy.clone());
        studio.wait_for_save();
        let saved = daw_core::load_project_bytes(&fs::read(copy).unwrap()).unwrap();
        assert_eq!(saved.project.tracks[0].name, "Edited");
        assert!(saved.read_only.is_none());
        assert!(studio.read_only.is_none());
        assert_eq!(fs::read(&path).unwrap(), bytes, "file untouched");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn autosaves_rotate_and_recover_lists_them_newest_first() {
        let dir = temp_dir("autosave");
        let legacy = dir.join("autosave-1000.slate.json");
        fs::write(&legacy, b"{}").unwrap();
        // Rotation only removes completed project files, so the fixtures are
        // real project bytes.
        let valid = daw_core::project_to_json(
            &Project::new("Rotating", Tempo::from_bpm(120.0).unwrap()),
            false,
        )
        .unwrap();
        for second in 0..8u64 {
            write_autosave(&dir, &valid, 1_000 + second, AUTOSAVE_KEEP_DEFAULT).unwrap();
        }
        let list = list_autosaves(&dir);
        let names: Vec<_> = list.iter().map(|e| e.written).collect();
        assert_eq!(names, [1007, 1006, 1005, 1004, 1003]);
        assert_eq!(fs::read(&legacy).unwrap(), b"{}", "old files stay on disk");
        // Two autosaves in the same second never overwrite each other.
        write_autosave(&dir, &valid, 1007, AUTOSAVE_KEEP_DEFAULT).unwrap();
        assert!(dir.join("autosave-1008.rusty").is_file());
        assert_eq!(age_label(1000, 1000 + 125), "2 min ago");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_recover_window_lists_autosaves_and_opens_the_chosen_one() {
        let dir = temp_dir("recover");
        let mut source = Studio::with_sample_rate(48_000);
        source.project.name = "Recovered song".into();
        let bytes = daw_core::project_to_json(&source.project, false).unwrap();
        let newest = write_autosave(&dir, &bytes, unix_now(), AUTOSAVE_KEEP_DEFAULT).unwrap();
        write_autosave(&dir, &bytes, unix_now() - 600, AUTOSAVE_KEEP_DEFAULT).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.recover_list = Some(list_autosaves(&dir));
        let ctx = eg_test_context();
        let mut labels = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| studio.recover_window(ctx));
        for entry in studio.recover_list.as_ref().unwrap() {
            labels.push(age_label(entry.written, unix_now()));
        }
        assert_eq!(labels, vec!["just now".to_string(), "10 min ago".to_string()]);
        studio.recover_from(newest);
        assert_eq!(studio.project.name, "Recovered song");
        assert!(studio.project_path.is_none(), "recovery never overwrites the autosave");
        assert!(studio.dirty);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saving_a_large_project_blocks_the_ui_thread_for_under_20_ms() {
        let dir = temp_dir("save");
        let path = dir.join("large.rusty");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = large_project();
        studio.history = ProjectHistory::new(&studio.project);
        studio.project.tracks[7].volume = 0.4; // one unsynced edit, as after a fader move
        studio.project_path = Some(path.clone());
        studio.dirty = true;
        let started = Instant::now();
        studio.save_project(false);
        let blocked = started.elapsed();
        assert!(studio.save_job.is_some(), "the write happens off the UI thread");
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(!studio.dirty);
        let reopened = daw_core::load_project_bytes(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(reopened.project, studio.project);
        // Debug builds are ~10x slower than release; the bound holds in both.
        assert!(blocked < Duration::from_millis(20), "UI thread blocked {blocked:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_edit_made_during_a_background_save_stays_unsaved() {
        let dir = temp_dir("racing");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project_path = Some(dir.join("p.rusty"));
        studio.dirty = true;
        studio.save_project(false);
        studio.project.name = "Changed meanwhile".into();
        studio.history.observe(&mut studio.project, EditorSelection::default(), false);
        studio.wait_for_save();
        assert!(studio.dirty, "the newer edit is not in the file");
        fs::remove_dir_all(dir).unwrap();
    }

    fn ms(d: Duration) -> f64 { d.as_secs_f64() * 1000.0 }

    /// Before/after numbers for the PR. "main" re-runs main's algorithm:
    /// full clone + PartialEq per frame, 64 full snapshots, pretty JSON on
    /// the UI thread.
    #[test]
    #[ignore]
    fn history_benchmark() {
        let mut project = large_project();
        let runs = 20;
        // Per-frame history work on main: compare with last (+ clone on change).
        let last = project.clone();
        let t = Instant::now();
        for _ in 0..runs { assert!(std::hint::black_box(&last) == &project); }
        let main_idle = t.elapsed() / runs;
        let t = Instant::now();
        for _ in 0..runs { std::hint::black_box(project.clone()); }
        let main_clone = t.elapsed() / runs;
        // New: an idle frame does not check; a check point compares.
        let mut history = ProjectHistory::new(&project);
        let none = EditorSelection::default();
        let t = Instant::now();
        for _ in 0..runs { history.observe_frame(&mut project, none.clone(), false, false); }
        let new_idle = t.elapsed() / runs;
        let t = Instant::now();
        for _ in 0..runs { history.observe(&mut project, none.clone(), false); }
        let new_check = t.elapsed() / runs;
        // Memory for 64 note-move undo steps.
        let track_bytes: usize = project.tracks.iter().map(daw_core::snapshot::track_bytes).sum();
        let main_memory = 64 * track_bytes;
        for step in 0..64 {
            let track = &mut project.tracks[step % 80];
            if let ClipKind::Midi(midi) = &mut track.clips[0].kind {
                midi.notes[0].start = MusicalTime::from_ticks(step as i64 + 1);
            }
            history.observe(&mut project, none.clone(), false);
        }
        let new_memory = history.bytes;
        // Undo one note move.
        let t = Instant::now();
        history.undo(&mut project, none.clone()).unwrap();
        let new_undo = t.elapsed();
        let mut main_project = project.clone();
        let snapshot = project.clone();
        let t = Instant::now();
        let redo = main_project.clone();
        main_project = snapshot;
        std::hint::black_box((&main_project, redo));
        let main_undo = t.elapsed() + main_clone;
        // Saves.
        let t = Instant::now();
        let pretty_main = serde_json::to_vec_pretty(&project).unwrap();
        let main_save = t.elapsed();
        project.tracks[1].volume = 0.3;
        let t = Instant::now();
        let shot = history.snapshot(&mut project);
        let new_block = t.elapsed();
        let t = Instant::now();
        let pretty = shot.to_json(true).unwrap();
        let new_pretty = t.elapsed();
        let t = Instant::now();
        let compact = shot.to_json(false).unwrap();
        let new_compact = t.elapsed();
        // Open.
        let t = Instant::now();
        let _: Project = serde_json::from_slice(&pretty_main).unwrap();
        let main_open = t.elapsed();
        let t = Instant::now();
        daw_core::load_project_bytes(&pretty).unwrap();
        let new_open = t.elapsed();
        println!("| Measure | main | this PR |");
        println!("| --- | --- | --- |");
        println!("| History work per idle frame | {:.2} ms compare (+{:.2} ms clone after each edit) | {:.4} ms (no check) |", ms(main_idle), ms(main_clone), ms(new_idle));
        println!("| History check point (after input) | {:.2} ms | {:.2} ms |", ms(main_idle), ms(new_check));
        println!("| Memory, 64 undo steps | {:.1} MB | {:.2} MB |", main_memory as f64 / 1e6, new_memory as f64 / 1e6);
        println!("| Undo one note move | {:.2} ms | {:.3} ms |", ms(main_undo), ms(new_undo));
        println!("| Save, UI-thread blocking | {:.1} ms | {:.2} ms |", ms(main_save), ms(new_block));
        println!("| Save, total | {:.1} ms pretty, {} KB | {:.1} ms pretty {} KB; {:.1} ms compact {} KB |", ms(main_save), pretty_main.len() / 1024, ms(new_pretty), pretty.len() / 1024, ms(new_compact), compact.len() / 1024);
        println!("| Open | {:.1} ms | {:.1} ms |", ms(main_open), ms(new_open));
    }
}
