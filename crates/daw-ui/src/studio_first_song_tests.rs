// SPDX-License-Identifier: GPL-3.0-or-later
// UX18-02: empty ordinary launch, explicit demo, New Project transitions
// and the first MIDI clip created from an empty Arrangement lane.

#[cfg(test)]
mod first_song_tests {
    use super::*;

    fn private_state_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusty-first-song-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn empty_studio(tag: &str) -> Studio {
        let mut studio = Studio::with_project(48_000, Studio::empty_project());
        studio.state_root = Some(private_state_root(tag));
        studio.view = View::Arrangement;
        studio
    }

    fn midi_studio(tag: &str, meter: TimeSignature) -> Studio {
        let mut studio = empty_studio(tag);
        studio.project.time_signature = meter;
        studio.project.meter_changes.clear();
        studio.project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.zoom = 56.0;
        studio.grid = ArrangeGrid::Quarter;
        studio.arrange_grid_mode = EditorGridMode::Fixed;
        studio.snap = true;
        studio.next_id = 2;
        studio
    }

    #[test]
    fn empty_project_fixture_has_master_and_no_clips() {
        let studio = empty_studio("launch");
        assert!(studio.project.tracks.is_empty());
        assert!(
            studio
                .project
                .tracks
                .iter()
                .flat_map(|track| track.all_clips())
                .next()
                .is_none()
        );
        assert_eq!(studio.selected_track, None);
        assert_eq!(studio.selected_clip, None);
        // Master is part of the model, not a track, and survives the empty
        // project through a save and reopen.
        assert_eq!(studio.project.master, daw_core::MasterChannel::default());
        let saved = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened: Project = serde_json::from_slice(&saved).unwrap();
        assert_eq!(reopened.master, studio.project.master);
        assert!(reopened.tracks.is_empty());
    }

    #[test]
    fn demo_is_an_explicit_fixture_with_unique_ids() {
        let demo = Studio::demo_project();
        assert_eq!(demo.name, "Demo Song");
        assert_eq!(demo.tracks.len(), 3);
        let mut ids = std::collections::HashSet::new();
        for track in &demo.tracks {
            assert!(ids.insert(track.id));
            for clip in track.all_clips() {
                assert!(ids.insert(clip.id));
            }
        }
        assert!(Studio::empty_project().tracks.is_empty());
    }

    #[test]
    fn empty_arrangement_and_session_render_one_frame() {
        let ctx = eg_test_context();
        let mut studio = empty_studio("render");
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        assert!(studio.project.tracks.is_empty());
        studio.view = View::Session;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1100.0, 480.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
            },
        );
        assert!(studio.project.tracks.is_empty());
    }

    #[test]
    fn ctrl_n_starts_a_new_project_even_with_computer_midi_keys_on() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("ctrl-n"));
        studio.computer_keyboard = true;
        studio.dirty = true;
        let command = egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        };
        let key = egui::Event::Key {
            key: egui::Key::N,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: command,
        };
        let _ = ctx.run(
            egui::RawInput {
                modifiers: command,
                events: vec![key],
                ..Default::default()
            },
            |ctx| studio.editor_shortcuts(ctx),
        );
        // Dirty demo work opens the prompt; nothing is discarded yet.
        assert_eq!(
            studio.new_project_prompt,
            Some(NewProjectTarget::Blank)
        );
        assert_eq!(studio.project.tracks.len(), 3);
    }

    #[test]
    fn empty_project_saves_reopens_and_makes_a_template() {
        let mut studio = empty_studio("roundtrip");
        studio.templates_root = Some(private_state_root("roundtrip-templates"));
        let path = studio.state_root.clone().unwrap().join("empty.rusty");
        atomic_save_project(
            &path,
            &daw_core::project_to_json(&studio.project, false).unwrap(),
        )
        .unwrap();
        let (reopened, read_only, warnings) = Studio::read_project_file(&path).unwrap();
        assert!(reopened.tracks.is_empty());
        assert!(read_only.is_none());
        assert!(warnings.is_empty());

        let template = studio.save_as_template("Empty Start").unwrap();
        assert_eq!(template.name, "Empty Start");
        studio.instantiate_template(&template).unwrap();
        assert!(studio.project.tracks.is_empty());
        assert_eq!(studio.project_path, None, "a template makes an unsaved project");
    }

    #[test]
    fn new_project_discard_resets_identity_selection_and_history() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("discard"));
        studio.dirty = true;
        studio.project_path = Some(PathBuf::from("/tmp/previous.rusty"));
        studio.selected_clip = Some(2);
        studio.arrangement_selection = vec![2];
        studio.selected_tracks = vec![1, 2];
        studio.track_rename = Some((1, "old track".into()));
        studio.marker_rename = Some((1, "old marker".into()));
        studio.piano_keyboard_focus = true;
        studio.piano_note_owned = true;
        studio.track_meters.insert(1, EgMeter::default());
        let (_render_tx, render_rx) = std::sync::mpsc::channel();
        studio.plugin_job = Some(render_rx);
        studio.new_project_request(NewProjectTarget::Blank);
        assert_eq!(
            studio.new_project_prompt,
            Some(NewProjectTarget::Blank),
            "dirty work is never discarded without a choice"
        );
        studio.perform_new_project(NewProjectTarget::Blank);
        assert!(studio.project.tracks.is_empty());
        assert_eq!(studio.project_path, None);
        assert_eq!(studio.selected_clip, None);
        assert_eq!(studio.selected_track, None);
        assert!(studio.arrangement_selection.is_empty());
        assert!(studio.track_rename.is_none() && studio.marker_rename.is_none());
        assert!(
            studio.selected_tracks.is_empty(),
            "track selection must not survive a project transition"
        );
        studio
            .project
            .tracks
            .extend([Track::new(1, "New Keys", TrackKind::Midi), Track::new(2, "New Drums", TrackKind::Midi)]);
        assert!(
            studio.selected_tracks.is_empty(),
            "new tracks may reuse old IDs without inheriting their selection"
        );
        studio.click_track_header(1, false);
        assert_eq!(studio.selected_tracks, vec![1]);
        assert!(!studio.piano_keyboard_focus);
        assert!(!studio.piano_note_owned);
        assert!(studio.track_meters.is_empty());
        assert!(studio.plugin_job.is_none(), "old render cannot target the new project");
        assert!(!studio.dirty);
        assert!(!studio.history.can_undo());
        assert!(!studio.history.can_redo());
    }

    #[test]
    fn replacing_project_cancels_controller_preview_even_if_clip_id_is_reused() {
        let mut studio = midi_studio("swap-controller", TimeSignature::default());
        studio.create_empty_midi_clip_at(1, 0.0);
        let id = studio.selected_clip.unwrap();
        studio.piano_lane_gesture = Some((id, LaneGesture::Controller {
            lane: ControllerLane::new(ControllerTarget::Cc(1)),
            mode: CcGesture::Paint { last: (0, 0.5) },
        }));
        studio.piano_rubber = Some(Pos2::ZERO);
        let replacement = studio.project.clone();
        studio.install_project_at(None, replacement, HashMap::new(), vec![]);
        assert_eq!(studio.selected_clip, Some(id));
        assert!(studio.piano_lane_gesture.is_none());
        assert!(studio.piano_rubber.is_none());
    }

    #[test]
    fn replacing_project_cancels_warp_edits_and_step_previews() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("swap-warp"));
        studio.warp_marker_selected = Some((2, 100));
        studio.warp_marker_drag = Some(WarpMarkerDrag { clip: 2, source_frame: 100, tick: 480 });
        studio.step_ui.vel_drag = Some((2, true));
        studio.step_ui.performance_cell = Some((2, 36, 0));
        studio.perform_new_project(NewProjectTarget::Blank);
        studio.finish_step_gestures(false);
        assert!(studio.warp_marker_drag.is_none());
        assert!(studio.warp_marker_selected.is_none());
        assert!(studio.step_ui.performance_cell.is_none());
        assert!(!studio.dirty, "releasing the old stroke cannot dirty the new project");
    }

    #[test]
    fn a_take_blocks_new_project() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("take"));
        studio.dirty = true;
        // A MIDI take marker is enough: the guard checks the take fields.
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        studio.new_project_request(NewProjectTarget::Blank);
        assert_eq!(studio.new_project_prompt, None);
        assert_eq!(studio.project.tracks.len(), 3, "project untouched");
        assert!(studio.error.is_some());
    }

    #[test]
    fn pending_new_project_waits_for_a_successful_save() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("pending"));
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        studio.dirty = true;
        studio.complete_pending_new_project();
        assert_eq!(studio.pending_after_save, None);
        assert_eq!(studio.project.tracks.len(), 3, "edits kept");
        assert!(studio.error.is_some());

        studio.error = None;
        studio.dirty = false;
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        studio.complete_pending_new_project();
        assert!(studio.project.tracks.is_empty());
    }

    #[test]
    fn a_failed_save_keeps_the_project_and_drops_the_pending_new() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("failed-save"));
        studio.dirty = true;
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        let (_tx, rx) = std::sync::mpsc::channel();
        let job = SaveJob {
            path: PathBuf::from("/tmp/nope.rusty"),
            revision: studio.history.revision(),
            started: std::time::Instant::now(),
            rx,
        };
        studio.finish_save(job, Err("disk full".into()));
        assert_eq!(studio.pending_after_save, None);
        assert_eq!(studio.project.tracks.len(), 3);
        assert_eq!(studio.error.as_deref(), Some("disk full"));
    }

    #[test]
    fn a_disconnected_save_drops_the_pending_new_project() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("disconnected-save"));
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        studio.save_job = Some(SaveJob {
            path: PathBuf::from("/tmp/disconnected.rusty"),
            revision: studio.history.revision(),
            started: std::time::Instant::now(),
            rx,
        });

        studio.poll_save(&eg_test_context());

        assert!(studio.save_job.is_none());
        assert!(studio.pending_after_save.is_none());
        assert_eq!(studio.project.tracks.len(), 3);
        assert!(studio.error.is_some());
    }

    #[test]
    fn open_request_during_save_keeps_the_originating_project() {
        let mut studio = midi_studio("open-during-save", TimeSignature::default());
        let original = studio.state_root.as_ref().unwrap().join("original.rusty");
        studio.project_path = Some(original.clone());
        let (_tx, rx) = std::sync::mpsc::channel();
        studio.save_job = Some(SaveJob {
            path: original.clone(),
            revision: studio.history.revision(),
            started: std::time::Instant::now(),
            rx,
        });
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        assert!(!studio.load_project_path(original.with_file_name("other.rusty")));
        assert_eq!(studio.project_path.as_ref(), Some(&original));
        assert_eq!(studio.project.tracks[0].name, "Keys");
        assert!(studio.save_job.is_some());
        assert_eq!(studio.pending_after_save, Some(NewProjectTarget::Blank));
        assert!(studio.error.as_deref().unwrap().contains("still saving"));
    }

    #[test]
    fn a_take_started_while_saving_keeps_the_pending_project() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.state_root = Some(private_state_root("take-during-save"));
        studio.pending_after_save = Some(NewProjectTarget::Blank);
        studio.dirty = false;
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));

        studio.complete_pending_new_project();

        assert_eq!(studio.project.tracks.len(), 3);
        assert!(studio.pending_after_save.is_none());
        assert!(studio.error.is_some());
    }

    #[test]
    fn opening_or_recovering_another_project_cannot_replace_a_midi_take() {
        let mut studio = midi_studio("take-and-open", TimeSignature::default());
        let other = studio.state_root.as_ref().unwrap().join("other.rusty");
        atomic_save_project(&other, &daw_core::project_to_json(&Studio::empty_project(), false).unwrap()).unwrap();
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        assert!(!studio.load_project_path(other.clone()));
        assert!(!studio.recover_from(other));
        assert!(studio.midi_take.is_some());
        assert_eq!(studio.project.tracks[0].name, "Keys");
    }

    #[test]
    fn new_prompt_owns_the_project_until_the_user_chooses() {
        let mut studio = midi_studio("prompt-owner", TimeSignature::default());
        let path = studio.state_root.as_ref().unwrap().join("other.rusty");
        atomic_save_project(&path, &daw_core::project_to_json(&Studio::empty_project(), false).unwrap()).unwrap();
        studio.dirty = true;
        studio.new_project_request(NewProjectTarget::Blank);
        assert!(!studio.load_project_path(path));
        assert_eq!(studio.new_project_prompt, Some(NewProjectTarget::Blank));
        assert!(studio.dirty);
        assert_eq!(studio.project.tracks[0].name, "Keys");
    }

    #[test]
    fn session_capture_blocks_lane_seeks_and_clip_creation() {
        let ctx = eg_test_context();
        let mut studio = session_performance_tests::h02_pending_session_capture();
        studio.view = View::Arrangement;
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx.read_response(egui::Id::new(("arrangement_track_lane", 1_u64))).unwrap().rect;
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        for time in [0.1, 0.2] {
            timed_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)], time);
            timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], time + 0.05);
        }
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.arrangement_seek_revision, 0);
        assert!(studio.session_performance.is_some());
    }

    #[test]
    fn discard_does_not_replace_a_take_started_while_the_prompt_was_open() {
        let mut studio = midi_studio("late-take", TimeSignature::default());
        studio.dirty = true;
        studio.new_project_request(NewProjectTarget::Blank);
        let target = studio.new_project_prompt.take().unwrap();
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));

        studio.perform_new_project(target);

        assert!(studio.midi_take.is_some());
        assert_eq!(studio.project.tracks[0].name, "Keys");
        assert!(studio.dirty);
        assert!(studio.error.as_deref().unwrap().contains("active take"));
    }

    #[test]
    fn double_click_cannot_edit_a_frozen_midi_lane() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("frozen", TimeSignature::default());
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: "frozen.wav".into(),
            frames: 48_000,
        });
        studio.history = ProjectHistory::new(&studio.project);
        studio.dirty = false;
        let original = studio.project.clone();
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx.read_response(egui::Id::new(("arrangement_track_lane", 1_u64))).unwrap().rect;
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        for time in [0.1, 0.2] {
            timed_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)], time);
            timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], time + 0.05);
        }
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert_eq!(studio.project, original);
        assert_eq!(studio.next_id, 2);
        assert!(!studio.dirty);
        assert!(!studio.history.can_undo());
        assert!(studio.error.as_deref().unwrap().contains("unfreeze"));
    }

    #[test]
    fn one_bar_creation_rejects_exhausted_ids() {
        let mut studio = midi_studio("max-id", TimeSignature::default());
        studio.next_id = u64::MAX;
        studio.create_empty_midi_clip_at(1, 0.0);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(studio.error.as_deref().unwrap().contains("no clip ids"));
    }

    #[test]
    fn new_drum_lane_clip_opens_in_piano_roll_without_changing_saved_preference() {
        let mut studio = midi_studio("first-drum-clip", TimeSignature::default());
        studio.load_native_device(Some(1), DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        studio.create_empty_midi_clip_at(track_id, 0.0);
        assert_eq!(studio.displayed_detail(), Detail::Clip);
        let clip = studio.piano_editable_clip().unwrap();
        assert_eq!(Some(clip.id), studio.selected_clip);
        assert!(matches!(&clip.kind, ClipKind::Midi(midi) if midi.step_view.is_none()));
    }

    #[test]
    fn midi_lane_double_click_makes_one_bar_in_the_local_meter() {
        for (meter, expected) in [
            (TimeSignature::new(4, 4).unwrap(), 4 * PPQ),
            (TimeSignature::new(3, 4).unwrap(), 3 * PPQ),
            (TimeSignature::new(7, 8).unwrap(), 7 * PPQ / 2),
        ] {
            let mut studio = midi_studio("meter", meter);
            studio.create_empty_midi_clip_at(1, 0.0);
            let clips = &studio.project.tracks[0].clips;
            assert_eq!(clips.len(), 1);
            assert_eq!(clips[0].start.ticks(), 0);
            assert_eq!(clips[0].duration.ticks(), expected, "{meter:?}");
            assert_eq!(studio.selected_clip, Some(clips[0].id));
            assert_eq!(studio.detail, Detail::Clip);
            assert!(studio.piano_note_owned, "piano roll owns the first edit");
            let ClipKind::Midi(midi) = &clips[0].kind else {
                panic!("a midi lane makes a midi clip");
            };
            assert!(midi.notes.is_empty());
        }
    }

    #[test]
    fn meter_change_at_the_clicked_bar_decides_the_length() {
        let mut studio = midi_studio("boundary", TimeSignature::default());
        studio
            .project
            .meter_changes
            .push((2, TimeSignature::new(3, 4).unwrap()));
        // Bar 2 starts after two 4/4 bars.
        studio.create_empty_midi_clip_at(1, 8.0 * studio.zoom);
        let clip = &studio.project.tracks[0].clips[0];
        assert_eq!(clip.start.ticks(), 8 * PPQ);
        assert_eq!(clip.duration.ticks(), 3 * PPQ);
    }

    #[test]
    fn snap_moves_the_clip_start_and_off_keeps_the_exact_tick() {
        let mut snapped = midi_studio("snap", TimeSignature::default());
        snapped.create_empty_midi_clip_at(1, 100.0);
        assert_eq!(snapped.project.tracks[0].clips[0].start.ticks(), 2 * PPQ);

        let mut free = midi_studio("no-snap", TimeSignature::default());
        free.snap = false;
        free.create_empty_midi_clip_at(1, 100.0);
        assert_eq!(
            free.project.tracks[0].clips[0].start.ticks(),
            (100.0_f32 / 56.0 * PPQ as f32).round() as i64
        );
    }

    #[test]
    fn a_full_bar_is_refused_without_overwriting_and_names_the_next_free_bar() {
        let mut studio = midi_studio("collision", TimeSignature::default());
        studio
            .project
            .tracks[0]
            .clips
            .push(Clip {
                id: 2,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(4 * PPQ),
                kind: ClipKind::Midi(MidiClip::default()),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
        studio.next_id = 3;
        studio.create_empty_midi_clip_at(1, 0.0);
        assert_eq!(studio.project.tracks[0].clips.len(), 1, "nothing added");
        assert_eq!(studio.project.tracks[0].clips[0].id, 2, "nothing replaced");
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("next free bar is bar 2"), "{error}");

        // The next bar is free, so a click there creates a second clip.
        studio.create_empty_midi_clip_at(1, 4.0 * studio.zoom);
        assert!(studio.error.is_none());
        assert_eq!(studio.project.tracks[0].clips.len(), 2);
        assert_eq!(studio.project.tracks[0].clips[1].start.ticks(), 4 * PPQ);
    }

    #[test]
    fn new_clip_survives_resize_delete_recreate_and_note_entry() {
        let mut studio = midi_studio("lifecycle", TimeSignature::default());
        studio.create_empty_midi_clip_at(1, 0.0);
        let id = studio.project.tracks[0].clips[0].id;
        studio.apply_clip_trim(id, ClipTrimEdge::Right, -PPQ);
        assert_eq!(studio.project.tracks[0].clips[0].duration.ticks(), 3 * PPQ);
        studio.selected_clip = Some(id);
        studio.arrangement_selection = vec![id];
        studio.delete_selected_clip();
        assert!(studio.project.tracks[0].clips.is_empty());
        studio.create_empty_midi_clip_at(1, 0.0);
        let recreated = studio.project.tracks[0].clips[0].id;
        assert_ne!(recreated, id);
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            panic!("midi clip");
        };
        midi.notes.push(MidiNote { expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            velocity: 100,
            muted: false,
        });
        assert_eq!(midi.notes.len(), 1);
    }

    fn timed_frame(
        ctx: &egui::Context,
        studio: &mut Studio,
        events: Vec<egui::Event>,
        time: f64,
    ) {
        let modifiers = events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1100.0, 480.0),
                )),
                time: Some(time),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| studio.studio_arrangement(ui));
            },
        );
    }

    #[test]
    fn arrangement_add_midi_creates_an_empty_lane() {
        let mut studio = empty_studio("add-empty-midi-track");
        studio.add_midi_track_from_ui();
        assert_eq!(studio.project.tracks.len(), 1);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert_eq!(studio.selected_track, Some(studio.project.tracks[0].id));
        assert!(studio.selected_clip.is_none());
        assert!(studio.dirty);
    }

    #[test]
    fn double_click_on_an_empty_midi_lane_creates_selects_and_opens_the_clip() {
        let ctx = eg_test_context();
        let mut studio = empty_studio("double-click");
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.zoom = 56.0;
        studio.snap = false;
        studio.playing = true;
        studio.next_id = 2;
        studio.history = ProjectHistory::new(&studio.project);
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), click(true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![click(false)], 0.15);
        assert_eq!(
            studio.arrangement_seek_revision, 0,
            "the first click must not emit a seek before double-click recognition"
        );
        assert!(
            studio.pending_empty_lane_seek.is_some(),
            "a possible single-click seek is held behind the double-click window"
        );
        timed_frame(&ctx, &mut studio, vec![click(true)], 0.20);
        timed_frame(&ctx, &mut studio, vec![click(false)], 0.25);
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 1, "one gesture, one clip");
        assert_eq!(
            clips[0].start.ticks(),
            (120.0_f32 / 56.0 * PPQ as f32).round() as i64
        );
        assert_eq!(clips[0].duration.ticks(), 4 * PPQ);
        assert_eq!(studio.selected_clip, Some(clips[0].id));
        assert_eq!(studio.detail, Detail::Clip);
        assert!(studio.dirty, "creating a clip is an unsaved edit");
        assert_eq!(
            studio.playhead_frame, 0,
            "the double-click creates without moving the playhead"
        );
        assert_eq!(
            studio.arrangement_seek_revision, 0,
            "double-click creation emits no arrangement seek"
        );
        assert!(
            studio.pending_empty_lane_seek.is_none(),
            "double-click consumes the held single-click seek"
        );
        assert!(
            studio.error.is_none(),
            "double-click creation must not attempt a live transport seek"
        );

        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        assert!(studio.history.can_undo());
        let selection = studio.editor_selection();
        studio.history.undo(&mut studio.project, selection);
        assert!(studio.project.tracks[0].clips.is_empty());
        let selection = studio.editor_selection();
        studio.history.redo(&mut studio.project, selection);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
    }

    #[test]
    fn single_click_on_an_empty_midi_lane_seeks_once_after_double_click_window() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("single-click-seek", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), click(true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![click(false)], 0.15);
        assert!(
            studio
                .pending_empty_lane_seek
                .is_some_and(|pending| pending.frame > 0),
            "pending seek should target the clicked timeline position: {:?}",
            studio.pending_empty_lane_seek
        );
        assert_eq!(studio.playhead_frame, 0);
        assert_eq!(studio.arrangement_seek_revision, 0);
        timed_frame(&ctx, &mut studio, vec![], 0.50);
        assert!(
            studio.playhead_frame > 0,
            "a completed single click still seeks the timeline: frame={} revision={} pending={:?}",
            studio.playhead_frame,
            studio.arrangement_seek_revision,
            studio.pending_empty_lane_seek
        );
        assert_eq!(studio.arrangement_seek_revision, 0);
        assert!(studio.pending_arrangement_seek.is_none());
        assert!(studio.pending_empty_lane_seek.is_none());
    }

    #[test]
    fn unrelated_control_release_cancels_the_pending_lane_seek() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("other-control", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let pos = Pos2::new(25.0, 15.0);
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek {
            frame: 12_345, deadline: 0.30, track: 1, position: Pos2::new(500.0, 200.0),
        });
        timed_frame(&ctx, &mut studio, vec![pointer_button(pos, true)], 0.20);
        timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], 0.35);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.playhead_frame, 0);
    }

    #[test]
    fn dirty_template_request_waits_for_a_decision_and_preserves_the_target() {
        let mut studio = midi_studio("template-prompt", TimeSignature::default());
        studio.templates_root = Some(private_state_root("prompt-templates"));
        let template = studio.save_as_template("First song").unwrap();
        let (_sender, receiver) = std::sync::mpsc::channel();
        studio.plugin_job = Some(receiver);
        studio.project.tracks[0].name = "Edited".into();
        studio.dirty = true;
        let target = NewProjectTarget::Template(template);
        studio.new_project_request(target.clone());
        assert_eq!(studio.new_project_prompt, Some(target.clone()));
        assert_eq!(studio.project.tracks[0].name, "Edited");
        studio.new_project_request(NewProjectTarget::Demo);
        assert_eq!(studio.new_project_prompt, Some(target));
        studio.pending_after_save = studio.new_project_prompt.take();
        studio.dirty = false;
        studio.complete_pending_new_project();
        assert_eq!(studio.project.tracks[0].name, "Keys");
        assert!(studio.dirty && studio.project_path.is_none());
        assert!(studio.template_instance.is_some());
        assert!(studio.plugin_job.is_none());
        studio.discard_template_instance();
    }

    #[test]
    fn template_cannot_replace_a_recording_project() {
        let mut studio = midi_studio("template-take", TimeSignature::default());
        studio.templates_root = Some(private_state_root("take-templates"));
        let template = studio.save_as_template("Before recording").unwrap();
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        assert!(studio.instantiate_template(&template).is_err());
        assert!(studio.midi_take.is_some());
        assert_eq!(studio.project.tracks[0].name, "Keys");
    }

    #[test]
    fn header_click_on_expired_seek_frame_cancels_without_moving_transport() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("expired-seek-header", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let header = ctx
            .read_response(egui::Id::new(("arrangement_track_head", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(header.left() + 10.0, header.top() + 14.0);
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek { frame: 12_345, deadline: 0.30, track: 1, position: Pos2::ZERO });
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
            0.20,
        );
        timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], 0.35);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.playhead_frame, 0, "a header click must cancel before seek");
    }

    #[test]
    fn modified_second_click_cancels_the_seek_without_creating_a_clip() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("modified-second-click", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], 0.15);
        assert!(studio.pending_empty_lane_seek.is_some());
        let modified = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::SHIFT,
        };
        timed_frame(&ctx, &mut studio, vec![modified(true)], 0.20);
        timed_frame(&ctx, &mut studio, vec![modified(false)], 0.25);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.playhead_frame, 0);
    }

    #[test]
    fn fast_clicks_on_different_midi_lanes_do_not_create_a_clip() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("two-lanes", TimeSignature::default());
        studio.project.tracks.push(Track::new(2, "Other", TrackKind::Midi));
        studio.next_id = 3;
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        for (track, press, release) in [(1_u64, 0.10, 0.15), (2_u64, 0.20, 0.25)] {
            let lane = ctx
                .read_response(egui::Id::new(("arrangement_track_lane", track)))
                .unwrap()
                .rect;
            let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
            timed_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
                press,
            );
            timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], release);
        }
        assert!(studio.project.tracks.iter().all(|track| track.clips.is_empty()));
        assert_eq!(studio.pending_empty_lane_seek.unwrap().track, 2);
    }

    #[test]
    fn explicit_transport_action_supersedes_a_pending_lane_click() {
        let mut studio = midi_studio("explicit-transport", TimeSignature::default());
        studio.playhead_frame = 10_000;
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek { frame: 12_345, deadline: 0.30, track: 1, position: Pos2::ZERO });
        studio.stop_playback();
        assert_eq!(studio.playhead_frame, 0);
        assert!(studio.pending_empty_lane_seek.is_none());

        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek { frame: 12_345, deadline: 0.30, track: 1, position: Pos2::ZERO });
        studio.seek_to_frame(21_000);
        assert_eq!(studio.playhead_frame, 21_000);
        assert!(studio.pending_empty_lane_seek.is_none());
    }

    #[test]
    fn opening_lane_context_menu_cancels_an_expired_seek() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("context-menu-seek", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(lane.left() + 120.0, lane.center().y);
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek {
            frame: 12_345, deadline: 0.30, track: 1, position: pos,
        });
        let secondary = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE,
        };
        timed_frame(&ctx, &mut studio, vec![secondary(true), secondary(false)], 0.35);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.playhead_frame, 0);
    }

    #[test]
    fn deferred_catalogs_are_adopted_after_the_editor_opens() {
        let mut studio = empty_studio("deferred-plugin-catalog");
        let ctx = eg_test_context();
        let (sender, receiver) = std::sync::mpsc::channel();
        studio.boot_plugin_catalog = Some(BootCatalogJob { started: Instant::now(), receiver });
        let (bank_sender, bank_receiver) = std::sync::mpsc::channel();
        studio.boot_soundfont_catalog = Some(BootCatalogJob {
            started: Instant::now(), receiver: bank_receiver,
        });
        studio.poll_boot_catalogs(&ctx);
        assert!(studio.plugin_paths.is_empty());
        assert!(studio.boot_plugin_catalog.is_some());
        let mut project = Studio::empty_project();
        let mut track = Track::new(1, "Keys from saved project", TrackKind::Midi);
        track.instrument = Some(daw_core::BuiltinInstrument::new("fixture.sf2", "Piano"));
        project.tracks.push(track);
        studio.install_project(
            PathBuf::from("fixture.rusty"), project, HashMap::new(), Vec::new(),
        );
        assert!(studio.soundfont_loads.is_empty());
        let path = PathBuf::from("fixture.clap");
        sender.send(vec![path.clone()]).unwrap();
        bank_sender.send(vec![PathBuf::from("fixture.sf2")]).unwrap();
        studio.poll_boot_catalogs(&ctx);
        assert_eq!(studio.plugin_paths, vec![path]);
        assert!(studio.boot_plugin_catalog.is_none());
        assert!(studio.soundfont_ready);
        assert_eq!(studio.soundfont_banks, vec![PathBuf::from("fixture.sf2")]);
        assert!(studio.boot_soundfont_catalog.is_none());
        assert!(studio.soundfont_loads.contains_key("fixture.sf2"));
    }

    #[test]
    fn delayed_midi_lane_seek_survives_finalization_and_double_click_still_creates() {
        let ctx = eg_test_context();
        let mut studio = midi_studio("delayed-seek-finalizing", TimeSignature::default());
        let preview = Arc::new(CapturePreview::new());
        let (sender, receiver) = std::sync::mpsc::channel();
        preview.begin_finalization(1, receiver, None, None).unwrap();
        let plan = studio.recording_plan_for_saved_cursor(0);
        preview.control.lock().unwrap().queued = Some(QueuedRecordIntent {
            context_generation: studio.recording_context_generation,
            cursor_frame: 0,
            resolved_cursor_frame: 0,
            plan,
            plan_revision: studio.recording_plan_revision,
            sample_rate: studio.sample_rate,
            audio_reconfig_generation: studio.audio_reconfig_generation,
            was_playing: false,
            transport_revision: studio.transport_context_revision,
            view: studio.view,
            playback_view: studio.playback_view,
            project_name: studio.project.name.clone(),
            project_path: studio.project_path.clone(),
            targets: Vec::new(),
        });
        studio.recorder = Some(ActiveRecording {
            input_stream: None,
            #[cfg(feature = "native-pipewire")]
            native: None,
            tap: None,
            timing: None,
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
            dropped: Arc::new(AtomicU64::new(0)),
            path: PathBuf::new(),
            track_id: 1,
            start_frame: 0,
            arm_frame: 0,
            armed_ns: 0,
            clock: Arc::new(CaptureClock::default()),
            output_delay_frames: 0,
            calibration: None,
            preview: Arc::clone(&preview),
            alignment: RecordingAlignment::default(),
            progress_frames: 0,
            progress_at: Instant::now(),
            passes: None,
        });
        assert!(studio.recorder_is_finalizing());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(lane.left() + 180.0, lane.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![pointer_button(pos, false)], 0.15);
        assert!(
            studio.pending_empty_lane_seek.is_some(),
            "a single click during finalization must remain pending"
        );
        assert!(
            !studio.recorder.as_ref().unwrap().preview.has_queued(),
            "the click intent must cancel queued automatic recording while it resolves"
        );
        // The finalizer finishes before the double-click deadline; it must not
        // start a take, and the expired single click still seeks.
        sender.send(Err("simulated finalizer end".into())).unwrap();
        studio.poll_recording_input();
        assert!(studio.recorder.is_none());
        assert_eq!(studio.playhead_frame, 0);
        timed_frame(&ctx, &mut studio, vec![], 0.50);
        assert!(
            studio.playhead_frame > 0,
            "pending single click was discarded during finalization"
        );
        assert!(studio.pending_empty_lane_seek.is_none());

        // Double-click creation remains a non-seeking edit on a normal lane.
        let ctx = eg_test_context();
        let mut studio = midi_studio("delayed-seek-double-click", TimeSignature::default());
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let lane = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let pos = Pos2::new(lane.left() + 140.0, lane.center().y);
        let click = |pressed| pointer_button(pos, pressed);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), click(true)],
            0.10,
        );
        timed_frame(&ctx, &mut studio, vec![click(false)], 0.15);
        timed_frame(&ctx, &mut studio, vec![click(true)], 0.20);
        timed_frame(&ctx, &mut studio, vec![click(false)], 0.25);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert!(studio.pending_empty_lane_seek.is_none());
        assert_eq!(studio.playhead_frame, 0);
    }

    #[test]
    fn competing_project_or_view_transition_cancels_pending_midi_seek() {
        let mut studio = midi_studio("cancel-pending-seek", TimeSignature::default());
        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek { frame: 12_345, deadline: 99.0, track: 1, position: Pos2::ZERO });
        studio.new_project_request(NewProjectTarget::Blank);
        assert!(studio.pending_empty_lane_seek.is_none());

        studio.pending_empty_lane_seek = Some(PendingEmptyLaneSeek { frame: 12_345, deadline: 99.0, track: 1, position: Pos2::ZERO });
        studio.change_view(View::Session);
        assert!(studio.pending_empty_lane_seek.is_none());
    }

    fn pointer_button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn hover_selects_the_lane_channel_but_a_drag_keeps_its_target() {
        let ctx = eg_test_context();
        let mut studio = empty_studio("hover");
        studio.project.tracks.push(Track::new(1, "One", TrackKind::Midi));
        studio.project.tracks.push(Track::new(3, "Two", TrackKind::Midi));
        studio.selected_track = Some(1);
        timed_frame(&ctx, &mut studio, vec![], 0.0);
        let second = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 3_u64)))
            .unwrap()
            .rect;
        // The lane rect is as wide as the whole song; hover inside the
        // visible viewport, at a point over the second row.
        let second_point = Pos2::new(700.0, second.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(second_point)],
            0.10,
        );
        assert_eq!(studio.selected_track, Some(3));
        // Press on the second lane, then cross back over the first: the
        // active gesture owns the channel until the button is released.
        timed_frame(
            &ctx,
            &mut studio,
            vec![pointer_button(second_point, true)],
            0.20,
        );
        let first = ctx
            .read_response(egui::Id::new(("arrangement_track_lane", 1_u64)))
            .unwrap()
            .rect;
        let first_point = Pos2::new(700.0, first.center().y);
        timed_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(first_point)],
            0.30,
        );
        assert_eq!(studio.selected_track, Some(3), "drag keeps its channel");
        timed_frame(&ctx, &mut studio, vec![pointer_button(first_point, false)], 0.40);
        // After release, the lane under the pointer is selected again.
        timed_frame(&ctx, &mut studio, vec![], 0.50);
        assert_eq!(studio.selected_track, Some(1));
    }
}
