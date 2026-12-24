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

/// One rendered frame's clipped, layered sampler drop hit geometry. Drop
/// targeting only uses this snapshot while it still matches the immediately
/// preceding rendered frame, live track/instrument, detail layout and
/// topmost egui layer.
#[derive(Clone, Debug)]
struct SamplerDropGeometry {
    pass_nr: u64,
    generation: u64,
    track: u64,
    instrument_uid: u64,
    content_rect: Rect,
    detail_height: f32,
    detail_rect: Rect,
    clip_rect: Rect,
    layer_id: egui::LayerId,
    base_rect: Rect,
    zone_rect: Option<Rect>,
    #[cfg(test)]
    raw_base_rect: Rect,
    #[cfg(test)]
    raw_zone_rect: Option<Rect>,
    #[cfg(test)]
    test_fixture: bool,
}

#[derive(Default)]
struct SamplerUi {
    dragging: Option<SamplerMarker>,
    /// Keyboard note held by the pointer, as (graph node, note).
    pressed: Option<(u32, u8)>,
    /// Last rendered sampler drop hit geometry; cleared at frame start.
    drop_geometry: Option<SamplerDropGeometry>,
    /// Selected zone row in the zone map.
    selected_zone: Option<usize>,
    /// Selected slice row in the slice bar.
    selected_slice: Option<usize>,
    /// Hot-swap sample still decoding; the current one plays until it is ready.
    swap: Option<SamplerSwap>,
    /// Substitute the native chooser output only in full-frame UI tests.
    #[cfg(test)]
    zone_picker_output: Option<Vec<u8>>,
}

/// One hot-swap decode, kept out of the shared cache until it succeeds.
struct SamplerSwap {
    track: u64,
    instrument: u64,
    /// The sampler's sample when the swap was asked for.
    current: Option<SampleRef>,
    generation: u64,
    sample: SampleRef,
    decode: NativeSampleCache,
}

impl SamplerUi {
    fn clear_drop_geometry(&mut self) {
        self.drop_geometry = None;
    }

    #[cfg(test)]
    fn set_test_drop_rects(&mut self, base: Rect, zone: Option<Rect>) {
        self.drop_geometry = Some(SamplerDropGeometry {
            pass_nr: 0,
            generation: 0,
            track: 0,
            instrument_uid: 0,
            content_rect: Rect::NOTHING,
            detail_height: 0.0,
            detail_rect: Rect::NOTHING,
            clip_rect: Rect::NOTHING,
            layer_id: egui::LayerId::background(),
            base_rect: base,
            zone_rect: zone,
            raw_base_rect: base,
            raw_zone_rect: zone,
            test_fixture: true,
        });
    }

    #[cfg(test)]
    fn set_test_zone_rect(&mut self, zone: Option<Rect>) {
        if let Some(geometry) = self.drop_geometry.as_mut() {
            geometry.zone_rect = zone;
            geometry.raw_zone_rect = zone;
        }
    }
}

/// Largest zone list the sampler keeps, matching the engine's match array.
const MAX_SAMPLER_ZONES: usize = 256;

/// Note name in a file stem, e.g. `Piano_C#4.wav` -> 61. The last valid
/// token wins, so takes and numbers before the note do not matter.
fn note_name_from_path(path: &Path) -> Option<u8> {
    let stem = path.file_stem()?.to_string_lossy().to_uppercase();
    let bytes = stem.as_bytes();
    let mut found = None;
    let mut index = 0;
    while index < bytes.len() {
        let letter = bytes[index];
        index += 1;
        let semitone = match letter {
            b'C' => 0,
            b'D' => 2,
            b'E' => 4,
            b'F' => 5,
            b'G' => 7,
            b'A' => 9,
            b'B' => 11,
            _ => continue,
        };
        let mut accidental = 0_i32;
        if index < bytes.len() && bytes[index] == b'#' {
            accidental = 1;
            index += 1;
        } else if index < bytes.len() && bytes[index] == b'B' {
            accidental = -1;
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'-' {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == start {
            continue;
        }
        let Ok(octave) = stem[start..index].parse::<i32>() else {
            continue;
        };
        let note = (octave + 1) * 12 + semitone + accidental;
        if (0..=127).contains(&note) {
            found = Some(note as u8);
        }
    }
    found
}

/// MIDI note of a decoded sample: YIN on its mono mix, rounded.
fn detected_note(frames: &[StereoFrame], rate: u32) -> Option<u8> {
    let mono: Vec<f32> = frames
        .iter()
        .map(|frame| (frame.left + frame.right) * 0.5)
        .collect();
    let hz = daw_engine::analysis::detect_pitch_hz(&mono, rate)?;
    let note = (69.0 + 12.0 * (hz / 440.0).log2()).round();
    (0.0..=127.0).contains(&note).then_some(note as u8)
}

/// Zenity appends a newline. Preserve spaces and ordinary punctuation in
/// filenames and reject a malformed selection instead of opening a lossy path.
fn sampler_zone_paths(output: &[u8]) -> Result<Vec<PathBuf>, &'static str> {
    let output = std::str::from_utf8(output).map_err(|_| "choose files with UTF-8 names")?;
    let output = output.strip_suffix('\n').unwrap_or(output);
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let paths: Vec<_> = output.split('\u{1f}').map(PathBuf::from).collect();
    if paths.iter().any(|path| !path.is_absolute()) {
        return Err("invalid file selection");
    }
    Ok(paths)
}

/// Zones for a batch of chosen or dropped files. YIN decides the key; a filename note
/// name is the explicit alternative. Files landing on the same key join one
/// round-robin group, so repeated hits alternate instead of doubling.
fn zones_from_files(
    paths: &[PathBuf],
    mut frames: impl FnMut(&SampleRef) -> Option<Arc<[StereoFrame]>>,
    rate: u32,
    existing: &[SamplerZone],
) -> Vec<SamplerZone> {
    let mut groups: BTreeMap<u8, (u8, u8)> = BTreeMap::new();
    for zone in existing {
        if zone.key_low == zone.key_high && zone.group != 0 {
            groups.insert(zone.key_low, (zone.group, zone.seq_position));
        }
    }
    let mut next_group = existing
        .iter()
        .map(|zone| zone.group)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let mut zones = Vec::new();
    for path in paths {
        if existing.len() + zones.len() >= MAX_SAMPLER_ZONES {
            break;
        }
        let sample = SampleRef::File { path: path.clone() };
        let Some(decoded) = frames(&sample) else { continue };
        let note = detected_note(&decoded, rate).or_else(|| note_name_from_path(path));
        let Some(note) = note else { continue };
        let (group, seq_position) = match groups.get_mut(&note) {
            Some((group, position)) => {
                *position = position.saturating_add(1);
                (*group, *position)
            }
            None => {
                let group = next_group;
                next_group = next_group.saturating_add(1);
                groups.insert(note, (group, 1));
                (group, 1)
            }
        };
        zones.push(SamplerZone {
            sample,
            key_low: note,
            key_high: note,
            vel_low: 0,
            vel_high: 127,
            root_note: note,
            gain: 1.0,
            tune_st: 0.0,
            group,
            seq_position,
        });
    }
    zones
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
        if self.arrangement_frozen_track(track_id) {
            self.status = "unfreeze the track in arrangement to edit the sampler".into();
            return;
        }
        self.native_samples.retry_failed();
        self.native_samples.request(&sample);
        let name = sample.label();
        self.edit_sampler(track_id, true, |state| state.sample = Some(sample));
        self.status = format!("sampler: {name}");
    }

    /// Decode `sample`, then swap it into the armed sampler. The newest click
    /// wins, and a file that cannot be read changes nothing.
    fn request_sampler_swap(&mut self, track: u64, sample: SampleRef) {
        self.sampler_ui.swap = None;
        if let Some(reason) = self.sampler_swap_lock(track) {
            self.status = reason.into();
            return;
        }
        let Some((instrument, current)) = self.flat_sampler(track) else { return };
        let mut decode = NativeSampleCache::default();
        decode.set_rate(self.sample_rate);
        decode.request(&sample);
        self.status = format!("sampler: loading {} · current sound stays until ready", sample.label());
        self.sampler_ui.swap = Some(SamplerSwap {
            track,
            instrument,
            current,
            generation: self.factory.previewer.clear_generation,
            sample,
            decode,
        });
    }

    fn sampler_swap_lock(&self, track: u64) -> Option<&'static str> {
        if self.recorder.is_some() || self.midi_take.is_some() {
            Some("finish the take before swapping instruments")
        } else if self.arrangement_frozen_track(track) {
            Some("unfreeze the track in arrangement to edit the sampler")
        } else {
            None
        }
    }

    /// The uid and sample of the sampler that is this track's instrument.
    fn flat_sampler(&self, track: u64) -> Option<(u64, Option<SampleRef>)> {
        let instrument = self.project.tracks.iter()
            .find(|candidate| candidate.id == track)?
            .instrument.as_ref()
            .filter(|instrument| instrument.bank == SAMPLER_BANK)?;
        Some((instrument.uid, instrument.sampler.as_ref().and_then(|state| state.sample.clone())))
    }

    /// Called once per frame: finish a hot-swap whose sample is decoded.
    fn poll_sampler_swap(&mut self, ctx: &egui::Context) {
        let Some(swap) = self.sampler_ui.swap.as_mut() else { return };
        swap.decode.poll();
        match swap.decode.status(&swap.sample) {
            NativeSampleStatus::Loading => {
                ctx.request_repaint_after(Duration::from_millis(30));
                return;
            }
            NativeSampleStatus::Failed(error) => {
                self.sampler_ui.swap = None;
                self.status = format!("sampler unchanged: {error}");
                return;
            }
            NativeSampleStatus::Ready => {}
        }
        let Some(mut swap) = self.sampler_ui.swap.take() else { return };
        if swap.generation != self.factory.previewer.clear_generation
            || swap.decode.rate != self.sample_rate
            || self.flat_sampler(swap.track) != Some((swap.instrument, swap.current.clone()))
        {
            self.status = "sampler unchanged: target changed while loading".into();
            return;
        }
        if let Some(reason) = self.sampler_swap_lock(swap.track) {
            self.status = format!("sampler unchanged: {reason}");
            return;
        }
        let Some(slot) = swap.decode.slots.remove(&swap.sample) else { return };
        // The swap is one undo step of its own, whatever else this frame edits.
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        self.native_samples.slots.insert(swap.sample.clone(), slot);
        self.status = format!("hot-swapped to {} · undo restores the previous sample", swap.sample.label());
        self.edit_sampler(swap.track, true, |state| state.sample = Some(swap.sample));
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        // Keep the replaced buffer, so undo during playback has no gap.
        let mut keep: HashSet<_> = project_native_samples(&self.project).into_iter().collect();
        keep.extend(swap.current);
        self.native_samples.slots.retain(|sample, _| keep.contains(sample));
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

    /// One modal choice captures all paths. The selected track remains the
    /// owner of the map throughout the choice, independent of pointer motion.
    fn choose_sampler_zones(&mut self, track_id: u64) {
        if self.free_sampler_zones(track_id).is_none() {
            return;
        }
        #[cfg(test)]
        if let Some(output) = self.sampler_ui.zone_picker_output.take() {
            self.add_chosen_sampler_zones(track_id, &output);
            return;
        }
        self.open_file_window(
            &[
                "--file-selection", "--multiple", "--separator=\u{1f}",
                "--title=Add sampler zones",
                "--file-filter=Audio files | *.wav *.flac *.mp3 *.ogg *.m4a *.aiff *.WAV *.FLAC *.MP3 *.OGG *.M4A *.AIFF",
                "--file-filter=All files | *",
            ],
            move |studio, answer| match answer {
                Answer::Confirmed(output) => studio.add_chosen_sampler_zones(track_id, &output),
                Answer::Cancelled => {}
                Answer::Failed(error) => studio.error = Some(error),
            },
        );
    }

    /// How many zones the track's sampler can still take, or None with the
    /// reason in the footer.
    fn free_sampler_zones(&mut self, track_id: u64) -> Option<usize> {
        if self.arrangement_frozen_track(track_id) {
            self.status = "unfreeze the track in arrangement to edit the sampler".into();
            return None;
        }
        let instrument = self.project.tracks.iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.bank == SAMPLER_BANK)?;
        let used = instrument.sampler.as_ref().map_or(0, |state| state.zones.len());
        let remaining = MAX_SAMPLER_ZONES.saturating_sub(used);
        if remaining == 0 {
            self.status = "sampler: zone map full".into();
            return None;
        }
        Some(remaining)
    }

    fn add_chosen_sampler_zones(&mut self, track_id: u64, output: &[u8]) {
        let Some(remaining) = self.free_sampler_zones(track_id) else { return };
        match sampler_zone_paths(output) {
            Ok(paths) if paths.is_empty() => {}
            Ok(paths) if paths.len() > remaining => {
                self.status = format!("sampler: choose at most {remaining} more files");
            }
            Ok(paths) => self.add_sampler_zones(track_id, &paths),
            Err(message) => self.error = Some(format!("sampler: {message}")),
        }
    }

    /// Add all selected zones in one project edit. Decoding still waits on
    /// the UI thread, never on the audio callback.
    fn add_sampler_zones(&mut self, track_id: u64, paths: &[PathBuf]) {
        if self.arrangement_frozen_track(track_id) {
            self.status = "unfreeze the track in arrangement to edit the sampler".into();
            return;
        }
        self.native_samples.set_rate(self.sample_rate);
        let rate = self.sample_rate;
        let existing = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .map(|sampler| sampler.zones.clone())
            .unwrap_or_default();
        // A path and rate are not a file version. Stage fresh decodes in a
        // separate cache so bad audio never evicts a working base, pad or
        // zone. Only publish the buffers that produced accepted zones.
        let mut staged = NativeSampleCache::default();
        staged.set_rate(rate);
        let referenced: HashSet<_> = project_native_samples(&self.project).into_iter().collect();
        let cache = &mut self.native_samples;
        let mut conflict = false;
        let zones = zones_from_files(paths, |sample| {
            let decoded = staged.frames(sample, true)?;
            if decoded.is_empty() {
                return None;
            }
            // One project key cannot play two versions. Keep the original
            // buffer when another voice is already using this path.
            if referenced.contains(sample) && let Some(slot) = cache.slots.get(sample) {
                let loading = matches!(slot, NativeSampleSlot::Loading(_));
                if let Some(live) = cache.frames(sample, true) {
                    // Waiting here can consume a completion before the normal
                    // poll sees it. The running graph still needs that sample
                    // even if the new zone is rejected or has no pitch.
                    self.soundfont_rebuild_pending |= loading;
                    if live != decoded {
                        conflict = true;
                        return None;
                    }
                    return Some(live);
                }
            }
            Some(decoded)
        }, rate, &existing);
        let added = zones.len();
        if added > 0 {
            for zone in &zones {
                if referenced.contains(&zone.sample) && cache.ready(&zone.sample).is_some() {
                    continue;
                }
                if let Some(slot) = staged.slots.remove(&zone.sample) {
                    cache.slots.insert(zone.sample.clone(), slot);
                }
            }
            self.edit_sampler(track_id, true, |state| state.zones.extend(zones));
        }
        self.status = if conflict {
            format!("sampler: {added} added · file changed while in use. save it under a different name")
        } else if added == 0 {
            "sampler: no playable samples with a detectable pitch or note name".into()
        } else if added < paths.len() {
            format!("sampler: {added} zones added · {} files skipped", paths.len() - added)
        } else {
            format!("sampler: {added} zone(s) added")
        };
    }

    /// Cut the current sample into slices mapped from C1 up. One project edit,
    /// so the whole operation is one undo step.
    fn slice_sampler(&mut self, track_id: u64, mode: daw_engine::slicing::SliceMode) {
        let Some(frames) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .and_then(|sampler| sampler.sample.as_ref())
            .and_then(|sample| self.native_samples.ready(sample))
            .map(|ready| ready.frames.clone())
        else {
            self.status = "sampler: load a sample before slicing".into();
            return;
        };
        let starts = daw_engine::slicing::slice_starts(&frames, self.sample_rate, mode);
        if starts.len() < 2 {
            self.status = "sampler: no slices found".into();
            return;
        }
        let len = frames.len().max(1) as f32;
        let slices: Vec<SamplerSlice> = starts
            .iter()
            .enumerate()
            .map(|(index, start)| {
                let end = starts
                    .get(index + 1)
                    .copied()
                    .unwrap_or(frames.len() as u64);
                SamplerSlice {
                    start: *start as f32 / len,
                    end: (end as f32 / len).min(1.0),
                    key: (36 + index).min(127) as u8,
                    one_shot: true,
                    gain: 1.0,
                    pitch_st: 0.0,
                }
            })
            .collect();
        let count = slices.len();
        self.edit_sampler(track_id, true, |state| state.slices = slices);
        self.sampler_ui.selected_slice = None;
        self.status = format!("sampler: {count} slices from C1");
    }

    fn draw_sampler_device(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let instrument_uid = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .filter(|instrument| instrument.bank == SAMPLER_BANK)
            .map(|instrument| instrument.uid);
        self.sampler_ui.clear_drop_geometry();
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
        // Zone structure is baked into the graph, so it needs a rebuild.
        let mut rebuild = false;
        let mut load = false;
        let mut add_zones = false;
        let mut clear = false;
        let mut slice = false;
        let mut key_target: Option<u8> = None;
        let mut zone_raw = None;
        let clip_rect = ui.clip_rect().intersect(ui.ctx().content_rect());
        let pass_nr = ui.ctx().cumulative_pass_nr();
        let content_rect = ui.ctx().content_rect();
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
                if chassis_key(ui, "SLICE", false, 52.0)
                    .on_hover_text("cut the sample at its transients and map the slices from C1 up.")
                    .clicked()
                {
                    slice = true;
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
                    ui.horizontal(|ui| {
                        let mut filter = f32::from(edited.filter_type as u8);
                        if chassis_knob(ui, "smp-ftype", "FILTER", &mut filter, 0.0..=3.0, 0.0,
                            |v| match v.round() as u8 {
                                1 => "HIGH".into(),
                                2 => "BAND".into(),
                                3 => "NOTCH".into(),
                                _ => "LOW".into(),
                            },
                            "filter shape: low-pass, high-pass, band-pass or notch.")
                        {
                            edited.filter_type = daw_core::SamplerFilterType::from_index(filter.round() as u8);
                            changed = true;
                        }
                        let mut slope = f32::from(edited.filter_slope as u8);
                        if chassis_knob(ui, "smp-slope", "SLOPE", &mut slope, 0.0..=1.0, 0.0,
                            |v| if v.round() >= 1.0 { "24 dB".into() } else { "12 dB".into() },
                            "filter steepness: gentle or steep.")
                        {
                            edited.filter_slope = daw_core::FilterSlope::from_index(slope.round() as u8);
                            changed = true;
                        }
                        changed |= chassis_knob(ui, "smp-fenv", "ENV AMT", &mut edited.filter_env_amount, 0.0..=1.0, 0.0,
                            |v| format!("{:.0}%", v * 100.0), "how far the filter envelope opens the cutoff.");
                        let mut target = f32::from(edited.lfo_target as u8);
                        if chassis_knob(ui, "smp-lfo-target", "LFO →", &mut target, 0.0..=3.0, 0.0,
                            |v| match v.round() as u8 {
                                1 => "PITCH".into(),
                                2 => "FILTER".into(),
                                3 => "AMP".into(),
                                _ => "OFF".into(),
                            },
                            "where the LFO goes.")
                        {
                            edited.lfo_target = daw_core::LfoTarget::from_index(target.round() as u8);
                            changed = true;
                        }
                        changed |= chassis_knob(ui, "smp-lfo-rate", "LFO RATE", &mut edited.lfo_rate_hz, 0.05..=20.0, 1.0,
                            |v| format!("{v:.2} Hz"), "LFO speed.");
                        changed |= chassis_knob(ui, "smp-lfo-depth", "LFO DEPTH", &mut edited.lfo_depth, 0.0..=1.0, 0.0,
                            |v| format!("{:.0}%", v * 100.0), "how strong the LFO is.");
                    });
                    ui.horizontal(|ui| {
                        changed |= chassis_knob(ui, "smp-fenv-a", "F. ATK", &mut edited.filter_env_attack_s, 0.0..=2.0, 0.002,
                            |v| format!("{:.0} ms", v * 1000.0), "filter envelope attack.");
                        changed |= chassis_knob(ui, "smp-fenv-d", "F. DEC", &mut edited.filter_env_decay_s, 0.0..=4.0, 0.3,
                            |v| format!("{:.0} ms", v * 1000.0), "filter envelope decay.");
                        changed |= chassis_knob(ui, "smp-fenv-s", "F. SUS", &mut edited.filter_env_sustain, 0.0..=1.0, 1.0,
                            |v| format!("{:.0}%", v * 100.0), "filter envelope sustain.");
                        changed |= chassis_knob(ui, "smp-fenv-r", "F. REL", &mut edited.filter_env_release_s, 0.0..=4.0, 0.25,
                            |v| format!("{:.0} ms", v * 1000.0), "filter envelope release.");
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

            // ---- zone map: keys across, velocity up. ADD ZONES keeps the
            // base sample intact and maps one or more files together.
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("ZONE MAP").font(eg_mono(9.0)).color(EG_ASH));
                add_zones = chassis_key(ui, "ADD ZONES", false, 78.0)
                    .help("ADD ZONES", "choose one or more audio files to map by pitch. undo removes the batch.")
                    .clicked();
                let (label, tip) = match edited.round_robin {
                    RoundRobinMode::Cycle => ("RR CYCLE", "round robin takes the next zone in a group."),
                    RoundRobinMode::Random => ("RR RANDOM", "round robin takes a seeded random zone in a group."),
                };
                if chassis_key(ui, label, false, 72.0).on_hover_text(tip).clicked() {
                    edited.round_robin = match edited.round_robin {
                        RoundRobinMode::Cycle => RoundRobinMode::Random,
                        RoundRobinMode::Random => RoundRobinMode::Cycle,
                    };
                    changed = true;
                    rebuild = true;
                }
                if let Some(index) = self.sampler_ui.selected_zone
                    && chassis_key(ui, "DELETE ZONE", false, 88.0)
                        .on_hover_text("remove the selected zone.")
                        .clicked()
                {
                    if index < edited.zones.len() {
                        edited.zones.remove(index);
                    }
                    self.sampler_ui.selected_zone = None;
                    changed = true;
                    rebuild = true;
                }
            });
            let map_width = ui.available_width().min(620.0);
            let (map, map_response) =
                ui.allocate_exact_size(Vec2::new(map_width, 84.0), Sense::click());
            let painter = ui.painter_at(map);
            let x_of = |key: f32| map.left() + (key / 128.0) * map.width();
            let y_of =
                |velocity: f32| map.bottom() - (velocity / 127.0).clamp(0.0, 1.0) * map.height();
            painter.rect_filled(map, 2.0, EG_VOID.gamma_multiply(0.55));
            for band in 1..4 {
                let y = y_of(band as f32 * 32.0);
                painter.line_segment(
                    [Pos2::new(map.left(), y), Pos2::new(map.right(), y)],
                    Stroke::new(1.0_f32, CHASSIS_EDGE.gamma_multiply(0.7)),
                );
            }
            for key in (0..=127).step_by(12) {
                let x = x_of(key as f32);
                painter.line_segment(
                    [Pos2::new(x, map.top()), Pos2::new(x, map.bottom())],
                    Stroke::new(1.0_f32, CHASSIS_EDGE.gamma_multiply(0.5)),
                );
                painter.text(
                    Pos2::new(x + 2.0, map.bottom() - 2.0),
                    egui::Align2::LEFT_BOTTOM,
                    midi_note_name(key),
                    eg_mono(7.5),
                    CHASSIS_DIM,
                );
            }
            let palette = [EG_EMBER, EG_BONE, EG_SMOKE, EG_ASH];
            let selected = self.sampler_ui.selected_zone;
            for (index, zone) in edited.zones.iter().enumerate() {
                let rect = Rect::from_min_max(
                    Pos2::new(
                        x_of(f32::from(zone.key_low)),
                        y_of(f32::from(zone.vel_high)),
                    ),
                    Pos2::new(
                        x_of(f32::from(zone.key_high) + 1.0),
                        y_of(f32::from(zone.vel_low)),
                    ),
                );
                let color = palette[usize::from(zone.group.max(1)) % palette.len()];
                painter.rect_filled(rect, 1.0, color.gamma_multiply(0.30));
                painter.rect_stroke(
                    rect,
                    1.0,
                    Stroke::new(if selected == Some(index) { 2.0 } else { 1.0_f32 }, color),
                    egui::StrokeKind::Inside,
                );
            }
            if edited.zones.is_empty() {
                painter.text(
                    map.center(),
                    egui::Align2::CENTER_CENTER,
                    "CHOOSE ADD ZONES TO MAP AUDIO FILES",
                    eg_mono(9.0),
                    EG_ASH,
                );
            }
            if map_response.clicked()
                && let Some(pos) = map_response.interact_pointer_pos()
            {
                self.sampler_ui.selected_zone = edited
                    .zones
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, zone)| {
                        pos.x >= x_of(f32::from(zone.key_low))
                            && pos.x <= x_of(f32::from(zone.key_high) + 1.0)
                            && pos.y >= y_of(f32::from(zone.vel_high))
                            && pos.y <= y_of(f32::from(zone.vel_low))
                    })
                    .map(|(index, _)| index);
            }
            zone_raw = Some(map);
            if let Some(index) = self.sampler_ui.selected_zone {
                if let Some(zone) = edited.zones.get_mut(index) {
                    ui.horizontal(|ui| {
                        let mut key_low = f32::from(zone.key_low);
                        if chassis_knob(ui, "zone-key-lo", "KEY LO", &mut key_low, 0.0..=127.0, 0.0,
                            |v| midi_note_name(v.round() as u8), "lowest key of the selected zone.")
                        {
                            zone.key_low = (key_low.round() as u8).min(zone.key_high);
                            changed = true;
                            rebuild = true;
                        }
                        let mut key_high = f32::from(zone.key_high);
                        if chassis_knob(ui, "zone-key-hi", "KEY HI", &mut key_high, 0.0..=127.0, 127.0,
                            |v| midi_note_name(v.round() as u8), "highest key of the selected zone.")
                        {
                            zone.key_high = (key_high.round() as u8).max(zone.key_low);
                            changed = true;
                            rebuild = true;
                        }
                        let mut vel_low = f32::from(zone.vel_low);
                        if chassis_knob(ui, "zone-vel-lo", "VEL LO", &mut vel_low, 0.0..=127.0, 0.0,
                            |v| format!("{v:.0}"), "lowest velocity of the selected zone.")
                        {
                            zone.vel_low = (vel_low.round() as u8).min(zone.vel_high);
                            changed = true;
                            rebuild = true;
                        }
                        let mut vel_high = f32::from(zone.vel_high);
                        if chassis_knob(ui, "zone-vel-hi", "VEL HI", &mut vel_high, 0.0..=127.0, 127.0,
                            |v| format!("{v:.0}"), "highest velocity of the selected zone.")
                        {
                            zone.vel_high = (vel_high.round() as u8).max(zone.vel_low);
                            changed = true;
                            rebuild = true;
                        }
                        let mut root = f32::from(zone.root_note);
                        if chassis_knob(ui, "zone-root", "ROOT", &mut root, 0.0..=127.0, 60.0,
                            |v| midi_note_name(v.round() as u8), "key that plays the zone at its recorded pitch.")
                        {
                            zone.root_note = root.round().clamp(0.0, 127.0) as u8;
                            changed = true;
                            rebuild = true;
                        }
                        changed |= chassis_knob(ui, "zone-gain", "GAIN", &mut zone.gain, 0.0..=2.0, 1.0,
                            |v| if v <= 0.0001 { "-INF".into() } else { format!("{:+.1} dB", 20.0 * v.log10()) },
                            "level of the selected zone.");
                        changed |= chassis_knob(ui, "zone-tune", "TUNE", &mut zone.tune_st, -24.0..=24.0, 0.0,
                            |v| format!("{:+.0} st", v.round()), "coarse pitch of the selected zone.");
                        let mut group = f32::from(zone.group);
                        if chassis_knob(ui, "zone-group", "RR", &mut group, 0.0..=255.0, 0.0,
                            |v| if v < 0.5 { "OFF".into() } else { format!("{v:.0}") },
                            "round-robin group; zones of one group alternate.")
                        {
                            zone.group = group.round() as u8;
                            changed = true;
                            rebuild = true;
                        }
                    });
                } else {
                    self.sampler_ui.selected_zone = None;
                }
            }

            // ---- slice bar: one block per slice, mapped from C1 up.
            if !edited.slices.is_empty() {
                ui.add_space(4.0);
                let bar_width = ui.available_width().min(620.0);
                let (bar, bar_response) =
                    ui.allocate_exact_size(Vec2::new(bar_width, 20.0), Sense::click());
                let painter = ui.painter_at(bar);
                for (index, slice) in edited.slices.iter().enumerate() {
                    let x0 = bar.left() + slice.start.clamp(0.0, 1.0) * bar.width();
                    let x1 = bar.left() + slice.end.clamp(0.0, 1.0) * bar.width();
                    let rect = Rect::from_min_max(
                        Pos2::new(x0, bar.top()),
                        Pos2::new(x1.max(x0 + 1.0), bar.bottom()),
                    );
                    let selected = self.sampler_ui.selected_slice == Some(index);
                    painter.rect_filled(
                        rect,
                        1.0,
                        if selected {
                            EG_EMBER
                        } else {
                            EG_SMOKE.gamma_multiply(0.6)
                        },
                    );
                    painter.rect_stroke(
                        rect,
                        1.0,
                        Stroke::new(1.0_f32, EG_EMBER),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        midi_note_name(slice.key),
                        eg_mono(7.5),
                        EG_VOID,
                    );
                }
                if bar_response.clicked()
                    && let Some(pos) = bar_response.interact_pointer_pos()
                {
                    let fraction =
                        ((pos.x - bar.left()) / bar.width().max(1.0)).clamp(0.0, 1.0);
                    self.sampler_ui.selected_slice = edited
                        .slices
                        .iter()
                        .position(|slice| fraction >= slice.start && fraction < slice.end);
                }
                let mut delete_slice = None;
                if let Some(index) = self.sampler_ui.selected_slice {
                    if let Some(slice) = edited.slices.get_mut(index) {
                        ui.horizontal(|ui| {
                            let mut key = f32::from(slice.key);
                            if chassis_knob(ui, "slice-key", "KEY", &mut key, 0.0..=127.0, 36.0,
                                |v| midi_note_name(v.round() as u8), "key that plays the selected slice.")
                            {
                                slice.key = key.round().clamp(0.0, 127.0) as u8;
                                changed = true;
                                rebuild = true;
                            }
                            changed |= chassis_knob(ui, "slice-gain", "GAIN", &mut slice.gain, 0.0..=2.0, 1.0,
                                |v| if v <= 0.0001 { "-INF".into() } else { format!("{:+.1} dB", 20.0 * v.log10()) },
                                "level of the selected slice.");
                            changed |= chassis_knob(ui, "slice-pitch", "PITCH", &mut slice.pitch_st, -24.0..=24.0, 0.0,
                                |v| format!("{:+.0} st", v.round()), "pitch of the selected slice.");
                            if chassis_key(ui, if slice.one_shot { "ONE-SHOT" } else { "GATE" }, slice.one_shot, 68.0)
                                .on_hover_text("one-shot holds to the end; gate follows the key.")
                                .clicked()
                            {
                                slice.one_shot = !slice.one_shot;
                                changed = true;
                                rebuild = true;
                            }
                            if chassis_key(ui, "DELETE SLICE", false, 88.0).clicked() {
                                delete_slice = Some(index);
                            }
                        });
                    } else {
                        self.sampler_ui.selected_slice = None;
                    }
                }
                if let Some(index) = delete_slice {
                    edited.slices.remove(index);
                    self.sampler_ui.selected_slice = None;
                    changed = true;
                    rebuild = true;
                }
            }
        });
        let panel = frame.response.rect;
        if let Some(instrument_uid) = instrument_uid {
            self.sampler_ui.drop_geometry = Some(SamplerDropGeometry {
                pass_nr,
                generation: self.factory.previewer.clear_generation,
                track: track_id,
                instrument_uid,
                content_rect,
                detail_height: self.detail_height,
                detail_rect: self.detail_rect,
                clip_rect,
                layer_id: frame.response.layer_id,
                base_rect: panel.intersect(clip_rect),
                zone_rect: zone_raw.map(|zone| zone.intersect(clip_rect)),
                #[cfg(test)]
                raw_base_rect: panel,
                #[cfg(test)]
                raw_zone_rect: zone_raw,
                #[cfg(test)]
                test_fixture: false,
            });
        }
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
            self.edit_sampler(track_id, rebuild, |state| {
                let sample = state.sample.take();
                *state = SamplerState { sample, ..edited };
            });
        }
        if clear {
            self.edit_sampler(track_id, true, |state| {
                state.sample = None;
                state.slices.clear();
            });
        }
        if slice {
            self.slice_sampler(
                track_id,
                daw_engine::slicing::SliceMode::Transients { sensitivity: 0.5 },
            );
        }
        if add_zones {
            self.choose_sampler_zones(track_id);
        }
        if load {
            self.choose_audio_file(move |studio, path| studio.set_sampler_file(track_id, path));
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

    fn sine(len: usize, hz: f32, rate: u32) -> Arc<[StereoFrame]> {
        (0..len)
            .map(|i| {
                let value = (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5;
                StereoFrame {
                    left: value,
                    right: value,
                }
            })
            .collect::<Vec<_>>()
            .into()
    }

    #[test]
    fn filename_note_names_are_read_from_the_stem() {
        assert_eq!(note_name_from_path(Path::new("/x/Piano_C4.wav")), Some(60));
        assert_eq!(note_name_from_path(Path::new("bass_A#2.wav")), Some(46));
        assert_eq!(note_name_from_path(Path::new("pad_Bb3.wav")), Some(58));
        assert_eq!(note_name_from_path(Path::new("no-note-here.wav")), None);
    }

    #[test]
    fn zone_pitch_prefers_yin_and_falls_back_to_the_filename() {
        let rate = 48_000;
        let entries: Vec<(PathBuf, Arc<[StereoFrame]>)> = vec![
            (PathBuf::from("/x/take1.wav"), sine(4_096, 440.0, rate)),
            (PathBuf::from("/x/take2.wav"), sine(4_096, 440.0, rate)),
            (
                PathBuf::from("/x/Piano_C4.wav"),
                vec![StereoFrame::default(); 4_096].into(),
            ),
            (
                PathBuf::from("/x/mystery.wav"),
                vec![StereoFrame::default(); 4_096].into(),
            ),
        ];
        let paths: Vec<PathBuf> = entries.iter().map(|(path, _)| path.clone()).collect();
        let zones = zones_from_files(
            &paths,
            |sample| match sample {
                SampleRef::File { path } => entries
                    .iter()
                    .find(|(candidate, _)| candidate == path)
                    .map(|(_, frames)| frames.clone()),
                _ => None,
            },
            rate,
            &[],
        );
        assert_eq!(zones.len(), 3, "mystery.wav has no pitch and no note name");
        assert_eq!((zones[0].key_low, zones[0].key_high), (69, 69), "YIN A4");
        assert_eq!((zones[1].key_low, zones[1].key_high), (69, 69));
        assert_eq!((zones[0].group, zones[0].seq_position), (1, 1));
        assert_eq!(
            (zones[1].group, zones[1].seq_position),
            (1, 2),
            "the same pitch alternates"
        );
        assert_eq!(zones[2].key_low, 60, "filename note name");
        assert_eq!(zones[2].group, 2, "a different pitch gets its own group");
    }

    #[test]
    fn a_multi_file_zone_drop_is_one_undo_step() {
        let dir = std::env::temp_dir().join(format!("rusty-zone-undo-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        // Two takes of C4 join one round robin; the rest are distinct keys.
        let pitches = [261.63_f32, 261.63, 293.66, 329.63, 392.0];
        let paths: Vec<PathBuf> = pitches
            .iter()
            .enumerate()
            .map(|(index, hz)| {
                let path = dir.join(format!("piano-{index}.wav"));
                let mut writer = hound::WavWriter::create(&path, spec).unwrap();
                for i in 0..4_800 {
                    let value =
                        ((i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin() * 12_000.0)
                            as i16;
                    writer.write_sample(value).unwrap();
                }
                writer.finalize().unwrap();
                path
            })
            .collect();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.open_in_sampler(paths[0].clone());
        let track = studio.selected_track.unwrap();
        let selection = studio.editor_selection();
        // Commit the open as its own history step.
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, true);
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, false);
        let before = studio.history.undo_len();

        studio.add_sampler_zones(track, &paths);
        let zones = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .map(|sampler| sampler.zones.clone())
            .unwrap();
        assert_eq!(zones.len(), 5, "five piano notes become five zones");
        let keys: BTreeSet<u8> = zones.iter().map(|zone| zone.key_low).collect();
        assert_eq!(keys, BTreeSet::from([60, 62, 64, 67]));
        assert_eq!(zones[0].group, zones[1].group, "C4 takes share a group");
        assert_eq!((zones[0].seq_position, zones[1].seq_position), (1, 2));
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, true);
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, false);
        assert_eq!(
            studio.history.undo_len(),
            before + 1,
            "one gesture, one step"
        );

        studio.history.undo(&mut studio.project, selection);
        let after = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .map(|sampler| sampler.zones.len())
            .unwrap();
        assert_eq!(after, 0, "one undo removes every zone from the drop");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sampler_slice_to_keys_single_undo() {
        let dir = std::env::temp_dir().join(format!("rusty-slice-undo-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("break.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..9_600 {
            let value =
                ((i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin() * 12_000.0) as i16;
            writer.write_sample(value).unwrap();
        }
        writer.finalize().unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.open_in_sampler(path.clone());
        let track = studio.selected_track.unwrap();
        let sample = SampleRef::File { path };
        studio.native_samples.set_rate(48_000);
        studio.native_samples.frames(&sample, true).unwrap();
        let selection = studio.editor_selection();
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, true);
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, false);

        studio.slice_sampler(track, daw_engine::slicing::SliceMode::Equal(4));
        let slices = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .map(|sampler| sampler.slices.clone())
            .unwrap();
        assert_eq!(slices.len(), 4);
        assert_eq!(
            slices.iter().map(|slice| slice.key).collect::<Vec<_>>(),
            vec![36, 37, 38, 39],
            "slices map from C1 up"
        );
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, true);
        studio
            .history
            .observe_frame(&mut studio.project, selection.clone(), false, false);
        studio.history.undo(&mut studio.project, selection);
        let after = studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.sampler.as_ref())
            .map(|sampler| sampler.slices.len())
            .unwrap();
        assert_eq!(after, 0, "one undo removes the whole slice map");
        let _ = fs::remove_dir_all(dir);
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
