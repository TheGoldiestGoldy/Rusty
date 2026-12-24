// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::session::{LaunchGrid, MAX_SCENES};
use daw_core::{FollowAction, FollowAfter, FollowStep, LaunchMode, LaunchQuantize, RepeatRate};
use daw_engine::session::{SessionLaunch, TrackLaunch};

/// A thin arc around a control showing how far a playing clip has got
/// through its loop. Drawn as one path so a repaint stays cheap.
fn eg_progress_ring(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    progress: f32,
    color: Color32,
) {
    let progress = progress.clamp(0.0, 1.0);
    if progress <= 0.0 {
        return;
    }
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = std::f32::consts::TAU * progress;
    let segments = ((sweep / 0.16).ceil() as usize).clamp(2, 64);
    let points: Vec<Pos2> = (0..=segments)
        .map(|step| {
            let angle = start + sweep * step as f32 / segments as f32;
            center + radius * Vec2::new(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(egui::epaint::PathShape {
        points,
        closed: false,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new(2.0_f32, color),
    });
}

/// A follow-step picker: the fixed menu plus every scene as "Scene N".
fn follow_step_combo(
    ui: &mut egui::Ui,
    id: &str,
    step: &mut FollowStep,
    scenes: &[u64],
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .width(76.0)
        .selected_text(step.label())
        .show_ui(ui, |ui| { eg_menu_body(ui);
            for choice in FollowStep::ALL {
                changed |= ui.selectable_value(step, choice, choice.label()).changed();
            }
            for (row, &scene) in scenes.iter().enumerate() {
                let choice = FollowStep::JumpToScene(scene);
                changed |= ui
                    .selectable_value(step, choice, format!("scene {:02}", row + 1))
                    .changed();
            }
        });
    changed
}

impl Studio {
    fn back_to_arrangement(&mut self) {
        if let Some(take) = &mut self.session_performance {
            take.return_to_arrangement = true;
            self.end_arrangement_performance();
            self.status = "finishing arrangement recording".into();
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.error = Some("finish the current take before returning to arrangement".into());
            return;
        }
        self.change_view(View::Arrangement);
        if self.playing && self.playback_view == View::Session {
            // Compile/queue the ordinary Arrangement graph and sequencer
            // through the existing transport-preserving handover.
            self.playback_view = View::Arrangement;
            if self.live_rebuild() {
                self.session_active.clear();
                self.session_scene = None;
                self.status = "arrangement is playing".into();
            } else {
                self.playback_view = View::Session;
                self.error = Some("could not return playback to arrangement. try again.".into());
            }
        }
    }

    fn change_view(&mut self, next: View) {
        if self.view == next {
            return;
        }
        self.pending_empty_lane_seek = None;
        if self.recorder.is_some() || self.session_record_target.is_some() {
            self.error = Some("finish the take before switching views.".into());
            return;
        }
        self.cancel_pending_queued_recording(Some(
            "queued recording canceled: the view changed.",
        ));
        self.recording_context_generation =
            self.recording_context_generation.wrapping_add(1);
        self.view = next;
        self.detail = if next == View::Session {
            Detail::Mixer
        } else {
            Detail::Clip
        };
        self.selected_clip = self
            .selected_track
            .and_then(|id| self.project.tracks.iter().find(|t| t.id == id))
            .and_then(|t| t.playback_clips(next == View::Session).next())
            .map(|c| c.id);
        self.piano_selected = None;
        self.piano_keyboard_focus = false;
        self.piano_note_owned = false;
    }

    fn first_empty_scene(&self, track: u64) -> Option<u64> {
        self.first_empty_scene_from(track, None)
    }

    /// The first empty slot at or below `from`, or anywhere without it.
    fn first_empty_scene_from(&self, track: u64, from: Option<u64>) -> Option<u64> {
        let track = self.project.tracks.iter().find(|t| t.id == track)?;
        self.project
            .session
            .as_ref()?
            .scenes
            .iter()
            .copied()
            .skip_while(|scene| from.is_some_and(|from| from != *scene))
            .find(|s| !track.session_slots.contains_key(s))
    }

    fn insert_session_clip(&mut self, track_id: u64, scene: u64, clip: Clip) -> bool {
        let inserted = self.publish_session_clip(track_id, scene, clip);
        if inserted {
            self.restart_for_edit();
        }
        inserted
    }

    fn publish_session_clip(&mut self, track_id: u64, scene: u64, mut clip: Clip) -> bool {
        if self
            .project
            .tracks
            .iter()
            .map(|t| t.session_slots.len())
            .sum::<usize>()
            >= MAX_SESSION_SLOTS
        {
            self.error = Some(format!("session clip limit reached ({MAX_SESSION_SLOTS})"));
            return false;
        }
        if !self.project.session.as_ref().is_some_and(|session| session.scenes.contains(&scene)) {
            return false;
        }
        let Some(track) = self.project.track_mut(track_id) else {
            return false;
        };
        if track.session_slots.contains_key(&scene)
            || !matches!((track.kind, &clip.kind), (TrackKind::Midi, ClipKind::Midi(_)) | (TrackKind::Audio, ClipKind::Audio(_)))
        {
            return false;
        }
        clip.start = MusicalTime::ZERO;
        clip.duration = MusicalTime::from_ticks(clip.session_loop_ticks());
        clip.session_capture = None;
        // Session clips are independent launch cells, not comp segments;
        // a take reference would not have a lane on this Session slot.
        clip.take_id = None;
        clip.id = self.next_id;
        self.selected_track = Some(track_id);
        self.selected_clip = Some(clip.id);
        self.next_id += 1;
        track.session_slots.insert(scene, clip);
        self.detail = Detail::Clip;
        self.piano_selected = None;
        self.dirty = true;
        true
    }

    fn session_append_midi(&mut self, track: u64, scene: u64) {
        self.insert_session_clip(
            track,
            scene,
            Clip {
                id: 0,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(4 * self.bar_ticks()),
                kind: ClipKind::Midi(MidiClip::default()),
                scale_override: self.project.global_scale,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            },
        );
    }

    fn session_append_audio(&mut self, track: u64, path: PathBuf) {
        let scene = if self.view == View::Session {
            let Some(scene) = self.first_empty_scene(track) else {
                self.error = Some("add an empty scene to import this clip".into());
                return;
            };
            Some(scene)
        } else {
            None
        };
        self.import_audio_cell(track, scene, path);
    }

    fn import_audio_cell(&mut self, track_id: u64, scene: Option<u64>, path: PathBuf) {
        if scene.is_none() && !self.arrangement_tracks_editable([track_id]) {
            return;
        }
        if self.visible_clip_count() >= self.visible_clip_limit() {
            self.error = Some(format!("clip limit reached ({})", self.visible_clip_limit()));
            return;
        }
        let decoded = self.decode_cached(&path);
        if self.apply_error(decoded).is_none() {
            return;
        }
        let seconds = self.media[&path].frames() as f64 / self.sample_rate as f64;
        let bpm = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |t| t.bpm());
        let mut clip = Clip {
            id: self.next_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(
                (seconds * bpm / 60.0 * PPQ as f64).round().max(1.0) as i64
            ),
            kind: ClipKind::Audio(AudioClip {
                source: path,
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        if let Some(scene) = scene {
            self.insert_session_clip(track_id, scene, clip);
            return;
        }
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if track.kind != TrackKind::Audio {
            return;
        }
        clip.start = MusicalTime::from_ticks(
            track
                .clips
                .last()
                .map_or(0, |c| c.start.ticks().saturating_add(c.duration.ticks())),
        );
        self.selected_clip = Some(clip.id);
        self.next_id += 1;
        track.clips.push(clip);
        self.selected_track = Some(track_id);
        self.detail = Detail::Clip;
        self.dirty = true;
        self.restart_for_edit();
    }

    fn grid_ticks(&self) -> i64 {
        self.project
            .session
            .as_ref()
            .unwrap()
            .quantization
            .ticks(self.bar_ticks())
    }

    /// Scene ids in row order.
    fn scene_ids(&self) -> Vec<u64> {
        self.project
            .session
            .as_ref()
            .map(|session| session.scenes.clone())
            .unwrap_or_default()
    }

    /// Apply the scene's saved tempo and meter at the point where the launch
    /// starts. The Session clock belongs to the graph, so a changed map is
    /// rebuilt and playback restarts from its top: the launch and the new
    /// tempo then share frame 0.
    fn scene_retempo(&mut self, scene: u64) -> bool {
        let Some(setting) = self
            .project
            .session
            .as_ref()
            .and_then(|session| session.scene_setting(scene))
        else {
            return false;
        };
        if setting.tempo.is_none() && setting.time_signature.is_none() {
            return false;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before a scene tempo change".into();
            return false;
        }
        if !self.project.apply_scene_at(scene, 0) {
            return false;
        }
        self.dirty = true;
        if self.playing {
            self.restart_for_edit();
        }
        true
    }

    /// The saved follow step a scene takes at its boundary. The chance comes
    /// from the project's saved seed and the launch frame, so a performance
    /// repeats without a running RNG.
    fn scene_follow_step(&self, follow: &FollowAction, scene: u64, origin: u64) -> FollowStep {
        let mut x = self.project.follow_seed()
            ^ origin.rotate_left(17)
            ^ scene.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ 0x0005_DEEC_E66D;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        if u16::from(follow.chance.min(100)) > (x % 100) as u16 {
            follow.a
        } else {
            follow.b
        }
    }

    /// Fire a launched scene's follow action at its boundary. Runs each UI
    /// frame while Session plays; the launch itself is queued early enough
    /// that the engine lands it on the boundary grid line.
    fn scene_follow_upkeep(&mut self) {
        if self.pending_performance_scene.is_some() {
            return;
        }
        let Some((scene, origin)) = self.session_scene else {
            return;
        };
        let Some(follow) = self
            .project
            .session
            .as_ref()
            .and_then(|session| session.scene_setting(scene))
            .and_then(|setting| setting.follow)
        else {
            return;
        };
        let bars = i64::from(follow.bars().unwrap_or(1));
        let origin_tick = self
            .project
            .tempo_map
            .tick_at_frame(origin, self.sample_rate)
            .unwrap_or(0);
        let recording_performance = self.session_performance.is_some();
        let boundary_tick = if recording_performance {
            let changes = &self.project.meter_changes;
            let meter = self.project.time_signature;
            let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(changes, meter, origin_tick);
            let next = bar.saturating_add(bars as u64);
            let span = daw_core::meter::bar_ticks(daw_core::meter::meter_at(changes, meter, next));
            daw_core::meter::bar_start_tick(changes, meter, next).saturating_add(offset.min(span - 1))
        } else {
            origin_tick.saturating_add(bars.saturating_mul(self.bar_ticks()))
        };
        let Ok(boundary) = self
            .project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(boundary_tick), self.sample_rate)
        else {
            return;
        };
        let grid = self.grid_ticks();
        let grid_frames = self
            .project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(grid.max(1)), self.sample_rate)
            .unwrap_or(1)
            .max(1);
        // Queue inside the last grid step so the engine picks this boundary.
        let lead = if recording_performance {
            u64::from(self.sample_rate) / 5
        } else if grid == 0 { 0 } else { grid_frames };
        if self.playhead_frame.saturating_add(lead) < boundary {
            return;
        }
        self.session_scene = None;
        let scenes = self.scene_ids();
        let row = scenes.iter().position(|&id| id == scene).unwrap_or(0);
        let step = self.scene_follow_step(&follow, scene, origin);
        let next = match step {
            FollowStep::Stop => {
                if recording_performance {
                    self.queue_performance_scene(None, Some(boundary));
                    return;
                }
                let mut launch = SessionLaunch::new(self.grid_ticks());
                launch.tracks.fill(TrackLaunch::Stop);
                self.submit_session_launch(launch);
                return;
            }
            FollowStep::Again => Some(scene),
            FollowStep::Previous => scenes
                .get((row + scenes.len().saturating_sub(1)) % scenes.len().max(1))
                .copied(),
            FollowStep::Next => scenes.get((row + 1) % scenes.len().max(1)).copied(),
            FollowStep::First => scenes.first().copied(),
            FollowStep::Last => scenes.last().copied(),
            FollowStep::Any | FollowStep::Other => {
                let candidates = if step == FollowStep::Other {
                    scenes.iter().copied().filter(|&id| id != scene).collect()
                } else {
                    scenes.clone()
                };
                let pick = (self.project.follow_seed() ^ origin) % candidates.len().max(1) as u64;
                candidates.get(pick as usize).copied()
            }
            FollowStep::JumpToScene(id) => scenes.contains(&id).then_some(id),
        };
        if let Some(next) = next {
            if recording_performance {
                self.queue_performance_scene(Some(next), Some(boundary));
            } else {
                self.session_launch_scene(next);
            }
        }
    }

    /// Move the keyboard focus across the Session grid.
    fn move_session_slot(&mut self, tracks: i64, scenes: i64) {
        let scene_ids = self.scene_ids();
        let track_ids: Vec<u64> = self
            .project
            .tracks
            .iter()
            .filter(|track| matches!(track.kind, TrackKind::Midi | TrackKind::Audio))
            .map(|track| track.id)
            .collect();
        if track_ids.is_empty() || scene_ids.is_empty() {
            return;
        }
        let (track, scene) = self.session_slot.unwrap_or((track_ids[0], scene_ids[0]));
        let track_row = track_ids.iter().position(|&id| id == track).unwrap_or(0) as i64;
        let scene_row = scene_ids.iter().position(|&id| id == scene).unwrap_or(0) as i64;
        let track_row = (track_row + tracks).clamp(0, track_ids.len() as i64 - 1);
        let scene_row = (scene_row + scenes).clamp(0, scene_ids.len() as i64 - 1);
        self.session_slot = Some((track_ids[track_row as usize], scene_ids[scene_row as usize]));
        self.selected_track = Some(track_ids[track_row as usize]);
    }

    /// The clip in the focused slot, if the slot holds one.
    fn session_slot_clip(&self) -> Option<(u64, u64, u64)> {
        let (track_id, scene) = self.session_slot?;
        let clip = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?
            .session_slots
            .get(&scene)?;
        Some((track_id, scene, clip.id))
    }

    /// Keyboard launching: arrows select a slot, Enter launches it (Gate mode
    /// plays while the key is held), Shift+Enter launches the scene, and 1-9
    /// launch scenes 1-9 while Session has focus.
    fn session_keys(&mut self, ui: &egui::Ui) {
        if ui.ctx().wants_keyboard_input() {
            return;
        }
        let (
            left,
            right,
            up,
            down,
            enter,
            enter_down,
            shift,
        ) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowLeft),
                input.key_pressed(egui::Key::ArrowRight),
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::Enter),
                input.key_down(egui::Key::Enter),
                input.modifiers.shift,
            )
        });
        // A digit remapped to a computer-MIDI note is a performance key, not
        // a scene launch.
        let digits = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ]
        .map(|key| ui.input(|input| input.key_pressed(key)) && !self.computer_keyboard_owns_key(key));
        if left {
            self.move_session_slot(-1, 0);
        }
        if right {
            self.move_session_slot(1, 0);
        }
        if up {
            self.move_session_slot(0, -1);
        }
        if down {
            self.move_session_slot(0, 1);
        }
        // Gate mode plays only while the launch key is held.
        if let Some(track) = self.session_gate.take()
            && !enter_down
        {
            self.session_stop_track(track);
        }
        if enter {
            match (shift, self.session_slot, self.session_slot_clip()) {
                (false, _, Some((track, _, clip_id))) => {
                    let gate = self
                        .project
                        .session
                        .as_ref()
                        .and_then(|session| session.launch(clip_id))
                        .is_some_and(|launch| launch.mode == LaunchMode::Gate);
                    self.session_launch_clip(track, clip_id);
                    if gate {
                        self.session_gate = Some(track);
                    }
                }
                (true, Some((_, scene)), _) => self.session_launch_scene(scene),
                _ => {}
            }
        }
        if let Some(index) = digits.iter().position(|&pressed| pressed)
            && let Some(scene) = self.scene_ids().get(index).copied()
        {
            self.session_launch_scene(scene);
        }
    }

    fn sync_session_active(&mut self) {
        self.session_active.clear();
        for track in &self.project.tracks {
            if let Some(clip) = track.session_slots.values().find(|clip| {
                self.session_meters
                    .get(&clip.id)
                    .is_some_and(|m| m.state().0)
            }) {
                self.session_active.insert(track.id, clip.id);
            }
        }
    }

    fn session_targets(&mut self, targets: &[(u64, Option<u64>)]) {
        self.session_targets_at(targets, self.grid_ticks());
    }

    /// Queue a set of lane targets on the given grid step (`0` = immediate).
    fn session_targets_at(&mut self, targets: &[(u64, Option<u64>)], grid: i64) {
        if self.playing && self.playback_view == View::Session {
            if targets.iter().filter_map(|(_, clip)| *clip).any(|clip| self.session_uncompiled_clips.contains(&clip)) {
                self.status = "pause and play to hear the updated slot".into();
                return;
            }
            let mut launch = SessionLaunch::new(grid);
            for (lane, track) in self.project.tracks.iter().enumerate() {
                if let Some((_, clip)) = targets.iter().find(|(id, _)| *id == track.id) {
                    launch.tracks[lane] = clip.map_or(TrackLaunch::Stop, TrackLaunch::Clip);
                }
            }
            self.submit_session_launch(launch);
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.error = Some("finish recording before switching playback to session".into());
            return;
        }
        for &(track, clip) in targets {
            if let Some(id) = clip {
                self.session_active.insert(track, id);
            } else {
                self.session_active.remove(&track);
            }
        }
        if !self.session_active.is_empty() {
            if !self.playing {
                self.playhead_frame = 0;
            }
            self.start_playback();
        }
    }

    fn submit_session_launch(&mut self, launch: SessionLaunch) {
        if let Some(driver) = self.driver.as_mut()
            && driver.controller().launch_session(launch).is_err()
        {
            self.error =
                Some("session queue full. entire request rejected. retry the launch.".into());
        }
    }

    fn session_launch_clip(&mut self, track: u64, clip: u64) {
        self.selected_track = Some(track);
        self.selected_clip = Some(clip);
        self.session_targets(&[(track, Some(clip))]);
    }

    fn session_launch_scene(&mut self, scene: u64) {
        if self.playing && self.playback_view == View::Session
            && self.project.tracks.iter().filter_map(|track| track.session_slots.get(&scene))
                .any(|clip| self.session_uncompiled_clips.contains(&clip.id))
        {
            self.status = "pause and play to launch the updated scene".into();
            return;
        }
        if self.session_performance.is_some() {
            self.queue_performance_scene(Some(scene), None);
            return;
        }
        let retempo = self.scene_retempo(scene);
        let targets: Vec<_> = self
            .project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Midi | TrackKind::Audio))
            .map(|t| (t.id, t.session_slots.get(&scene).map(|c| c.id)))
            .collect();
        // The scene is the performance's new anchor: scene follow counts from
        // the frame it starts on.
        self.session_scene = Some((scene, if retempo { 0 } else { self.playhead_frame }));
        if let Some(&id) = self.scene_ids().iter().find(|&&id| id == scene) {
            let row = self
                .scene_ids()
                .iter()
                .position(|&scene| scene == id)
                .unwrap_or(0);
            self.session_slot = Some((
                self.session_slot.map_or_else(
                    || {
                        self.project
                            .tracks
                            .iter()
                            .find(|t| matches!(t.kind, TrackKind::Midi | TrackKind::Audio))
                            .map_or(0, |t| t.id)
                    },
                    |(track, _)| track,
                ),
                id,
            ));
            self.status = format!("scene {:02}", row + 1);
        }
        if retempo {
            // The rebuild restarted playback at frame 0: launch on the same
            // frame so the scene and its tempo share one boundary.
            self.session_targets_at(&targets, 0);
        } else {
            self.session_targets(&targets);
        }
    }

    fn session_stop_track(&mut self, track: u64) {
        // With no engine attached the UI's own map is the only truth.
        if self.playing && self.playback_view == View::Session && self.driver.is_some() {
            self.session_targets(&[(track, None)]);
        } else {
            self.session_active.remove(&track);
        }
    }

    /// Dropping an audio or MIDI file on a Session slot targets that slot.
    /// Device drops continue to target the track, as on the header.
    fn apply_session_library_drop(&mut self, track_id: u64, scene: Option<u64>, item: LibraryItem) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        let kind = self.project.tracks.iter().find(|track| track.id == track_id).map(|track| track.kind);
        if let Some(scene) = scene && kind == Some(TrackKind::Audio) {
            let sample = match &item {
                LibraryItem::Sample(path) | LibraryItem::FactorySample(_, _, path) => Some(path.clone()),
                _ => None,
            };
            if let Some(path) = sample {
                if self.project.tracks.iter().find(|track| track.id == track_id)
                    .is_some_and(|track| track.session_slots.contains_key(&scene)) {
                    self.status = "drop audio on an empty session slot".into();
                    return;
                }
                self.import_audio_cell(track_id, Some(scene), path);
                if let LibraryItem::FactorySample(pack, rel, _) = item
                    && let Some(asset) = self.factory.library.as_ref().and_then(|l| l.pack(&pack))
                        .and_then(|p| p.assets.iter().find(|a| a.path == rel)).map(|a| a.id.clone()) {
                    self.factory.remember(&asset);
                }
                return;
            }
        }
        if let Some(scene) = scene && kind == Some(TrackKind::Midi)
            && let LibraryItem::Midi(path) = &item {
            self.import_midi_file_to_scene(path, Some(track_id), Some(scene));
            return;
        }
        self.apply_library_drop(Some(track_id), item);
    }

    /// Launch behaviour of the focused clip and tempo/meter/follow of its
    /// scene: the controls behind the slot indicators.
    fn session_launch_controls(&mut self, ui: &mut egui::Ui) {
        let Some((track_id, scene)) = self.session_slot else {
            return;
        };
        let scenes = self.scene_ids();
        let scene_row = scenes.iter().position(|&id| id == scene).unwrap_or(0);
        let clip_id = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.session_slots.get(&scene))
            .map(|clip| clip.id);
        let saved = clip_id
            .and_then(|clip| self.project.session.as_ref().and_then(|s| s.launch(clip)));
        let mut mode = saved.map_or(LaunchMode::Trigger, |launch| launch.mode);
        let mut repeat = saved.map_or(RepeatRate::Quarter, |launch| launch.repeat);
        let mut quantize = saved.map_or(LaunchQuantize::Global, |launch| launch.quantize);
        let mut legato = saved.is_some_and(|launch| launch.legato);
        let mut follow_on = saved.is_some_and(|launch| launch.follow.is_some());
        let follow = saved.and_then(|launch| launch.follow).unwrap_or_default();
        let mut follow_bars = follow.bars().unwrap_or(4);
        let mut follow_linked = follow.bars().is_none();
        let mut chance = follow.chance;
        let mut step_a = follow.a;
        let mut step_b = follow.b;
        let scene_saved = self
            .project
            .session
            .as_ref()
            .and_then(|session| session.scene_setting(scene));
        let mut tempo = scene_saved.and_then(|setting| setting.tempo);
        let mut meter = scene_saved.and_then(|setting| setting.time_signature);
        let scene_follow = scene_saved.and_then(|setting| setting.follow);
        let mut scene_follow_on = scene_follow.is_some();
        let scene_follow_now = scene_follow.unwrap_or_default();
        let mut scene_bars = scene_follow_now.bars().unwrap_or(4);
        let mut scene_chance = scene_follow_now.chance;
        let mut scene_a = scene_follow_now.a;
        let mut scene_b = scene_follow_now.b;
        let mut changed = false;

        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!("LAUNCH · SCENE {:02}", scene_row + 1))
                    .font(eg_mono(9.0))
                    .color(EG_ASH),
            )
            .help(
                "LAUNCH CONTROLS",
                "the focused slot's launch mode, quantize and follow action, and its scene's tempo and meter.",
            );
            if clip_id.is_some() {
                egui::ComboBox::from_id_salt("clip-launch-mode")
                    .width(84.0)
                    .selected_text(mode.label())
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for choice in LaunchMode::ALL {
                            changed |= ui
                                .selectable_value(&mut mode, choice, choice.label())
                                .changed();
                        }
                    })
                    .response
                    .help("LAUNCH MODE", "trigger starts and loops, gate plays while held, toggle stops on a second press, repeat restarts on its rate.");
                if mode == LaunchMode::Repeat {
                    egui::ComboBox::from_id_salt("clip-launch-repeat")
                        .width(64.0)
                        .selected_text(repeat.label())
                        .show_ui(ui, |ui| { eg_menu_body(ui);
                            for choice in RepeatRate::ALL {
                                changed |=
                                    ui.selectable_value(&mut repeat, choice, choice.label()).changed();
                            }
                        })
                        .response
                        .help("REPEAT RATE", "restart interval of a repeat clip.");
                }
                egui::ComboBox::from_id_salt("clip-launch-quantize")
                    .width(72.0)
                    .selected_text(quantize.label())
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for choice in LaunchQuantize::ALL {
                            changed |= ui
                                .selectable_value(&mut quantize, choice, choice.label())
                                .changed();
                        }
                    })
                    .response
                    .help("QUANTIZE", "this clip's launch step overrides the session grid.");
                changed |= ui
                    .checkbox(&mut legato, eg_legend("LEGATO"))
                    .on_hover_text("start at the play position of the clip that was playing.")
                    .changed();
                changed |= ui
                    .checkbox(&mut follow_on, eg_legend("FOLLOW"))
                    .on_hover_text("take an action after a number of bars, or after one clip pass.")
                    .changed();
                if follow_on {
                    changed |= ui
                        .checkbox(&mut follow_linked, eg_legend("LINKED"))
                        .on_hover_text("act after one pass of this clip instead of after n bars.")
                        .changed();
                    if !follow_linked {
                        changed |= ui
                            .add(egui::DragValue::new(&mut follow_bars).range(1..=1024).suffix(" bars"))
                            .changed();
                    }
                    changed |= ui
                        .add(egui::DragValue::new(&mut chance).range(0..=100).suffix("% A"))
                        .on_hover_text("chance of action a; the rest takes b.")
                        .changed();
                    changed |= follow_step_combo(ui, "clip-follow-a", &mut step_a, &scenes);
                    changed |= follow_step_combo(ui, "clip-follow-b", &mut step_b, &scenes);
                }
            }
            ui.separator();
            let tempo_label = tempo.map_or_else(|| "TEMPO".to_string(), |t| format!("{:.1}", t.bpm()));
            let mut tempo_on = tempo.is_some();
            changed |= ui
                .checkbox(&mut tempo_on, tempo_label)
                .on_hover_text("apply this tempo when the scene is launched.")
                .changed();
            if tempo_on {
                let mut bpm = tempo.map_or(120.0, |t| t.bpm());
                if ui
                    .add(egui::DragValue::new(&mut bpm).range(20.0..=999.0).suffix(" BPM"))
                    .changed()
                    || tempo.is_none()
                {
                    tempo = daw_core::Tempo::from_bpm(bpm).ok();
                    changed = true;
                }
            } else if !tempo_on && tempo.is_some() {
                tempo = None;
            }
            let meter_label = meter.map_or_else(|| "METER".to_string(), |m| format!("{}/{}", m.numerator, m.denominator));
            let mut meter_on = meter.is_some();
            changed |= ui
                .checkbox(&mut meter_on, meter_label)
                .on_hover_text("apply this meter from the scene's launch bar.")
                .changed();
            if meter_on {
                let current = meter.unwrap_or_default();
                egui::ComboBox::from_id_salt("scene-meter")
                    .width(52.0)
                    .selected_text(format!("{}/{}", current.numerator, current.denominator))
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for (numerator, denominator) in [(4_u8, 4_u8), (3, 4), (2, 4), (5, 4), (6, 8), (7, 8), (12, 8)] {
                            let signature = daw_core::TimeSignature { numerator, denominator };
                            if ui.selectable_value(&mut meter, Some(signature), format!("{numerator}/{denominator}")).changed() {
                                changed = true;
                            }
                        }
                    });
            } else if !meter_on && meter.is_some() {
                meter = None;
            }
            changed |= ui
                .checkbox(&mut scene_follow_on, eg_legend("SCENE FOLLOW"))
                .on_hover_text("take an action after this scene has played.")
                .changed();
            if scene_follow_on {
                changed |= ui
                    .add(egui::DragValue::new(&mut scene_bars).range(1..=1024).suffix(" bars"))
                    .changed();
                changed |= ui
                    .add(egui::DragValue::new(&mut scene_chance).range(0..=100).suffix("% A"))
                    .changed();
                changed |= follow_step_combo(ui, "scene-follow-a", &mut scene_a, &scenes);
                changed |= follow_step_combo(ui, "scene-follow-b", &mut scene_b, &scenes);
            }
        });

        if clip_id.is_some() && (mode != saved.map_or(LaunchMode::Trigger, |launch| launch.mode)
            || repeat != saved.map_or(RepeatRate::Quarter, |launch| launch.repeat)
            || quantize != saved.map_or(LaunchQuantize::Global, |launch| launch.quantize)
            || legato != saved.is_some_and(|launch| launch.legato)
            || follow_on != saved.is_some_and(|launch| launch.follow.is_some()))
        {
            changed = true;
        }
        if !changed {
            return;
        }
        if let Some(clip_id) = clip_id {
            let layout = self.project.session.as_mut().unwrap();
            let launch = layout.launch_mut(clip_id);
            launch.mode = mode;
            launch.repeat = repeat;
            launch.quantize = quantize;
            launch.legato = legato;
            launch.follow = follow_on.then(|| FollowAction {
                after: if follow_linked {
                    FollowAfter::Linked
                } else {
                    FollowAfter::Bars(follow_bars.max(1))
                },
                chance: chance.min(100),
                a: step_a,
                b: step_b,
            });
            layout.prune_launch(clip_id);
        }
        {
            let layout = self.project.session.as_mut().unwrap();
            let setting = layout.scene_setting_mut(scene);
            setting.tempo = tempo;
            setting.time_signature = meter;
            setting.follow = scene_follow_on.then(|| FollowAction {
                after: FollowAfter::Bars(scene_bars.max(1)),
                chance: scene_chance.min(100),
                a: scene_a,
                b: scene_b,
            });
            layout.prune_scene_setting(scene);
        }
        self.dirty = true;
        self.restart_for_edit();
    }

    fn studio_session(&mut self, ui: &mut egui::Ui) {
        let mut launch_scene = None;
        let mut launch_clip = None;
        let mut stop_track = None;
        let mut select = None;
        let mut changed_tracks = Vec::new();
        let mut automation_changes: Vec<(u64, AutomationTarget, f32)> = Vec::new();
        let mut solo_click = None;
        let mut stop_all = false;
        let mut append_midi = None;
        let mut append_audio = None;
        let mut arm_track = None;
        let mut monitor_track = None;
        let mut record_slot = None;
        let mut track_action = None;
        let input_devices = self.input_devices_snapshot();
        let tap_sources = input_tap_sources(&self.project);
        let input_editable = self.recorder.is_none();
        let mut input_pick: Option<(u64, InputChoice)> = None;
        let mut clip_action = None;
        let mut library_drop: Option<(u64, Option<u64>, LibraryItem)> = None;
        let groups = group_menu_entries(&self.project);
        let can_paste = self.channel_clipboard.is_some();
        let mut header_click = None;
        let mut open_channel = None;
        let mut focus_slot: Option<(u64, u64)> = None;

        self.session_keys(ui);
        if self.session_record_target.is_some() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.cancel_session_take();
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("LAUNCH GRID").font(eg_mono(9.0)).color(EG_ASH))
                .help("LAUNCH GRID", "launched clips wait for the next grid step.");
            let layout = self.project.session.as_mut().unwrap();
            let before = layout.quantization;
            egui::ComboBox::from_id_salt("launch_grid").selected_text(before.label().to_lowercase()).show_ui(ui, |ui| { eg_menu_body(ui);
                for grid in LaunchGrid::ALL {
                    ui.selectable_value(&mut layout.quantization, grid, grid.label().to_lowercase());
                }
            }).response.help("LAUNCH GRID", "launched clips wait for this step; a clip may override it.");
            self.dirty |= before != layout.quantization;
            if ui.add_enabled(layout.scenes.len() < MAX_SCENES, egui::Button::new(eg_legend("+ SCENE")))
                .help("ADD SCENE", "add a row of clip slots.").clicked() {
                let id = (1..=u64::MAX).find(|id| !layout.scenes.contains(id)).unwrap();
                layout.scenes.push(id);
                self.dirty = true;
            }
            if ui.button(eg_legend("CANCEL QUEUED")).help("CANCEL QUEUED", "cancel launches that are still waiting.").clicked() {
                let mut launch = SessionLaunch::new(1);
                launch.tracks.fill(TrackLaunch::Cancel);
                self.submit_session_launch(launch);
            }
            if ui.button(eg_legend("STOP ALL")).help("STOP ALL", "stop every playing clip.").clicked() { stop_all = true; }
            ui.add_enabled_ui(self.session_record_target.is_none(), |ui| {
                let label = |bars: Option<u8>| bars.map_or_else(|| "free".into(), |bars| format!("{bars} bar{}", if bars == 1 { "" } else { "s" }));
                egui::ComboBox::from_id_salt("session-record-length")
                    .selected_text(label(self.session_record_bars))
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for bars in [None, Some(1), Some(2), Some(4), Some(8)] {
                            ui.selectable_value(&mut self.session_record_bars, bars, label(bars));
                        }
                    })
                    .response.help("slot length", "choose how many bars to record into a slot.");
                if ui.add(egui::Button::new("overdub").selected(self.midi_overdub))
                    .help("overdub", "add notes to an armed midi slot while it loops.").clicked() {
                    self.midi_overdub = !self.midi_overdub;
                }
            });
        });
        self.session_launch_controls(ui);
        ui.add_space(4.0);

        let scene_w = 114.0;
        let count = self.project.tracks.len().max(1) as f32;
        // Fill the available stage with real tracks, without stretching narrow
        // screens beyond usable control sizes. Overflow remains scrollable.
        let track_w = ((ui.available_width() - scene_w - 6.0) / count).clamp(192.0, 410.0);
        let input_meter = self.visible_input_meter();
        let takes = self.recording_track_displays();
        let has_audio_tracks = self.project.tracks.iter().any(|track| track.kind == TrackKind::Audio);
        let header_h = 88.0 + if has_audio_tracks { 20.0 } else { 0.0 }
            + if !takes.is_empty() { 22.0 } else { 0.0 };
        let row_h = 65.0;
        let scene_ids = &self.project.session.as_ref().unwrap().scenes;
        let tempo_map = &self.project.tempo_map;
        let sample_rate = self.sample_rate;
        let scenes = scene_ids.len();
        let width = (scene_w + self.project.tracks.len() as f32 * track_w).max(420.0);
        let height = header_h + scenes as f32 * row_h + 66.0;
        let playhead = self.playhead_frame;
        let playing = self.playing && self.playback_view == View::Session;
        let selected_track = self.selected_track;
        let selected_clip = self.selected_clip;
        let recording_slot = self.session_record_target.map(|slot| (slot.track, slot.scene));
        let recording_waiting = self.waiting_for_record_start();
        let uncompiled_clips = &self.session_uncompiled_clips;
        let focused_slot = self.session_slot;
        let active = &self.session_active;
        let meters = &self.session_meters;
        let track_meters = self.track_meters.clone();
        let master_meter = self.master_meter_mono();

        egui::ScrollArea::both()
            .id_salt("slate_session_surface")
            .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR |
                egui::scroll_area::ScrollSource::MOUSE_WHEEL)
            .auto_shrink([false, false]).show(ui, |ui| {
                let (rect, background_response) = ui.allocate_exact_size(
                    Vec2::new(width, height), Sense::click());
                background_response.context_menu(|ui| empty_track_context_menu(
                    ui, &mut track_action));
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, EG_VOID);
                eg_label(&painter, rect.min + Vec2::new(15.0, 16.0),
                    egui::Align2::LEFT_TOP, "SCENES", EG_ASH);

                for (track_idx, track) in self.project.tracks.iter_mut().enumerate() {
                    let x = rect.left() + scene_w + track_idx as f32 * track_w;
                    let header = Rect::from_min_size(
                        Pos2::new(x + 3.0, rect.top() + 4.0),
                        Vec2::new(track_w - 6.0, header_h - 8.0));
                    let color = eg_track_color_of(track, track_idx);
                    let is_selected_track = selected_track == Some(track.id);
                    painter.rect_filled(header, 3.0, EG_CARBON);
                    if is_selected_track {
                        eg_selected_header(&painter, header);
                    }
                    painter.rect_stroke(header, 3.0, Stroke::new(1.0_f32,
                        if is_selected_track { EG_EMBER } else { EG_LINE }),
                        egui::StrokeKind::Inside);
                    painter.rect_filled(Rect::from_min_size(header.min,
                        Vec2::new(header.width(), 3.0)),
                        egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 },
                        if track.muted { EG_SMOKE } else { color });
                    let name = if track.group_id.is_some() { format!("· {}", track.name) }
                        else { track.name.clone() };
                    let header_response = ui.interact(
                        Rect::from_min_size(header.min, Vec2::new(track_w - 10.0, 26.0)),
                        egui::Id::new(("session_track_header", track.id)), Sense::click())
                        .help("TRACK", "click selects, double-click opens its channel. drag library items here; right-click for track actions.");
                    if header_response.clicked() { header_click = Some(track.id); }
                    if header_response.double_clicked() { open_channel = Some(track.id); }
                    let id = track.id;
                    let kind = track.kind;
                    note_file_drop_zone(ui, header, Some(id), None);
                    if let Some(item) = library_drop_on(ui, header, Some(kind)) {
                        library_drop = Some((id, None, item));
                    }
                    let parent = track.group_id;
                    header_response.context_menu(|ui| track_context_menu(
                        ui, id, kind, parent, &groups, can_paste, &mut track_action));
                    let name = egui::WidgetText::from(egui::RichText::new(name).font(eg_display(13.5)));
                    let name = name.into_galley(ui, Some(egui::TextWrapMode::Truncate),
                        header.width() - 24.0, eg_display(13.5));
                    painter.galley(header.min + Vec2::new(12.0, 10.0), name,
                        if is_selected_track { EG_EMBER } else { EG_BONE });
                    painter.text(header.min + Vec2::new(12.0, 30.0),
                        egui::Align2::LEFT_TOP,
                        format!("{:02} {}", track_idx + 1, match track.kind {
                            TrackKind::Midi => "MIDI", TrackKind::Group => "GROUP BUS",
                            TrackKind::Return => "RETURN", _ => "AUDIO",
                        }),
                        eg_mono(9.0), if is_selected_track { EG_EMBER } else { EG_ASH });
                    eg_segment_meter(&painter, Rect::from_min_size(
                        header.min + Vec2::new(12.0, 45.0), Vec2::new(track_w - 65.0, 4.0)),
                        track_meters.get(&track.id).copied().unwrap_or_default(), 24, false);
                    let track_id = track.id;
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(track_w - 87.0, 25.0), Vec2::new(24.0, 22.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-mute", track_id),
                            Vec2::new(24.0, 22.0), "M", track.muted, EgKeyStyle::Toggle))
                        .help("MUTE", "silence this track.").clicked() {
                        if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                            self.status = "end arrangement recording before changing mute on a routed drum mix".into();
                        } else {
                            track.muted = !track.muted;
                        }
                        changed_tracks.push(track.id);
                    }
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(track_w - 60.0, 25.0), Vec2::new(24.0, 22.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-solo", track_id),
                            Vec2::new(24.0, 22.0), "S", track.solo, EgKeyStyle::Toggle))
                        .help("SOLO", "solo this channel. ctrl-click adds or removes it from the solo set.").clicked() {
                        solo_click = Some((track.id, ui.input(|input| input.modifiers.ctrl)));
                        changed_tracks.push(track.id);
                    }
                    if matches!(track.kind, TrackKind::Midi | TrackKind::Audio) && ui.put(
                        Rect::from_min_size(header.min + Vec2::new(track_w - 33.0, 25.0), Vec2::new(24.0, 22.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-arm", track_id), Vec2::new(24.0, 22.0),
                            "●", track.armed, if track.armed { EgKeyStyle::Record } else { EgKeyStyle::Toggle }),
                    ).help("arm", "arm this track so its slots can record. mon is the switch for hearing its input.").clicked() {
                        arm_track = Some(track.id);
                    }
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(12.0, 53.0),
                        Vec2::new(track_w - 65.0, 19.0)),
                        |ui: &mut egui::Ui| eg_fader(ui, &mut track.volume, 1.5, 1.0,
                            Vec2::new(track_w - 65.0, 19.0), false, EG_EMBER))
                        .help("VOLUME", format!("track level, now {:.0}%. 100% is unity gain. drag, wheel, or double-click for unity.", track.volume * 100.0))
                        .changed() {
                        changed_tracks.push(track.id);
                        automation_changes.push((track.id, AutomationTarget::Volume, track.volume));
                    }
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(track_w - 40.0, 53.0),
                        Vec2::new(29.0, 19.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-stop", track_id),
                            Vec2::new(29.0, 19.0), "■", false, EgKeyStyle::Primary))
                        .help("STOP TRACK", "stop the clip playing on this track.").clicked() {
                        stop_track = Some(track.id);
                    }
                    if track.kind == TrackKind::Audio {
                        let mut view = TrackInputView::of(track);
                        if let Some(&channels) = self.session_input_channels.get(&track.id) {
                            view.channels = channels;
                        }
                        ui.put(Rect::from_min_size(
                            header.min + Vec2::new(track_w - 124.0, 25.0), Vec2::new(33.0, 22.0)),
                            |ui: &mut egui::Ui| {
                                if let Some(choice) = input_dropdown(ui, ("session-input", track_id),
                                    &view, input_devices.as_ref(), &tap_sources, input_editable) {
                                    input_pick = Some((track_id, choice));
                                }
                                ui.allocate_response(Vec2::ZERO, Sense::hover())
                            });
                        let active_take = takes.iter().find(|take| take.track_id == track.id);
                        let meter_rect = Rect::from_min_size(header.min + Vec2::new(12.0, 77.0),
                            Vec2::new(header.width() - 64.0, 17.0));
                        let monitor_rect = Rect::from_min_size(
                            Pos2::new(meter_rect.right() + 4.0, meter_rect.top()), Vec2::new(36.0, 17.0));
                        let on = self.input_monitors.live(track);
                        if ui.scope_builder(egui::UiBuilder::new().max_rect(monitor_rect), |ui| {
                            input_monitor_key(ui, "session-monitor", track, on, monitor_rect.size())
                        }).inner {
                            monitor_track = Some(track_id);
                        }
                        paint_input_meter(ui, meter_rect, track.id, input_meter.as_ref(),
                            active_take.map(|take| take.elapsed.as_str()));
                        if let Some(take) = active_take {
                            let visible_frames = take.frames.max(10 * u64::from(self.sample_rate));
                            let pixels_per_frame = meter_rect.width() / visible_frames as f32;
                            let preview = Rect::from_min_size(
                                Pos2::new(meter_rect.left(), meter_rect.bottom() + 6.0),
                                Vec2::new((take.frames as f32 * pixels_per_frame).max(2.0), 17.0),
                            );
                            painter.rect_filled(preview, 3.0, RECORDING_FILL);
                            paint_recording_waveform(&painter, preview, take, pixels_per_frame);
                        }
                    }
                }

                for (scene, &scene_id) in scene_ids.iter().enumerate() {
                    let y = rect.top() + header_h + scene as f32 * row_h;
                    let scene_header = Rect::from_min_size(
                        Pos2::new(rect.left(), y),
                        Vec2::new(scene_w, row_h));
                    painter.rect_filled(scene_header, 0.0, EG_CARBON);
                    painter.line_segment([scene_header.left_bottom(), scene_header.right_bottom()],
                        Stroke::new(1.0_f32, EG_LINE2));
                    painter.text(scene_header.min + Vec2::new(12.0, 10.0),
                        egui::Align2::LEFT_TOP, format!("SCENE {:02}", scene + 1),
                        eg_mono(10.0), EG_BONE);
                    if ui.put(Rect::from_min_size(
                        scene_header.min + Vec2::new(12.0, 29.0),
                        Vec2::new(91.0, 27.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("scene-launch", scene_id),
                            Vec2::new(91.0, 27.0), "LAUNCH", false, EgKeyStyle::Toggle))
                        .help("LAUNCH SCENE", "launch every clip in this row together.")
                        .clicked() { launch_scene = Some(scene_id); }

                    for (track_idx, track) in self.project.tracks.iter().enumerate() {
                        let x = rect.left() + scene_w + track_idx as f32 * track_w + 4.0;
                        let slot = Rect::from_min_size(Pos2::new(x, y + 4.0),
                            Vec2::new(track_w - 8.0, row_h - 8.0));
                        let lane_response = ui.interact(slot,
                            egui::Id::new(("session_lane", scene, track.id)), Sense::click());
                        if lane_response.clicked() {
                            focus_slot = Some((track.id, scene_id));
                        }
                        let id = track.id;
                        let slot_id = (id, scene_id);
                        let taking = recording_slot == Some(slot_id);
                        let empty = !track.session_slots.contains_key(&scene_id);
                        let can_record = taking || (recording_slot.is_none() && track.armed &&
                            (empty || track.kind == TrackKind::Midi && self.midi_overdub));
                        help_at(ui, slot, "CLIP SLOT", "drop audio or midi onto an empty slot, or drag a device onto the track. right-click for track actions.");
                        lane_response.context_menu(|ui| track_context_menu(
                            ui, id, track.kind, track.group_id, &groups, can_paste, &mut track_action));
                        if !matches!(track.kind, TrackKind::Midi | TrackKind::Audio) {
                            painter.rect_filled(slot, 2.0, EG_CARBON);
                            eg_hatch(&painter, slot, 7.0, Color32::from_white_alpha(10));
                            painter.text(slot.center(), egui::Align2::CENTER_CENTER,
                                "GROUP BUS", eg_mono(9.0), EG_SMOKE);
                        } else if let Some(clip) = track.session_slots.get(&scene_id) {
                            let is_active = active.get(&track.id) == Some(&clip.id);
                            let (_, is_queued, _) = meters.get(&clip.id).map_or((false, false, 0), |m| m.state());
                            let is_selected = selected_clip == Some(clip.id);
                            let tone = if track.muted { EG_SMOKE }
                                else if is_active { EG_EMBER }
                                else { eg_track_color_of(track, track_idx) };
                            painter.rect_filled(slot, 2.0,
                                if is_active { EG_EMBER_LO } else { EG_CARBON });
                            painter.rect_filled(Rect::from_min_size(slot.min,
                                Vec2::new(slot.width(), 14.0)),
                                egui::CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, tone);
                            painter.rect_stroke(slot, 2.0,
                                Stroke::new(1.0_f32, if is_active { EG_EMBER } else { EG_LINE2 }),
                                egui::StrokeKind::Inside);
                            if is_selected {
                                eg_crop_marks(&painter, slot, EG_EMBER);
                            }
                            if focused_slot == Some((track.id, scene_id)) {
                                painter.rect_stroke(slot, 2.0,
                                    Stroke::new(2.0_f32, EG_EMBER_HI),
                                    egui::StrokeKind::Inside);
                            }
                            let launch = self
                                .project
                                .session
                                .as_ref()
                                .and_then(|session| session.launch(clip.id));
                            let mut tag = String::new();
                            if let Some(launch) = launch {
                                if launch.mode != LaunchMode::Trigger {
                                    tag.push_str(&launch.mode.label().to_uppercase());
                                }
                                if launch.legato {
                                    tag.push_str(" LEG");
                                }
                                if launch.follow.is_some() {
                                    tag.push_str(" F");
                                }
                            }
                            if !tag.is_empty() {
                                painter.text(Pos2::new(slot.right() - 4.0, slot.top() + 7.0),
                                    egui::Align2::RIGHT_CENTER, tag.trim(), eg_mono(8.0),
                                    EG_VOID);
                            }
                            let title = match &clip.kind {
                                ClipKind::Midi(_) => track.name.clone(),
                                ClipKind::Audio(audio) => audio.source.file_stem()
                                    .unwrap_or_default().to_string_lossy().to_string(),
                            };
                            let label = if title.chars().count() > 15 {
                                format!("{}…", title.chars().take(14).collect::<String>())
                            } else { title };
                            painter.text(slot.min + Vec2::new(6.0, 7.5),
                                egui::Align2::LEFT_CENTER, label.to_uppercase(),
                                eg_mono(9.5), EG_VOID);
                            // Session clips never run the warp voice; say so on the clip.
                            if matches!(&clip.kind, ClipKind::Audio(audio) if audio.warp_requested()) {
                                painter.with_clip_rect(slot).text(
                                    slot.left_bottom() + Vec2::new(6.0, -6.0),
                                    egui::Align2::LEFT_BOTTOM,
                                    "warp not available for this clip",
                                    eg_mono(7.5), EG_EMBER);
                            }
                            let status = if taking && recording_waiting { "waiting" }
                                else if taking { "recording" }
                                else if uncompiled_clips.contains(&clip.id) { "pause to update" }
                                else if is_queued && is_active { "STOPPING" } else if is_queued { "QUEUED" }
                                else if is_active && playing { "LOOPING" }
                                else if is_active { "ARMED" } else { "READY" };
                            let status_pos = slot.min + Vec2::new(12.0, 30.0);
                            eg_led(&painter, status_pos, taking || is_active || is_queued,
                                if taking { EG_REC } else if is_queued { EG_AMBER } else { EG_EMBER });
                            painter.text(status_pos + Vec2::new(9.0, 0.0),
                                egui::Align2::LEFT_CENTER, status, eg_mono(9.0),
                                if taking { EG_REC } else if is_active { EG_EMBER_HI } else if is_queued { EG_AMBER } else { EG_ASH });
                            if is_active && playing {
                                let progress = meters.get(&clip.id).map_or(0.0, |m| m.progress(playhead));
                                let y = slot.bottom() - 5.0;
                                eg_glow_line(&painter, [Pos2::new(slot.left() + 6.0, y),
                                    Pos2::new(slot.left() + 6.0 + (slot.width() - 12.0) * progress, y)],
                                    2.0, EG_EMBER);
                                let key = Rect::from_min_size(
                                    Pos2::new(slot.right() - 39.0, slot.top() + 18.0),
                                    Vec2::new(32.0, 30.0));
                                eg_progress_ring(&painter, key.center(), 11.0, progress, tone);
                            }
                            if let ClipKind::Audio(audio) = &clip.kind {
                                if let Some(media) = self.media.get(&audio.source) {
                                    let left = slot.left() + 6.0;
                                    let right = slot.right() - 47.0;
                                    let frames = tempo_map.sample_frame_at(clip.duration, sample_rate).unwrap_or(1).max(1);
                                    let frames_per_pixel = frames as f64 / f64::from((right - left).max(1.0));
                                    let baseline = slot.top() + 43.0;
                                    for (x, amp) in clip_waveform_columns(media, audio, left..right, left, frames_per_pixel, frames) {
                                        let height = (amp * audio.gain).min(1.0) * 5.0;
                                        painter.line_segment([Pos2::new(x, baseline - height), Pos2::new(x, baseline + height)],
                                            Stroke::new(1.0_f32, tone));
                                    }
                                } else {
                                    missing_media_body(&painter, slot, slot.top() + 16.0);
                                }
                            }
                            let clip_response = ui.interact(slot,
                                egui::Id::new(("session_select", clip.id)), Sense::click())
                                .help("CLIP", format!("{}. click to edit and launch with the keyboard, right-click for actions.", status));
                            if clip_response.clicked() {
                                select = Some((track.id, clip.id, scene_id));
                            }
                            let id = track.id;
                            clip_response.context_menu(|ui| clip_context_menu(
                                ui, ClipMenuTarget { track: id, clip: clip.id, kind: track.kind,
                                    parent: track.group_id, can_split: false,
                                    can_paste_channel: can_paste,
                                    audio_reversed: audio_reversed(&clip.kind),
                                    color: clip.color,
                                    crossfade_curve: match &clip.kind {
                                        ClipKind::Audio(audio) => Some(audio.crossfade_curve),
                                        ClipKind::Midi(_) => None,
                                    } }, &groups,
                                &mut track_action, &mut clip_action));
                            if ui.put(Rect::from_min_size(Pos2::new(slot.right() - 39.0,
                                slot.top() + 18.0), Vec2::new(32.0, 30.0)),
                                |ui: &mut egui::Ui| eg_key(ui, ("clip-launch", clip.id),
                                    Vec2::new(32.0, 30.0), "▶", is_active, EgKeyStyle::Primary))
                                .help("LAUNCH CLIP", "start this clip on the next launch-grid step.")
                                .clicked() {
                                launch_clip = Some((track.id, clip.id));
                            }
                        } else {
                            if focused_slot == Some((track.id, scene_id)) {
                                painter.rect_stroke(slot, 2.0,
                                    Stroke::new(2.0_f32, EG_EMBER_HI),
                                    egui::StrokeKind::Inside);
                            }
                            painter.rect_stroke(slot, 2.0,
                                Stroke::new(1.0_f32, EG_LINE2), egui::StrokeKind::Inside);
                            if taking {
                                eg_label(&painter, slot.min + Vec2::new(12.0, 30.0), egui::Align2::LEFT_CENTER,
                                    if recording_waiting { "waiting" } else { "recording" }, EG_REC);
                            } else {
                                let title = if track.kind == TrackKind::Midi {
                                    "+ NEW MIDI CLIP"
                                } else {
                                    "+ IMPORT AUDIO"
                                };
                                if ui.put(Rect::from_min_size(
                                    Pos2::new(slot.left() + 9.0, slot.top() + 12.0),
                                    Vec2::new(slot.width() - if can_record { 52.0 } else { 18.0 }, 30.0)),
                                    egui::Button::new(eg_legend(title)).small())
                                    .help(if track.kind == TrackKind::Midi { "NEW CLIP" } else { "IMPORT" },
                                        if track.kind == TrackKind::Midi { "make an empty midi clip in this slot." }
                                        else { "import an audio file into this slot." }).clicked() {
                                    if track.kind == TrackKind::Midi {
                                        append_midi = Some((track.id, scene_id));
                                    } else {
                                        append_audio = Some((track.id, scene_id));
                                    }
                                }
                            }
                        }
                        if can_record {
                            let x = slot.right() - if empty { 39.0 } else { 74.0 };
                            let label = if taking { "■" } else { "●" };
                            let help = if !taking { "record into this slot." }
                                else if recording_waiting { "cancel the queued take." }
                                else { "finish the take. esc cancels it." };
                            if ui.put(
                                Rect::from_min_size(Pos2::new(x, slot.top() + 18.0), Vec2::new(32.0, 30.0)),
                                |ui: &mut egui::Ui| eg_key(ui, ("slot-record", slot_id), Vec2::new(32.0, 30.0),
                                    label, taking, EgKeyStyle::Record),
                            ).help("record", help).clicked() {
                                record_slot = Some(slot_id);
                            }
                        }
                        note_file_drop_zone(ui, slot, Some(track.id), Some(scene_id));
                        // Keep the drop outline above the slot fill and controls.
                        if let Some(item) = library_drop_on_target(ui, slot, Some(track.kind),
                            !track.session_slots.contains_key(&scene_id)) {
                            library_drop = Some((track.id, Some(scene_id), item));
                        }
                    }
                }
                let bottom = rect.top() + header_h + scenes as f32 * row_h;
                let master_rect = Rect::from_min_size(Pos2::new(rect.left() + 3.0, bottom + 5.0),
                    Vec2::new(scene_w - 6.0, 53.0));
                painter.rect_filled(master_rect, 3.0, EG_CARBON);
                painter.rect_filled(Rect::from_min_size(master_rect.min,
                    Vec2::new(3.0, master_rect.height())), 0.0, EG_EMBER);
                painter.text(master_rect.min + Vec2::new(11.0, 9.0),
                    egui::Align2::LEFT_TOP, "MASTER", eg_display(12.0), EG_PHOSPHOR);
                painter.text(master_rect.min + Vec2::new(11.0, 27.0),
                    egui::Align2::LEFT_TOP, "STEREO", eg_mono(8.5), EG_ASH);
                eg_segment_meter(&painter, Rect::from_min_size(
                    master_rect.min + Vec2::new(11.0, 42.0), Vec2::new(scene_w - 28.0, 4.0)),
                    master_meter, 16, false);
            });
        if let Some((track, clip, scene)) = select {
            self.selected_track = Some(track);
            self.selected_clip = Some(clip);
            self.session_slot = Some((track, scene));
            self.detail = Detail::Clip;
            self.edit_focus = EditFocus::Clips;
        }
        if let Some((track, scene)) = focus_slot {
            self.session_slot = Some((track, scene));
            self.selected_track = Some(track);
        }
        if let Some(id) = header_click {
            self.selected_track = Some(id);
            self.edit_focus = EditFocus::Channel;
        }
        if let Some(id) = open_channel { self.open_channel(id); }
        if let Some((id, additive)) = solo_click {
            if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                self.status = "end arrangement recording before changing solo on a routed drum mix".into();
            } else {
                self.project.toggle_track_solo(id, additive);
            }
        }
        for (track, target, value) in automation_changes.drain(..) {
            self.automation_knob_change(track, target, value);
        }
        if !changed_tracks.is_empty() { self.volume_changed(changed_tracks[0]); }
        if stop_all {
            if playing {
                let mut launch = SessionLaunch::new(self.grid_ticks());
                launch.tracks.fill(TrackLaunch::Stop);
                self.submit_session_launch(launch);
            } else { self.session_active.clear(); }
        }
        if let Some(track) = stop_track { self.session_stop_track(track); }
        if let Some(scene) = launch_scene { self.session_launch_scene(scene); }
        if let Some((track, clip)) = launch_clip { self.session_launch_clip(track, clip); }
        if let Some((track, scene)) = append_midi { self.session_append_midi(track, scene); }
        if let Some((track, scene)) = append_audio
            && let Some(path) = Self::pick_path(false, true) {
            self.import_audio_cell(track, Some(scene), path);
        }
        if let Some(action) = track_action { self.apply_track_action(action); }
        if let Some(track) = arm_track { self.toggle_arm(track); }
        if let Some(track) = monitor_track { self.toggle_input_monitor(track); }
        if let Some((track, scene)) = record_slot { self.toggle_session_take(track, scene); }
        if let Some((id, choice)) = input_pick { self.apply_track_input(id, choice); }
        if let Some(action) = clip_action { self.apply_clip_action(action); }
        if let Some((track, scene, item)) = library_drop {
            self.apply_session_library_drop(track, scene, item);
        }
    }
}

#[cfg(test)]
mod piano_tests {
    use super::*;

    #[test]
    fn library_drag_onto_a_session_track_header_inserts_the_device() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        studio.view = View::Session;
        let target = studio.project.tracks[0].id;
        let name = studio.project.tracks[0].name.clone();
        let label = if name.chars().count() > 17 {
            format!("{}…", name.chars().take(16).collect::<String>())
        } else { name };
        let frame = |studio: &mut Studio, events| ctx.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events, ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui)); });
        let initial = frame(&mut studio, vec![]);
        let title_pos = initial.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
            _ => None,
        }).expect("Session track header is visible");
        let target_pos = title_pos + Vec2::new(4.0, 4.0);
        let start = Pos2::new(2.0, 2.0);
        frame(&mut studio, vec![Event::PointerMoved(start), Event::PointerButton {
            pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default(),
        }]);
        egui::DragAndDrop::set_payload(&ctx, LibraryItem::Effect(BuiltinEffectKind::Eq3));
        frame(&mut studio, vec![Event::PointerMoved(target_pos)]);
        frame(&mut studio, vec![Event::PointerButton {
            pos: target_pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default(),
        }]);
        let track = studio.project.tracks.iter().find(|track| track.id == target).unwrap();
        assert!(track.effects.iter().any(|effect| effect.kind == BuiltinEffectKind::Eq3));
    }

    #[test]
    fn session_sample_drop_targets_empty_slot_and_never_replaces_one() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        studio.view = View::Session;
        studio.add_audio_track();
        let track_id = studio.selected_track.unwrap();
        let label = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap().name.clone();
        let scene = studio.project.session.as_ref().unwrap().scenes[1];
        let path = std::env::temp_dir().join(format!("rusty-session-drop-{}.wav", std::process::id()));
        let mut wav = hound::WavWriter::create(&path, hound::WavSpec {
            channels: 1, sample_rate: 44_100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
        }).unwrap();
        for _ in 0..64 { wav.write_sample(100_i16).unwrap(); }
        wav.finalize().unwrap();
        let frame = |studio: &mut Studio, events| ctx.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events, ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui)); });
        let initial = frame(&mut studio, vec![]);
        let position = |label: &str| initial.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
            _ => None,
        }).unwrap_or_else(|| panic!("{label} is visible"));
        let target_pos = Pos2::new(position(&label).x + 4.0, position("SCENE 02").y + 10.0);
        let start = Pos2::new(2.0, 2.0);
        frame(&mut studio, vec![Event::PointerMoved(start), Event::PointerButton {
            pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default(),
        }]);
        egui::DragAndDrop::set_payload(&ctx, LibraryItem::Sample(path.clone()));
        frame(&mut studio, vec![Event::PointerMoved(target_pos)]);
        frame(&mut studio, vec![Event::PointerButton {
            pos: target_pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default(),
        }]);
        let original = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap()
            .session_slots.get(&scene).cloned().expect("audio lands in the chosen scene");
        frame(&mut studio, vec![Event::PointerMoved(start), Event::PointerButton {
            pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default(),
        }]);
        egui::DragAndDrop::set_payload(&ctx, LibraryItem::Sample(path.clone()));
        let hover = frame(&mut studio, vec![Event::PointerMoved(target_pos)]);
        let outline = hover.shapes.iter().rposition(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Rect(rect) if rect.rect.contains(target_pos)
                && rect.stroke == Stroke::new(1.5_f32, EG_SMOKE)
        )).expect("occupied slot shows a refused-drop outline");
        let fill = hover.shapes.iter().rposition(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Rect(rect) if rect.rect.contains(target_pos)
                && rect.fill == EG_CARBON
        )).expect("occupied slot has an opaque fill");
        assert!(outline > fill, "drop outline must be painted over the occupied slot");
        frame(&mut studio, vec![Event::PointerButton {
            pos: target_pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default(),
        }]);
        let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
        assert_eq!(track.session_slots.get(&scene), Some(&original));
        assert!(studio.status.contains("empty session slot"));
        fs::remove_file(path).unwrap();
    }
    /// A two-track Session set with a clip in every scene, for the keyboard
    /// and indicator tests.
    fn launch_set(scenes: Vec<u64>) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Session;
        studio.project = Project::new("Keys", Tempo::default());
        studio.project.session = Some(daw_core::session::Session {
            scenes,
            ..daw_core::session::Session::default()
        });
        for id in [7_u64, 8] {
            let mut track = Track::new(id, "Keys", TrackKind::Midi);
            for &scene in studio.project.session.as_ref().unwrap().scenes.clone().iter() {
                track.session_slots.insert(
                    scene,
                    Clip {
                        id: 1_000 + id * 10 + scene,
                        start: MusicalTime::ZERO,
                        duration: MusicalTime::from_ticks(4 * PPQ),
                        kind: ClipKind::Midi(MidiClip::default()),
                        scale_override: None,
                        envelopes: Vec::new(),
                        session_capture: None,
                        take_id: None,
                        groove: None,
                        color: None,
                    },
                );
            }
            studio.project.tracks.push(track);
        }
        studio.project.prepare_session().unwrap();
        studio
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn session_keyboard_selects_slots_and_launches_clips_and_scenes() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = launch_set(vec![1, 2, 3]);
        let plain = egui::Modifiers::default();
        let shift = egui::Modifiers {
            shift: true,
            ..egui::Modifiers::default()
        };
        // RawInput carries the held modifiers; the key event carries its own.
        let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
            let modifiers = events
                .iter()
                .find_map(|event| match event {
                    egui::Event::Key { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or_default();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
                },
            )
        };
        frame(&mut studio, vec![]);
        assert_eq!(studio.session_slot, None, "no slot is focused at first");
        // From nothing, Right starts at the first track and Up stays on scene 1.
        frame(&mut studio, vec![key_event(egui::Key::ArrowUp, plain, true)]);
        assert_eq!(studio.session_slot, Some((7, 1)));
        frame(&mut studio, vec![key_event(egui::Key::ArrowRight, plain, true)]);
        assert_eq!(studio.session_slot, Some((8, 1)), "Right moves across tracks");
        frame(&mut studio, vec![key_event(egui::Key::ArrowDown, plain, true)]);
        assert_eq!(studio.session_slot, Some((8, 2)), "Down moves down scenes");
        // A gate-mode clip plays only while Enter is held.
        {
            let layout = studio.project.session.as_mut().unwrap();
            let clip = studio.project.tracks[1].session_slots[&2].id;
            layout.launch_mut(clip).mode = LaunchMode::Gate;
        }
        frame(&mut studio, vec![key_event(egui::Key::Enter, plain, true)]);
        assert_eq!(studio.session_active.get(&8), Some(&1_082));
        assert_eq!(studio.session_gate, Some(8), "Gate holds while the key is down");
        frame(&mut studio, vec![key_event(egui::Key::Enter, plain, false)]);
        assert_eq!(studio.session_gate, None, "release lets the gate go");
        studio.stop_playback();
        assert!(!studio.playing);
        // Shift+Enter launches the whole scene.
        frame(&mut studio, vec![key_event(egui::Key::Enter, shift, true)]);
        assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(2));
        assert_eq!(studio.session_active.get(&7), Some(&1_072));
        assert_eq!(studio.session_active.get(&8), Some(&1_082));
        // Number keys launch scenes 1-9 in Session focus.
        frame(&mut studio, vec![key_event(egui::Key::Num3, plain, true)]);
        assert_eq!(
            studio.session_scene.map(|(scene, _)| scene),
            Some(3),
            "number keys launch scenes 1-9"
        );
        // Remapping a note to the 3 key makes it a performance key: it must
        // not also launch scene 3 while computer MIDI keys are on.
        studio.computer_keyboard = true;
        studio.computer_keyboard_assign(0, egui::Key::Num3).unwrap();
        studio.session_scene = None;
        frame(&mut studio, vec![key_event(egui::Key::Num3, plain, true)]);
        assert_eq!(studio.session_scene, None, "a remapped note digit is not a scene launch");
        studio.computer_keyboard = false;
        frame(&mut studio, vec![key_event(egui::Key::Num3, plain, true)]);
        assert_eq!(
            studio.session_scene.map(|(scene, _)| scene),
            Some(3),
            "digits launch scenes again when computer keys are off"
        );
    }

    #[test]
    fn session_slot_shows_launch_mode_and_follow_indicators() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = launch_set(vec![1, 2]);
        let clip = studio.project.tracks[0].session_slots[&1].id;
        studio.session_slot = Some((7, 1));
        {
            let layout = studio.project.session.as_mut().unwrap();
            let launch = layout.launch_mut(clip);
            launch.mode = LaunchMode::Gate;
            launch.legato = true;
            launch.follow = Some(FollowAction::default());
        }
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
            },
        );
        let labels: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            labels.iter().any(|label| label.contains("GATE") && label.contains("F")),
            "the slot shows its launch mode and follow action: {labels:?}"
        );
        assert!(
            labels.iter().any(|label| label.starts_with("LAUNCH · SCENE 01")),
            "the control strip follows the focused slot"
        );
        // The strip carries the saved values, not just the labels.
        assert_eq!(
            studio
                .project
                .session
                .as_ref()
                .unwrap()
                .launch(clip)
                .map(|launch| launch.mode),
            Some(LaunchMode::Gate)
        );
    }

    #[test]
    fn session_slot_draws_a_progress_ring_for_the_playing_clip() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = launch_set(vec![1, 2]);
        let clip = studio.project.tracks[0].session_slots[&1].id;
        studio.session_active.insert(7, clip);
        studio.playhead_frame = 24_000;
        studio.playing = true;
        studio.playback_view = View::Session;
        studio.compiled_graph_with_live(false).unwrap();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
            },
        );
        let ring = output.shapes.iter().any(|shape| match &shape.shape {
            egui::epaint::Shape::Path(path) => {
                path.points.len() > 2
                    && !path.closed
                    && path.stroke.color == egui::epaint::ColorMode::Solid(EG_EMBER)
                    && path.points.iter().all(|point| point.y < 200.0)
            }
            _ => false,
        });
        assert!(ring, "the playing slot draws its progress ring");
    }

    #[test]
    fn scene_tempo_applies_at_its_launch_and_survives_reopen() {
        let mut studio = launch_set(vec![1, 2, 3]);
        studio
            .project
            .session
            .as_mut()
            .unwrap()
            .scene_setting_mut(3)
            .tempo = Tempo::from_bpm(140.0).ok();
        studio.session_launch_scene(3);
        assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(3));
        assert_eq!(
            studio
                .project
                .tempo_map
                .bpm_at(MusicalTime::ZERO)
                .unwrap(),
            140.0,
            "launching the scene applies its tempo at the launch frame"
        );
        // Saved and reopened, the scene keeps the tempo that launching sets.
        let bytes = daw_core::project_to_json(&studio.project, true).unwrap();
        let loaded = daw_core::load_project_bytes(&bytes).unwrap();
        assert_eq!(
            loaded
                .project
                .session
                .as_ref()
                .and_then(|session| session.scene_setting(3))
                .and_then(|setting| setting.tempo),
            Tempo::from_bpm(140.0).ok()
        );
        assert_eq!(loaded.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap(), 140.0);
        // A scene without a tempo leaves the clock alone.
        let before = studio.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap();
        studio.session_launch_scene(1);
        assert_eq!(studio.project.tempo_map.bpm_at(MusicalTime::ZERO).unwrap(), before);
    }

    #[test]
    fn scene_follow_queues_the_next_scene_on_its_boundary() {
        let mut studio = launch_set(vec![1, 2, 3]);
        studio.playing = true;
        studio.playback_view = View::Session;
        studio.project.session.as_mut().unwrap().scene_setting_mut(1).follow =
            Some(FollowAction {
                after: FollowAfter::Bars(2),
                chance: 100,
                a: FollowStep::Next,
                b: FollowStep::Stop,
            });
        studio.session_launch_scene(1);
        assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(1));
        // Two bars at 120 BPM is 192000 frames; the launch grid is one bar, so
        // the request is queued inside the last bar before the boundary.
        studio.playhead_frame = 90_000;
        studio.scene_follow_upkeep();
        assert_eq!(
            studio.session_scene.map(|(scene, _)| scene),
            Some(1),
            "nothing is queued before the final grid step"
        );
        studio.playhead_frame = 96_000;
        studio.scene_follow_upkeep();
        assert_eq!(
            studio.session_scene.map(|(scene, _)| scene),
            Some(2),
            "the follow action queues the next scene on its boundary"
        );
        // It fires once: the next upkeep belongs to scene 2.
        studio.scene_follow_upkeep();
        assert_eq!(studio.session_scene.map(|(scene, _)| scene), Some(2));
    }

    #[test]
    fn quantization_rounds_to_nearest_positive_step() {
        assert_eq!(snap_piano_tick(270, 240), 240);
        assert_eq!(snap_piano_tick(399, 240), 480);
        assert_eq!(snap_piano_tick(-100, 240), 0);
    }

    #[test]
    fn session_header_has_no_duplicate_mixer_or_add_track_keys() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_session(ui));
        });
        let labels = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        }).collect::<Vec<_>>();
        for duplicate in ["MIXER", "+ MIDI", "+ AUDIO", "+ GROUP"] {
            assert!(!labels.iter().any(|label| label == duplicate),
                "Session must not duplicate {duplicate}");
        }
        assert!(labels.iter().any(|label| label == "+ SCENE"), "scene creation stays local");
        assert!(labels.iter().any(|label| label == "STOP ALL"), "performance controls stay");
    }
}
