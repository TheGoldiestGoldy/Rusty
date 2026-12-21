// SPDX-License-Identifier: GPL-3.0-or-later
// Groove and swing controls: the per-clip GROOVE section of the piano roll
// (with the project swing of older songs) and COMMIT GROOVE. The timing itself lives
// in daw_core::groove and is applied when playback, Session voices and export
// are compiled, so stored notes stay where the user drew them.
use daw_core::{ClipGroove, GroovePlan, GrooveSettings, GrooveTemplate, PitchGrooves};

/// Swing of a drum rack track's swung pads, or None when the track has no
/// drum rack or every pad is straight.
fn track_pad_grooves(track: &Track) -> Option<PitchGrooves> {
    track.instrument.as_ref()?.drum_rack.as_ref().and_then(PitchGrooves::from_drum_rack)
}

/// Starting amount when a template is first picked for a clip.
fn default_template_amount(template: GrooveTemplate) -> f32 {
    match template {
        GrooveTemplate::Swing8 | GrooveTemplate::Swing16 | GrooveTemplate::Humanize => 50.0,
        _ => 100.0,
    }
}

/// Name of the PROJECT groove choice: "PROJECT · STRAIGHT" while the song
/// has no project swing.
fn project_groove_label(groove: &GrooveSettings) -> &'static str {
    if groove.is_straight() { "PROJECT · STRAIGHT" } else { "PROJECT" }
}

impl Studio {
    /// The groove a clip plays with, or None for exactly-as-stored timing.
    fn clip_groove_plan(&self, clip: &Clip) -> Option<GroovePlan> {
        GroovePlan::resolve(&self.project.groove, clip.groove.as_ref())
    }

    /// Drum-pad swing of the track that holds `clip_id`.
    fn clip_pad_grooves(&self, clip_id: u64) -> Option<PitchGrooves> {
        self.project.tracks.iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))
            .and_then(track_pad_grooves)
    }

    /// Song-grid position the clip's groove is measured from: Session clips
    /// swing on their own bar grid, Arrangement clips on the song's.
    fn groove_origin(&self, clip_id: u64) -> i64 {
        self.project
            .tracks
            .iter()
            .find_map(|track| track.clips.iter().find(|clip| clip.id == clip_id))
            .map_or(0, |clip| clip.start.ticks())
    }

    /// Played (start, end) of every note in clip ticks, by note index, when
    /// the groove moves it. Used for the piano roll's ghost markers.
    fn groove_ghosts(&self, clip: &Clip) -> Vec<Option<(i64, i64)>> {
        let ClipKind::Midi(midi) = &clip.kind else {
            return Vec::new();
        };
        let mut ghosts = vec![None; midi.notes.len()];
        let plan = self.clip_groove_plan(clip);
        let pads = self.clip_pad_grooves(clip.id);
        if plan.is_none() && pads.is_none() && midi.notes.iter().all(|note| note.step.offset_ticks == 0) {
            return ghosts;
        }
        for played in daw_core::groove_clip_notes(
            &midi.notes,
            clip.duration.ticks(),
            self.groove_origin(clip.id),
            plan.as_ref(),
            pads.as_ref(),
            &self.project.tempo_map,
            None,
        ) {
            if played.start != midi.notes[played.index].start.ticks() {
                ghosts[played.index] = Some((played.start, played.end));
            }
        }
        ghosts
    }

    /// Make a groove edit audible now. Arrangement re-chases the running
    /// schedule without a gap; Session rebuilds its voices.
    fn groove_changed(&mut self) {
        self.dirty = true;
        if !self.playing {
            return;
        }
        if self.playback_view == View::Arrangement {
            self.refresh_arrangement_schedule();
        } else if self.recorder.is_none() && self.midi_take.is_none() {
            self.restart_for_edit();
        }
    }

    /// Per-clip GROOVE section in the piano roll toolbar.
    fn clip_groove_section(&mut self, ui: &mut egui::Ui, clip: &Clip) {
        let current = clip.groove;
        ui.label(egui::RichText::new("GROOVE").font(eg_mono(9.0)).color(EG_ASH));
        let project_label = project_groove_label(&self.project.groove);
        let selected = current.map_or(project_label, |g| g.template.label());
        let mut pick: Option<Option<GrooveTemplate>> = None;
        egui::ComboBox::from_id_salt(("clip_groove", clip.id))
            .selected_text(egui::RichText::new(selected).font(eg_mono(11.0)))
            .width(if current.is_none() { 132.0 } else { 92.0 })
            .show_ui(ui, |ui| { eg_menu_body(ui);
                if ui.selectable_label(current.is_none(), project_label)
                    .on_hover_text("follow the project swing saved with this song.").clicked() {
                    pick = Some(None);
                }
                for template in GrooveTemplate::ALL {
                    let on = current.is_some_and(|g| g.template == template);
                    if ui.selectable_label(on, template.label())
                        .on_hover_text(template.description()).clicked() {
                        pick = Some(Some(template));
                    }
                }
            })
            .response
            .on_hover_text("groove template for this clip. project follows the song's project swing; any other choice overrides it.");
        let mut changed = None;
        let mut commit_now = false;
        if let Some(choice) = pick && choice != current.map(|g| g.template) {
            changed = Some(choice.map(|template| {
                ClipGroove::new(template, default_template_amount(template), clip.id as u32)
            }));
        }
        if let Some(groove) = current.filter(|g| g.template != GrooveTemplate::Straight) {
            let mut amount = groove.amount_percent.clamp(0.0, 100.0) / 100.0;
            let response = eg_knob(ui, &mut amount, 28.0, false)
                .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                .on_hover_text("groove amount for this clip: drag up for more. double-click resets to the default.");
            let mut next = groove;
            if response.changed() {
                next.amount_percent = (amount * 100.0).round();
            }
            if response.double_clicked() {
                next.amount_percent = default_template_amount(groove.template);
            }
            if next != groove {
                self.set_clip_groove(clip.id, Some(next), false);
            }
            if response.drag_stopped() || response.double_clicked() {
                self.groove_changed();
            }
            let readout = match groove.template {
                GrooveTemplate::Swing8 | GrooveTemplate::Swing16 =>
                    format!("{:.0}% = SWING {:.0}%", next.amount_percent, next.swing_equivalent()),
                GrooveTemplate::Humanize => format!("{:.0}% ±{:.0} MS",
                    next.amount_percent,
                    daw_core::groove::HUMANIZE_MAX_MS * next.amount_percent / 100.0),
                _ => format!("{:.0}%", next.amount_percent),
            };
            ui.label(egui::RichText::new(readout).font(eg_mono(10.5)).color(EG_EMBER))
                .on_hover_text("how strongly this clip's groove template is applied.");
            if groove.template == GrooveTemplate::Humanize
                && eg_key(ui, "groove_seed", Vec2::new(64.0, 24.0), &format!("SEED {}", groove.seed % 1000),
                    false, EgKeyStyle::Toggle)
                    .on_hover_text("roll a new humanize seed. the same seed always plays the same timing.")
                    .clicked() {
                changed = Some(Some(ClipGroove { seed: groove.seed.wrapping_add(1), ..groove }));
            }
        } else if current.is_none() && !self.project.groove.is_straight() {
            let swing = self.project.groove.swing();
            ui.label(egui::RichText::new(format!("SWING {swing:.0}% {}", self.project.groove.grid.label()))
                .font(eg_mono(10.5)).color(EG_ASH))
                .on_hover_text("this song has a project swing, saved with it. clips set to project play with it.");
            if eg_key(ui, "project_swing_reset", Vec2::new(58.0, 24.0), "RESET", false, EgKeyStyle::Toggle)
                .help("RESET SWING", "set the project swing back to straight. ctrl+z undoes it.")
                .clicked() {
                self.reset_project_swing();
            }
        }
        let can_commit = self.clip_groove_plan(clip).is_some()
            && matches!(&clip.kind, ClipKind::Midi(midi) if !midi.notes.is_empty());
        ui.add_enabled_ui(can_commit, |ui| {
            if eg_key(ui, "groove_commit", Vec2::new(112.0, 24.0), "COMMIT GROOVE", false,
                EgKeyStyle::Toggle)
                .on_hover_text("write the groove into the notes and set this clip to straight so it is not applied twice. swung drum pads keep their own swing. ctrl+z undoes it.")
                .clicked() {
                commit_now = true;
            }
        });
        if let Some(groove) = changed {
            self.set_clip_groove(clip.id, groove, true);
        }
        if commit_now {
            self.commit_clip_groove(clip.id);
        }
    }

    /// RESET next to the project swing readout: straight timing again.
    fn reset_project_swing(&mut self) {
        if self.project.groove != GrooveSettings::default() {
            self.project.groove = GrooveSettings::default();
            self.groove_changed();
        }
    }

    fn set_clip_groove(&mut self, clip_id: u64, groove: Option<ClipGroove>, apply: bool) {
        let Some(target) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id) else { return };
        if target.groove == groove {
            return;
        }
        target.groove = groove;
        self.dirty = true;
        if apply {
            self.groove_changed();
        }
    }

    /// COMMIT GROOVE: move the stored notes to where they play, then set the
    /// clip to STRAIGHT. One undo step through the project history.
    fn commit_clip_groove(&mut self, clip_id: u64) -> bool {
        let origin = self.groove_origin(clip_id);
        let pads = self.clip_pad_grooves(clip_id);
        let tempo = self.project.tempo_map.clone();
        let project_groove = self.project.groove;
        let Some(clip) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id) else { return false };
        let Some(plan) = GroovePlan::resolve(&project_groove, clip.groove.as_ref()) else {
            return false;
        };
        let duration = clip.duration.ticks();
        let ClipKind::Midi(midi) = &mut clip.kind else { return false };
        midi.notes = daw_core::commit_groove(&midi.notes, duration, origin, &plan, pads.as_ref(), &tempo);
        clip.groove = Some(ClipGroove::new(GrooveTemplate::Straight, 100.0, 0));
        self.dirty = true;
        self.groove_changed();
        true
    }
}

#[cfg(test)]
mod groove_ui_tests {
    use super::*;

    fn hat_clip(id: u64, start: i64) -> Clip {
        Clip {
            id,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip {
                notes: (0..16).map(|i| MidiNote { expression: None,
                    step: Default::default(),
                    pitch: 42,
                    start: MusicalTime::from_ticks(i * PPQ / 4),
                    duration: MusicalTime::from_ticks(PPQ / 8),
                    velocity: 100,
                    muted: false,
                }).collect(),
                ..Default::default()
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }
    }

    fn studio_with_hats() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project.tracks.retain(|track| track.kind != TrackKind::Midi);
        let mut track = Track::new(77, "HATS", TrackKind::Midi);
        track.clips.push(hat_clip(78, 0));
        studio.project.tracks.push(track);
        studio
    }

    fn note_on_frames(events: &[(u64, EngineCommand)]) -> Vec<u64> {
        events.iter().filter_map(|(frame, command)|
            matches!(command, EngineCommand::NoteOn { .. }).then_some(*frame)).collect()
    }

    #[test]
    fn arrangement_swing_moves_off_beats_and_keeps_pairs() {
        let mut studio = studio_with_hats();
        let straight = studio.compiled_midi_events();
        studio.project.groove.swing_percent = 60.0;
        let swung = studio.compiled_midi_events();
        assert_eq!(straight.len(), swung.len(), "no dropped or doubled notes");
        let (a, b) = (note_on_frames(&straight), note_on_frames(&swung));
        let step = studio.tick_to_frame(PPQ / 4);
        for (i, (s, w)) in a.iter().zip(&b).enumerate() {
            if i % 2 == 0 {
                assert_eq!(s, w);
            } else {
                assert!(w > s && w - s <= step / 5 + 1, "{i}: {s} -> {w}");
            }
        }
    }

    #[test]
    fn old_project_with_project_swing_still_swings() {
        let mut studio = studio_with_hats();
        let straight = note_on_frames(&studio.compiled_midi_events());
        // A song saved with the old top-bar SWING at 60%.
        let mut saved = serde_json::to_value(&studio.project).unwrap();
        saved["groove"] = serde_json::json!({ "swing_percent": 60.0, "grid": "Sixteenth" });
        studio.project = serde_json::from_value(saved).unwrap();
        assert_eq!(studio.project.groove.swing(), 60.0);
        let swung = note_on_frames(&studio.compiled_midi_events());
        assert_eq!(straight[0], swung[0], "on-beats stay");
        assert!(swung[1] > straight[1], "the off-beat is still late");
        assert_eq!(project_groove_label(&studio.project.groove), "PROJECT");
        // RESET makes it straight again.
        studio.reset_project_swing();
        assert!(studio.project.groove.is_straight());
        assert_eq!(project_groove_label(&studio.project.groove), "PROJECT · STRAIGHT");
        assert_eq!(note_on_frames(&studio.compiled_midi_events()), straight);
    }

    #[test]
    fn per_clip_override_wins_and_commit_writes_played_timing() {
        let mut studio = studio_with_hats();
        studio.project.groove.swing_percent = 70.0;
        studio.set_clip_groove(78, Some(ClipGroove::new(GrooveTemplate::Straight, 100.0, 0)), false);
        let straight_frames = note_on_frames(&studio.compiled_midi_events());
        studio.project.groove.swing_percent = 50.0;
        assert_eq!(straight_frames, note_on_frames(&studio.compiled_midi_events()));

        studio.set_clip_groove(78, Some(ClipGroove::new(GrooveTemplate::Swing16, 40.0, 0)), false);
        let played = studio.compiled_midi_events();
        assert!(studio.commit_clip_groove(78));
        let after = studio.compiled_midi_events();
        assert_eq!(note_on_frames(&played), note_on_frames(&after), "commit keeps the sound");
        let clip = studio.project.tracks.iter().flat_map(|t| t.clips.iter())
            .find(|c| c.id == 78).unwrap();
        assert_eq!(clip.groove.map(|g| g.template), Some(GrooveTemplate::Straight));
        let ClipKind::Midi(midi) = &clip.kind else { unreachable!() };
        assert_ne!(midi.notes[1].start.ticks(), PPQ / 4, "the off-beat moved");
    }

    #[test]
    fn export_render_uses_the_same_swung_events_as_playback() {
        // Export and playback both play compiled_arrangement_schedule, which
        // is built from compiled_midi_events: the swung notes must be in it.
        let mut studio = studio_with_hats();
        studio.project.groove.swing_percent = 62.0;
        let schedule = studio.compiled_arrangement_schedule();
        let ons: Vec<u64> = schedule.events().iter().filter_map(|(frame, command)|
            matches!(command.engine_command(), Some(EngineCommand::NoteOn { .. })).then_some(*frame)).collect();
        assert_eq!(ons, note_on_frames(&studio.compiled_midi_events()));
    }

    #[test]
    fn exported_drum_rack_hit_lands_on_the_swung_off_beat() {
        let first_sound = |swing: f32| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.load_native_device(None, DRUM_RACK_BANK);
            studio.project.groove.swing_percent = swing;
            studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
            let track_id = studio.selected_track.unwrap();
            let track = studio.project.track_mut(track_id).unwrap();
            track.solo = true;
            track.clips[0].start = MusicalTime::ZERO;
            let ClipKind::Midi(midi) = &mut track.clips[0].kind else { panic!("midi clip") };
            midi.notes.clear();
            midi.notes.push(MidiNote { expression: None,
                step: Default::default(),
                pitch: 36,
                velocity: 120,
                muted: false,
                start: MusicalTime::from_ticks(PPQ / 4),
                duration: MusicalTime::from_ticks(PPQ / 8),
            });
            let graph = studio.compiled_graph_with_live(false).unwrap();
            let schedule = studio.compiled_arrangement_schedule();
            let file = std::env::temp_dir()
                .join(format!("rusty-swing-export-{}-{swing}.wav", std::process::id()));
            render_mix_to_wav(graph, &schedule, 24_000, &file, 48_000).unwrap();
            let samples: Vec<f32> = hound::WavReader::open(&file).unwrap()
                .into_samples::<f32>().map(Result::unwrap).collect();
            let _ = fs::remove_file(file);
            samples.iter().position(|x| x.abs() > 1e-4).map(|i| (i / 2) as u64)
        };
        let straight = first_sound(50.0).expect("straight hit is audible");
        let swung = first_sound(60.0).expect("swung hit is audible");
        // 120 BPM at 48 kHz: a 1/16 is 6000 frames; 60% swing moves it 1/5.
        assert!(straight.abs_diff(6000) <= 2, "{straight}");
        assert!(swung.abs_diff(7200) <= 2, "{swung}");
    }

    /// First audible frame of an offline export of one drum hit at the
    /// second 1/16, with `hat_swing` on the closed-hat pad (note 42).
    fn exported_pad_hit(pitch: u8, hat_swing: f32) -> Option<u64> {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.load_native_device(None, DRUM_RACK_BANK);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let track_id = studio.selected_track.unwrap();
        studio.edit_drum_rack(track_id, false, |rack| {
            let hat = rack.pad_for_note(42).unwrap();
            rack.pads[hat].swing_percent = hat_swing;
        });
        let track = studio.project.track_mut(track_id).unwrap();
        track.solo = true;
        track.clips[0].start = MusicalTime::ZERO;
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else { panic!("midi clip") };
        midi.notes.clear();
        midi.notes.push(MidiNote { expression: None,
            step: Default::default(),
            pitch,
            velocity: 120,
            muted: false,
            start: MusicalTime::from_ticks(PPQ / 4),
            duration: MusicalTime::from_ticks(PPQ / 8),
        });
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let schedule = studio.compiled_arrangement_schedule();
        let file = std::env::temp_dir()
            .join(format!("rusty-pad-swing-{}-{pitch}-{hat_swing}.wav", std::process::id()));
        render_mix_to_wav(graph, &schedule, 24_000, &file, 48_000).unwrap();
        let samples: Vec<f32> = hound::WavReader::open(&file).unwrap()
            .into_samples::<f32>().map(Result::unwrap).collect();
        let _ = fs::remove_file(file);
        samples.iter().position(|x| x.abs() > 1e-4).map(|i| (i / 2) as u64)
    }

    #[test]
    fn exported_swung_hat_pad_lands_late_and_the_kick_stays() {
        // 120 BPM at 48 kHz: a 1/16 is 6000 frames; 60% swing moves it 1/5.
        let hat = exported_pad_hit(42, 60.0).expect("hat is audible");
        assert!(hat.abs_diff(7200) <= 2, "{hat}");
        let kick = exported_pad_hit(36, 60.0).expect("kick is audible");
        assert!(kick.abs_diff(6000) <= 2, "{kick}");
    }

    #[test]
    fn pad_swing_shows_in_ghosts_and_survives_commit() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        studio.edit_drum_rack(track_id, false, |rack| {
            let hat = rack.pad_for_note(42).unwrap();
            rack.pads[hat].swing_percent = 66.0;
        });
        let mut clip = hat_clip(91, 0);
        clip.groove = Some(ClipGroove::new(GrooveTemplate::Swing16, 40.0, 0));
        studio.project.track_mut(track_id).unwrap().clips = vec![clip.clone()];
        let ghosts = studio.groove_ghosts(&clip);
        assert!(ghosts.iter().skip(1).step_by(2).all(Option::is_some));
        let before = note_on_frames(&studio.compiled_midi_events());
        assert!(studio.commit_clip_groove(91));
        assert_eq!(note_on_frames(&studio.compiled_midi_events()), before,
            "the pad keeps swinging its notes after the commit");
    }

    #[test]
    fn pad_swing_change_is_one_undo_step() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        let undo_before = studio.history.undo_len();
        // One knob drag: many frames while the pointer is down.
        for swing in [52.0, 56.0, 61.0, 66.0] {
            studio.edit_drum_rack(track_id, false, |rack| rack.pads[6].swing_percent = swing);
            studio.history.observe(&mut studio.project, selection.clone(), true);
        }
        studio.history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), undo_before + 1);
        studio.history_step(false);
        let pad = |studio: &Studio| {
            studio.project.tracks.iter().find(|t| t.id == track_id).unwrap().instrument.as_ref().unwrap()
                .drum_rack.as_ref().unwrap().pads[6].swing_percent
        };
        assert_eq!(pad(&studio), 50.0);
        studio.history_step(true);
        assert_eq!(pad(&studio), 66.0);
    }

    #[test]
    fn swung_loop_wrap_never_double_triggers_or_drops_a_hat() {
        let mut studio = studio_with_hats();
        // Legato hats: each lasts a full 1/16, so swing must shorten them.
        for track in &mut studio.project.tracks {
            for clip in &mut track.clips {
                if let ClipKind::Midi(midi) = &mut clip.kind {
                    for note in &mut midi.notes {
                        note.duration = MusicalTime::from_ticks(PPQ / 4);
                    }
                }
            }
        }
        studio.project.groove.swing_percent = 66.0;
        let schedule = studio.compiled_arrangement_schedule();
        let bar = studio.tick_to_frame(4 * PPQ);
        // Walk three laps the way the engine drives the sequencer: at each
        // wrap release what is held, chase the loop start, then dispatch.
        let mut sequencer = ArrangementSequencer::new(&schedule);
        let mut held = false;
        let mut ons = 0;
        let mut apply = |command: EngineCommand| match command {
            EngineCommand::NoteOn { .. } => {
                assert!(!held, "double trigger");
                held = true;
                ons += 1;
            }
            EngineCommand::NoteOff { .. } => held = false,
            _ => {}
        };
        for _lap in 0..3 {
            sequencer.release_all(&mut apply);
            sequencer.chase(0, |action| apply(action.engine_command().unwrap()));
            for frame in 0..bar {
                sequencer.dispatch_until(frame, |action| apply(action.engine_command().unwrap()));
            }
        }
        assert_eq!(ons, 48, "16 hats in each of three laps");
    }

    #[test]
    fn ghosts_mark_only_moved_notes() {
        let mut studio = studio_with_hats();
        let clip = hat_clip(78, 0);
        assert!(studio.groove_ghosts(&clip).iter().all(Option::is_none));
        studio.project.groove.swing_percent = 66.0;
        let ghosts = studio.groove_ghosts(&clip);
        assert!(ghosts.iter().step_by(2).all(Option::is_none));
        assert!(ghosts.iter().skip(1).step_by(2).all(Option::is_some));
    }

    #[test]
    fn old_projects_load_with_groove_off() {
        let mut project = Project::new("old", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "MIDI", TrackKind::Midi);
        track.clips.push(hat_clip(2, 0));
        project.tracks.push(track);
        let json = serde_json::to_string(&project).unwrap();
        assert!(!json.contains("groove"), "default groove is not written");
        let loaded: Project = serde_json::from_str(&json).unwrap();
        assert!(loaded.groove.is_straight());
        assert!(loaded.tracks[0].clips[0].groove.is_none());
        let mut swung = loaded.clone();
        swung.groove.swing_percent = 58.0;
        swung.tracks[0].clips[0].groove = Some(ClipGroove::new(GrooveTemplate::Humanize, 30.0, 9));
        let back: Project = serde_json::from_str(&serde_json::to_string(&swung).unwrap()).unwrap();
        assert_eq!(back, swung);
    }
}
