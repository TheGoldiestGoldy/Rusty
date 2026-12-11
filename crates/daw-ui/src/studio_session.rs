// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::session::{LaunchGrid, MAX_SCENES};
use daw_engine::session::{SessionLaunch, TrackLaunch};

impl Studio {
    fn change_view(&mut self, next: View) {
        if self.view == next {
            return;
        }
        if self.recorder.is_some() {
            self.error = Some("Finish the WAV take before switching views.".into());
            return;
        }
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
    }

    fn first_empty_scene(&self, track: u64) -> Option<u64> {
        let track = self.project.tracks.iter().find(|t| t.id == track)?;
        self.project
            .session
            .as_ref()?
            .scenes
            .iter()
            .copied()
            .find(|s| !track.session_slots.contains_key(s))
    }

    fn insert_session_clip(&mut self, track_id: u64, scene: u64, mut clip: Clip) {
        if self
            .project
            .tracks
            .iter()
            .map(|t| t.session_slots.len())
            .sum::<usize>()
            >= MAX_SESSION_SLOTS
        {
            self.error = Some(format!("Session clip limit reached ({MAX_SESSION_SLOTS})"));
            return;
        }
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if track.session_slots.contains_key(&scene) {
            return;
        }
        clip.start = MusicalTime::ZERO;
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
        self.restart_for_edit();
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
                take_id: None,
                groove: None,
                color: None,
            },
        );
    }

    fn session_append_audio(&mut self, track: u64, path: PathBuf) {
        let scene = if self.view == View::Session {
            let Some(scene) = self.first_empty_scene(track) else {
                self.error = Some("Add an empty scene to import this clip".into());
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
            self.error = Some(format!("Clip limit reached ({})", self.visible_clip_limit()));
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
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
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
        match self.project.session.as_ref().unwrap().quantization {
            LaunchGrid::Sixteenth => PPQ / 4,
            LaunchGrid::Quarter => PPQ,
            LaunchGrid::Bar => self.bar_ticks(),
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
        if self.playing && self.playback_view == View::Session {
            let mut launch = SessionLaunch::new(self.grid_ticks());
            for (lane, track) in self.project.tracks.iter().enumerate() {
                if let Some((_, clip)) = targets.iter().find(|(id, _)| *id == track.id) {
                    launch.tracks[lane] = clip.map_or(TrackLaunch::Stop, TrackLaunch::Clip);
                }
            }
            self.submit_session_launch(launch);
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.error = Some("Finish recording before switching playback to Session".into());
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
                Some("Session queue full. Entire request rejected. Retry the launch.".into());
        }
    }

    fn session_launch_clip(&mut self, track: u64, clip: u64) {
        self.selected_track = Some(track);
        self.selected_clip = Some(clip);
        self.session_targets(&[(track, Some(clip))]);
    }

    fn session_launch_scene(&mut self, scene: u64) {
        let targets: Vec<_> = self
            .project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Midi | TrackKind::Audio))
            .map(|t| (t.id, t.session_slots.get(&scene).map(|c| c.id)))
            .collect();
        self.session_targets(&targets);
    }

    fn session_stop_track(&mut self, track: u64) {
        if self.playing && self.playback_view == View::Session {
            self.session_targets(&[(track, None)]);
        } else {
            self.session_active.remove(&track);
        }
    }

    /// Dropping an audio or MIDI file on a Session slot targets that slot.
    /// Device drops continue to target the track, as on the header.
    fn apply_session_library_drop(&mut self, track_id: u64, scene: Option<u64>, item: LibraryItem) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "Finish the take before changing devices".into();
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
                    self.status = "Drop audio on an empty Session slot".into();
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

        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("LAUNCH GRID").font(eg_mono(9.0)).color(EG_ASH))
                .help("LAUNCH GRID", "Launched clips wait for the next grid step.");
            let layout = self.project.session.as_mut().unwrap();
            let before = layout.quantization;
            egui::ComboBox::from_id_salt("launch_grid").selected_text(format!("{:?}", before)).show_ui(ui, |ui| {
                ui.selectable_value(&mut layout.quantization, LaunchGrid::Sixteenth, "Sixteenth");
                ui.selectable_value(&mut layout.quantization, LaunchGrid::Quarter, "Quarter");
                ui.selectable_value(&mut layout.quantization, LaunchGrid::Bar, "Bar");
            }).response.help("LAUNCH GRID", "Launched clips wait for this step.");
            self.dirty |= before != layout.quantization;
            if ui.add_enabled(layout.scenes.len() < MAX_SCENES, egui::Button::new("+ SCENE"))
                .help("ADD SCENE", "Add a row of clip slots.").clicked() {
                let id = (1..=u64::MAX).find(|id| !layout.scenes.contains(id)).unwrap();
                layout.scenes.push(id);
                self.dirty = true;
            }
            if ui.button("CANCEL QUEUED").help("CANCEL QUEUED", "Cancel launches that are still waiting.").clicked() {
                let mut launch = SessionLaunch::new(1);
                launch.tracks.fill(TrackLaunch::Cancel);
                self.submit_session_launch(launch);
            }
            if ui.button("STOP ALL").help("STOP ALL", "Stop every playing clip.").clicked() { stop_all = true; }
        });
        ui.add_space(4.0);

        let scene_w = 114.0;
        let count = self.project.tracks.len().max(1) as f32;
        // Fill the available stage with real tracks, without stretching narrow
        // screens beyond usable control sizes. Overflow remains scrollable.
        let track_w = ((ui.available_width() - scene_w - 6.0) / count).clamp(192.0, 410.0);
        let input_meter = self.visible_input_meter();
        let take = self.recording_track_display();
        let has_audio_tracks = self.project.tracks.iter().any(|track| track.kind == TrackKind::Audio);
        let header_h = 88.0 + if has_audio_tracks { 20.0 } else { 0.0 }
            + if take.is_some() { 22.0 } else { 0.0 };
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
                    let color = eg_track_color(track.kind, track_idx);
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
                    let name = if track.name.chars().count() > 17 {
                        format!("{}…", track.name.chars().take(16).collect::<String>())
                    } else { track.name.clone() };
                    let name = if track.group_id.is_some() { format!("· {name}") }
                        else { name };
                    let header_response = ui.interact(
                        Rect::from_min_size(header.min, Vec2::new(track_w - 10.0, 26.0)),
                        egui::Id::new(("session_track_header", track.id)), Sense::click())
                        .help("TRACK", "Click selects, double-click opens its channel. Drag Library items here; right-click for track actions.");
                    if header_response.clicked() { header_click = Some(track.id); }
                    if header_response.double_clicked() { open_channel = Some(track.id); }
                    let id = track.id;
                    let kind = track.kind;
                    if let Some(item) = library_drop_on(ui, header, Some(kind)) {
                        library_drop = Some((id, None, item));
                    }
                    let parent = track.group_id;
                    header_response.context_menu(|ui| track_context_menu(
                        ui, id, kind, parent, &groups, can_paste, &mut track_action));
                    painter.text(header.min + Vec2::new(12.0, 10.0),
                        egui::Align2::LEFT_TOP, name, eg_ui(12.5),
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
                        header.min + Vec2::new(track_w - 69.0, 25.0), Vec2::new(24.0, 22.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-mute", track_id),
                            Vec2::new(24.0, 22.0), "M", track.muted, EgKeyStyle::Toggle))
                        .help("MUTE", "Silence this track.").clicked() {
                        track.muted = !track.muted;
                        changed_tracks.push(track.id);
                    }
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(track_w - 42.0, 25.0), Vec2::new(24.0, 22.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-solo", track_id),
                            Vec2::new(24.0, 22.0), "S", track.solo, EgKeyStyle::Toggle))
                        .help("SOLO", "Solo this channel. Ctrl-click adds or removes it from the solo set.").clicked() {
                        solo_click = Some((track.id, ui.input(|input| input.modifiers.ctrl)));
                        changed_tracks.push(track.id);
                    }
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(12.0, 53.0),
                        Vec2::new(track_w - 65.0, 19.0)),
                        egui::Slider::new(&mut track.volume, 0.0..=1.5)
                            .show_value(false).trailing_fill(true))
                        .help("VOLUME", format!("Track level, now {:.0}%. 100% is unity gain.", track.volume * 100.0))
                        .changed() {
                        changed_tracks.push(track.id);
                        automation_changes.push((track.id, AutomationTarget::Volume, track.volume));
                    }
                    if ui.put(Rect::from_min_size(
                        header.min + Vec2::new(track_w - 40.0, 53.0),
                        Vec2::new(29.0, 19.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("session-stop", track_id),
                            Vec2::new(29.0, 19.0), "■", false, EgKeyStyle::Primary))
                        .help("STOP TRACK", "Stop the clip playing on this track.").clicked() {
                        stop_track = Some(track.id);
                    }
                    if track.kind == TrackKind::Audio {
                        let mut view = TrackInputView::of(track);
                        if let Some(&channels) = self.session_input_channels.get(&track.id) {
                            view.channels = channels;
                        }
                        ui.put(Rect::from_min_size(
                            header.min + Vec2::new(track_w - 106.0, 25.0), Vec2::new(33.0, 22.0)),
                            |ui: &mut egui::Ui| {
                                if let Some(choice) = input_dropdown(ui, ("session-input", track_id),
                                    &view, input_devices.as_ref(), &tap_sources, input_editable) {
                                    input_pick = Some((track_id, choice));
                                }
                                ui.allocate_response(Vec2::ZERO, Sense::hover())
                            });
                        let active_take = take.as_ref().filter(|take| take.track_id == track.id);
                        let meter_rect = Rect::from_min_size(header.min + Vec2::new(12.0, 77.0),
                            Vec2::new(header.width() - 24.0, 17.0));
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
                        Stroke::new(1.0_f32, EG_LINE));
                    painter.text(scene_header.min + Vec2::new(12.0, 10.0),
                        egui::Align2::LEFT_TOP, format!("SCENE {:02}", scene + 1),
                        eg_mono(10.0), EG_BONE);
                    if ui.put(Rect::from_min_size(
                        scene_header.min + Vec2::new(12.0, 29.0),
                        Vec2::new(91.0, 27.0)),
                        |ui: &mut egui::Ui| eg_key(ui, ("scene-launch", scene_id),
                            Vec2::new(91.0, 27.0), "LAUNCH", false, EgKeyStyle::Toggle))
                        .help("LAUNCH SCENE", "Launch every clip in this row together.")
                        .clicked() { launch_scene = Some(scene_id); }

                    for (track_idx, track) in self.project.tracks.iter().enumerate() {
                        let x = rect.left() + scene_w + track_idx as f32 * track_w + 4.0;
                        let slot = Rect::from_min_size(Pos2::new(x, y + 4.0),
                            Vec2::new(track_w - 8.0, row_h - 8.0));
                        let lane_response = ui.interact(slot,
                            egui::Id::new(("session_lane", scene, track.id)), Sense::click());
                        let id = track.id;
                        help_at(ui, slot, "CLIP SLOT", "Drop audio or MIDI onto an empty slot, or drag a device onto the track. Right-click for track actions.");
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
                                else { eg_track_color(track.kind, track_idx) };
                            painter.rect_filled(slot, 2.0,
                                if is_active { EG_EMBER_LO } else { EG_GRAPHITE });
                            painter.rect_filled(Rect::from_min_size(slot.min,
                                Vec2::new(slot.width(), 14.0)),
                                egui::CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, tone);
                            painter.rect_stroke(slot, 2.0,
                                Stroke::new(1.0_f32, if is_active { EG_EMBER } else { EG_LINE2 }),
                                egui::StrokeKind::Inside);
                            if is_selected {
                                eg_crop_marks(&painter, slot, EG_EMBER);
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
                            let status = if is_queued && is_active { "STOPPING" } else if is_queued { "QUEUED" }
                                else if is_active && playing { "LOOPING" }
                                else if is_active { "ARMED" } else { "READY" };
                            let status_pos = slot.min + Vec2::new(12.0, 30.0);
                            eg_led(&painter, status_pos, is_active || is_queued,
                                if is_queued { EG_AMBER } else { EG_EMBER });
                            painter.text(status_pos + Vec2::new(9.0, 0.0),
                                egui::Align2::LEFT_CENTER, status, eg_mono(9.0),
                                if is_active { EG_EMBER_HI } else if is_queued { EG_AMBER } else { EG_ASH });
                            if is_active && playing {
                                let progress = meters.get(&clip.id).map_or(0.0, |m| m.progress(playhead));
                                let y = slot.bottom() - 5.0;
                                eg_glow_line(&painter, [Pos2::new(slot.left() + 6.0, y),
                                    Pos2::new(slot.left() + 6.0 + (slot.width() - 12.0) * progress, y)],
                                    2.0, EG_EMBER);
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
                                .help("CLIP", format!("{}. Click to edit, right-click for actions.", status));
                            if clip_response.clicked() {
                                select = Some((track.id, clip.id));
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
                                .help("LAUNCH CLIP", "Start this clip on the next launch-grid step.")
                                .clicked() {
                                launch_clip = Some((track.id, clip.id));
                            }
                        } else {
                            painter.rect_stroke(slot, 2.0,
                                Stroke::new(1.0_f32, EG_LINE), egui::StrokeKind::Inside);
                            {
                                let title = if track.kind == TrackKind::Midi {
                                    "+ NEW MIDI CLIP"
                                } else {
                                    "+ IMPORT AUDIO"
                                };
                                if ui.put(Rect::from_min_size(
                                    Pos2::new(slot.left() + 9.0, slot.top() + 12.0),
                                    Vec2::new(slot.width() - 18.0, 30.0)),
                                    egui::Button::new(title).small())
                                    .help(if track.kind == TrackKind::Midi { "NEW CLIP" } else { "IMPORT" },
                                        if track.kind == TrackKind::Midi { "Make an empty MIDI clip in this slot." }
                                        else { "Import an audio file into this slot." }).clicked() {
                                    if track.kind == TrackKind::Midi {
                                        append_midi = Some((track.id, scene_id));
                                    } else {
                                        append_audio = Some((track.id, scene_id));
                                    }
                                }
                            }
                        }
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
                    egui::Align2::LEFT_TOP, "MASTER", eg_display(12.0), EG_BONE);
                painter.text(master_rect.min + Vec2::new(11.0, 27.0),
                    egui::Align2::LEFT_TOP, "STEREO", eg_mono(8.5), EG_ASH);
                eg_segment_meter(&painter, Rect::from_min_size(
                    master_rect.min + Vec2::new(11.0, 42.0), Vec2::new(scene_w - 28.0, 4.0)),
                    master_meter, 16, false);
            });
        if let Some((track, clip)) = select {
            self.selected_track = Some(track);
            self.selected_clip = Some(clip);
            self.detail = Detail::Clip;
            self.edit_focus = EditFocus::Clips;
        }
        if let Some(id) = header_click {
            self.selected_track = Some(id);
            self.edit_focus = EditFocus::Channel;
        }
        if let Some(id) = open_channel { self.open_channel(id); }
        if let Some((id, additive)) = solo_click {
            self.project.toggle_track_solo(id, additive);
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
                && rect.fill == EG_GRAPHITE
        )).expect("occupied slot has an opaque fill");
        assert!(outline > fill, "drop outline must be painted over the occupied slot");
        frame(&mut studio, vec![Event::PointerButton {
            pos: target_pos, button: PointerButton::Primary, pressed: false, modifiers: Default::default(),
        }]);
        let track = studio.project.tracks.iter().find(|track| track.id == track_id).unwrap();
        assert_eq!(track.session_slots.get(&scene), Some(&original));
        assert!(studio.status.contains("empty Session slot"));
        fs::remove_file(path).unwrap();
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
