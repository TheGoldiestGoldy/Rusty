// SPDX-License-Identifier: GPL-3.0-or-later
// Brief 210: loop-recorded take lanes and comping.
//
// A loop recording writes one WAV per pass (see `LoopPasses`). Each pass
// becomes a `TakeLane` on its Audio track. The main lane plays the comp:
// ordinary audio clips whose `take_id` names the pass they were cut from,
// so playback, streaming, export and undo need nothing new. Adjacent comp
// segments overlap by up to `COMP_FADE_MS` and the later one crossfades in
// over that overlap; the overlap is clamped to the samples the earlier take
// actually has after the boundary. Flatten renders the comp offline through
// Consolidate into a new asset and leaves every take and its file in place.

/// Crossfade at each edge between two comp segments.
const COMP_FADE_MS: u32 = 5;

/// One comp region in ticks, before its fade overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CompSegment {
    start: i64,
    end: i64,
    take: u64,
}

/// The comp's nominal regions. A segment that runs into the next one only
/// for its crossfade ends where the next one starts.
fn comp_segments(track: &Track) -> Vec<CompSegment> {
    let mut clips: Vec<_> = track
        .clips
        .iter()
        .filter_map(|clip| {
            let take = clip.take_id?;
            let start = clip.start.ticks();
            Some(CompSegment { start, end: start.saturating_add(clip.duration.ticks()), take })
        })
        .collect();
    clips.sort_by_key(|segment| segment.start);
    for index in 1..clips.len() {
        let next = clips[index].start;
        let previous = &mut clips[index - 1];
        if next > previous.start && next < previous.end {
            previous.end = next;
        }
    }
    clips
}

/// Replace `start..end` of `segments` with `take`, merging equal neighbours.
fn select_into_comp(segments: &[CompSegment], take: u64, start: i64, end: i64) -> Vec<CompSegment> {
    let mut next = Vec::with_capacity(segments.len() + 2);
    for segment in segments {
        if segment.start < start {
            next.push(CompSegment { end: segment.end.min(start), ..*segment });
        }
        if segment.end > end {
            next.push(CompSegment { start: segment.start.max(end), ..*segment });
        }
    }
    next.push(CompSegment { start, end, take });
    next.retain(|segment| segment.end > segment.start);
    next.sort_by_key(|segment| segment.start);
    let mut merged: Vec<CompSegment> = Vec::with_capacity(next.len());
    for segment in next {
        match merged.last_mut() {
            Some(last) if last.take == segment.take && last.end == segment.start => last.end = segment.end,
            _ => merged.push(segment),
        }
    }
    merged
}

/// Height of one take lane under its track row.
const TAKE_LANE_H: f32 = 40.0;

fn take_lanes_height(track: &Track) -> f32 {
    if track.take_lanes_collapsed {
        0.0
    } else {
        track.take_lanes.len() as f32 * TAKE_LANE_H
    }
}

/// Automation lanes, then take lanes, under a track's clip row.
fn under_track_height(track: &Track) -> f32 {
    automation_lanes_height(track) + take_lanes_height(track)
}

/// Timeline mapping shared with the Arrangement canvas.
struct TakeLaneGeometry<'a> {
    left: f32,
    right: f32,
    zoom: f32,
    tick_to_frame: &'a dyn Fn(i64) -> u64,
    snap: &'a dyn Fn(i64) -> i64,
}

impl TakeLaneGeometry<'_> {
    fn x(&self, tick: i64) -> f32 {
        self.left + TRACK_HEADER_W + tick as f32 / PPQ as f32 * self.zoom
    }

    fn tick(&self, x: f32) -> i64 {
        ((x - self.left - TRACK_HEADER_W) / self.zoom.max(f32::EPSILON) * PPQ as f32).round() as i64
    }
}

/// Draw the visible take lanes of `track` from `lane_y` down. Dragging
/// across a take returns that range for the comp; a click on a take or its
/// header returns the whole take.
fn take_lanes_ui(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    track: &Track,
    media: &HashMap<PathBuf, PreparedAudio>,
    geometry: &TakeLaneGeometry<'_>,
    lane_y: &mut f32,
) -> Option<(u64, i64, i64)> {
    if track.take_lanes_collapsed {
        return None;
    }
    let segments = comp_segments(track);
    let mut action = None;
    for (number, lane) in track.take_lanes.iter().enumerate() {
        let rect = Rect::from_min_size(Pos2::new(geometry.left, *lane_y), Vec2::new(geometry.right - geometry.left, TAKE_LANE_H));
        *lane_y += TAKE_LANE_H;
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let head = Rect::from_min_size(rect.min, Vec2::new(TRACK_HEADER_W, TAKE_LANE_H));
        let body = Rect::from_min_max(Pos2::new(head.right(), rect.top()), rect.max);
        painter.rect_filled(rect, 0.0, EG_VOID);
        painter.rect_filled(head, 0.0, EG_CARBON);
        painter.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, EG_LINE));
        let in_comp = segments.iter().any(|segment| segment.take == lane.id);
        painter.text(head.left_center() + Vec2::new(24.0, 0.0), egui::Align2::LEFT_CENTER,
            format!("TAKE {}", number + 1), eg_mono(10.0), if in_comp { EG_EMBER } else { EG_ASH });
        if lane.partial {
            painter.text(head.left_center() + Vec2::new(86.0, 0.0), egui::Align2::LEFT_CENTER,
                "PARTIAL", eg_mono(8.0), EG_SMOKE);
        }
        if in_comp {
            painter.circle_filled(head.left_center() + Vec2::new(13.0, 0.0), 3.5, EG_EMBER);
        }
        let start = lane.take.start.ticks();
        let end = start + lane.take.duration.ticks();
        let clip = Rect::from_min_max(Pos2::new(geometry.x(start), body.top() + 4.0), Pos2::new(geometry.x(end), body.bottom() - 4.0));
        let clip_painter = painter.with_clip_rect(body.intersect(painter.clip_rect()));
        clip_painter.rect_filled(clip, 3.0, EG_CARBON);
        for segment in segments.iter().filter(|segment| segment.take == lane.id) {
            clip_painter.rect_filled(Rect::from_min_max(Pos2::new(geometry.x(segment.start), clip.top()),
                Pos2::new(geometry.x(segment.end), clip.bottom())), 3.0, EG_EMBER.gamma_multiply(0.35));
        }
        if let ClipKind::Audio(audio) = &lane.take.kind
            && let Some(prepared) = media.get(&audio.source)
            && clip.width() > 1.0
        {
            let frames = (geometry.tick_to_frame)(end).saturating_sub((geometry.tick_to_frame)(start)).max(1);
            let frames_per_pixel = frames as f64 / f64::from(clip.width());
            let visible = clip.left().max(body.left())..clip.right().min(body.right());
            let middle = clip.center().y;
            let half = clip.height() * 0.42;
            for (x, peak) in clip_waveform_columns(prepared, audio, visible, clip.left(), frames_per_pixel, frames) {
                let amp = (peak.min(1.0) * audio.gain).min(1.0) * half;
                clip_painter.line_segment([Pos2::new(x, middle - amp), Pos2::new(x, middle + amp)],
                    Stroke::new(1.0_f32, if in_comp { EG_BONE } else { EG_ASH }));
            }
        }
        let head_response = ui.interact(head, egui::Id::new(("take_lane_head", track.id, lane.id)), Sense::click())
            .help("TAKE", "click puts this whole take in the comp. drag across a take to comp only that range.");
        if head_response.clicked() {
            action = Some((lane.id, start, end));
        }
        let response = ui.interact(body, egui::Id::new(("take_lane", track.id, lane.id)), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::Text);
        let origin_id = egui::Id::new(("take_lane_origin", track.id, lane.id));
        // egui starts a drag once the pointer passes its threshold: the
        // range starts where the button went down, not where it is now.
        if response.drag_started()
            && let Some(pos) = ui.input(|input| input.pointer.press_origin())
        {
            ui.data_mut(|data| data.insert_temp(origin_id, (geometry.snap)(geometry.tick(pos.x))));
        }
        let origin = ui.data(|data| data.get_temp::<i64>(origin_id));
        let pointer = response.interact_pointer_pos().or_else(|| ui.input(|input| input.pointer.latest_pos()));
        if let (Some(origin), Some(pos)) = (origin, pointer)
            && (response.dragged() || response.drag_stopped())
        {
            let current = (geometry.snap)(geometry.tick(pos.x));
            let (a, b) = (origin.min(current).max(start), origin.max(current).min(end));
            clip_painter.rect_stroke(Rect::from_min_max(Pos2::new(geometry.x(a), clip.top()),
                Pos2::new(geometry.x(b), clip.bottom())), 2.0, Stroke::new(1.5_f32, EG_EMBER), egui::StrokeKind::Inside);
            if response.drag_stopped() {
                ui.data_mut(|data| data.remove::<i64>(origin_id));
                if b > a {
                    action = Some((lane.id, a, b));
                }
            }
        } else if response.clicked() {
            action = Some((lane.id, start, end));
        }
    }
    action
}

impl Studio {
    /// Publish every pass of a finished loop recording as a take lane. The
    /// newest complete pass becomes the comp. A pass cut short by Stop or an
    /// input failure is kept and marked partial.
    fn finish_loop_recording(
        &mut self,
        recording: &ActiveRecording,
        result: Result<FinalizedRecording, String>,
    ) {
        let Some(passes) = recording.passes.as_ref() else { return };
        let capture_rate = recording.clock.sample_rate.max(1);
        let mut written = std::mem::take(&mut *passes.completed.lock().unwrap());
        let current = passes.current.lock().unwrap().clone();
        let mut problems = Vec::new();
        match result {
            Ok(take) if take.frames() > 0 => written.push((current, take)),
            Ok(_) => {
                let _ = fs::remove_file(partial_path(&current));
            }
            Err(error) => {
                let partial = partial_path(&current);
                problems.push(if partial.exists() {
                    format!("recording writer failed: {error}. unfinalized audio remains at {}.", partial.display())
                } else {
                    format!("recording writer failed: {error}.")
                });
            }
        }
        let start_frame = recording.timing.map_or(recording.start_frame, |plan| plan.start);
        let written_wav_frames = written
            .iter()
            .map(|(_, take)| take.frames())
            .sum::<u64>();
        if passes.limit_reached.load(Ordering::Acquire) {
            // The writer stopped at the first loop boundary that would exceed
            // the track's remaining lane capacity. Preserve every completed
            // pass as a finalized WAV file, but leave the track, existing comp
            // and media cache untouched; the user can import the files.
            let held = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == recording.track_id)
                .map_or(0, |track| track.take_lanes.len());
            let mut saved = Vec::new();
            for (path, take) in written {
                let partial = partial_path(&path);
                let outcome = take
                    .verify_path(&partial)
                    .map_err(|error| {
                        format!(
                            "verify the finalized pass {}: {error}",
                            partial.display()
                        )
                    })
                    .and_then(|_| finalize_take(&partial, &path));
                match outcome {
                    Ok(()) => saved.push(path),
                    Err(error) => problems.push(error),
                }
            }
            let first = saved
                .first()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| format!("{} (no finalized pass file)", passes.base.display()));
            let mut message = format!(
                "loop recording stopped at the take lane limit: this track holds {held} of {} take lanes. saved {} completed pass{} as files beside {}; not added to the track and the existing comp is unchanged. first pass: {first}",
                daw_core::session::MAX_TAKE_LANES_PER_TRACK,
                saved.len(),
                if saved.len() == 1 { "" } else { "es" },
                passes.base.display(),
            );
            if !problems.is_empty() {
                message.push(' ');
                message.push_str(&problems.join(" "));
            }
            self.error = Some(message);
            self.status = "loop takes saved as files; lane limit reached".into();
            return;
        }
        let mut published = Vec::new();
        let (lanes, loaders) = prepare_finalized_passes(&self.media_loader, capture_rate, written);
        for loader in loaders {
            self.media_loader.merge_worker(loader);
        }
        for lane in lanes {
            match lane {
                FinalizedLaneOutcome::Ready { path, frames, prepared } => {
                    self.commit_prepared_media(&path, prepared);
                    published.push((path, frames));
                }
                FinalizedLaneOutcome::Empty { .. } => {}
                FinalizedLaneOutcome::WriterFailed { error, .. }
                | FinalizedLaneOutcome::PublishFailed { error, .. }
                | FinalizedLaneOutcome::PrepareFailed { error, .. } => problems.push(error),
            }
        }
        let dropped = recording.dropped.load(Ordering::Relaxed);
        let fault_metrics = recording.clock.fault_metrics();
        let capture_fault = fault_metrics.is_some();
        let capture_fault_message = fault_metrics.map(|metrics| {
            let wav_extent = written_wav_frames.max(metrics.captured_frames);
            LoopCaptureFaultPosition::from_loop(
                metrics,
                passes.length,
                wav_extent,
                start_frame as i64,
            )
            .message(
                "the loop take",
                "the contiguous prefix was saved; review the takes before using them.",
            )
        });
        if published.is_empty() {
            if let Some(message) = &capture_fault_message {
                problems.push(message.clone());
            }
            self.error = Some(if problems.is_empty() {
                "recording had no input samples; nothing was added".into()
            } else {
                problems.join(" ")
            });
            self.status = "empty recording discarded".into();
            return;
        }
        if !self.arrangement_tracks_unfrozen([recording.track_id]) {
            self.status = format!(
                "{} loop takes saved beside {}{}",
                published.len(),
                passes.base.display(),
                if capture_fault { " • capture warning" } else { "" }
            );
            if let Some(message) = &capture_fault_message {
                problems.push(message.clone());
            }
            if !problems.is_empty() {
                self.error = Some(problems.join(" "));
            }
            return;
        }
        let held = self.project.track_mut(recording.track_id).map_or(0, |track| track.take_lanes.len());
        if held + published.len() > daw_core::session::MAX_TAKE_LANES_PER_TRACK {
            let saved = published.first().map(|(path, _)| path.display().to_string()).unwrap_or_default();
            let limit = format!(
                "this track already holds {held} take lanes (limit {}). the passes were saved as files, not added. first pass: {saved}",
                daw_core::session::MAX_TAKE_LANES_PER_TRACK
            );
            self.error = Some(if let Some(message) = &capture_fault_message {
                format!("{limit} {message}")
            } else {
                limit
            });
            self.status = "loop takes saved as files; not added to the track".into();
            return;
        }
        let mut lanes = Vec::with_capacity(published.len());
        for (path, frames) in published {
            let (start, ticks, placement_offset_ns) =
                self.tap_take_placement_at_rate(start_frame, frames, capture_rate);
            let mut audio = AudioClip::new(path);
            audio.placement_offset_ns = placement_offset_ns;
            let clip_id = self.take_next_id();
            lanes.push(daw_core::TakeLane {
                id: self.take_next_id(),
                take: Clip {
                    id: clip_id,
                    start: MusicalTime::from_ticks(start),
                    duration: MusicalTime::from_ticks(ticks),
                    kind: ClipKind::Audio(audio),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                },
                partial: frames < passes.length,
            });
        }
        let active = lanes.iter().rev().find(|lane| !lane.partial).unwrap_or(lanes.last().unwrap());
        let (active, start, end) = (active.id, active.take.start.ticks(), active.take.start.ticks() + active.take.duration.ticks());
        let count = lanes.len();
        for route in recording.preview.routes() {
            if let Some(track) = self.project.track_mut(route.track_id) {
                track.record_input = route.input;
                track.record_input_id = route.input_id;
                if let Some(channels) = route.channels {
                    track.record_input_channels = channels;
                }
            }
        }
        let Some(track) = self.project.track_mut(recording.track_id) else { return };
        track.take_lanes.extend(lanes);
        if let Err(error) = self.write_comp(recording.track_id, active, start, end) {
            problems.push(error);
        }
        self.selected_track = Some(recording.track_id);
        self.dirty = true;
        self.status = if capture_fault {
            format!(
                "recorded {count} common-prefix loop take{} • capture warning",
                if count == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "recorded {count} loop take{} • {dropped} dropped input frames",
                if count == 1 { "" } else { "s" }
            )
        };
        let tapped = recording.tap.as_deref();
        if let Some(message) = capture_fault_message {
            problems.push(message);
        }
        if dropped > 0 {
            problems.push(format!("recording buffer overran: {dropped} frames were lost. review the takes before using them."));
        }
        if tapped.is_some_and(TrackCaptureStatus::latency_changed) {
            problems.push("track capture stopped because plug-in delay compensation changed. the contiguous passes were saved.".into());
        } else if tapped.is_some_and(TrackCaptureStatus::interrupted) {
            problems.push("track capture stopped after a transport discontinuity or busy input queue. the contiguous passes were saved.".into());
        }
        let warning = (!problems.is_empty()).then(|| problems.join(" "));
        self.restart_after_publication(warning);
    }

    /// Drag-select gesture: put `take` into the comp over `start..end` ticks
    /// as ONE undo step.
    fn comp_select(&mut self, track_id: u64, take: u64, start: i64, end: i64) -> Result<(), String> {
        if self.recorder.is_some() || self.midi_take.is_some() {
            return Err("finish recording before comping".into());
        }
        if !self.arrangement_tracks_unfrozen([track_id]) {
            return Err("unfreeze the track before comping".into());
        }
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        self.write_comp(track_id, take, start, end)?;
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        self.dirty = true;
        self.restart_for_edit();
        Ok(())
    }

    /// Rebuild the comp clips of `track_id` with `take` over `start..end`,
    /// clamped to that take. Nothing changes when an error is returned.
    fn write_comp(&mut self, track_id: u64, take: u64, start: i64, end: i64) -> Result<(), String> {
        let track = self.project.tracks.iter().find(|track| track.id == track_id)
            .ok_or("the comp track was removed")?;
        let lane = track.take_lanes.iter().find(|lane| lane.id == take).ok_or("that take was removed")?;
        let start = start.max(lane.take.start.ticks());
        let end = end.min(lane.take.start.ticks() + lane.take.duration.ticks());
        if end <= start {
            return Err("select a range inside the take".into());
        }
        let segments = select_into_comp(&comp_segments(track), take, start, end);
        // Prepare every source first so a missing file changes nothing.
        let sources: Vec<PathBuf> = track.take_lanes.iter()
            .filter(|lane| segments.iter().any(|segment| segment.take == lane.id))
            .filter_map(|lane| match &lane.take.kind {
                ClipKind::Audio(audio) => Some(audio.source.clone()),
                ClipKind::Midi(_) => None,
            })
            .collect();
        for source in &sources {
            self.decode_cached(source)?;
        }
        let fade = u64::from(COMP_FADE_MS) * u64::from(self.sample_rate) / 1000;
        let track = self.project.tracks.iter().find(|track| track.id == track_id).unwrap();
        let mut reused: Vec<u64> = track.clips.iter().filter(|clip| clip.take_id.is_some()).map(|clip| clip.id).collect();
        reused.sort_unstable();
        reused.reverse();
        let mut clips = Vec::with_capacity(segments.len());
        for (index, segment) in segments.iter().enumerate() {
            let lane = track.take_lanes.iter().find(|lane| lane.id == segment.take).unwrap();
            let ClipKind::Audio(take_audio) = &lane.take.kind else { continue };
            let lane_start = self.arrangement_audio_placement(&lane.take, take_audio)?.start_frame;
            let lane_end = self.tick_to_frame(lane.take.start.ticks() + lane.take.duration.ticks());
            let source_frames = self.media.get(&take_audio.source).map_or(0, |media| media.frames());
            let available_end = lane_end.min(lane_start.saturating_add(source_frames.saturating_sub(take_audio.source_offset_frames)));
            let mut audio = take_audio.clone();
            let (seg_start, offset_ns) = if segment.start == lane.take.start.ticks() {
                (lane_start, take_audio.placement_offset_ns)
            } else {
                (self.tick_to_frame(segment.start), 0)
            };
            audio.placement_offset_ns = offset_ns;
            audio.source_offset_frames = take_audio.source_offset_frames + seg_start.saturating_sub(lane_start);
            audio.fade_in_ms = 0;
            audio.fade_out_ms = 0;
            let previous = index.checked_sub(1).map(|i| segments[i]);
            audio.crossfade_in_ms = previous.filter(|previous| previous.end == segment.start).map(|_| COMP_FADE_MS);
            // Overlap the next segment for its crossfade, clamped to the
            // samples this take really has after the boundary.
            let mut end = segment.end;
            if let Some(next) = segments.get(index + 1).filter(|next| next.start == segment.end) {
                let boundary = self.tick_to_frame(next.start);
                let wanted = boundary.saturating_add(fade.min(available_end.saturating_sub(boundary)));
                if wanted > boundary {
                    let mut tick = self.tick_at_frame(wanted);
                    if self.tick_to_frame(tick) < wanted {
                        tick += 1;
                    }
                    while tick > segment.end && self.tick_to_frame(tick) > available_end {
                        tick -= 1;
                    }
                    end = tick.max(segment.end);
                }
            }
            clips.push(Clip {
                id: 0,
                start: MusicalTime::from_ticks(segment.start),
                duration: MusicalTime::from_ticks(end - segment.start),
                kind: ClipKind::Audio(audio),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: Some(segment.take),
                groove: lane.take.groove,
                color: lane.take.color,
            });
        }
        let removed = reused.len();
        if self.clip_count() - removed + clips.len() > MAX_CLIPS {
            return Err(format!("the comp needs more than the arrangement clip limit ({MAX_CLIPS})"));
        }
        for clip in &mut clips {
            clip.id = reused.pop().unwrap_or_else(|| self.take_next_id());
        }
        let track = self.project.track_mut(track_id).unwrap();
        track.clips.retain(|clip| clip.take_id.is_none());
        track.clips.extend(clips);
        track.clips.sort_by_key(|clip| clip.start.ticks());
        Ok(())
    }

    /// Render the comp offline into one new clip. The take lanes and their
    /// files stay; the comp segments are replaced as one undo step.
    fn flatten_comp(&mut self, track_id: u64) -> Result<(), String> {
        let ids: Vec<u64> = self.project.tracks.iter().find(|track| track.id == track_id)
            .map(|track| track.clips.iter().filter(|clip| clip.take_id.is_some()).map(|clip| clip.id).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Err("this track has no comp to flatten".into());
        }
        self.selected_track = Some(track_id);
        self.selected_clip = ids.last().copied();
        self.arrangement_selection = ids;
        self.print_track(track_id, TrackPrint::Consolidate)
    }
}

#[cfg(test)]
mod take_lane_tests {
    use super::*;

    fn segment(start: i64, end: i64, take: u64) -> CompSegment {
        CompSegment { start, end, take }
    }

    #[test]
    fn selecting_a_range_splits_and_merges_comp_segments() {
        let comp = [segment(0, 100, 3)];
        let comp = select_into_comp(&comp, 1, 0, 25);
        assert_eq!(comp, [segment(0, 25, 1), segment(25, 100, 3)]);
        let comp = select_into_comp(&comp, 2, 25, 50);
        assert_eq!(comp, [segment(0, 25, 1), segment(25, 50, 2), segment(50, 100, 3)]);
        // Re-selecting take 1 over take 2 merges with the equal neighbour.
        let comp = select_into_comp(&comp, 1, 20, 50);
        assert_eq!(comp, [segment(0, 50, 1), segment(50, 100, 3)]);
    }

    /// The hardware-input path pads the late first buffer with silence and
    /// writes through the same pass rotation: padding counts toward pass 1,
    /// a stop mid-pass leaves a shorter last pass, and an occupied name is
    /// never replaced.
    #[test]
    fn writer_splits_padded_input_into_passes_without_replacing_files() {
        let dir = std::env::temp_dir().join(format!("rusty-pass-writer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("Take.wav");
        fs::write(dir.join("Take-pass2.wav"), b"someone else's file").unwrap();
        let passes = LoopPasses::new(4, base.clone());
        let clock = Arc::new(CaptureClock::default());
        clock.timed_first_offset.store(3, Ordering::Release);
        let (mut producer, consumer) = rtrb::RingBuffer::new(64);
        for value in 1..=10 {
            producer.push(StereoFrame { left: value as f32, right: -(value as f32) }).unwrap();
        }
        let stop = Arc::new(AtomicBool::new(true));
        let writer_stop = Arc::clone(&stop);
        let last = spawn_wav_writer_until(partial_path(&base), consumer, move || writer_stop.load(Ordering::Acquire),
            48_000, 2, Arc::new(CapturePreview::new()), Some(clock), Some(Arc::clone(&passes)))
            .unwrap().join().unwrap().unwrap();
        let completed = std::mem::take(&mut *passes.completed.lock().unwrap());
        let current = passes.current.lock().unwrap().clone();
        let names: Vec<_> = completed.iter().map(|(path, _)| path.file_name().unwrap().to_owned()).collect();
        assert_eq!(names, ["Take.wav", "Take-pass2-1.wav", "Take-pass3.wav"]);
        assert_eq!(current.file_name().unwrap(), "Take-pass4.wav");
        assert_eq!(completed.iter().map(|(_, take)| take.frames()).collect::<Vec<_>>(), [4, 4, 4]);
        assert_eq!(last.frames(), 1, "the stopped pass is kept");
        let left = |path: &Path| read_wav(&partial_path(path)).chunks(2).map(|frame| frame[0]).collect::<Vec<_>>();
        assert_eq!(left(&completed[0].0), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(left(&completed[1].0), [2.0, 3.0, 4.0, 5.0]);
        assert_eq!(left(&current), [10.0]);
        assert_eq!(fs::read(dir.join("Take-pass2.wav")).unwrap(), b"someone else's file");
        fs::remove_dir_all(dir).unwrap();
    }

    fn read_wav(path: &Path) -> Vec<f32> {
        hound::WavReader::open(path).unwrap().into_samples::<f32>().collect::<Result<_, _>>().unwrap()
    }

    fn wait_for_render(studio: &mut Studio) {
        let until = Instant::now() + Duration::from_secs(20);
        while studio.track_print_job.is_some() {
            assert!(Instant::now() < until, "flatten render timed out");
            studio.poll_track_print();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(studio.error.is_none(), "{:?}", studio.error);
    }

    fn comp_view(studio: &Studio) -> Vec<(i64, i64, Option<u64>, Option<u32>)> {
        studio.project.tracks[1].clips.iter()
            .map(|clip| {
                let ClipKind::Audio(audio) = &clip.kind else { panic!("audio comp") };
                (clip.start.ticks(), clip.duration.ticks(), clip.take_id, audio.crossfade_in_ms)
            })
            .collect()
    }

    /// Brief 210 acceptance, through the real tap-take path: a 1-bar
    /// count-in, three distinguishable loop passes and a partial fourth,
    /// an A/B/C comp with 5 ms edge crossfades checked sample by sample,
    /// one undo step per gesture, save/cold reopen, replay and flatten.
    #[test]
    fn three_loop_passes_comp_with_exact_fades_undo_reopen_and_flatten() {
        // A debug Studio plus this scenario exceeds the default test stack.
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(loop_takes_scenario)
            .unwrap()
            .join()
            .unwrap();
    }

    fn loop_takes_scenario() {
        let dir = std::env::temp_dir().join(format!("rusty-loop-takes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rate = 48_000;
        let source_path = dir.join("source.wav");
        let spec = hound::WavSpec { channels: 2, sample_rate: rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut wav = hound::WavWriter::create(&source_path, spec).unwrap();
        for index in 0..100_000 {
            wav.write_sample((index as f32 * 0.021).sin() * 0.4).unwrap();
            wav.write_sample((index as f32 * 0.013).cos() * 0.3).unwrap();
        }
        wav.finalize().unwrap();

        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Loop takes", Tempo::from_bpm(120.0).unwrap());
        studio.project.metronome_enabled = false;
        studio.project.count_in_bars = 1;
        studio.project_path = Some(dir.join("Song.rusty"));
        studio.view = View::Arrangement;
        studio.next_id = 100;
        studio.decode_cached(&source_path).unwrap();
        let mut source = Track::new(1, "Source", TrackKind::Audio);
        source.clips.push(Clip {
            id: 20, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Audio(AudioClip::new(source_path.clone())),
            scale_override: None, envelopes: Vec::new(), session_capture: None, take_id: None, groove: None, color: None,
        });
        let mut target = Track::new(2, "Loop take", TrackKind::Audio);
        let tap = AudioInputTap::Track { track_id: 1, stage: TrackTapStage::PostMixer };
        target.input_tap = Some(tap);
        target.muted = true;
        target.armed = true;
        studio.project.tracks = vec![source, target];
        // Loop beats 2-3: project frames 24 000..72 000, one 48 000-frame pass.
        studio.project.arrangement_loop = Some(ArrangementLoop {
            start: MusicalTime::from_ticks(PPQ),
            end: MusicalTime::from_ticks(3 * PPQ),
            enabled: true,
        });
        let (loop_start, pass) = (24_000_u64, 48_000_u64);
        let plan = studio.audio_recording_plan().unwrap();
        assert_eq!((plan.start, plan.end, plan.loop_pass), (loop_start, None, Some((loop_start, loop_start + pass))));
        let count_in = plan.count_in.expect("one bar of count-in");
        assert_eq!((count_in.frames(), plan.play_from), (96_000, 0));

        // Drive the engine with the commands `start_playback_with_capture`
        // queues for this plan.
        let graph = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(graph.node_output_latency(Studio::tap_input_node(2).unwrap()), Some(0));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        let take_path = dir.join("take.wav");
        let (recording, capture) = studio.prepare_track_take(take_path.clone(), 2, tap, Some(plan)).unwrap();
        studio.recorder = Some(recording);
        controller.immediate(EngineCommand::SetArrangementLoop { start: loop_start, end: loop_start + pass, enabled: true }).unwrap();
        controller.immediate(EngineCommand::Seek { project_frame: plan.play_from }).unwrap();
        controller.start_track_capture(capture).unwrap();
        controller.immediate(EngineCommand::BeginRecording { start_frame: plan.start, count_in: plan.count_in }).unwrap();
        let fader = Studio::track_audio_node(1).unwrap();
        let run = |controller: &mut daw_engine::engine::Controller, engine: &mut daw_engine::engine::RenderEngine, gain: f32, frames: u64| {
            controller.immediate(EngineCommand::SetGain { node: fader, gain }).unwrap();
            for _ in 0..frames / 500 {
                engine.process_interleaved(&mut [0.0; 1000], 2);
            }
        };
        // Count-in plus pre-roll, then three passes at distinct fader gains
        // and a fourth pass stopped after 10 000 frames.
        run(&mut controller, &mut engine, 0.25, 96_000);
        assert_eq!(studio.recorder.as_ref().unwrap().tap.as_ref().unwrap().frames(), 0, "nothing is written during the count-in");
        for gain in [0.25, 0.6, 1.0] {
            run(&mut controller, &mut engine, gain, pass);
        }
        run(&mut controller, &mut engine, 0.4, 10_000);
        assert_eq!(studio.recorder.as_ref().unwrap().tap.as_ref().unwrap().first_frame(), Some(loop_start));
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);

        let lanes = studio.project.tracks[1].take_lanes.clone();
        assert_eq!(lanes.len(), 4);
        assert_eq!(lanes.iter().map(|lane| lane.partial).collect::<Vec<_>>(), [false, false, false, true]);
        let paths: Vec<PathBuf> = lanes.iter().map(|lane| match &lane.take.kind {
            ClipKind::Audio(audio) => audio.source.clone(),
            ClipKind::Midi(_) => unreachable!(),
        }).collect();
        assert_eq!(paths.iter().collect::<HashSet<_>>().len(), 4, "every pass is its own asset");
        assert_eq!(lanes.iter().map(|lane| lane.id).collect::<HashSet<_>>().len(), 4);
        let takes: Vec<Vec<f32>> = paths.iter().map(|path| read_wav(path)).collect();
        assert_eq!(takes.iter().map(|take| take.len() as u64 / 2).collect::<Vec<_>>(), [pass, pass, pass, 10_000]);
        assert!(paths.iter().all(|path| !partial_path(path).exists()));
        for lane in &lanes {
            let ClipKind::Audio(audio) = &lane.take.kind else { unreachable!() };
            assert_eq!(studio.arrangement_audio_placement(&lane.take, audio).unwrap().start_frame, loop_start,
                "each pass starts exactly at the loop start");
        }
        // Each pass is the same loop at its own fader gain: distinguishable.
        for (take, gain) in takes.iter().zip([0.25_f32, 0.6, 1.0, 0.4]) {
            let worst = take.iter().zip(&takes[2]).map(|(a, full)| (a - full * gain).abs()).fold(0.0, f32::max);
            assert!(worst < 1e-5, "pass at gain {gain} differs by {worst}");
        }
        assert!(takes[2].iter().any(|sample| sample.abs() > 0.2));
        // The newest complete pass is active over the whole loop.
        assert_eq!(comp_view(&studio), [(PPQ, 2 * PPQ, Some(lanes[2].id), None)]);

        // A/B/C comp: take 1 for the first half-beat, take 2 for the next,
        // take 3 (already active) for the second beat. One undo per gesture.
        // Disarm, so edits never reopen a live input monitor in this test.
        studio.project.tracks[1].armed = false;
        studio.project.tracks[1].input_tap = None;
        studio.project.tracks[1].muted = false;
        studio.project.tracks[0].muted = true;
        // The recording is its own history entry.
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let undo_before = studio.history.undo_len();
        studio.comp_select(2, lanes[0].id, PPQ, PPQ + PPQ / 2).unwrap();
        assert_eq!(studio.history.undo_len(), undo_before + 1);
        studio.comp_select(2, lanes[1].id, PPQ + PPQ / 2, 2 * PPQ).unwrap();
        assert_eq!(studio.history.undo_len(), undo_before + 2);
        let comp = comp_view(&studio);
        assert_eq!(comp.iter().map(|segment| (segment.0, segment.2, segment.3)).collect::<Vec<_>>(), [
            (PPQ, Some(lanes[0].id), None),
            (PPQ + PPQ / 2, Some(lanes[1].id), Some(5)),
            (2 * PPQ, Some(lanes[2].id), Some(5)),
        ]);
        // A and B run 5 ms (rounded up to the next tick) past their boundary.
        let fade = 240_u64;
        let boundaries = [36_000_u64, 48_000];
        let ends: Vec<u64> = studio.project.tracks[1].clips.iter().take(2)
            .map(|clip| studio.tick_to_frame(clip.start.ticks() + clip.duration.ticks())).collect();
        for (end, boundary) in ends.iter().zip(boundaries) {
            assert!(*end >= boundary + fade && *end < boundary + fade + 25, "overlap {}", end - boundary);
        }
        let comped = studio.project.clone();

        // Undo/redo step one gesture at a time.
        studio.history_step(false);
        assert_eq!(comp_view(&studio).len(), 2);
        studio.history_step(false);
        assert_eq!(comp_view(&studio), [(PPQ, 2 * PPQ, Some(lanes[2].id), None)]);
        studio.history_step(true);
        studio.history_step(true);
        assert_eq!(studio.project, comped);
        assert_eq!(studio.sample_rate, rate, "no edit touched the output device");

        // Save and cold reopen.
        let saved = daw_core::project_to_json(&studio.project, true).unwrap();
        let reopened = load_project_bytes(&saved).unwrap();
        assert_eq!(reopened.file_version, daw_core::migrate::CURRENT_SCHEMA_VERSION);
        assert_eq!(reopened.project, comped);
        studio.project = reopened.project;
        studio.media.clear();
        studio.history = ProjectHistory::new(&studio.project);

        // Expected comp PCM, sample by sample, from the take files.
        let mut expected = Vec::with_capacity(2 * pass as usize);
        let window = |end: u64, frame: u64| (frame + fade >= end && frame < end).then(|| (frame + fade - end) as f32 / fade as f32);
        for frame in loop_start..loop_start + pass {
            let at = |take: usize, channel: usize| takes[take][2 * (frame - loop_start) as usize + channel];
            for channel in 0..2 {
                let sample = if frame < boundaries[0] {
                    at(0, channel)
                } else if let Some(x) = window(ends[0], frame) {
                    let x = x.clamp(0.0, 1.0);
                    at(0, channel) * ((1.0 - x) * std::f32::consts::FRAC_PI_2).sin() + at(1, channel) * (x * std::f32::consts::FRAC_PI_2).sin()
                } else if frame < ends[0] {
                    at(0, channel)
                } else if frame < boundaries[1] {
                    at(1, channel)
                } else if let Some(x) = window(ends[1], frame) {
                    at(1, channel) * ((1.0 - x) * std::f32::consts::FRAC_PI_2).sin() + at(2, channel) * (x * std::f32::consts::FRAC_PI_2).sin()
                } else if frame < ends[1] {
                    at(1, channel)
                } else {
                    at(2, channel)
                };
                expected.push(sample);
            }
        }
        let compare = |label: &str, actual: &[f32]| {
            assert_eq!(actual.len(), expected.len(), "{label} length");
            let (worst, at) = actual.iter().zip(&expected).enumerate()
                .map(|(index, (a, b))| ((a - b).abs(), index)).fold((0.0, 0), |best, item| if item.0 > best.0 { item } else { best });
            assert!(worst < 1e-5, "{label} differs by {worst} at frame {}", loop_start + at as u64 / 2);
        };

        // Replay the reopened comp through the Arrangement graph.
        for path in &paths {
            studio.decode_cached(path).unwrap();
        }
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let delay = graph.node_output_latency(MASTER_ID).unwrap() as usize;
        let (mut control, mut replay) = daw_engine::create_engine(graph);
        control.immediate(EngineCommand::Play).unwrap();
        let mut played = vec![0.0; 2 * (loop_start as usize + pass as usize + delay)];
        replay.process_interleaved(&mut played, 2);
        compare("replayed comp", &played[2 * (loop_start as usize + delay)..]);

        // The same comp from streamed (not resident) take media.
        let mut streamed = Studio::with_sample_rate(rate);
        streamed.media_loader = MediaLoader::new(dir.join("cache"), true).with_resident_threshold(0);
        streamed.project = studio.project.clone();
        streamed.view = View::Arrangement;
        for path in &paths {
            streamed.decode_cached(path).unwrap();
            assert!(matches!(streamed.media[path].asset.as_ref(), AudioAsset::Streamed(_)));
        }
        let mut graph = streamed.compiled_graph().unwrap();
        assert_eq!(graph.node_output_latency(MASTER_ID), Some(0));
        let streamed_pcm: Vec<f32> = (loop_start..loop_start + pass)
            .flat_map(|frame| {
                let sample = graph.render_frame(frame);
                [sample.left, sample.right]
            })
            .collect();
        compare("streamed comp", &streamed_pcm);
        drop(graph);
        drop(streamed);

        // Flatten: a new asset with the same PCM, one undo step, takes kept.
        let undo_before = studio.history.undo_len();
        studio.flatten_comp(2).unwrap();
        wait_for_render(&mut studio);
        assert_eq!(studio.history.undo_len(), undo_before + 1);
        let track = &studio.project.tracks[1];
        assert_eq!(track.clips.len(), 1);
        assert_eq!(track.clips[0].take_id, None);
        assert_eq!((track.clips[0].start.ticks(), track.clips[0].duration.ticks()), (PPQ, 2 * PPQ));
        assert_eq!(track.take_lanes, comped.tracks[1].take_lanes);
        let ClipKind::Audio(flat) = &track.clips[0].kind else { panic!("audio flatten") };
        assert!(!paths.contains(&flat.source));
        compare("flattened comp", &read_wav(&flat.source)[..2 * pass as usize]);
        for (path, take) in paths.iter().zip(&takes) {
            assert_eq!(&read_wav(path), take, "flatten keeps every original take");
        }
        studio.history_step(false);
        assert_eq!(studio.project.tracks[1].clips, comped.tracks[1].clips);
        fs::remove_dir_all(dir).unwrap();
    }
}
