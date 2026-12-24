// SPDX-License-Identifier: GPL-3.0-or-later
// Non-destructive audio clip editing and waveform preview.

use super::*;

impl Studio {
    pub(super) fn audio_detail_editor(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        track_name: &str,
        clip: &Clip,
    ) {
        let ClipKind::Audio(audio) = &clip.kind else {
            return;
        };
        ui.horizontal(|ui| {
            ui.heading(format!("≈  {track_name}"));
            ui.separator();
            ui.label(
                egui::RichText::new(
                    audio
                        .source
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                )
                .size(11.0)
                .color(STUDIO_DIM),
            )
            .help("SOURCE FILE", audio.source.display().to_string());
        });
        let saved_map = audio.warp.as_ref().and_then(|warp| warp.map.as_ref());
        let trim_rate = saved_map
            .map_or(self.sample_rate, |map| map.sample_rate)
            .max(1);
        let bpm = self
            .project
            .tempo_map
            .tempo_at(clip.start)
            .map_or(120.0, |t| t.bpm());
        ui.horizontal(|ui| {
            let mut start_beats = clip.start.ticks() as f64 / PPQ as f64;
            let mut duration_beats = clip.duration.ticks() as f64 / PPQ as f64;
            ui.label("start")
                .help("START", "where the clip starts, in beats.");
            let moved = ui
                .add_enabled(
                    self.view == View::Arrangement,
                    egui::DragValue::new(&mut start_beats)
                        .speed(0.25)
                        .range(0.0..=10000.0)
                        .suffix(" beats"),
                )
                .help("START", "move the clip. the audio itself is not changed.")
                .changed();
            ui.separator();
            ui.label("length").help(
                "LENGTH",
                "how long the clip plays. the source file is not changed.",
            );
            let trimmed = ui
                .add(
                    egui::DragValue::new(&mut duration_beats)
                        .speed(0.25)
                        .range(0.01..=10000.0)
                        .suffix(" beats"),
                )
                .help(
                    "LENGTH",
                    "how long the clip plays. the file is not changed.",
                )
                .changed();
            if moved || trimmed {
                let start_ticks = (start_beats * PPQ as f64).round().max(0.0) as i64;
                let length_ticks = (duration_beats * PPQ as f64).round().max(1.0) as i64;
                if trimmed && saved_map.is_some() {
                    self.apply_clip_trim(
                        clip.id,
                        ClipTrimEdge::Right,
                        length_ticks - clip.duration.ticks(),
                    );
                }
                if (moved || (trimmed && saved_map.is_none()))
                    && self.arrangement_tracks_editable([track_id])
                    && let Some(target) = self
                        .project
                        .track_mut(track_id)
                        .and_then(|t| t.all_clips_mut().find(|c| c.id == clip.id))
                {
                    if moved {
                        target.start = MusicalTime::from_ticks(start_ticks);
                    }
                    if trimmed && saved_map.is_none() {
                        target.duration = MusicalTime::from_ticks(length_ticks);
                    }
                    self.dirty = true;
                    self.restart_for_edit();
                }
            }
        });
        ui.horizontal(|ui| {
            // Left trim is expressed in source frames so split/trim never
            // changes the original WAV or silently shifts audio content.
            let mut trim_in_beats =
                audio.source_offset_frames as f64 / f64::from(trim_rate) * bpm / 60.0;
            let before = trim_in_beats;
            ui.label("trim in").help(
                "TRIM IN",
                "skip audio at the start. the file is not changed.",
            );
            let changed = ui
                .add(
                    egui::DragValue::new(&mut trim_in_beats)
                        .speed(0.05)
                        .range(0.0..=10_000.0)
                        .suffix(" beats"),
                )
                .help(
                    "TRIM IN",
                    "skip audio at the start. the file is not changed.",
                )
                .changed();
            if changed {
                let old_ticks = (before * PPQ as f64).round() as i64;
                let new_ticks = (trim_in_beats * PPQ as f64).round().max(0.0) as i64;
                self.apply_clip_trim(clip.id, ClipTrimEdge::Left, new_ticks - old_ticks);
            }
            ui.separator();
            ui.label(
                egui::RichText::new(format!(
                    "source in {} frames · {:.3}s",
                    audio.source_offset_frames,
                    audio.source_offset_frames as f64 / f64::from(trim_rate)
                ))
                .size(10.0)
                .color(STUDIO_DIM),
            )
            .help(
                "SOURCE FRAME",
                "exact source frame of the clip's first sample.",
            );
        });
        ui.horizontal_wrapped(|ui| {
            let mut gain_percent = (audio.gain * 100.0).round().clamp(0.0, 200.0) as i32;
            let mut fade_in_ms = audio.fade_in_ms;
            let mut fade_out_ms = audio.fade_out_ms;
            ui.label("clip gain").help(
                "CLIP GAIN",
                "level of this clip only. 100% is the original level.",
            );
            let gain_changed = ui
                .add(
                    egui::DragValue::new(&mut gain_percent)
                        .range(0..=200)
                        .speed(0.5)
                        .suffix("%"),
                )
                .help(
                    "CLIP GAIN",
                    "level of this clip only. 100% is the original level.",
                )
                .changed();
            ui.separator();
            ui.label("fade in")
                .help("FADE IN", "ramp the clip in at its start.");
            let fade_in_changed = ui
                .add(
                    egui::DragValue::new(&mut fade_in_ms)
                        .range(0..=20_000)
                        .speed(10.0)
                        .suffix(" ms"),
                )
                .help("FADE IN", "length of the fade-in, in milliseconds.")
                .changed();
            ui.separator();
            ui.label("fade out")
                .help("FADE OUT", "ramp the clip out before it ends.");
            let fade_out_changed = ui
                .add(
                    egui::DragValue::new(&mut fade_out_ms)
                        .range(0..=20_000)
                        .speed(10.0)
                        .suffix(" ms"),
                )
                .help("FADE OUT", "length of the fade-out, in milliseconds.")
                .changed();
            if (gain_changed || fade_in_changed || fade_out_changed)
                && let Some(target) = self
                    .project
                    .track_mut(track_id)
                    .and_then(|t| t.all_clips_mut().find(|c| c.id == clip.id))
                && let ClipKind::Audio(ref mut settings) = target.kind
            {
                if gain_changed {
                    settings.gain = gain_percent as f32 / 100.0;
                }
                if fade_in_changed {
                    settings.fade_in_ms = fade_in_ms;
                }
                if fade_out_changed {
                    settings.fade_out_ms = fade_out_ms;
                }
                self.dirty = true;
                self.restart_for_edit();
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut reversed = audio.reversed;
            if ui.checkbox(&mut reversed, "reverse").help("REVERSE",
                "play the clip backwards. the audio file is not changed. shortcut: r.").changed() {
                self.toggle_reverse(&[(track_id, clip.id)]);
            }
            ui.separator();
            let mut semitones = audio.pitch_semitones.round() as i32;
            let mut cents = audio.fine_cents.round() as i32;
            ui.label("pitch").help("PITCH",
                "raise or lower the clip in semitones. like a tape speed change: higher is faster and shorter. ctrl+up / ctrl+down on a selected clip.");
            let pitch_changed = ui.add(egui::DragValue::new(&mut semitones)
                .range(-24..=24).speed(0.1).suffix(" st"))
                .help("PITCH", "semitones, -24 to +24. the clip's length changes with its speed.").changed();
            ui.label("fine").help("FINE", "fine tune in cents (100 cents is one semitone).");
            let fine_changed = ui.add(egui::DragValue::new(&mut cents)
                .range(-50..=50).speed(0.2).suffix(" ct"))
                .help("FINE", "cents, -50 to +50.").changed();
            if pitch_changed || fine_changed {
                self.set_audio_pitch(track_id, clip.id, semitones as f32, cents as f32);
            }
            if audio.pitch_semitones != 0.0 || audio.fine_cents != 0.0 {
                ui.label(egui::RichText::new(format!("speed ×{:.3}", audio.playback_rate()))
                    .size(10.0).color(STUDIO_DIM))
                    .help("SPEED", "source frames played per output frame.");
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut warp = audio.warp.clone().unwrap_or(daw_core::WarpSettings {
                mode: daw_core::WarpMode::Off,
                follow_tempo: false,
                source_bpm: None,
                stretch_ratio: Some(1.0),
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                formant_preserve: false,
                map: None,
                engine_rev: daw_core::WARP_ENGINE_REV,
            });
            ui.label("warp").help("WARP", "stretch or repitch this clip without changing its source file.");
            let old_mode = warp.mode;
            egui::ComboBox::from_id_salt(("audio_warp_mode", clip.id))
                .selected_text(format!("{:?}", warp.mode).to_lowercase())
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    ui.selectable_value(&mut warp.mode, daw_core::WarpMode::Off, "off");
                    ui.selectable_value(&mut warp.mode, daw_core::WarpMode::Repitch, "repitch");
                    ui.selectable_value(&mut warp.mode, daw_core::WarpMode::Tonal, "tonal");
                    ui.selectable_value(&mut warp.mode, daw_core::WarpMode::Texture, "texture");
                    ui.selectable_value(&mut warp.mode, daw_core::WarpMode::Beats, "beats")
                        .help("BEATS", "cut the clip at its hits and play each slice at its own speed and pitch.");
                });
            let mut changed = warp.mode != old_mode;
            let stretch_mode = matches!(warp.mode, daw_core::WarpMode::Tonal | daw_core::WarpMode::Texture);
            let timing_mode = stretch_mode || warp.mode == daw_core::WarpMode::Beats;
            ui.add_enabled_ui(timing_mode, |ui| { ui.horizontal_wrapped(|ui| {
            let mut follow = warp.follow_tempo;
            if ui.checkbox(&mut follow, "follow tempo").changed() {
                warp.follow_tempo = follow;
                if follow {
                    warp.source_bpm = Some(warp.source_bpm.unwrap_or(bpm));
                }
                changed = true;
            }
            let mut source_bpm = warp.source_bpm.unwrap_or(bpm);
            if ui.add(egui::DragValue::new(&mut source_bpm).range(20.0..=400.0).speed(0.1).suffix(" source bpm"))
                .help("SOURCE BPM", "the tempo of the unwarped source audio.").changed() {
                warp.source_bpm = Some(source_bpm);
                changed = true;
            }
            let mut ratio = warp.stretch_ratio.unwrap_or(1.0);
            if ui.add(egui::DragValue::new(&mut ratio).range(0.25..=4.0).speed(0.01).suffix(" ×"))
                .help("RATIO", "source frames consumed per output frame when follow tempo is off.").changed() {
                warp.stretch_ratio = Some(ratio);
                changed = true;
            }
            if warp.map.is_none() && warp.follow_tempo
                && let Some(source_bpm) = warp.source_bpm.filter(|b| b.is_finite() && *b > 0.0)
                && bpm / source_bpm > daw_engine::MAX_WARP_SPEED
            {
                ui.label(egui::RichText::new("warp unavailable above 4×. lower the project tempo or turn follow off.")
                    .size(10.0).color(STUDIO_DIM));
            }
            let mut warp_pitch = warp.pitch_semitones;
            // Beats keeps every slice at its source pitch.
            if ui.add_enabled(stretch_mode, egui::DragValue::new(&mut warp_pitch).range(-24.0..=24.0).speed(0.05).suffix(" st warp pitch"))
                .help("WARP PITCH", "shift pitch without changing the clip duration.").changed() {
                warp.pitch_semitones = warp_pitch;
                changed = true;
            }
            }); });
            if stretch_mode && warp.engine_rev == 1
                && ui.button("upgrade pitch")
                    .on_hover_text("use the more accurate pitch preset. changes this clip's rendered audio.")
                    .clicked()
            {
                warp.engine_rev = daw_core::WARP_ENGINE_REV;
                changed = true;
            }
            if changed && self.arrangement_tracks_editable([track_id])
                && let Some(target) = self.project.track_mut(track_id)
                    .and_then(|t| t.all_clips_mut().find(|c| c.id == clip.id))
                && let ClipKind::Audio(ref mut settings) = target.kind {
                settings.warp = Some(warp);
                self.dirty = true;
                self.restart_for_edit();
            }
        });
        // Detected tempo is a proposal. Only "apply beats" writes markers.
        let proposals = self.warp_beat_proposals(clip.id);
        let selected_marker = self
            .warp_marker_selected
            .filter(|(id, _)| *id == clip.id)
            .map(|(_, source_frame)| source_frame);
        ui.horizontal_wrapped(|ui| {
            match &proposals {
                Some((estimate, _)) => {
                    let related = [("half", estimate.half), ("double", estimate.double)]
                        .into_iter()
                        .filter_map(|(name, candidate)| candidate.filter(|c| c.score > 0.0).map(|c| format!(
                            " {name} tempo {:.1} bpm scores {:.0}%.", c.bpm, c.score * 100.0)))
                        .collect::<String>();
                    ui.label(egui::RichText::new(format!("tempo {:.1} bpm · {:.0}% sure",
                        estimate.bpm, estimate.confidence * 100.0)).size(11.0).color(STUDIO_DIM))
                        .help("DETECTED TEMPO", format!(
                            "tempo measured from the audio. nothing changes until you apply it.{related}"));
                }
                None => {
                    ui.label(egui::RichText::new("tempo —").size(11.0).color(STUDIO_DIM))
                        .help("DETECTED TEMPO", "no clear tempo was found in this audio, or it is still being measured.");
                }
            }
            if ui.add_enabled(proposals.is_some(), egui::Button::new("apply beats"))
                .help("APPLY BEATS", "add a warp marker on every detected beat that has none. your own markers stay where they are.")
                .clicked()
                && let Some((_, beats)) = &proposals {
                self.warp_apply_beats(clip.id, beats);
            }
            ui.separator();
            if ui.add_enabled(selected_marker.is_some(), egui::Button::new("set 1.1.1 here"))
                .help("SET 1.1.1 HERE", "make the selected marker the start of the clip. the audio stays where it is on the timeline.")
                .clicked()
                && let Some(source_frame) = selected_marker
                && self.warp_set_downbeat(clip.id, source_frame) {
                self.warp_marker_selected = None;
            }
            if ui.add_enabled(selected_marker.is_some(), egui::Button::new("warp from here"))
                .help("WARP FROM HERE", "keep the selected marker and everything before it, and play the rest straight to the end of the clip.")
                .clicked()
                && let Some(source_frame) = selected_marker {
                self.warp_straighten_from(clip.id, source_frame);
            }
        });
        ui.separator();
        let key_zoom = self.take_key_zoom(ZoomTarget::Detail);
        let pending_scroll = self.pending_audio_scroll.take();
        let mut zoom_result: Option<(f32, f32)> = None;
        let mut warp_event: Option<(WarpEditorGeometry, WarpPointer)> = None;
        match self.media.get(&audio.source) {
            Some(prepared) if prepared.frames() > 0 => {
                // Zoom: Ctrl+scroll or Ctrl+= / Ctrl+- over the waveform. At
                // 1x the clip fits the panel; larger values scroll sideways.
                let fit_width = ui.available_width().max(120.0);
                let height = ui.available_height().clamp(36.0, 310.0);
                let audio_zoom = self.audio_zoom;
                let wave_scroll = egui::ScrollArea::horizontal()
                    .id_salt(("audio_wave_scroll", clip.id))
                    .auto_shrink([false, true])
                    .scroll_source(
                        egui::scroll_area::ScrollSource::SCROLL_BAR
                            | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
                    );
                let wave_scroll = match pending_scroll {
                    Some(x) => wave_scroll.horizontal_scroll_offset(x),
                    None => wave_scroll,
                };
                wave_scroll.show(ui, |ui| {
                let width = fit_width * audio_zoom;
                let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
                let visible = ui.clip_rect();
                if let Some(request) = wheel_zoom_request(ui, ZoomTarget::Detail, visible)
                    .or(key_zoom) {
                    let new_zoom = zoom_by(audio_zoom, request.factor, AUDIO_ZOOM);
                    let scroll_x = visible.left() - rect.left();
                    let anchor_view_x = request.anchor_x.map_or(0.0, |x| x - visible.left());
                    zoom_result = Some((new_zoom, zoom_anchor_offset(audio_zoom, new_zoom, 0.0,
                        scroll_x, anchor_view_x)));
                }
                let response = response.help("WAVEFORM", "the clip's audio. ctrl+scroll zooms. double-click adds a warp marker, drag one to move the audio, right-click one to delete it.");
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 6.0, INK_0);
                painter.line_segment([
                    Pos2::new(rect.left(), rect.center().y),
                    Pos2::new(rect.right(), rect.center().y)
                ], Stroke::new(0.6_f32, STUDIO_BORDER));
                let clip_frames = self.tick_to_frame(clip.start.ticks().saturating_add(clip.duration.ticks()))
                    .saturating_sub(self.tick_to_frame(clip.start.ticks())).max(1);
                let rate = audio.playback_rate();
                let available = prepared.frames().saturating_sub(audio.source_offset_frames);
                let resolved_map = if arrangement_warp_supported(audio, prepared) {
                    audio.warp.as_ref().and_then(|warp| {
                        resolved_warp_map(
                            warp,
                            audio.source_offset_frames,
                            clip.duration.ticks(),
                            self.sample_rate,
                        )
                        .ok()
                        .flatten()
                    })
                } else {
                    None
                };
                // A marker being dragged is drawn where it would land, through
                // the same map that playback compiles.
                let resolved_map = resolved_map.map(|map| self.warp_preview_map(clip.id, &map));
                let mapped = resolved_map.as_ref();
                let audible_frames = if mapped.is_some() {
                    clip_frames
                } else {
                    ((available as f64 / rate).ceil() as u64).min(clip_frames).max(1)
                };
                let frames_per_pixel = audible_frames as f64 / f64::from(rect.width().max(1.0));
                let visible = visible.intersect(rect);
                let columns = if let Some(map) = mapped {
                    mapped_clip_waveform_columns(
                        prepared, map, clip.start, &self.project.tempo_map, self.sample_rate,
                        WaveformViewport { visible: visible.left()..visible.right(), clip_x: rect.left(), frames_per_pixel, length_frames: clip_frames },
                    )
                } else {
                    clip_waveform_columns(prepared, audio, visible.left()..visible.right(),
                        rect.left(), frames_per_pixel, clip_frames)
                };
                for (px, peak) in columns
                {
                    let local_frame = (f64::from(px - rect.left()) * frames_per_pixel) as u64;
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
                    painter.line_segment([
                        Pos2::new(px, rect.center().y - h),
                        Pos2::new(px, rect.center().y + h)
                    ], Stroke::new(1.15_f32, ACCENT_BRIGHT));
                }
                let geometry = WarpEditorGeometry {
                    left: rect.left(),
                    frames_per_pixel,
                    clip_start_tick: clip.start.ticks(),
                    duration_ticks: clip.duration.ticks(),
                };
                if let Some(map) = mapped {
                    let interior = &map.anchors[1..map.anchors.len().saturating_sub(1).max(1)];
                    // Detected beats without a marker: short ticks along the bottom.
                    if let Some((_, beats)) = &proposals {
                        for beat in beats {
                            if interior.iter().any(|anchor| anchor.source_frame == *beat) { continue; }
                            let Some(tick) = map.source_to_tick(*beat, map.sample_rate) else { continue };
                            let x = self.warp_x_at_tick(geometry, tick);
                            painter.line_segment([
                                Pos2::new(x, rect.bottom() - 9.0),
                                Pos2::new(x, rect.bottom()),
                            ], Stroke::new(1.0_f32, STUDIO_DIM));
                        }
                    }
                    for anchor in interior {
                        let x = self.warp_x_at_tick(geometry, anchor.tick);
                        let color = if selected_marker == Some(anchor.source_frame) { SUNSET } else { STUDIO_DIM };
                        painter.line_segment([
                            Pos2::new(x, rect.top()),
                            Pos2::new(x, rect.bottom()),
                        ], Stroke::new(1.0_f32, color));
                        painter.rect_filled(
                            Rect::from_center_size(Pos2::new(x, rect.top() + 4.0), Vec2::splat(7.0)),
                            1.0, color);
                    }
                }
                let primary = egui::PointerButton::Primary;
                if let Some(x) = response.interact_pointer_pos().map(|pos| pos.x) {
                    let pointer = if response.double_clicked() {
                        Some(WarpPointer::DoubleClick(x))
                    } else if response.secondary_clicked() {
                        Some(WarpPointer::SecondaryClick(x))
                    } else if response.drag_started_by(primary) {
                        // A drag is reported only after the pointer has moved past
                        // the drag threshold, so grab the marker under the press.
                        let origin = ui.input(|input| input.pointer.press_origin())
                            .map_or(x, |pos| pos.x);
                        Some(WarpPointer::DragStart(origin))
                    } else if response.dragged_by(primary) {
                        Some(WarpPointer::DragMove(x))
                    } else if response.clicked() {
                        Some(WarpPointer::Click(x))
                    } else {
                        None
                    };
                    warp_event = pointer.map(|pointer| (geometry, pointer));
                }
                if response.drag_stopped_by(primary) {
                    warp_event = Some((geometry, WarpPointer::DragEnd));
                }
                if self.warp_marker_drag.is_some() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    warp_event = Some((geometry, WarpPointer::DragCancel));
                }
                });
                ui.label(format!(
                    "source audio: {:.2}s · {} Hz · {} frames",
                    prepared.frames() as f64 / self.sample_rate as f64,
                    self.sample_rate,
                    prepared.frames()
                ));
            }
            _ => {
                ui.colored_label(
                    SUNSET,
                    "waveform unavailable. source may be missing or could not be decoded.",
                );
                if ui.button("retry decode").clicked()
                    && let Err(err) = self.decode_cached(&audio.source)
                {
                    self.error = Some(err);
                }
            }
        }
        if let Some((geometry, pointer)) = warp_event {
            self.warp_pointer(clip.id, geometry, pointer);
            ui.ctx().request_repaint();
        }
        if let Some((zoom, scroll_x)) = zoom_result
            && (zoom - self.audio_zoom).abs() > f32::EPSILON
        {
            self.audio_zoom = zoom;
            self.pending_audio_scroll = Some(scroll_x);
            ui.ctx().request_repaint();
        }
    }
}
