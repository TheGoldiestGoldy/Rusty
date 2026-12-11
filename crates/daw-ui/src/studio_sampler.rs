// SPDX-License-Identifier: GPL-3.0-or-later
// SAMPLER device panel: waveform with draggable START / END / LOOP markers,
// two knob rows (pitch and level, envelope and filter) and a small keyboard.
// Knob and marker edits reach the running sampler through `SamplerHandle`
// atomics; loading a different sample rebuilds the graph.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SamplerMarker {
    Start,
    End,
    LoopStart,
    LoopEnd,
}

#[derive(Default)]
struct SamplerUi {
    dragging: Option<SamplerMarker>,
    /// Keyboard note held by the pointer, as (graph node, note).
    pressed: Option<(u32, u8)>,
    /// Where the sampler was drawn last frame, for desktop file drops.
    drop_rect: Option<Rect>,
}

fn sampler_marker_value(state: &SamplerState, marker: SamplerMarker) -> f32 {
    match marker {
        SamplerMarker::Start => state.start,
        SamplerMarker::End => state.end,
        SamplerMarker::LoopStart => state.loop_start,
        SamplerMarker::LoopEnd => state.loop_end,
    }
}

/// Move one marker, keeping start < end and loop start < loop end inside the
/// play region.
fn set_sampler_marker(state: &mut SamplerState, marker: SamplerMarker, value: f32) {
    const GAP: f32 = 0.002;
    let value = value.clamp(0.0, 1.0);
    match marker {
        SamplerMarker::Start => state.start = value.min(state.end - GAP).max(0.0),
        SamplerMarker::End => state.end = value.max(state.start + GAP).min(1.0),
        SamplerMarker::LoopStart => {
            state.loop_start = value.clamp(state.start, (state.loop_end - GAP).max(state.start));
        }
        SamplerMarker::LoopEnd => {
            state.loop_end = value.clamp((state.loop_start + GAP).min(state.end), state.end);
        }
    }
    state.loop_start = state.loop_start.clamp(state.start, state.end);
    state.loop_end = state.loop_end.clamp(state.loop_start, state.end);
}

impl Studio {
    fn edit_sampler(&mut self, track_id: u64, rebuild: bool, edit: impl FnOnce(&mut SamplerState)) {
        let Some(instrument) = self
            .project
            .track_mut(track_id)
            .and_then(|track| track.instrument.as_mut())
            .filter(|instrument| instrument.bank == SAMPLER_BANK)
        else {
            return;
        };
        let state = instrument.sampler.get_or_insert_with(SamplerState::default);
        edit(state);
        let params = daw_engine::SamplerParams::from_state(state);
        if let Some(handle) = self.sampler_handles.get(&(track_id, instrument.uid)) {
            handle.set_params(params);
        }
        self.dirty = true;
        if rebuild {
            self.soundfont_rebuild_pending = true;
        }
    }

    fn set_sampler_file(&mut self, track_id: u64, path: PathBuf) {
        self.set_sampler_sample(track_id, SampleRef::File { path });
    }

    fn set_sampler_sample(&mut self, track_id: u64, sample: SampleRef) {
        self.native_samples.retry_failed();
        self.native_samples.request(&sample);
        let name = sample.label();
        self.edit_sampler(track_id, true, |state| state.sample = Some(sample));
        self.status = format!("sampler: {name}");
    }

    /// Library "Open in Sampler": a new MIDI track with a sampler on `path`.
    fn open_in_sampler(&mut self, path: PathBuf) {
        self.load_native_device(None, SAMPLER_BANK);
        let Some(track_id) = self.selected_track else { return };
        if self.native_kind(track_id) != Some(NativeKind::Sampler) {
            return;
        }
        if let Some(track) = self.project.track_mut(track_id) {
            track.name = SampleRef::File { path: path.clone() }.label();
        }
        self.set_sampler_file(track_id, path);
    }

    /// A desktop file dropped on the sampler panel loads into it. Returns
    /// true when the drop was used.
    fn take_sampler_file_drop(&mut self, ctx: &egui::Context, path: &Path) -> bool {
        let Some(rect) = self.sampler_ui.drop_rect else { return false };
        let pointer = ctx.input(|input| input.pointer.latest_pos());
        let Some(track_id) = self.selected_track else { return false };
        if self.detail != Detail::Channel
            || self.native_kind(track_id) != Some(NativeKind::Sampler)
            || !pointer.is_some_and(|pos| rect.contains(pos))
        {
            return false;
        }
        self.set_sampler_file(track_id, path.to_path_buf());
        true
    }

    fn draw_sampler_device(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let state = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.clone())
            .unwrap_or_default();
        let mut edited = state.clone();
        let mut changed = false;
        let mut load = false;
        let mut clear = false;
        let mut key_target: Option<u8> = None;
        let playhead = self.instrument_key(track_id)
            .and_then(|key| self.sampler_handles.get(&key))
            .and_then(|handle| handle.playhead());
        if playhead.is_some() || self.driver.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        let status = state.sample.as_ref().map(|sample| self.native_samples.status(sample));
        let ready = state.sample.as_ref().and_then(|sample| self.native_samples.ready(sample)).cloned();
        let sample_name = state.sample.as_ref().map_or("NO SAMPLE".to_string(), |s| s.label().to_uppercase());

        let frame = chassis_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                chassis_title(ui, "SAMPLER",
                    &format!("{} · {} · NATIVE", sample_name.chars().take(28).collect::<String>(),
                        if state.mono { "MONO" } else { "16 VOICES" }),
                    playhead.is_some());
                ui.add_space(12.0);
                if chassis_key(ui, "LOAD", false, 50.0)
                    .on_hover_text("choose an audio file to play across the keyboard. you can also drop a library sample here.")
                    .clicked()
                {
                    load = true;
                }
                if chassis_key(ui, "CLEAR", false, 52.0)
                    .on_hover_text("remove the sample from the sampler.")
                    .clicked()
                {
                    clear = true;
                }
                ui.add_space(8.0);
                if chassis_key(ui, "LOOP", edited.loop_on, 52.0)
                    .on_hover_text("loop between the l flags while the key is held.")
                    .clicked()
                {
                    edited.loop_on = !edited.loop_on;
                    changed = true;
                }
                if chassis_key(ui, "MONO", edited.mono, 52.0)
                    .on_hover_text("play one note at a time, legato, with glide.")
                    .clicked()
                {
                    edited.mono = !edited.mono;
                    changed = true;
                }
                match &status {
                    Some(NativeSampleStatus::Loading) => {
                        ui.label(egui::RichText::new("LOADING…").font(eg_mono(9.0)).color(EG_EMBER));
                    }
                    Some(NativeSampleStatus::Failed(error)) => {
                        ui.label(egui::RichText::new(format!("! {error}")).font(eg_mono(9.0)).color(EG_REC));
                    }
                    _ => {}
                }
            });
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                // ---- waveform with markers.
                let width = (ui.available_width() - 340.0).clamp(300.0, 560.0);
                let (lcd, response) = ui.allocate_exact_size(Vec2::new(width, 142.0), Sense::click_and_drag());
                let response = response.on_hover_text(
                    "drag the s and e flags to set where playback starts and ends. with loop on, drag the l flags to set the sustain loop.");
                let painter = ui.painter_at(lcd);
                draw_peaks_lcd(&painter, lcd, ready.as_ref().map(|r| &r.peaks[..]), None);
                let inner = lcd.shrink2(Vec2::new(8.0, 10.0));
                let x_of = |fraction: f32| inner.left() + fraction.clamp(0.0, 1.0) * inner.width();
                let shade = Color32::from_black_alpha(170);
                painter.rect_filled(Rect::from_min_max(inner.left_top(), Pos2::new(x_of(edited.start), inner.bottom())), 0.0, shade);
                painter.rect_filled(Rect::from_min_max(Pos2::new(x_of(edited.end), inner.top()), inner.right_bottom()), 0.0, shade);
                if edited.loop_on {
                    painter.rect_filled(Rect::from_min_max(Pos2::new(x_of(edited.loop_start), inner.top()),
                        Pos2::new(x_of(edited.loop_end), inner.bottom())), 0.0, EG_EMBER.gamma_multiply(0.10));
                }
                let markers = [
                    (SamplerMarker::Start, "S", true),
                    (SamplerMarker::End, "E", true),
                    (SamplerMarker::LoopStart, "L", false),
                    (SamplerMarker::LoopEnd, "L", false),
                ];
                for (marker, label, bottom) in markers {
                    let looped = matches!(marker, SamplerMarker::LoopStart | SamplerMarker::LoopEnd);
                    let color = if looped && !edited.loop_on { EG_SMOKE } else { EG_EMBER };
                    let x = x_of(sampler_marker_value(&edited, marker));
                    painter.line_segment([Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
                        Stroke::new(1.0_f32, color));
                    let flag_y = if bottom { inner.bottom() - 12.0 } else { inner.top() };
                    let flag_x = if matches!(marker, SamplerMarker::End | SamplerMarker::LoopEnd) { x - 12.0 } else { x };
                    let flag = Rect::from_min_size(Pos2::new(flag_x, flag_y), Vec2::new(12.0, 12.0));
                    painter.rect_filled(flag, 1.0, color);
                    painter.text(flag.center(), egui::Align2::CENTER_CENTER, label, eg_mono(8.5), EG_VOID);
                }
                if let Some(position) = playhead {
                    let x = x_of(position);
                    painter.line_segment([Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())],
                        Stroke::new(1.0_f32, EG_BONE));
                }
                if ready.is_none() {
                    painter.text(lcd.center(), egui::Align2::CENTER_CENTER,
                        "DROP A SAMPLE HERE", eg_mono(10.0), EG_ASH);
                } else if let Some(ready) = &ready {
                    let seconds = ready.frames.len() as f32 / self.sample_rate.max(1) as f32;
                    painter.text(lcd.center_bottom() + Vec2::new(0.0, -4.0), egui::Align2::CENTER_BOTTOM,
                        format!("{seconds:.2} S · ROOT {}", midi_note_name(edited.root_note)),
                        eg_mono(8.5), EG_BONE.gamma_multiply(0.8));
                }
                // Marker drag: grab the nearest flag line on press.
                if response.drag_started()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let top_half = pos.y < lcd.center().y;
                    self.sampler_ui.dragging = markers
                        .iter()
                        .map(|(marker, _, _)| *marker)
                        .filter(|marker| edited.loop_on
                            || !matches!(marker, SamplerMarker::LoopStart | SamplerMarker::LoopEnd))
                        .min_by(|a, b| {
                            let score = |marker: &SamplerMarker| {
                                let looped = matches!(marker, SamplerMarker::LoopStart | SamplerMarker::LoopEnd);
                                // Prefer loop flags in the top half, region flags below.
                                let bias = if looped == top_half { 0.0 } else { 10.0 };
                                (x_of(sampler_marker_value(&edited, *marker)) - pos.x).abs() + bias
                            };
                            score(a).total_cmp(&score(b))
                        });
                }
                if response.dragged()
                    && let (Some(marker), Some(pos)) = (self.sampler_ui.dragging, response.interact_pointer_pos())
                {
                    let fraction = (pos.x - inner.left()) / inner.width().max(1.0);
                    set_sampler_marker(&mut edited, marker, fraction);
                    changed = true;
                }
                if response.drag_stopped() {
                    self.sampler_ui.dragging = None;
                }
                ui.add_space(10.0);

                // ---- knob rows.
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                    ui.horizontal(|ui| {
                        let mut root = f32::from(edited.root_note);
                        if chassis_knob(ui, "smp-root", "ROOT", &mut root, 0.0..=127.0, 60.0,
                            |v| midi_note_name(v.round() as u8),
                            "the key that plays the sample at its original pitch.")
                        {
                            edited.root_note = root.round().clamp(0.0, 127.0) as u8;
                            changed = true;
                        }
                        changed |= chassis_knob(ui, "smp-tune", "TUNE", &mut edited.tune_st, -24.0..=24.0, 0.0,
                            |v| format!("{:+.0} st", v.round()), "coarse pitch in semitones.");
                        if changed {
                            edited.tune_st = edited.tune_st.round();
                        }
                        changed |= chassis_knob(ui, "smp-fine", "FINE", &mut edited.fine_ct, -100.0..=100.0, 0.0,
                            |v| format!("{v:+.0} ct"), "fine pitch in cents.");
                        changed |= chassis_knob(ui, "smp-gain", "GAIN", &mut edited.gain, 0.0..=2.0, 1.0,
                            |v| if v <= 0.0001 { "-INF".into() } else { format!("{:+.1} dB", 20.0 * v.log10()) },
                            "output level of the sampler.");
                        changed |= chassis_knob(ui, "smp-vel", "VEL", &mut edited.velocity_sens, 0.0..=1.0, 0.8,
                            |v| format!("{:.0}%", v * 100.0), "how much key velocity changes the level.");
                        changed |= chassis_knob(ui, "smp-glide", "GLIDE", &mut edited.glide_s, 0.0..=1.0, 0.0,
                            |v| if v <= 0.0 { "OFF".into() } else { format!("{:.0} ms", v * 1000.0) },
                            "in mono, how long the pitch slides between notes.");
                    });
                    ui.horizontal(|ui| {
                        changed |= chassis_knob(ui, "smp-a", "ATTACK", &mut edited.attack_s, 0.0..=2.0, 0.002,
                            |v| format!("{:.0} ms", v * 1000.0), "time to reach full level after a key press.");
                        changed |= chassis_knob(ui, "smp-d", "DECAY", &mut edited.decay_s, 0.0..=4.0, 0.3,
                            |v| format!("{:.0} ms", v * 1000.0), "time to fall from full level to the sustain level.");
                        changed |= chassis_knob(ui, "smp-s", "SUSTAIN", &mut edited.sustain, 0.0..=1.0, 1.0,
                            |v| format!("{:.0}%", v * 100.0), "level held while the key stays down.");
                        changed |= chassis_knob(ui, "smp-r", "RELEASE", &mut edited.release_s, 0.0..=4.0, 0.25,
                            |v| format!("{:.0} ms", v * 1000.0), "fade time after the key is released.");
                        // Cutoff knob is logarithmic: 20 Hz .. 20 kHz.
                        let mut cutoff = (edited.cutoff_hz.clamp(20.0, 20_000.0) / 20.0).log10() / 3.0;
                        if chassis_knob(ui, "smp-cut", "CUTOFF", &mut cutoff, 0.0..=1.0, 1.0,
                            |v| {
                                let hz = 20.0 * 10.0_f32.powf(v * 3.0);
                                if hz >= 19_900.0 { "OPEN".into() } else if hz >= 1000.0 { format!("{:.1} k", hz / 1000.0) } else { format!("{hz:.0} Hz") }
                            },
                            "low-pass filter cutoff. turn down to darken the sound.")
                        {
                            edited.cutoff_hz = 20.0 * 10.0_f32.powf(cutoff * 3.0);
                            changed = true;
                        }
                        changed |= chassis_knob(ui, "smp-res", "RES", &mut edited.resonance, 0.0..=1.0, 0.0,
                            |v| format!("{:.0}%", v * 100.0), "filter resonance: a peak at the cutoff.");
                    });
                });
            });
            ui.add_space(6.0);
            // ---- two-octave keyboard from the root's octave.
            let base = (edited.root_note / 12).saturating_sub(1) * 12;
            let whites: [u8; 15] = [0, 2, 4, 5, 7, 9, 11, 12, 14, 16, 17, 19, 21, 23, 24];
            let width = ui.available_width().min(620.0);
            let key_width = width / whites.len() as f32;
            let (area, _) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::hover());
            let painter = ui.painter_at(area);
            let held = self.sampler_ui.pressed.map(|(_, note)| note);
            let mut blacks = Vec::new();
            for (index, semitone) in whites.iter().enumerate() {
                let note = base.saturating_add(*semitone).min(127);
                let rect = Rect::from_min_size(Pos2::new(area.left() + index as f32 * key_width, area.top()),
                    Vec2::new(key_width - 2.0, 30.0));
                if matches!(semitone % 12, 0 | 2 | 5 | 7 | 9) && *semitone < 24 {
                    let x = rect.right() + 1.0 - key_width * 0.23;
                    blacks.push((Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(key_width * 0.46, 17.0)),
                        note + 1));
                }
                painter.rect_filled(rect, 3.0, if held == Some(note) { EG_EMBER.gamma_multiply(0.7) } else { CHASSIS_KEY });
                painter.rect_stroke(rect, 3.0, Stroke::new(1.0_f32, CHASSIS_EDGE), egui::StrokeKind::Inside);
                if note == edited.root_note {
                    painter.rect_filled(Rect::from_min_size(rect.left_bottom() - Vec2::new(0.0, 3.0),
                        Vec2::new(rect.width(), 3.0)), 0.0, EG_EMBER);
                }
                if semitone % 12 == 0 {
                    painter.text(rect.center_bottom() - Vec2::new(0.0, 7.0), egui::Align2::CENTER_CENTER,
                        midi_note_name(note), eg_mono(8.5), CHASSIS_DIM);
                }
            }
            for (rect, note) in &blacks {
                painter.rect_filled(*rect, 2.0, if held == Some(*note) { EG_EMBER } else { EG_CHASSIS_INK });
            }
            let response = ui.interact(area, ui.id().with(("sampler-keys", track_id)), Sense::click_and_drag())
                .on_hover_text("click or drag along the keys to play the sampler. the orange bar marks the root key.");
            if response.is_pointer_button_down_on()
                && let Some(pos) = ui.input(|input| input.pointer.interact_pos())
            {
                key_target = blacks.iter().find(|(rect, _)| rect.contains(pos)).map(|(_, note)| *note)
                    .or_else(|| {
                        let index = ((pos.x - area.left()) / key_width).floor();
                        (0.0..whites.len() as f32).contains(&index)
                            .then(|| base.saturating_add(whites[index as usize]).min(127))
                    });
            }
        });
        let panel = frame.response.rect;
        self.sampler_ui.drop_rect = Some(panel);
        if let Some(sample) = library_sample_drop_on(ui, panel) {
            self.set_sampler_sample(track_id, sample);
        }
        if self.sampler_ui.pressed.map(|(_, note)| note) != key_target {
            if let Some(previous) = self.sampler_ui.pressed.take() {
                self.stop_audition_note(previous);
            }
            self.sampler_ui.pressed = key_target.and_then(|note| self.start_audition_note_velocity(note, 100));
        }
        if changed {
            self.edit_sampler(track_id, false, |state| {
                let sample = state.sample.take();
                *state = SamplerState { sample, ..edited };
            });
        }
        if clear {
            self.edit_sampler(track_id, true, |state| state.sample = None);
        }
        if load && let Some(path) = Self::pick_path(false, true) {
            self.set_sampler_file(track_id, path);
        }
    }
}

#[cfg(test)]
mod sampler_ui_tests {
    use super::*;

    #[test]
    fn markers_stay_ordered_inside_the_play_region() {
        let mut state = SamplerState::default();
        set_sampler_marker(&mut state, SamplerMarker::Start, 0.9);
        assert!(state.start < state.end);
        set_sampler_marker(&mut state, SamplerMarker::End, 0.1);
        assert!(state.end > state.start);
        let mut state = SamplerState::default();
        set_sampler_marker(&mut state, SamplerMarker::LoopStart, 0.8);
        set_sampler_marker(&mut state, SamplerMarker::LoopEnd, 0.2);
        assert!(state.loop_start < state.loop_end);
        set_sampler_marker(&mut state, SamplerMarker::End, 0.5);
        assert!(state.loop_end <= state.end && state.loop_start <= state.loop_end);
    }

    #[test]
    fn open_in_sampler_makes_a_sampler_track_that_renders_offline() {
        let dir = std::env::temp_dir().join(format!("rusty-sampler-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..4_800 {
            let v = ((i as f32 * 0.05).sin() * 12_000.0) as i16;
            writer.write_sample(v).unwrap();
        }
        writer.finalize().unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        let before = studio.project.tracks.len();
        studio.open_in_sampler(path.clone());
        assert_eq!(studio.project.tracks.len(), before + 1);
        let track_id = studio.selected_track.unwrap();
        assert_eq!(studio.native_kind(track_id), Some(NativeKind::Sampler));
        assert_eq!(studio.project.track_mut(track_id).unwrap().name, "tone");
        // Offline graphs wait for the decode, so the sampler has its sample.
        assert!(studio.compiled_graph_with_live(false).is_ok());
        let sample = SampleRef::File { path };
        assert_eq!(studio.native_samples.status(&sample), NativeSampleStatus::Ready);
        assert_eq!(studio.native_samples.ready(&sample).unwrap().frames.len(), 4_800);
        let text = serde_json::to_string(&studio.project).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&text).unwrap(), studio.project);
        let _ = fs::remove_dir_all(dir);
    }
}
