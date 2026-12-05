// SPDX-License-Identifier: GPL-3.0-or-later
// Non-destructive audio clip editing and waveform preview.
impl Studio {
    fn audio_detail_editor(&mut self, ui: &mut egui::Ui, track_id: u64,
                           track_name: &str, clip: &Clip) {
        let ClipKind::Audio(audio) = &clip.kind else { return };
        ui.horizontal(|ui| {
            ui.heading(format!("≈  {track_name}"));
            ui.separator();
            ui.label(egui::RichText::new(
                audio.source.file_name().unwrap_or_default().to_string_lossy()
            ).size(11.0).color(STUDIO_DIM)).help("SOURCE FILE", audio.source.display().to_string());
        });
        let bpm = self.project.tempo_map.tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |t| t.bpm());
        ui.horizontal(|ui| {
            let mut start_beats = clip.start.ticks() as f64 / PPQ as f64;
            let mut duration_beats = clip.duration.ticks() as f64 / PPQ as f64;
            ui.label("Start").help("START", "Where the clip starts, in beats.");
            let moved = ui.add_enabled(self.view == View::Arrangement, egui::DragValue::new(&mut start_beats)
                .speed(0.25).range(0.0..=10000.0).suffix(" beats"))
                .help("START", "Move the clip. The audio itself is not changed.").changed();
            ui.separator();
            ui.label("Length").help("LENGTH", "How long the clip plays. The source file is not changed.");
            let trimmed = ui.add(egui::DragValue::new(&mut duration_beats)
                .speed(0.25).range(0.01..=10000.0).suffix(" beats"))
                .help("LENGTH", "How long the clip plays. The file is not changed.").changed();
            if moved || trimmed {
                let start_ticks = (start_beats * PPQ as f64).round().max(0.0) as i64;
                let length_ticks = (duration_beats * PPQ as f64).round().max(1.0) as i64;
                if let Some(target) = self.project.track_mut(track_id)
                    .and_then(|t| t.all_clips_mut().find(|c| c.id == clip.id)) {
                    if moved { target.start = MusicalTime::from_ticks(start_ticks); }
                    if trimmed { target.duration = MusicalTime::from_ticks(length_ticks); }
                    self.dirty = true;
                    self.restart_for_edit();
                }
            }
        });
        ui.horizontal(|ui| {
            // Left trim is expressed in source frames so split/trim never
            // changes the original WAV or silently shifts audio content.
            let mut trim_in_beats = audio.source_offset_frames as f64
                / self.sample_rate.max(1) as f64 * bpm / 60.0;
            let before = trim_in_beats;
            ui.label("Trim in").help("TRIM IN", 
                "Skip audio at the start. The file is not changed.");
            let changed = ui.add(egui::DragValue::new(&mut trim_in_beats)
                .speed(0.05).range(0.0..=10_000.0).suffix(" beats"))
                .help("TRIM IN", "Skip audio at the start. The file is not changed.")
                .changed();
            if changed {
                let old_ticks = (before * PPQ as f64).round() as i64;
                let new_ticks = (trim_in_beats * PPQ as f64).round().max(0.0) as i64;
                self.apply_clip_trim(clip.id, ClipTrimEdge::Left, new_ticks - old_ticks);
            }
            ui.separator();
            ui.label(egui::RichText::new(format!(
                "source in {} frames · {:.3}s",
                audio.source_offset_frames,
                audio.source_offset_frames as f64 / self.sample_rate.max(1) as f64
            )).size(10.0).color(STUDIO_DIM))
                .help("SOURCE FRAME", "Exact source frame of the clip's first sample.");
        });
        ui.horizontal_wrapped(|ui| {
            let mut gain_percent = (audio.gain * 100.0).round().clamp(0.0, 200.0) as i32;
            let mut fade_in_ms = audio.fade_in_ms;
            let mut fade_out_ms = audio.fade_out_ms;
            ui.label("Clip gain").help("CLIP GAIN", "Level of this clip only. 100% is the original level.");
            let gain_changed = ui.add(egui::DragValue::new(&mut gain_percent)
                .range(0..=200).speed(0.5).suffix("%"))
                .help("CLIP GAIN", "Level of this clip only. 100% is the original level.").changed();
            ui.separator();
            ui.label("Fade in").help("FADE IN", "Ramp the clip in at its start.");
            let fade_in_changed = ui.add(egui::DragValue::new(&mut fade_in_ms)
                .range(0..=20_000).speed(10.0).suffix(" ms"))
                .help("FADE IN", "Length of the fade-in, in milliseconds.").changed();
            ui.separator();
            ui.label("Fade out").help("FADE OUT", "Ramp the clip out before it ends.");
            let fade_out_changed = ui.add(egui::DragValue::new(&mut fade_out_ms)
                .range(0..=20_000).speed(10.0).suffix(" ms"))
                .help("FADE OUT", "Length of the fade-out, in milliseconds.").changed();
            if (gain_changed || fade_in_changed || fade_out_changed)
                && let Some(target) = self.project.track_mut(track_id)
                    .and_then(|t| t.all_clips_mut().find(|c|c.id == clip.id))
                && let ClipKind::Audio(ref mut settings) = target.kind {
                if gain_changed { settings.gain = gain_percent as f32 / 100.0; }
                if fade_in_changed { settings.fade_in_ms = fade_in_ms; }
                if fade_out_changed { settings.fade_out_ms = fade_out_ms; }
                self.dirty = true;
                self.restart_for_edit();
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut reversed = audio.reversed;
            if ui.checkbox(&mut reversed, "Reverse").help("REVERSE",
                "Play the clip backwards. The audio file is not changed. Shortcut: R.").changed() {
                self.toggle_reverse(&[(track_id, clip.id)]);
            }
            ui.separator();
            let mut semitones = audio.pitch_semitones.round() as i32;
            let mut cents = audio.fine_cents.round() as i32;
            ui.label("Pitch").help("PITCH",
                "Raise or lower the clip in semitones. Like a tape speed change: higher is faster and shorter. Ctrl+Up / Ctrl+Down on a selected clip.");
            let pitch_changed = ui.add(egui::DragValue::new(&mut semitones)
                .range(-24..=24).speed(0.1).suffix(" st"))
                .help("PITCH", "Semitones, -24 to +24. The clip's length changes with its speed.").changed();
            ui.label("Fine").help("FINE", "Fine tune in cents (100 cents is one semitone).");
            let fine_changed = ui.add(egui::DragValue::new(&mut cents)
                .range(-50..=50).speed(0.2).suffix(" ct"))
                .help("FINE", "Cents, -50 to +50.").changed();
            if pitch_changed || fine_changed {
                self.set_audio_pitch(track_id, clip.id, semitones as f32, cents as f32);
            }
            if audio.pitch_semitones != 0.0 || audio.fine_cents != 0.0 {
                ui.label(egui::RichText::new(format!("speed ×{:.3}", audio.playback_rate()))
                    .size(10.0).color(STUDIO_DIM))
                    .help("SPEED", "Source frames played per output frame.");
            }
        });
        ui.separator();
        let key_zoom = self.take_key_zoom(ZoomTarget::Detail);
        let pending_scroll = self.pending_audio_scroll.take();
        let mut zoom_result: Option<(f32, f32)> = None;
        match self.media.get(&audio.source) {
            Some(prepared) if !prepared.peaks.is_empty() => {
                // Zoom: Ctrl+scroll or Ctrl+= / Ctrl+- over the waveform. At
                // 1x the clip fits the panel; larger values scroll sideways.
                let fit_width = ui.available_width().max(120.0);
                let height = ui.available_height().clamp(36.0, 310.0);
                let audio_zoom = self.audio_zoom;
                let wave_scroll = egui::ScrollArea::horizontal()
                    .id_salt(("audio_wave_scroll", clip.id))
                    .auto_shrink([false, true])
                    .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR |
                        egui::scroll_area::ScrollSource::MOUSE_WHEEL);
                let wave_scroll = match pending_scroll {
                    Some(x) => wave_scroll.horizontal_scroll_offset(x),
                    None => wave_scroll,
                };
                wave_scroll.show(ui, |ui| {
                let width = fit_width * audio_zoom;
                let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
                let visible = ui.clip_rect();
                if let Some(request) = wheel_zoom_request(ui, ZoomTarget::Detail, visible)
                    .or(key_zoom) {
                    let new_zoom = zoom_by(audio_zoom, request.factor, AUDIO_ZOOM);
                    let scroll_x = visible.left() - rect.left();
                    let anchor_view_x = request.anchor_x.map_or(0.0, |x| x - visible.left());
                    zoom_result = Some((new_zoom, zoom_anchor_offset(audio_zoom, new_zoom, 0.0,
                        scroll_x, anchor_view_x)));
                }
                response.help("WAVEFORM", "The clip's audio. Ctrl+scroll zooms.");
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 6.0, INK_0);
                painter.line_segment([
                    Pos2::new(rect.left(), rect.center().y),
                    Pos2::new(rect.right(), rect.center().y)
                ], Stroke::new(0.6_f32, STUDIO_BORDER));
                let peaks = &prepared.peaks;
                // One column per pixel, drawn only where the view can see.
                let count = (rect.width() as usize).max(64);
                let first_col = (((visible.left() - rect.left()).max(0.0)) as usize).min(count);
                let last_col = (((visible.right() - rect.left()).max(0.0)).ceil() as usize + 1).min(count);
                let bpm = self.project.tempo_map.tempo_at(MusicalTime::ZERO)
                    .map_or(120.0, |t| t.bpm());
                let clip_frames = (clip.duration.ticks() as f64 / PPQ as f64
                    * 60.0 / bpm * self.sample_rate as f64).round().max(1.0) as u64;
                let start_frame = audio.source_offset_frames.min(prepared.frames());
                let rate = audio.playback_rate();
                // Source frames the clip shows: its timeline length times the
                // repitch rate, cut at the end of the file.
                let region = (((clip_frames as f64 * rate).round() as u64)
                    .min(prepared.frames() - start_frame)).max(1);
                let shown_frames = if rate == 1.0 { clip_frames.min(region) }
                    else { ((region as f64 / rate).round() as u64).max(1) };
                for x in first_col..last_col {
                    let along = region.saturating_mul(x as u64) / count as u64;
                    let source_frame = if audio.reversed {
                        start_frame.saturating_add(region.saturating_sub(1).saturating_sub(along))
                    } else {
                        start_frame.saturating_add(along)
                    };
                    let index = ((source_frame as u128 * peaks.len() as u128)
                        / prepared.frames().max(1) as u128) as usize;
                    let peak = peaks[index.min(peaks.len()-1)].clamp(0.0, 1.0);
                    let local_frame = shown_frames.saturating_mul(x as u64) / count as u64;
                    let fade_in_frames = audio.fade_in_ms as u64 * self.sample_rate as u64 / 1000;
                    let fade_out_frames = audio.fade_out_ms as u64 * self.sample_rate as u64 / 1000;
                    let fade_in = if fade_in_frames == 0 {1.0} else {
                        (local_frame as f32 / fade_in_frames as f32).min(1.0)
                    };
                    let fade_out = if fade_out_frames == 0 {1.0} else {
                        (clip_frames.saturating_sub(local_frame) as f32 / fade_out_frames as f32).min(1.0)
                    };
                    let h = (peak * audio.gain * fade_in.min(fade_out) * rect.height() * 0.44)
                        .min(rect.height() * 0.44);
                    let px = rect.left() + x as f32 * rect.width() / count as f32;
                    painter.line_segment([
                        Pos2::new(px, rect.center().y - h),
                        Pos2::new(px, rect.center().y + h)
                    ], Stroke::new(1.15_f32, ACCENT_BRIGHT));
                }
                });
                ui.label(format!("Decoded audio: {:.2}s · {} Hz · {} frames",
                    prepared.frames() as f64 / self.sample_rate as f64,
                    self.sample_rate, prepared.frames()));
            }
            _ => {
                ui.colored_label(SUNSET, "Waveform unavailable. Source may be missing or could not be decoded.");
                if ui.button("Retry decode").clicked()
                    && let Err(err) = self.decode_cached(&audio.source) { self.error = Some(err); }
            }
        }
        if let Some((zoom, scroll_x)) = zoom_result
            && (zoom - self.audio_zoom).abs() > f32::EPSILON {
            self.audio_zoom = zoom;
            self.pending_audio_scroll = Some(scroll_x);
            ui.ctx().request_repaint();
        }
    }
}
