// SPDX-License-Identifier: GPL-3.0-or-later
// Non-destructive clip editing operations. Audio split and left trim persist a
// source offset, so the resulting clips play the correct part of the original
// WAV. The source file itself is never rewritten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipAction {
    Duplicate {
        track: u64,
        clip: u64,
    },
    SplitAtPlayhead {
        track: u64,
        clip: u64,
    },
    Delete {
        track: u64,
        clip: u64,
    },
    /// Reverse (toggle) an audio clip.
    ToggleReverse {
        track: u64,
        clip: u64,
    },
    /// Open the Slice to Drum Rack window for an audio clip.
    SliceToDrumRack {
        track: u64,
        clip: u64,
    },
    Copy {
        track: u64,
        clip: u64,
    },
    /// Time-stretch a MIDI clip by `factor_num / factor_den`.
    Stretch {
        track: u64,
        clip: u64,
        factor_num: u32,
        factor_den: u32,
    },
    /// Override the clip colour; `None` follows the track colour.
    SetColor {
        track: u64,
        clip: u64,
        color: Option<daw_core::TimelineColor>,
    },
    /// Gain law of the incoming crossfade against the previous clip.
    SetCrossfadeCurve {
        track: u64,
        clip: u64,
        curve: daw_core::CrossfadeCurve,
    },
    /// Render audio or merge MIDI into one clip over the exact selected range.
    Consolidate {
        track: u64,
        clip: u64,
    },
}

/// Which edge of an arrangement clip a pointer drag captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipTrimEdge {
    Left,
    Right,
}

#[derive(Clone, Copy)]
struct ClipMenuTarget {
    track: u64,
    clip: u64,
    kind: TrackKind,
    parent: Option<u64>,
    can_split: bool,
    can_paste_channel: bool,
    /// `Some(reversed)` for an audio clip, `None` for MIDI.
    audio_reversed: Option<bool>,
    color: Option<daw_core::TimelineColor>,
    crossfade_curve: Option<daw_core::CrossfadeCurve>,
}

fn clip_context_menu(
    ui: &mut egui::Ui,
    target: ClipMenuTarget,
    groups: &[GroupMenuEntry],
    track_action: &mut Option<TrackAction>,
    clip_action: &mut Option<ClipAction>,
) {
    eg_menu_body(ui);
    let ClipMenuTarget {
        track,
        clip,
        kind,
        parent,
        can_split,
        can_paste_channel,
        audio_reversed,
        color,
        crossfade_curve,
    } = target;
    ui.label(
        egui::RichText::new("CLIP ACTIONS")
            .size(10.0)
            .color(STUDIO_DIM),
    );
    if ui
        .button("copy clip")
        .help(
            "COPY CLIP",
            "copy this clip. ctrl+v pastes it at the playhead.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::Copy { track, clip });
        ui.close();
    }
    if ui
        .button("duplicate clip")
        .help("DUPLICATE CLIP", "place a copy right after this clip.")
        .clicked()
    {
        *clip_action = Some(ClipAction::Duplicate { track, clip });
        ui.close();
    }
    if let Some(reversed) = audio_reversed {
        if ui
            .add(
                egui::Button::new("reverse")
                    .selected(reversed)
                    .shortcut_text("r"),
            )
            .help(
                "REVERSE",
                "play this clip backwards. the audio file is not changed. click again to undo.",
            )
            .clicked()
        {
            *clip_action = Some(ClipAction::ToggleReverse { track, clip });
            ui.close();
        }
        if ui.button("slice to drum rack…").help("SLICE TO DRUM RACK",
            "cut this clip into pads on a new DRUM RACK track with a midi clip that plays it back.")
            .clicked() {
            *clip_action = Some(ClipAction::SliceToDrumRack { track, clip });
            ui.close();
        }
    }
    ui.menu_button("colour", |ui| {
        eg_menu_body(ui);
        if ui
            .add(egui::Button::new("track colour").selected(color.is_none()))
            .help("CLIP COLOUR", "follow this track's colour.")
            .clicked()
        {
            *clip_action = Some(ClipAction::SetColor {
                track,
                clip,
                color: None,
            });
            ui.close();
        }
        for choice in daw_core::TimelineColor::ALL {
            let selected = color == Some(choice);
            if ui
                .add(egui::Button::new(choice.label().to_lowercase()).selected(selected))
                .clicked()
            {
                *clip_action = Some(ClipAction::SetColor {
                    track,
                    clip,
                    color: Some(choice),
                });
                ui.close();
            }
        }
    });
    if let Some(curve) = crossfade_curve {
        ui.menu_button("crossfade curve", |ui| { eg_menu_body(ui);
            for (label, choice) in [
                ("equal power", daw_core::CrossfadeCurve::EqualPower),
                ("linear", daw_core::CrossfadeCurve::Linear),
            ] {
                let selected = curve == choice;
                if ui.add(egui::Button::new(label).selected(selected)).help("CROSSFADE CURVE",
                    "equal power uses sin/cos and boosts correlated material up to +3 dB; linear sums to unity.").clicked() {
                    *clip_action = Some(ClipAction::SetCrossfadeCurve { track, clip, curve: choice });
                    ui.close();
                }
            }
        });
    }
    if kind == TrackKind::Midi {
        ui.menu_button("stretch", |ui| { eg_menu_body(ui);
            for (label, factor_num, factor_den) in
                [("double length ×2", 2, 1), ("half length ×½", 1, 2)]
            {
                if ui.button(label).help("STRETCH",
                    "time-stretch this midi clip: notes play faster or slower. edge-drag only trims.")
                    .clicked() {
                    *clip_action = Some(ClipAction::Stretch { track, clip, factor_num, factor_den });
                    ui.close();
                }
            }
        }).response.help("STRETCH",
            "time-stretch this midi clip: notes play faster or slower. edge-drag only trims.");
    }
    if ui.button("consolidate selected clips").help("CONSOLIDATE",
        "render the selected audio clips (lane only) or merge selected midi clips into one clip over the exact range.")
        .clicked() {
        *clip_action = Some(ClipAction::Consolidate { track, clip });
        ui.close();
    }
    if ui
        .add_enabled(can_split, egui::Button::new("split clip at playhead"))
        .help(
            "SPLIT",
            "cut into two clips here without modifying the audio source",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::SplitAtPlayhead { track, clip });
        ui.close();
    }
    if ui
        .button("delete clip…")
        .help(
            "DELETE CLIP",
            "remove this clip. the audio file stays on disk.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::Delete { track, clip });
        ui.close();
    }
    ui.separator();
    // Track-wide operations stay reachable from the clip, but as a submenu:
    // the right-clicked clip owns the first level.
    ui.menu_button("track", |ui| {
        eg_menu_body(ui);
        track_context_menu(
            ui,
            track,
            kind,
            parent,
            groups,
            can_paste_channel,
            track_action,
        );
    });
}

/// Convert a pointer/tick delta into a snapped tick delta. Snap stays at the
/// arrangement's 1/16 grid; disabling snap keeps the sub-tick drag resolution.
fn snapped_tick_delta(raw_ticks: i64, snap: bool, quantum: i64) -> i64 {
    if !snap {
        return raw_ticks;
    }
    let q = quantum.max(1);
    let half = q / 2;
    if raw_ticks >= 0 {
        raw_ticks.saturating_add(half) / q * q
    } else {
        raw_ticks.saturating_sub(half) / q * q
    }
}

#[cfg(test)]
fn frames_for_ticks(ticks: i64, bpm: f64, sample_rate: u32) -> u64 {
    if ticks <= 0 || sample_rate == 0 || !bpm.is_finite() || bpm <= 0.0 {
        return 0;
    }
    (ticks as f64 / PPQ as f64 * 60.0 / bpm * sample_rate as f64)
        .round()
        .max(0.0) as u64
}

#[cfg(test)]
fn ticks_for_frames(frames: u64, bpm: f64, sample_rate: u32) -> i64 {
    if frames == 0 || sample_rate == 0 || !bpm.is_finite() || bpm <= 0.0 {
        return 0;
    }
    (frames as f64 / sample_rate as f64 * bpm / 60.0 * PPQ as f64)
        .round()
        .max(0.0) as i64
}

/// Clamp a left-edge drag so the clip start stays on/after zero and at least
/// one tick of duration remains. Returns the actually applied tick delta.
fn clamped_left_trim(requested: i64, start_ticks: i64, duration_ticks: i64) -> i64 {
    let end = start_ticks.saturating_add(duration_ticks.max(1));
    let new_start = start_ticks
        .saturating_add(requested)
        .clamp(0, end.saturating_sub(1));
    new_start - start_ticks
}

/// Clamp a right-edge drag to one tick and to the available source length.
fn clamped_right_duration(requested: i64, duration_ticks: i64, max_ticks: i64) -> i64 {
    duration_ticks
        .saturating_add(requested)
        .clamp(1, max_ticks.max(1))
}

/// The audio source advance follows the exact project frame of the split tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SplitPlan {
    left_ticks: i64,
    source_advance_frames: u64,
    /// Timeline frames of the right-hand part (reversed clips split their
    /// source from the far end).
    right_frames: u64,
}

fn plan_split(
    playhead_frame: u64,
    playhead_tick: i64,
    begin: i64,
    end: i64,
    frame_at_tick: impl Fn(i64) -> u64,
) -> Option<SplitPlan> {
    let start_frame = frame_at_tick(begin);
    if end.saturating_sub(begin) <= 1
        || playhead_frame <= start_frame
        || playhead_frame >= frame_at_tick(end)
    {
        return None;
    }
    let split_tick = playhead_tick.clamp(begin + 1, end - 1);
    Some(SplitPlan {
        left_ticks: split_tick - begin,
        source_advance_frames: frame_at_tick(split_tick).saturating_sub(start_frame),
        right_frames: frame_at_tick(end).saturating_sub(frame_at_tick(split_tick)),
    })
}

/// Scale a clip-relative tick by `num / den`, rounded to the nearest tick.
fn stretch_ticks(ticks: i64, num: u32, den: u32) -> i64 {
    let den = den.max(1);
    (ticks as f64 * f64::from(num) / f64::from(den)).round() as i64
}

/// Explicit MIDI time-stretch: the clip length, every note's start and
/// length, and every controller point scale by `num / den` around the clip
/// start. Notes keep at least one tick. Edge drags never call this.
fn stretch_midi_clip(duration: &mut MusicalTime, midi: &mut MidiClip, num: u32, den: u32) {
    *duration = MusicalTime::from_ticks(stretch_ticks(duration.ticks(), num, den).max(1));
    for note in &mut midi.notes {
        let old_duration = note.duration.ticks().max(1);
        note.start = MusicalTime::from_ticks(stretch_ticks(note.start.ticks(), num, den));
        let new_duration = stretch_ticks(old_duration, num, den).max(1);
        note.duration = MusicalTime::from_ticks(new_duration);
        if let Some(expression) = &note.expression {
            note.expression = Some(expression.scaled_to(old_duration, new_duration));
        }
    }
    for lane in &mut midi.controllers {
        for point in &mut lane.points {
            point.time = MusicalTime::from_ticks(stretch_ticks(point.time.ticks(), num, den));
        }
        lane.sort();
    }
}

/// Shift a MIDI clip's content after its left edge moved by `delta_ticks`
/// (positive = trim in, negative = extend). Nothing is dropped or shortened:
/// notes and controller points that fall before tick 0 stay stored (hidden,
/// silent) and come back when the edge is dragged out again.
fn shift_midi_content(midi: &mut MidiClip, delta_ticks: i64) {
    for note in &mut midi.notes {
        note.start = MusicalTime::from_ticks(note.start.ticks().saturating_sub(delta_ticks));
    }
    midi.controllers = midi
        .controllers
        .iter()
        .map(|lane| lane.shifted(delta_ticks.saturating_neg()))
        .collect();
}

/// Split one controller lane at a clip tick. Points hidden before tick 0
/// stay with the left part; points past the old end go to the right part.
fn split_controller_lane(lane: &ControllerLane, at: i64) -> (ControllerLane, ControllerLane) {
    let mut left = lane.clone();
    left.points.retain(|p| p.time.ticks() <= at);
    if !lane.points.iter().any(|p| p.time.ticks() == at)
        && lane.points.iter().any(|p| p.time.ticks() > at)
        && let Some(value) = lane.value_at(at)
    {
        let step = lane
            .points
            .iter()
            .take_while(|p| p.time.ticks() <= at)
            .last()
            .is_some_and(|p| p.step);
        left.points.push(ControllerPoint {
            time: MusicalTime::from_ticks(at),
            value,
            step,
            discontinuity: false,
        });
    }
    (left, lane.crop(at, None))
}

/// Split note data at a relative clip tick. Crossing notes are divided.
/// Notes hidden before the clip start (negative starts) stay with the left
/// clip unchanged; notes hidden past the old end go right, rebased.
fn split_midi_notes(notes: &[MidiNote], at_tick: i64) -> (Vec<MidiNote>, Vec<MidiNote>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    for note in notes {
        let start = note.start.ticks();
        let end = start.saturating_add(note.duration.ticks());
        if start < 0 {
            left.push(note.clone());
            continue;
        }
        if start < at_tick {
            let mut first = note.clone();
            let length = end.min(at_tick).saturating_sub(start).max(1);
            first.duration = MusicalTime::from_ticks(length);
            first.expression = note
                .expression
                .as_ref()
                .map(|expression| expression.cropped(0, length));
            left.push(first);
        }
        if end > at_tick {
            let mut later = note.clone();
            later.start = MusicalTime::from_ticks(start.max(at_tick).saturating_sub(at_tick));
            later.duration = MusicalTime::from_ticks(end.saturating_sub(start.max(at_tick)));
            let cut = start.max(at_tick).saturating_sub(start);
            later.expression = note
                .expression
                .as_ref()
                .map(|expression| expression.cropped(cut, note.duration.ticks()));
            right.push(later);
        }
    }
    (left, right)
}

/// Arrangement preview rectangle for a clip. Left trims move the left edge
/// while keeping the right edge fixed; right trims move only the right edge.
fn clip_preview_bounds(
    start_x: f32,
    full_width: f32,
    move_delta: f32,
    trim: Option<(ClipTrimEdge, f32)>,
    min_width: f32,
) -> (f32, f32) {
    let min_width = min_width.max(1.0);
    match trim {
        Some((ClipTrimEdge::Left, delta)) => {
            let delta = delta.clamp(-(full_width - min_width), full_width - min_width);
            (start_x + delta, (full_width - delta).max(min_width))
        }
        Some((ClipTrimEdge::Right, delta)) => (start_x, (full_width + delta).max(min_width)),
        None => (start_x + move_delta, full_width.max(min_width)),
    }
}

/// Source frame drawn at screen column `column_x` of an audio clip. The
/// clip's content is anchored to the timeline: `content_x` is the committed
/// clip start on screen, where `source_offset_frames` plays. A trim preview
/// only changes which columns are drawn, never which frame a column shows,
/// so the waveform neither slides nor stretches. Columns before the source
/// start or past its end return `None` (nothing to draw there).
fn audio_preview_source_frame(
    column_x: f32,
    content_x: f32,
    source_offset_frames: u64,
    frames_per_pixel: f64,
    source_frames: u64,
) -> Option<u64> {
    let frame = source_offset_frames as f64 + f64::from(column_x - content_x) * frames_per_pixel;
    (frame.is_finite() && frame >= 0.0 && frame < source_frames as f64)
        .then_some(frame.floor() as u64)
}

/// Clip-relative tick window a clip body shows while an edge is dragged:
/// the preview rectangle measured from the content anchor `content_x`.
/// Without a trim the committed `[0, clip_ticks)` window is shown.
fn clip_preview_tick_window(
    clip_ticks: i64,
    trimming: bool,
    content_x: f32,
    rect_left: f32,
    rect_width: f32,
    zoom: f32,
) -> (i64, i64) {
    if !trimming || zoom <= 0.0 {
        return (0, clip_ticks);
    }
    let ticks = |px: f32| (px / zoom * PPQ as f32).round() as i64;
    let lo = ticks(rect_left - content_x);
    (lo, lo.max(ticks(rect_left + rect_width - content_x)))
}

fn track_kind_accepts_clip(kind: TrackKind, clip: &ClipKind) -> bool {
    matches!(
        (kind, clip),
        (TrackKind::Audio, ClipKind::Audio(_)) | (TrackKind::Midi, ClipKind::Midi(_))
    )
}

/// Track-compatible paste destination: the selected track first, then the
/// selected clip's track, then the first matching track. Groups and the wrong
/// media kind are never silently chosen.
fn choose_paste_track(
    project: &Project,
    selected_track: Option<u64>,
    selected_clip: Option<u64>,
    kind: &ClipKind,
) -> Option<u64> {
    let compatible = |track: &Track| track_kind_accepts_clip(track.kind, kind);
    let selected = selected_track
        .and_then(|id| project.tracks.iter().find(|t| t.id == id))
        .filter(|t| compatible(t))
        .map(|t| t.id);
    let clip_track = selected_clip
        .and_then(|id| {
            project
                .tracks
                .iter()
                .find(|t| t.clips.iter().any(|c| c.id == id))
        })
        .filter(|t| compatible(t))
        .map(|t| t.id);
    let first = project.tracks.iter().find(|t| compatible(t)).map(|t| t.id);
    selected.or(clip_track).or(first)
}

struct ArrangementSplit {
    track: u64,
    clip: u64,
    begin: i64,
    end: i64,
    plan: SplitPlan,
}

/// Apply an already-planned split. Kept as a pure project transform so tests
/// can assert exact tick/frame boundaries without an audio device.
fn split_clip_in_project(
    project: &mut Project,
    track_id: u64,
    clip_id: u64,
    new_clip_id: u64,
    begin: i64,
    end: i64,
    plan: SplitPlan,
) -> bool {
    let Some(track) = project.track_mut(track_id) else {
        return false;
    };
    let Some(index) = track.clips.iter().position(|c| c.id == clip_id) else {
        return false;
    };
    let original = &track.clips[index];
    let mut right = original.clone();
    right.id = new_clip_id;
    right.start = MusicalTime::from_ticks(begin + plan.left_ticks);
    right.duration = MusicalTime::from_ticks(end - (begin + plan.left_ticks));
    match (&mut track.clips[index].kind, &mut right.kind) {
        (ClipKind::Audio(left), ClipKind::Audio(audio)) => {
            audio.placement_offset_ns = 0;
            let rate = audio.playback_rate();
            let scaled = |frames: u64| {
                if rate == 1.0 {
                    frames
                } else {
                    (frames as f64 * rate).round() as u64
                }
            };
            if let Some(map) = audio.warp.as_ref().and_then(|warp| warp.map.as_ref()) {
                let Some(first) = map.trimmed(0, plan.left_ticks) else {
                    return false;
                };
                let Some(second) = map.trimmed(plan.left_ticks, end - begin) else {
                    return false;
                };
                audio.source_offset_frames = second.anchors[0].source_frame;
                audio.warp.as_mut().unwrap().map = Some(second);
                left.warp.as_mut().unwrap().map = Some(first);
            } else if audio.reversed {
                // Reversed playback starts at the source end, so the first
                // (left) part owns the end of the region.
                left.source_offset_frames = left
                    .source_offset_frames
                    .saturating_add(scaled(plan.right_frames));
            } else {
                audio.source_offset_frames = audio
                    .source_offset_frames
                    .saturating_add(scaled(plan.source_advance_frames));
            }
        }
        (ClipKind::Midi(left), ClipKind::Midi(second)) => {
            let (a, b) = split_midi_notes(&left.notes, plan.left_ticks);
            left.notes = a;
            second.notes = b;
            let (first, later): (Vec<_>, Vec<_>) = left
                .controllers
                .iter()
                .map(|lane| split_controller_lane(lane, plan.left_ticks))
                .unzip();
            left.controllers = first;
            second.controllers = later;
        }
        _ => return false,
    }
    track.clips[index].duration = MusicalTime::from_ticks(plan.left_ticks);
    track.clips.insert(index + 1, right);
    true
}

fn tick_at_project_frame(tempo_map: &daw_core::TempoMap, sample_rate: u32, frame: u64) -> i64 {
    tempo_map.tick_at_frame(frame, sample_rate).unwrap_or(0)
}

impl Studio {
    fn arrangement_tracks_editable(&mut self, ids: impl IntoIterator<Item = u64>) -> bool {
        self.view == View::Session || self.arrangement_tracks_unfrozen(ids)
    }

    /// Check callers that write Arrangement clips regardless of the visible view.
    fn arrangement_tracks_unfrozen(&mut self, ids: impl IntoIterator<Item = u64>) -> bool {
        let frozen = ids.into_iter().find_map(|id| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id && track.frozen.is_some())
        });
        if let Some(track) = frozen {
            self.error = Some(format!(
                "unfreeze '{}' before editing its arrangement clips",
                track.name
            ));
            return false;
        }
        true
    }

    fn selected_arrangement_editable(&mut self) -> bool {
        let ids: Vec<_> = self
            .selected_arrangement_clips()
            .map(|(track, _)| track.id)
            .collect();
        self.arrangement_tracks_editable(ids)
    }

    fn tick_at_frame(&self, frame: u64) -> i64 {
        tick_at_project_frame(&self.project.tempo_map, self.sample_rate, frame)
    }

    /// Apply a right-edge trim or left-edge trim to one clip. The caller has
    /// already converted pixels into a tick delta and applied snap.
    fn apply_clip_trim(&mut self, clip_id: u64, edge: ClipTrimEdge, tick_delta: i64) {
        if tick_delta == 0 {
            return;
        }
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.clips.iter().any(|clip| clip.id == clip_id))
            .map(|track| track.id);
        if !self.arrangement_tracks_editable(track) {
            return;
        }
        if self.captured_clip_edit_blocked("trimmed", [clip_id]) {
            return;
        }
        let sample_rate = self.sample_rate;
        let tempo_map = &self.project.tempo_map;
        // All audio offsets are in decoded PCM frames; use the real tempo map
        // at the clip's absolute position, not relative-beat approximations.
        let frame_at_tick = |tick: i64| {
            tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), sample_rate)
                .unwrap_or(0)
        };
        for track in &mut self.project.tracks {
            let Some(clip) = track.all_clips_mut().find(|c| c.id == clip_id) else {
                continue;
            };
            let start = clip.start.ticks();
            let duration = clip.duration.ticks().max(1);
            if let ClipKind::Audio(audio) = &mut clip.kind
                && let Some(map) = audio.warp.as_ref().and_then(|warp| warp.map.as_ref())
            {
                let (begin, end) = match edge {
                    ClipTrimEdge::Left => {
                        (clamped_left_trim(tick_delta, start, duration), duration)
                    }
                    ClipTrimEdge::Right => (0, duration.saturating_add(tick_delta).max(1)),
                };
                let Some(trimmed) = map.trimmed(begin, end) else {
                    return;
                };
                let new_duration = end - begin;
                if let Some(media) = self.media.get(&audio.source)
                    && trimmed
                        .tick_to_source(new_duration, sample_rate)
                        .is_none_or(|frame| frame > media.frames())
                {
                    return;
                }
                audio.source_offset_frames = trimmed.anchors[0].source_frame;
                audio.warp.as_mut().unwrap().map = Some(trimmed);
                clip.start = MusicalTime::from_ticks(start + begin);
                clip.duration = MusicalTime::from_ticks(new_duration);
            } else {
                match edge {
                    ClipTrimEdge::Right => {
                        // Reversed or repitched audio trims in source frames.
                        if let ClipKind::Audio(audio) = &mut clip.kind
                            && !audio.is_plain_playback()
                        {
                            let len = self
                                .media
                                .get(&audio.source)
                                .map_or(i64::MAX as u64, |cache| cache.frames());
                            let requested = duration.saturating_add(tick_delta).max(1) - duration;
                            let Some(plan) = plan_audio_trim(
                                audio,
                                len,
                                edge,
                                requested,
                                start,
                                duration,
                                &frame_at_tick,
                            ) else {
                                return;
                            };
                            audio.source_offset_frames = plan.offset;
                            clip.duration = MusicalTime::from_ticks(duration + plan.applied);
                        } else {
                            let max_ticks = match &clip.kind {
                                ClipKind::Audio(a) => {
                                    self.media.get(&a.source).map_or(i64::MAX, |cache| {
                                        let available =
                                            (cache.frames()).saturating_sub(a.source_offset_frames);
                                        let old_frame = frame_at_tick(start);
                                        let desired = duration.saturating_add(tick_delta).max(1);
                                        // Find the last musical tick which fits in the
                                        // decoded file, including tempo changes.
                                        let (mut low, mut high) = (0_i64, desired);
                                        while low < high {
                                            let mid = low + (high - low) / 2 + (high - low) % 2;
                                            if frame_at_tick(start.saturating_add(mid))
                                                .saturating_sub(old_frame)
                                                <= available
                                            {
                                                low = mid;
                                            } else {
                                                high = mid - 1;
                                            }
                                        }
                                        low.max(1)
                                    })
                                }
                                ClipKind::Midi(_) => i64::MAX,
                            };
                            let new_duration =
                                clamped_right_duration(tick_delta, duration, max_ticks);
                            // Only the window moves: MIDI notes and controller points
                            // past the new end stay stored (hidden, silent) so that
                            // dragging the edge out again brings them back.
                            clip.duration = MusicalTime::from_ticks(new_duration);
                        }
                    }
                    ClipTrimEdge::Left => {
                        let mut applied = clamped_left_trim(tick_delta, start, duration);
                        if applied == 0 {
                            return;
                        }
                        match &mut clip.kind {
                            ClipKind::Audio(audio) if !audio.is_plain_playback() => {
                                let len = self
                                    .media
                                    .get(&audio.source)
                                    .map_or(i64::MAX as u64, |cache| cache.frames());
                                let Some(plan) = plan_audio_trim(
                                    audio,
                                    len,
                                    edge,
                                    applied,
                                    start,
                                    duration,
                                    &frame_at_tick,
                                ) else {
                                    return;
                                };
                                applied = plan.applied;
                                audio.source_offset_frames = plan.offset;
                            }
                            ClipKind::Audio(audio) => {
                                let old_frame = frame_at_tick(start);
                                if applied > 0 {
                                    let available =
                                        self.media.get(&audio.source).map_or(u64::MAX, |cache| {
                                            (cache.frames())
                                                .saturating_sub(audio.source_offset_frames)
                                                .saturating_sub(1)
                                        });
                                    let (mut low, mut high) = (0_i64, applied);
                                    while low < high {
                                        let mid = low + (high - low) / 2 + (high - low) % 2;
                                        let advance = frame_at_tick(start.saturating_add(mid))
                                            .saturating_sub(old_frame);
                                        if advance <= available {
                                            low = mid;
                                        } else {
                                            high = mid - 1;
                                        }
                                    }
                                    applied = low;
                                    if applied == 0 {
                                        return;
                                    }
                                    let advance = frame_at_tick(start.saturating_add(applied))
                                        .saturating_sub(old_frame);
                                    audio.source_offset_frames =
                                        audio.source_offset_frames.saturating_add(advance);
                                } else {
                                    // Revealing earlier material must not underflow
                                    // the source, even at fractional frames per tick.
                                    let (mut low, mut high) = (applied, 0_i64);
                                    while low < high {
                                        let mid = low + (high - low) / 2;
                                        let reveal = old_frame.saturating_sub(frame_at_tick(
                                            start.saturating_add(mid),
                                        ));
                                        if reveal <= audio.source_offset_frames {
                                            high = mid;
                                        } else {
                                            low = mid + 1;
                                        }
                                    }
                                    applied = low;
                                    if applied == 0 {
                                        return;
                                    }
                                    let reveal = old_frame.saturating_sub(frame_at_tick(
                                        start.saturating_add(applied),
                                    ));
                                    audio.source_offset_frames =
                                        audio.source_offset_frames.saturating_sub(reveal);
                                }
                            }
                            // Content stays where it is on the timeline; extending
                            // past the earliest note simply reveals empty time.
                            ClipKind::Midi(midi) => shift_midi_content(midi, applied),
                        }
                        clip.start = MusicalTime::from_ticks(start + applied);
                        clip.duration = MusicalTime::from_ticks(duration - applied);
                    }
                }
            }
            self.selected_clip = Some(clip_id);
            self.enable_overlap_crossfades(&[clip_id]);
            self.dirty = true;
            self.status = match edge {
                ClipTrimEdge::Left => "trimmed clip start without rewriting source audio".into(),
                ClipTrimEdge::Right => "trimmed clip end without rewriting source audio".into(),
            };
            self.restart_for_edit();
            return;
        }
    }

    fn arrangement_clip_selected(&self, id: u64) -> bool {
        self.selected_clip == Some(id)
            || (self.view == View::Arrangement
                && self.arrangement_selection.last().copied() == self.selected_clip
                && self.arrangement_selection.contains(&id))
    }

    fn select_arrangement_clip(&mut self, track: u64, clip: u64, toggle: bool, keep_group: bool) {
        self.edit_focus = EditFocus::Clips;
        self.piano_keyboard_focus = false;
        self.piano_note_owned = false;
        self.automation_selected.clear();
        if self.arrangement_selection.last().copied() != self.selected_clip {
            self.arrangement_selection = self.selected_clip.into_iter().collect();
        }
        if toggle && let Some(index) = self.arrangement_selection.iter().position(|id| *id == clip)
        {
            self.arrangement_selection.remove(index);
            self.selected_clip = self.arrangement_selection.last().copied();
            if let Some((owner, _)) = self.selected_clip_pair() {
                self.selected_track = Some(owner.id);
            }
        } else {
            if !toggle && !keep_group {
                self.arrangement_selection.clear();
            }
            self.arrangement_selection.retain(|id| *id != clip);
            self.arrangement_selection.push(clip);
            self.selected_clip = Some(clip);
            self.selected_track = Some(track);
        }
        self.piano_selected = None;
    }

    fn selected_arrangement_clips(&self) -> impl Iterator<Item = (&Track, &Clip)> {
        self.project.tracks.iter().flat_map(move |track| {
            track.clips.iter().filter_map(move |clip| {
                self.arrangement_clip_selected(clip.id)
                    .then_some((track, clip))
            })
        })
    }

    fn clear_arrangement_selection(&mut self) {
        self.selected_clip = None;
        self.arrangement_selection.clear();
        self.piano_selected = None;
        self.piano_keyboard_focus = false;
        self.piano_note_owned = false;
        self.automation_selected.clear();
    }

    /// Double-click on empty MIDI lane space: one empty one-bar clip at the
    /// snapped point, selected and opened in the Piano Roll. Existing content
    /// is never overwritten or truncated; when the bar is occupied the status
    /// names the conflict and the next free bar.
    fn create_empty_midi_clip_at(&mut self, track_id: u64, x_offset: f32) {
        if self.read_only.is_some() {
            self.error = Some("this project is open read-only".into());
            return;
        }
        if !self.arrangement_tracks_unfrozen([track_id]) || !self.can_add_arrangement_clips(1) {
            return;
        }
        let Some(track_index) = self
            .project
            .tracks
            .iter()
            .position(|track| track.id == track_id && track.kind == TrackKind::Midi)
        else {
            return;
        };
        let raw_tick =
            (f64::from(x_offset.max(0.0)) / f64::from(self.zoom) * PPQ as f64).round() as i64;
        let signature = self.project.time_signature;
        let meters = self.project.meter_changes.clone();
        let grid = self.effective_arrange_grid();
        let start = snap_timeline_tick(signature, &meters, grid, self.snap, raw_tick).max(0);
        let (bar, _) = daw_core::meter::bar_and_offset_of_tick(&meters, signature, start);
        let length =
            daw_core::meter::bar_ticks(daw_core::meter::meter_at(&meters, signature, bar)).max(1);
        let end = start.saturating_add(length);
        // Existing clips on this track own their time range. Refuse rather
        // than overlap or trim them, and say where there is room.
        let conflict = {
            let clips = &self.project.tracks[track_index].clips;
            clips.iter().find(|clip| {
                clip.start.ticks() < end && clip.start.ticks() + clip.duration.ticks() > start
            })
        };
        if let Some(conflict) = conflict {
            let conflict_bar =
                daw_core::meter::bar_and_offset_of_tick(&meters, signature, conflict.start.ticks())
                    .0
                    + 1;
            let clips = &self.project.tracks[track_index].clips;
            let mut free = None;
            for offset in 1..=256 {
                let next = bar + offset;
                let at = daw_core::meter::bar_start_tick(&meters, signature, next);
                let len =
                    daw_core::meter::bar_ticks(daw_core::meter::meter_at(&meters, signature, next));
                let blocked = clips.iter().any(|clip| {
                    clip.start.ticks() < at + len && clip.start.ticks() + clip.duration.ticks() > at
                });
                if !blocked {
                    free = Some(next);
                    break;
                }
            }
            self.error = Some(match free {
                Some(free) => format!(
                    "a one-bar midi clip does not fit here: clip {} occupies bar {}. the next free bar is bar {}.",
                    conflict.id,
                    conflict_bar,
                    free + 1
                ),
                None => {
                    "a one-bar midi clip does not fit here and no free bar was found nearby.".into()
                }
            });
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        let clip = Clip {
            id,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(length),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        {
            let track = &mut self.project.tracks[track_index];
            let at = track
                .clips
                .partition_point(|clip| clip.start.ticks() <= start);
            track.clips.insert(at, clip);
        }
        self.selected_track = Some(track_id);
        self.select_arrangement_clip(track_id, id, false, false);
        // Reveal the Piano Roll immediately; the clip is empty and editable.
        self.select_detail_tab(Detail::Clip, false);
        // History records the edit, but only the edit path marks the
        // document dirty, and New Project must see it before discarding.
        self.dirty = true;
        if self
            .error
            .as_deref()
            .is_some_and(|message| message.starts_with("a one-bar midi clip does not fit here"))
        {
            self.error = None;
        }
        self.status = format!("new midi clip · bar {}", bar + 1);
    }

    fn copy_selected_clip(&mut self) -> bool {
        if self.view == View::Session {
            let Some((track, clip)) = self.selected_clip_pair() else {
                return false;
            };
            self.clip_clipboard = vec![(track.id, clip.clone())];
            self.editor_clipboard_text = Some("rusty clips · 1".into());
            self.status = "session clip copied".into();
            return true;
        }
        let clips: Vec<_> = self
            .selected_arrangement_clips()
            .map(|(track, clip)| (track.id, clip.clone()))
            .collect();
        if clips.is_empty() {
            self.error = Some("select clips to copy".into());
            return false;
        }
        self.editor_clipboard_text = Some(format!("rusty clips · {}", clips.len()));
        self.clip_clipboard = clips;
        self.status = "copied selection. ctrl+v pastes at the playhead.".into();
        true
    }

    fn paste_clip(&mut self) {
        let mut clips = self.clip_clipboard.clone();
        if clips.is_empty() {
            self.error = Some("clipboard is empty. copy a clip first.".into());
            return;
        }
        if let [(track_id, clip)] = clips.as_mut_slice() {
            let Some(target) = choose_paste_track(
                &self.project,
                self.selected_track,
                self.selected_clip,
                &clip.kind,
            ) else {
                self.error = Some("add a compatible audio or midi track before pasting".into());
                return;
            };
            *track_id = target;
        }
        if self.view == View::Session {
            if let [(track_id, clip)] = clips.as_slice() {
                self.copy_into_session(*track_id, clip.clone());
            } else {
                self.error = Some("paste multi-clip selections in arrangement.".into());
            }
            return;
        }
        let raw_tick = self.tick_at_frame(self.playhead_frame);
        let paste_tick = snap_timeline_tick(
            self.project.time_signature,
            &self.project.meter_changes,
            self.effective_arrange_grid(),
            self.snap,
            raw_tick,
        );
        let first_tick = clips
            .iter()
            .map(|(_, clip)| clip.start.ticks())
            .min()
            .unwrap_or(0);
        self.insert_clip_copies(clips, paste_tick.saturating_sub(first_tick), false);
    }

    fn can_add_arrangement_clips(&mut self, count: usize) -> bool {
        if self.clip_count().saturating_add(count) > MAX_CLIPS {
            self.error = Some(format!("maximum {MAX_CLIPS} clips"));
            return false;
        }
        if self.next_id.checked_add(count as u64).is_none() {
            self.error = Some("no clip ids available".into());
            return false;
        }
        true
    }

    fn insert_clip_copies(&mut self, mut clips: Vec<(u64, Clip)>, delta: i64, duplicate: bool) {
        if clips.iter().any(|(_, clip)| clip.session_capture.is_some()) {
            self.error = Some(
                "recorded session clips can't be copied or pasted yet. delete the clip and record the performance again.".into(),
            );
            return;
        }
        if !self.arrangement_tracks_editable(clips.iter().map(|(track, _)| *track))
            || !self.can_add_arrangement_clips(clips.len())
        {
            return;
        }
        // Check every destination before touching project data.
        for (track_id, clip) in &mut clips {
            if !self.project.tracks.iter().any(|track| {
                track.id == *track_id && track_kind_accepts_clip(track.kind, &clip.kind)
            }) {
                self.error = Some("the selection needs all of its original tracks to paste".into());
                return;
            }
            // A comp segment's take belongs to its track. Pasting onto a
            // track without that lane would leave a dangling reference, so
            // the copy becomes an ordinary audio clip.
            if clip.take_id.is_some_and(|id| {
                !self.project.tracks.iter().any(|track| {
                    track.id == *track_id && track.take_lanes.iter().any(|lane| lane.id == id)
                })
            }) {
                clip.take_id = None;
            }
            let Some(start) =
                clip.start.ticks().checked_add(delta).filter(|start| {
                    *start >= 0 && start.checked_add(clip.duration.ticks()).is_some()
                })
            else {
                self.error = Some("the selection extends beyond the timeline".into());
                return;
            };
            clip.start = MusicalTime::from_ticks(start);
        }
        self.clear_arrangement_selection();
        let count = clips.len();
        for (track_id, mut clip) in clips {
            let original_id = clip.id;
            clip.id = self.next_id;
            self.next_id += 1;
            self.arrangement_selection.push(clip.id);
            self.selected_track = Some(track_id);
            self.selected_clip = Some(clip.id);
            if let Some(track) = self.project.track_mut(track_id) {
                let index = if duplicate {
                    track
                        .clips
                        .iter()
                        .position(|item| item.id == original_id)
                        .map_or(track.clips.len(), |index| index + 1)
                } else {
                    track.clips.len()
                };
                track.clips.insert(index, clip);
            }
        }
        let new_ids = self.arrangement_selection.clone();
        self.enable_overlap_crossfades(&new_ids);
        self.dirty = true;
        let action = if duplicate { "duplicated" } else { "pasted" };
        self.status = format!("{action} {count} clip(s)");
        self.restart_for_edit();
    }

    fn delete_selected_clip(&mut self) {
        if self.view == View::Session {
            if let Some((track, clip)) = self.selected_clip_pair() {
                self.delete_session_clip(track.id, clip.id);
            }
            return;
        }
        let targets: Vec<_> = self
            .selected_arrangement_clips()
            .map(|(track, clip)| (track.id, clip.id))
            .collect();
        if targets.is_empty() {
            self.error = Some("select clips to delete".into());
            return;
        }
        self.delete_arrangement_clips(&targets);
    }

    fn delete_arrangement_clips(&mut self, targets: &[(u64, u64)]) {
        if !self.arrangement_tracks_editable(targets.iter().map(|(track, _)| *track)) {
            return;
        }
        if self.arrangement_selection.last().copied() != self.selected_clip {
            self.arrangement_selection.clear();
        }
        for &(track_id, clip_id) in targets {
            if let Some(track) = self.project.track_mut(track_id) {
                track.clips.retain(|clip| clip.id != clip_id);
            }
            self.arrangement_selection.retain(|id| *id != clip_id);
            if self.selected_clip == Some(clip_id) {
                self.selected_clip = self.arrangement_selection.last().copied();
                self.piano_selected = None;
            }
        }
        if let Some((track, _)) = self.selected_clip_pair() {
            self.selected_track = Some(track.id);
        }
        self.dirty = true;
        self.status = format!("clips deleted: {}. ctrl+z to undo.", targets.len());
        self.restart_for_edit();
    }

    fn duplicate_selected_clip(&mut self) {
        if self.view == View::Session {
            if let Some((track, clip)) = self.selected_clip_pair() {
                self.copy_into_session(track.id, clip.clone());
            }
            return;
        }
        let clips = self
            .selected_arrangement_clips()
            .map(|(track, clip)| (track.id, clip.clone()))
            .collect();
        self.duplicate_arrangement_clips(clips);
    }

    fn duplicate_arrangement_clips(&mut self, clips: Vec<(u64, Clip)>) {
        let Some(first) = clips.iter().map(|(_, clip)| clip.start.ticks()).min() else {
            self.error = Some("select clips to duplicate".into());
            return;
        };
        let end = clips
            .iter()
            .map(|(_, clip)| clip.start.ticks().saturating_add(clip.duration.ticks()))
            .max()
            .unwrap_or(first);
        self.insert_clip_copies(clips, end.saturating_sub(first), true);
    }

    fn split_selected_clip(&mut self) {
        let tick = self.tick_at_frame(self.playhead_frame);
        let splits = self
            .selected_arrangement_clips()
            .filter_map(|(track, clip)| self.plan_clip_split(track.id, clip, tick))
            .collect();
        self.apply_arrangement_splits(splits);
    }

    fn plan_clip_split(&self, track: u64, clip: &Clip, tick: i64) -> Option<ArrangementSplit> {
        let begin = clip.start.ticks();
        let end = begin.saturating_add(clip.duration.ticks());
        let offset = match &clip.kind {
            ClipKind::Audio(audio) => audio_placement_offset_frames(audio, self.sample_rate),
            ClipKind::Midi(_) => 0,
        };
        let plan = plan_split(self.playhead_frame, tick, begin, end, |tick| {
            let frame = self.tick_to_frame(tick);
            if tick == begin {
                frame.saturating_add_signed(offset)
            } else {
                frame
            }
        })?;
        Some(ArrangementSplit {
            track,
            clip: clip.id,
            begin,
            end,
            plan,
        })
    }

    fn apply_arrangement_splits(&mut self, splits: Vec<ArrangementSplit>) {
        if splits.is_empty() {
            self.error = Some("place the playhead inside a selected clip to split it".into());
            return;
        }
        if self.captured_clip_edit_blocked("split", splits.iter().map(|split| split.clip)) {
            return;
        }
        if !self.arrangement_tracks_editable(splits.iter().map(|split| split.track))
            || !self.can_add_arrangement_clips(splits.len())
        {
            return;
        }
        self.clear_arrangement_selection();
        for ArrangementSplit {
            track,
            clip,
            begin,
            end,
            plan,
        } in splits
        {
            let new_id = self.next_id;
            if split_clip_in_project(&mut self.project, track, clip, new_id, begin, end, plan) {
                self.next_id += 1;
                self.arrangement_selection.push(new_id);
                self.selected_track = Some(track);
                self.selected_clip = Some(new_id);
            }
        }
        self.dirty = true;
        self.status = "split clips at the playhead".into();
        self.restart_for_edit();
    }

    fn move_arrangement_selection(&mut self, delta: i64) {
        if delta == 0 || !self.selected_arrangement_editable() {
            return;
        }
        let ids: Vec<_> = self
            .selected_arrangement_clips()
            .map(|(_, clip)| clip.id)
            .collect();
        for clip in self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| &mut track.clips)
        {
            if ids.contains(&clip.id) {
                clip.start = MusicalTime::from_ticks(clip.start.ticks().saturating_add(delta));
            }
        }
        self.enable_overlap_crossfades(&ids);
        self.dirty = true;
        self.restart_for_edit();
    }

    fn arrangement_move_delta(&self, pixels: f32) -> i64 {
        let frozen = self.current_gesture_snap();
        let raw_ticks = frozen.raw_ticks(pixels);
        let mut earliest = i64::MAX;
        let mut latest = 0;
        for (_, clip) in self.selected_arrangement_clips() {
            earliest = earliest.min(clip.start.ticks());
            latest = latest.max(clip.start.ticks().saturating_add(clip.duration.ticks()));
        }
        if earliest == i64::MAX || raw_ticks == 0 {
            return 0;
        }
        let ticks = snap_timeline_tick(
            self.project.time_signature,
            &self.project.meter_changes,
            frozen.grid,
            frozen.enabled,
            earliest.saturating_add(raw_ticks),
        ) - earliest;
        ticks.clamp(-earliest, i64::MAX - latest)
    }

    fn copy_into_session(&mut self, track: u64, clip: Clip) {
        if let Some(scene) = self.first_empty_scene(track) {
            self.insert_session_clip(track, scene, clip);
        } else {
            self.error = Some("add an empty scene for the copied clip.".into());
        }
    }

    fn delete_session_clip(&mut self, track: u64, clip: u64) {
        if let Some(track) = self.project.track_mut(track) {
            track.session_slots.retain(|_, item| item.id != clip);
        }
        self.session_active.retain(|_, id| *id != clip);
        if self.selected_clip == Some(clip) {
            self.selected_clip = None;
            self.piano_selected = None;
        }
        self.dirty = true;
        self.status = "session clip deleted. ctrl+z to undo.".into();
        self.restart_for_edit();
    }

    /// Merge the selected MIDI clips on one track into one clip spanning their
    /// exact combined range. Audio consolidation uses the offline lane render.
    fn consolidate_midi_selection(&mut self, track: u64) -> Result<(), String> {
        if !self.arrangement_tracks_editable([track]) {
            return Err("unfreeze the track before consolidating".into());
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            return Err("finish recording before consolidating".into());
        }
        let mut clips: Vec<Clip> = self
            .selected_arrangement_clips()
            .filter(|(owner, _)| owner.id == track)
            .map(|(_, clip)| clip.clone())
            .collect();
        if clips.is_empty() {
            return Err("select the midi clips to consolidate".into());
        }
        if clips.iter().any(|clip| clip.session_capture.is_some()) {
            return Err("recorded session clips can't be consolidated yet. delete the clip and record the performance again.".into());
        }
        if clips
            .iter()
            .any(|clip| !matches!(clip.kind, ClipKind::Midi(_)))
        {
            return Err("select only clips of the same kind".into());
        }
        clips.sort_by_key(|clip| clip.start.ticks());
        let first = &clips[0];
        if clips
            .iter()
            .any(|clip| clip.scale_override != first.scale_override || clip.groove != first.groove)
        {
            return Err("consolidate clips with the same groove and scale".into());
        }
        for clip in &clips {
            let ClipKind::Midi(midi) = &clip.kind else {
                continue;
            };
            if midi
                .notes
                .iter()
                .any(|note| note.step != daw_core::model::StepPerformance::default())
            {
                return Err(
                    "commit step offsets, chance and probability before consolidating clips".into(),
                );
            }
            if self.clip_groove_plan(clip).is_some() || self.clip_pad_grooves(clip.id).is_some() {
                return Err(
                    "commit groove and pad swing before consolidating clips so internal boundaries keep their timing"
                        .into(),
                );
            }
        }
        let start = first.start.ticks();
        let end = clips
            .iter()
            .map(|clip| clip.start.ticks() + clip.duration.ticks())
            .max()
            .unwrap_or(start);
        let step_view = clips
            .iter()
            .filter_map(|clip| match &clip.kind {
                ClipKind::Midi(midi) => Some(midi.step_view),
                ClipKind::Audio(_) => None,
            })
            .reduce(|a, b| if a == b { a } else { None })
            .flatten();
        let mut channel_combo: Option<Option<u8>> = None;
        for clip in &clips {
            let ClipKind::Midi(midi) = &clip.kind else {
                continue;
            };
            let channel = midi.midi_channel;
            match channel_combo {
                None => channel_combo = Some(channel),
                Some(existing) if existing != channel => {
                    return Err("consolidate clips from the same source channel".into());
                }
                Some(_) => {}
            }
        }
        let mut merged = MidiClip {
            midi_channel: channel_combo.flatten(),
            ..Default::default()
        };
        let mut color = None;
        let mut synthetic_lanes: std::collections::HashSet<(ControllerTarget, Option<u8>)> =
            Default::default();
        let mut protected_resets: std::collections::HashSet<(
            (ControllerTarget, Option<u8>),
            i64,
            u16,
        )> = Default::default();
        for clip in &clips {
            let ClipKind::Midi(midi) = &clip.kind else {
                continue;
            };
            let offset = clip.start.ticks() - start;
            let window = clip.duration.ticks();
            color = color.or(clip.color);
            // Only the clip's visible window consolidates: notes a trim hid
            // past the end stay hidden instead of appearing in the new clip.
            for note in &midi.notes {
                let note_start = note.start.ticks();
                if !(0..window).contains(&note_start) {
                    continue;
                }
                let mut note = note.clone();
                note.start = MusicalTime::from_ticks(note_start + offset);
                let length = note_start
                    .saturating_add(note.duration.ticks())
                    .min(window)
                    .saturating_sub(note_start)
                    .max(1);
                note.duration = MusicalTime::from_ticks(length);
                if let Some(expression) = &note.expression {
                    note.expression = Some(expression.cropped(0, length));
                }
                merged.notes.push(note);
            }
            for lane in &midi.controllers {
                // Crop keeps the value at both window edges, including the
                // hidden points a left trim left before tick 0. Compute the
                // clip's own rendered events separately so its synthetic
                // clip-end reset can be distinguished from ordinary ramps.
                let cropped = lane.crop(0, Some(window));
                let rendered =
                    daw_core::clip_controller_events(std::slice::from_ref(lane), window, false);
                let reset_channel = lane
                    .midi_channel
                    .or(midi.midi_channel)
                    .filter(|channel| *channel < 16)
                    .unwrap_or(0);
                let reset_rest = daw_core::controller_reset_rest(lane.target, reset_channel);
                let reset_needed = reset_rest
                    .is_some_and(|rest| rendered.last().is_some_and(|event| event.raw != rest));
                let rest =
                    reset_rest.unwrap_or_else(|| lane.target.to_raw(lane.target.default_value()));
                if cropped.points.is_empty() && !reset_needed {
                    continue;
                }
                // A synthetic reset occupies the exclusive end tick. If the
                // cropped lane also has its interpolation endpoint at that
                // tick, keep a linear/piecewise ramp's exact slope by placing
                // the endpoint one tick earlier and holding it for that final
                // tick before the reset.
                let reset_endpoint = reset_needed
                    && cropped
                        .points
                        .last()
                        .is_some_and(|point| point.time.ticks() == window);
                let lane_key = (lane.target, lane.midi_channel);
                let was_synthetic = synthetic_lanes.remove(&lane_key);
                let destination = merged.controller_mut_for_channel(lane.target, lane.midi_channel);
                if destination.points.is_empty() {
                    // If the first movement belongs to a later clip, begin at
                    // its own window rather than emitting an authored lane
                    // value from the merged clip's earlier start.
                    destination.start_at_first = cropped.start_at_first || offset > 0;
                } else if was_synthetic {
                    // A synthetic internal reset created this lane before a
                    // real lane with the same (target, channel) appeared.
                    destination.start_at_first = cropped.start_at_first || offset > 0;
                } else if destination.start_at_first != cropped.start_at_first {
                    return Err("consolidate clips with incompatible controller timing".into());
                }
                // A touching clip replaces the prior lane's endpoint at this
                // offset. Densify the outgoing trajectory first for every
                // controller, resetting or not, so changing that endpoint can
                // never alter the values heard before the edit boundary.
                let writes_start = !cropped.start_at_first
                    || cropped.points.iter().any(|point| point.time.ticks() == 0);
                if writes_start
                    && destination
                        .points
                        .iter()
                        .any(|point| point.time.ticks() == offset)
                {
                    let previous = destination.densify(offset);
                    for event in previous.into_iter().filter(|event| event.tick < offset) {
                        destination.set_point(
                            event.tick,
                            destination.target.from_raw(event.raw),
                            true,
                        );
                    }
                }
                let hold_before = |lane: &mut daw_core::ControllerLane, tick: i64| {
                    if let Some(previous) = lane
                        .points
                        .iter_mut()
                        .rev()
                        .find(|point| point.time.ticks() < tick)
                    {
                        // A synthetic start/reset discontinuity must hold the
                        // preceding value until its exact tick instead of
                        // ramping toward the new value before the edit point.
                        previous.step = true;
                    }
                };
                // The first event of a later clip begins after the previous
                // clip's own last point; hold that prior value through the
                // gap until this clip's start/first event.
                if let Some(previous) = destination
                    .points
                    .iter_mut()
                    .rev()
                    .find(|point| point.time.ticks() <= offset)
                {
                    // Hold the previous clip's value (including a ramp
                    // endpoint exactly on a touching boundary) until this
                    // clip's own first event at or after its start.
                    previous.step = true;
                }
                if reset_endpoint {
                    // A reset occupies the lane endpoint tick, so preserve the
                    // clip's exact rendered samples in this boundary case as
                    // stepped breakpoints instead of interpolating into the
                    // reset value before the clip ends.
                    for event in &rendered {
                        destination.set_point(
                            event.tick.saturating_add(offset),
                            destination.target.from_raw(event.raw),
                            true,
                        );
                    }
                } else {
                    if !cropped.start_at_first
                        && !cropped.points.iter().any(|point| point.time.ticks() == 0)
                        && let Some(value) = cropped.value_at(0)
                    {
                        destination.set_point(offset, value, false);
                    }
                    for point in &cropped.points {
                        let at = point.time.ticks().saturating_add(offset);
                        let discontinuity = point.discontinuity
                            || protected_resets.contains(&(
                                lane_key,
                                at,
                                lane.target.to_raw(point.value),
                            ));
                        destination.set_point_with_discontinuity(
                            at,
                            point.value,
                            point.step,
                            discontinuity,
                        );
                    }
                }
                if reset_needed {
                    let at = window.saturating_add(offset);
                    hold_before(destination, at);
                    destination.set_point(at, destination.target.from_raw(rest), true);
                }
            }
            // Materialize expression-derived and member-CC74 resets at this
            // clip's internal boundary so removing the boundary during
            // consolidation cannot leak pitch, timbre or pedal state into a
            // later clip. Reset points are stepped holds, never ramps.
            let groove = self.clip_groove_plan(clip);
            let pads = self.clip_pad_grooves(clip.id);
            let played = daw_core::groove_clip_notes(
                &midi.notes,
                window,
                clip.start.ticks(),
                groove.as_ref(),
                pads.as_ref(),
                &self.project.tempo_map,
                Some(clip.id),
            );
            let effective_notes: Vec<daw_core::ClipResetNote> = played
                .iter()
                .map(|note| (note.index, note.start, note.end))
                .collect();
            // Only materialize expression-owned resets when the combined
            // effective stream (lanes plus notes) actually leaves a non-rest
            // state at the boundary. A neutral authored lane already returning
            // to rest must not gain a synthetic expression reset.
            let combined_resets = daw_core::clip_reset_events_for_notes(
                midi,
                window,
                &effective_notes,
                merged.midi_channel.unwrap_or(0),
            );
            for reset in daw_core::clip_note_reset_events_for_notes(midi, window, &effective_notes)
            {
                if !combined_resets.iter().any(|combined| {
                    combined.tick == reset.tick
                        && combined.target == reset.target
                        && combined.raw == reset.raw
                        && combined.midi_channel == reset.midi_channel
                }) {
                    continue;
                }
                let at = offset.saturating_add(reset.tick);
                let inherited_channel = if reset.midi_channel == merged.midi_channel {
                    None
                } else {
                    reset.midi_channel
                };
                // Reuse the authored lane's exact channel key when it already
                // exists (an explicit lane may carry the same channel as the
                // clip), otherwise use the inherited key.
                let lane_channel = if merged
                    .controller_for_channel(reset.target, inherited_channel)
                    .is_some()
                {
                    inherited_channel
                } else if reset.midi_channel.is_some()
                    && merged
                        .controller_for_channel(reset.target, reset.midi_channel)
                        .is_some()
                {
                    reset.midi_channel
                } else {
                    inherited_channel
                };
                let lane_key = (reset.target, lane_channel);
                let was_empty = merged
                    .controller_for_channel(reset.target, lane_channel)
                    .is_none();
                let destination = merged.controller_mut_for_channel(reset.target, lane_channel);
                if was_empty {
                    destination.start_at_first = true;
                    synthetic_lanes.insert(lane_key);
                }
                let reset_target = destination.target;
                protected_resets.insert((lane_key, at, reset.raw));
                if let Some(point) = destination.points.iter_mut().find(|point| {
                    point.time.ticks() == at && reset_target.to_raw(point.value) == reset.raw
                }) {
                    // A combined note/lane reset still has to emit at this
                    // boundary even when a neutral authored point already sits
                    // there; lane-only dedup cannot see intervening note
                    // expression. Mark incoming discontinuity without
                    // changing `step`, which would suppress the following ramp.
                    point.discontinuity = true;
                    continue;
                }
                // The combined effective stream can require an
                // expression-derived reset even when the authored lane itself
                // already ended neutral. Preserve every rendered value before
                // that boundary as stepped samples before replacing/stepping
                // the endpoint, so a ramp never collapses into an early hold.
                let previous = destination.densify(at);
                for event in previous.into_iter().filter(|event| event.tick < at) {
                    destination.set_point(event.tick, destination.target.from_raw(event.raw), true);
                }
                destination.set_point(at, destination.target.from_raw(reset.raw), true);
            }
        }
        merged.step_view = step_view;
        merged.notes.sort_by_key(|note| note.start.ticks());
        for lane in &mut merged.controllers {
            lane.sort();
        }
        let clip_id = self.next_id;
        self.next_id = clip_id.checked_add(1).ok_or("no clip ids remain")?;
        let selected: Vec<u64> = clips.iter().map(|clip| clip.id).collect();
        let Some(target) = self.project.track_mut(track) else {
            return Err("the source track was removed".into());
        };
        target.clips.retain(|clip| !selected.contains(&clip.id));
        target.clips.push(Clip {
            id: clip_id,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(end.saturating_sub(start).max(1)),
            kind: ClipKind::Midi(merged),
            scale_override: first.scale_override,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: first.groove,
            color,
        });
        target.clips.sort_by_key(|clip| clip.start.ticks());
        self.selected_track = Some(track);
        self.selected_clip = Some(clip_id);
        self.arrangement_selection = vec![clip_id];
        self.dirty = true;
        self.status = "consolidated the selected midi clips".into();
        self.restart_for_edit();
        Ok(())
    }

    fn apply_clip_action(&mut self, action: ClipAction) {
        self.edit_focus = EditFocus::Clips;
        match action {
            ClipAction::Copy { track, clip } => {
                if let Some(source) = self
                    .project
                    .track_mut(track)
                    .and_then(|track| track.all_clips().find(|item| item.id == clip))
                {
                    self.clip_clipboard = vec![(track, source.clone())];
                    self.status = "clip copied. ctrl+v pastes at the playhead.".into();
                }
            }
            ClipAction::Delete { track, clip } => {
                if self.arrangement_tracks_editable([track]) {
                    self.clip_delete = Some((track, clip));
                }
            }
            ClipAction::ToggleReverse { track, clip } => {
                // Right-clicking a clip inside a multi-selection reverses them all.
                let mut targets = self.selected_audio_clips();
                if !targets.contains(&(track, clip)) {
                    targets = vec![(track, clip)];
                }
                self.toggle_reverse(&targets);
            }
            ClipAction::SliceToDrumRack { track, clip } => {
                self.slice_dialog = Some(SliceDialog::new(SliceTarget::Clip { track, clip }));
            }
            ClipAction::Duplicate { track, clip } => {
                if let Some(source) = self
                    .project
                    .track_mut(track)
                    .and_then(|item| {
                        item.playback_clips(self.view == View::Session)
                            .find(|item| item.id == clip)
                    })
                    .cloned()
                {
                    if self.view == View::Session {
                        self.copy_into_session(track, source);
                    } else {
                        self.duplicate_arrangement_clips(vec![(track, source)]);
                    }
                }
            }
            ClipAction::Stretch {
                track,
                clip,
                factor_num,
                factor_den,
            } => {
                if !self.arrangement_tracks_editable([track]) {
                    return;
                }
                let Some(target) = self
                    .project
                    .track_mut(track)
                    .and_then(|track| track.all_clips_mut().find(|item| item.id == clip))
                else {
                    return;
                };
                let ClipKind::Midi(midi) = &mut target.kind else {
                    return;
                };
                stretch_midi_clip(&mut target.duration, midi, factor_num, factor_den);
                self.selected_clip = Some(clip);
                self.dirty = true;
                self.status = if factor_num > factor_den {
                    "stretched midi clip to double length".into()
                } else {
                    "stretched midi clip to half length".into()
                };
                self.restart_for_edit();
            }
            ClipAction::Consolidate { track, clip } => {
                if !self.arrangement_tracks_editable([track]) {
                    self.error = Some("unfreeze the track before consolidating".into());
                    return;
                }
                if !self.arrangement_clip_selected(clip) {
                    self.select_arrangement_clip(track, clip, false, false);
                }
                let audio = self
                    .selected_arrangement_clips()
                    .filter(|(owner, _)| owner.id == track)
                    .any(|(_, clip)| matches!(clip.kind, ClipKind::Audio(_)));
                if audio {
                    if let Err(error) = self.print_track(track, TrackPrint::Consolidate) {
                        self.error = Some(error);
                    }
                } else if let Err(error) = self.consolidate_midi_selection(track) {
                    self.error = Some(error);
                }
            }
            ClipAction::SetColor { track, clip, color } => {
                let Some(target) = self
                    .project
                    .track_mut(track)
                    .and_then(|track| track.clips.iter_mut().find(|item| item.id == clip))
                else {
                    return;
                };
                target.color = color;
                self.dirty = true;
                self.status = "clip colour updated".into();
            }
            ClipAction::SetCrossfadeCurve { track, clip, curve } => {
                let Some(target) = self
                    .project
                    .track_mut(track)
                    .and_then(|track| track.clips.iter_mut().find(|item| item.id == clip))
                else {
                    return;
                };
                let ClipKind::Audio(audio) = &mut target.kind else {
                    return;
                };
                audio.crossfade_curve = curve;
                // Choosing a curve is an explicit request to use a fade.
                audio.crossfade_in_ms.get_or_insert(0);
                self.dirty = true;
                self.restart_for_edit();
                self.status = "crossfade curve updated".into();
            }
            ClipAction::SplitAtPlayhead { track, clip } => {
                if self.view == View::Session {
                    return;
                }
                let tick = self.tick_at_frame(self.playhead_frame);
                let splits = self
                    .project
                    .tracks
                    .iter()
                    .find(|item| item.id == track)
                    .and_then(|track| track.clips.iter().find(|item| item.id == clip))
                    .and_then(|source| self.plan_clip_split(track, source, tick))
                    .into_iter()
                    .collect();
                self.apply_arrangement_splits(splits);
            }
        }
    }

    fn draw_clip_delete_window(&mut self, ctx: &egui::Context) {
        let Some((track, clip)) = self.clip_delete else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        eg_window("delete clip?")
            .id(egui::Id::new("delete_clip_dialog"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("remove this clip from the project?");
                ui.weak("the original wav is kept. delete is reversible with ctrl+z.");
                ui.horizontal(|ui| {
                    if ui.button("delete clip").clicked() {
                        confirm = true;
                    }
                    if ui.button("cancel").clicked() {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
            });
        if cancel || confirm {
            self.clip_delete = None;
        }
        if confirm {
            if self.project.tracks.iter().any(|owner| {
                owner.id == track && owner.session_slots.values().any(|item| item.id == clip)
            }) {
                self.delete_session_clip(track, clip);
            } else {
                self.delete_arrangement_clips(&[(track, clip)]);
            }
        }
    }
}

#[cfg(test)]
mod clip_edit_tests {
    use super::*;

    fn note(start: i64, duration: i64) -> MidiNote {
        MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            velocity: 100,
            muted: false,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(duration),
        }
    }

    #[test]
    fn frozen_arrangement_selection_rejects_delete_cut_and_paste_atomically() {
        let mut studio = midi_trim_studio(0);
        studio.project.tracks.truncate(1);
        let mut other = studio.project.tracks[0].clone();
        other.id = 3;
        other.clips[0].id = 4;
        studio.project.tracks.push(other);
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.selected_track = Some(3);
        studio.selected_clip = Some(4);
        studio.arrangement_selection = vec![2, 4];
        studio.clip_clipboard = vec![(3, studio.project.tracks[1].clips[0].clone())];
        let before = studio.project.clone();
        let clipboard = studio.clip_clipboard.clone();
        let undo = studio.history.undo_len();

        studio.delete_selected_clip();
        studio.edit_shortcut(false, false, true, false);
        studio.move_arrangement_selection(PPQ);
        studio.selected_track = Some(1);
        studio.selected_clip = Some(2);
        studio.paste_clip();
        assert_eq!(studio.project, before);
        assert_eq!(studio.clip_clipboard, clipboard);
        assert_eq!(studio.history.undo_len(), undo);
        assert!(studio.error.as_deref().unwrap().starts_with("unfreeze"));

        studio.change_frozen_track(1, false).unwrap();
        studio.arrangement_selection = vec![4, 2];
        studio.delete_selected_clip();
        assert!(
            studio
                .project
                .tracks
                .iter()
                .all(|track| track.clips.is_empty())
        );
    }

    #[test]
    fn batch_edits_preserve_mixed_tracks_offsets_and_survive_save_reopen() {
        let temp = std::env::temp_dir().join(format!(
            "rustie-batch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&temp).unwrap();
        let wav = temp.join("source.wav");
        let mut writer = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in (0..48_000 * 6).map(|i| (i % 4096) as i16) {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let source_bytes = fs::read(&wav).unwrap();
        let path = temp.join("editing.rusty");
        let mut studio = Studio::with_sample_rate(48_000);
        assert_eq!(studio.bar_ticks(), 4 * PPQ);
        studio.project.time_signature = TimeSignature::new(6, 8).unwrap();
        assert_eq!(studio.bar_ticks(), 3 * PPQ);
        let group_id = studio.next_id;
        let audio_id = group_id + 1;
        let audio_clip_id = audio_id + 1;
        studio.project.tracks[0].group_id = Some(group_id);
        studio
            .project
            .tracks
            .push(Track::new(group_id, "Group", TrackKind::Group));
        let mut audio = Track::new(audio_id, "Audio", TrackKind::Audio);
        audio.group_id = Some(group_id);
        audio.clips.push(Clip {
            id: audio_clip_id,
            start: MusicalTime::from_ticks(PPQ),
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Audio(AudioClip {
                source: wav.clone(),
                source_offset_frames: 32,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                warped: false,
                warp: None,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(audio);
        studio.next_id = studio.project.next_object_id().unwrap();
        studio.history = ProjectHistory::new(&studio.project);

        studio.select_arrangement_clip(1, 2, false, false);
        studio.select_arrangement_clip(audio_id, audio_clip_id, true, false);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        assert_eq!(studio.arrangement_move_delta(-studio.zoom), 0);
        studio.duplicate_selected_clip();
        let duplicated = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, duplicated, false);
        let duplicate_starts = studio
            .selected_arrangement_clips()
            .map(|(_, clip)| clip.start.ticks())
            .collect::<Vec<_>>();
        assert_eq!(duplicate_starts, vec![9 * PPQ, 10 * PPQ]);
        studio.history_step(false);
        assert_eq!(studio.editor_selection(), selection);
        assert!(studio.copy_selected_clip());
        studio.playhead_frame = studio.tick_to_frame(12 * PPQ + 7);
        let pasted_id = studio.next_id;
        studio.paste_clip();
        let pasted = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, pasted.clone(), false);
        assert_eq!(pasted.clips, vec![pasted_id, pasted_id + 1]);
        let starts = studio
            .selected_arrangement_clips()
            .map(|(track, clip)| (track.id, clip.start.ticks()))
            .collect::<Vec<_>>();
        assert_eq!(starts, vec![(1, 12 * PPQ), (audio_id, 13 * PPQ)]);
        studio.history_step(false);
        assert_eq!(studio.editor_selection(), selection);
        studio.history_step(true);
        assert_eq!(studio.editor_selection(), pasted);

        studio
            .project
            .tempo_map
            .insert(
                MusicalTime::from_ticks(13 * PPQ),
                Tempo::from_bpm(96.0).unwrap(),
            )
            .unwrap();
        let after_tempo = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, after_tempo, false);
        studio.playhead_frame = studio.tick_to_frame(14 * PPQ);
        studio.split_selected_clip();
        let right = studio
            .selected_arrangement_clips()
            .map(|(_, clip)| clip)
            .collect::<Vec<_>>();
        assert_eq!(right.len(), 2);
        assert!(right.iter().all(|clip| clip.start.ticks() == 14 * PPQ));
        let ClipKind::Audio(region) = &right[1].kind else {
            panic!("audio region")
        };
        assert_eq!(region.source_offset_frames, 30_032);
        let after_split = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, after_split.clone(), false);
        studio.delete_selected_clip();
        let after_delete = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, after_delete, false);
        studio.history_step(false);
        assert_eq!(studio.editor_selection(), after_split);

        studio.project_path = Some(path.clone());
        studio.save_project(false);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let saved = studio.project.clone();
        let mut reopened = Studio::with_sample_rate(48_000);
        reopened.load_project_path(path);
        assert!(reopened.error.is_none(), "{:?}", reopened.error);
        assert_eq!(reopened.project, saved);
        assert_eq!(reopened.media.len(), 1);
        assert_eq!(fs::read(wav).unwrap(), source_bytes);
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn session_copy_duplicate_and_delete_leave_arrangement_untouched() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.change_view(View::Session);
        let arrangement = studio.project.tracks[0].clips.clone();
        let original = studio.selected_clip.unwrap();
        let scene = studio.first_empty_scene(1).unwrap();
        assert!(studio.copy_selected_clip());
        assert_eq!(studio.clip_clipboard[0].1.id, original);
        studio.duplicate_selected_clip();
        let duplicated = studio.project.tracks[0].session_slots[&scene].id;
        assert_ne!(duplicated, original);
        studio.delete_selected_clip();
        assert!(!studio.project.tracks[0].session_slots.contains_key(&scene));
        studio.paste_clip();
        assert!(studio.project.tracks[0].session_slots.contains_key(&scene));
        assert_eq!(studio.project.tracks[0].clips, arrangement);
        assert_eq!(studio.project.next_object_id(), Some(studio.next_id));
        assert!(studio.project.prepare_session().is_ok());
    }

    #[test]
    fn batch_capacity_failure_preserves_project_selection_and_next_id() {
        let mut studio = Studio::with_sample_rate(44_100);
        studio.select_arrangement_clip(1, 2, false, false);
        studio.select_arrangement_clip(3, 4, true, false);
        let template = studio.project.tracks[0].clips[0].clone();
        while studio.clip_count() < MAX_CLIPS - 1 {
            let mut clip = template.clone();
            clip.id = studio.next_id;
            studio.next_id += 1;
            studio.project.tracks[0].clips.push(clip);
        }
        let project = studio.project.clone();
        let selection = studio.editor_selection();
        let next_id = studio.next_id;
        studio.duplicate_selected_clip();
        assert!(studio.error.is_some());
        assert_eq!(studio.project, project);
        assert_eq!(studio.editor_selection(), selection);
        assert_eq!(studio.next_id, next_id);
    }

    #[test]
    fn split_midi_preserves_notes_across_split_and_rebases_right() {
        let (left, right) = split_midi_notes(&[note(0, 480), note(720, 240), note(1200, 480)], 960);
        assert_eq!(left.len(), 2);
        assert_eq!(right.len(), 1);
        assert_eq!(right[0].start.ticks(), 240);
        let (left, right) = split_midi_notes(&[note(800, 500)], 960);
        assert_eq!(left[0].start.ticks(), 800);
        assert_eq!(left[0].duration.ticks(), 160);
        assert_eq!(right[0].start.ticks(), 0);
        assert_eq!(right[0].duration.ticks(), 340);
    }

    #[test]
    fn splitting_a_note_rebases_expression_and_preserves_a_ramp() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        let mut original = note(800, 500);
        original.expression = Some(NoteExpression {
            channel: Some(3),
            pitch: vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8000,
                },
                NoteExpressionPoint {
                    tick: 320,
                    value: 12000,
                },
            ],
            ..Default::default()
        });
        let (left, right) = split_midi_notes(&[original], 960);
        let left_expression = left[0].expression.as_ref().unwrap();
        let right_expression = right[0].expression.as_ref().unwrap();
        assert_eq!(left_expression.channel, Some(3));
        assert_eq!(left_expression.pitch.last().unwrap().value, 10000);
        assert_eq!(left_expression.pitch.last().unwrap().tick, 160);
        assert_eq!(
            right_expression.pitch[0],
            NoteExpressionPoint {
                tick: 0,
                value: 10000
            }
        );
        assert_eq!(
            right_expression.pitch[1],
            NoteExpressionPoint {
                tick: 160,
                value: 12000
            }
        );
    }

    #[test]
    fn stretching_a_clip_scales_note_expression_ticks() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        let mut duration = MusicalTime::from_ticks(4 * PPQ);
        let mut midi = MidiClip::new(vec![{
            let mut note = note(0, 960);
            note.expression = Some(NoteExpression {
                channel: Some(2),
                pitch: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: 8192,
                    },
                    NoteExpressionPoint {
                        tick: 480,
                        value: 9000,
                    },
                    NoteExpressionPoint {
                        tick: 960,
                        value: 16_383,
                    },
                ],
                ..Default::default()
            });
            note
        }]);
        stretch_midi_clip(&mut duration, &mut midi, 2, 1);
        assert_eq!(duration.ticks(), 8 * PPQ);
        assert_eq!(midi.notes[0].duration.ticks(), 1920);
        assert_eq!(
            midi.notes[0].expression.as_ref().unwrap().pitch,
            vec![
                NoteExpressionPoint {
                    tick: 0,
                    value: 8192
                },
                NoteExpressionPoint {
                    tick: 960,
                    value: 9000,
                },
                NoteExpressionPoint {
                    tick: 1920,
                    value: 16_383,
                },
            ]
        );
    }

    #[test]
    fn split_plan_uses_exact_source_frames_at_44k_and_48k() {
        // A 4-second clip starting at bar 2 (8 s). Split at 9.5 s.
        for rate in [44_100_u32, 48_000] {
            let begin = 16 * PPQ;
            let end = begin + 8 * PPQ;
            let tick = begin + 3 * PPQ;
            let frame_at = |tick| frames_for_ticks(tick, 120.0, rate);
            let plan = plan_split(frame_at(tick), tick, begin, end, frame_at).unwrap();
            assert_eq!(plan.source_advance_frames, rate as u64 * 3 / 2);
            assert_eq!(plan.left_ticks, 3 * PPQ);
        }
    }

    #[test]
    fn audio_split_preserves_sample_continuity_and_survives_project_roundtrip() {
        let bpm = 120.0;
        for rate in [44_100_u32, 48_000] {
            let mut project = Project::new("Audio seam", Tempo::from_bpm(bpm).unwrap());
            let mut track = Track::new(1, "Voice", TrackKind::Audio);
            let clip_start = 7 * PPQ + 13; // intentionally not at a bar boundary
            let duration = 8 * PPQ;
            let original_offset = 17_u64;
            track.clips.push(Clip {
                id: 2,
                start: MusicalTime::from_ticks(clip_start),
                duration: MusicalTime::from_ticks(duration),
                kind: ClipKind::Audio(AudioClip {
                    source: "untouched.wav".into(),
                    warped: false,
                    warp: None,
                    source_offset_frames: original_offset,
                    placement_offset_ns: 0,
                    gain: 1.0,
                    fade_in_ms: 0,
                    fade_out_ms: 0,
                    reversed: false,
                    pitch_semitones: 0.0,
                    fine_cents: 0.0,
                    crossfade_in_ms: None,
                    crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
                }),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
            project.tracks.push(track);
            let before = project.clone();
            let tick = clip_start + 3 * PPQ + 17;
            let frame_at = |tick| frames_for_ticks(tick, bpm, rate);
            let start_frame = frame_at(clip_start);
            let split_frame = frame_at(tick);
            let plan = plan_split(
                split_frame + 3,
                tick,
                clip_start,
                clip_start + duration,
                frame_at,
            )
            .unwrap();
            assert!(split_clip_in_project(
                &mut project,
                1,
                2,
                3,
                clip_start,
                clip_start + duration,
                plan,
            ));
            let clips = &project.tracks[0].clips;
            assert_eq!(clips.len(), 2);
            assert_eq!(
                clips[0].start.ticks() + clips[0].duration.ticks(),
                clips[1].start.ticks()
            );
            let ClipKind::Audio(left_audio) = &clips[0].kind else {
                panic!("audio left")
            };
            let ClipKind::Audio(right_audio) = &clips[1].kind else {
                panic!("audio right")
            };
            assert_eq!(left_audio.source_offset_frames, original_offset);
            assert_eq!(
                right_audio.source_offset_frames,
                original_offset + split_frame - start_frame
            );
            // Adjacent clips address adjacent source frames, not the cursor's
            // off-grid frame. This also detects one-frame rounding errors.
            let first_right_source_frame = right_audio.source_offset_frames;
            let last_left_source_frame = left_audio.source_offset_frames
                + frames_for_ticks(
                    clips[0].start.ticks() + clips[0].duration.ticks(),
                    bpm,
                    rate,
                )
                - frames_for_ticks(clips[0].start.ticks(), bpm, rate)
                - 1;
            assert_eq!(first_right_source_frame, last_left_source_frame + 1);
            assert_eq!(left_audio.source, right_audio.source);
            let encoded = serde_json::to_vec(&project).unwrap();
            let reopened: Project = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(reopened, project);
            let mut history = ProjectHistory::new(&before);
            let selection = EditorSelection {
                track: Some(1),
                clip: Some(2),
                piano_note: None,
                clips: vec![2],
                piano_notes: BTreeSet::new(),
                piano_span: None,
                piano_note_owned: false,
            };
            history.observe(&mut before.clone(), selection.clone(), false);
            history.observe(&mut project, selection.clone(), false);
            assert!(history.undo(&mut project, selection.clone()).is_some());
            assert_eq!(project, before);
            assert!(history.redo(&mut project, selection).is_some());
            assert_eq!(project, reopened);
        }
    }

    #[test]
    fn split_plan_rejects_boundaries_and_zero_length_clips() {
        let frame_at = |tick| frames_for_ticks(tick, 120.0, 44_100);
        assert!(plan_split(0, 0, 0, PPQ, frame_at).is_none());
        assert!(plan_split(frame_at(PPQ), PPQ, 0, PPQ, frame_at).is_none());
        assert!(plan_split(frame_at(PPQ) / 2, PPQ / 2, 0, 0, frame_at).is_none());
    }

    #[test]
    fn left_trim_moves_start_and_clamps_to_available_room() {
        assert_eq!(clamped_left_trim(480, 0, 1920), 480);
        assert_eq!(
            clamped_left_trim(-480, 0, 1920),
            0,
            "cannot start before zero"
        );
        assert_eq!(
            clamped_left_trim(9999, 960, 1920),
            1919,
            "one tick must remain"
        );
        assert_eq!(clamped_left_trim(-9999, 960, 1920), -960);
    }

    #[test]
    fn right_trim_never_crosses_source_end() {
        assert_eq!(clamped_right_duration(480, 1920, 5000), 2400);
        assert_eq!(clamped_right_duration(9999, 1920, 2000), 2000);
        assert_eq!(clamped_right_duration(-9999, 1920, 2000), 1);
    }

    #[test]
    fn snapping_rounds_to_sixteenth_grid_and_handles_negative_drag() {
        assert_eq!(snapped_tick_delta(0, true, PPQ / 4), 0);
        assert_eq!(snapped_tick_delta(100, true, PPQ / 4), 0);
        assert_eq!(snapped_tick_delta(130, true, PPQ / 4), PPQ / 4);
        assert_eq!(snapped_tick_delta(-130, true, PPQ / 4), -(PPQ / 4));
        assert_eq!(snapped_tick_delta(137, false, PPQ / 4), 137);
        assert_eq!(
            snap_timeline_tick(
                TimeSignature::default(),
                &[],
                ArrangeGrid::Sixteenth,
                true,
                1800
            ),
            PPQ * 2
        );
    }

    /// The demo MIDI clip (track 1, clip 2) placed at `start` with eight
    /// quarter notes and a mod-wheel lane, history reset to this state.
    fn midi_trim_studio(start: i64) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let clip = studio.project.tracks[0]
            .clips
            .iter_mut()
            .find(|c| c.id == 2)
            .unwrap();
        clip.start = MusicalTime::from_ticks(start);
        clip.duration = MusicalTime::from_ticks(8 * PPQ);
        let ClipKind::Midi(midi) = &mut clip.kind else {
            panic!("demo clip is MIDI")
        };
        midi.notes = (0..8)
            .map(|i| MidiNote {
                pitch: 60 + i as u8,
                ..note(i * PPQ, PPQ * 3 / 4)
            })
            .collect();
        let lane = midi.controller_mut(ControllerTarget::Cc(1));
        lane.set_point(0, 0.1, false);
        lane.set_point(3 * PPQ, 0.9, false);
        lane.set_point(7 * PPQ + 10, 0.4, true);
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    fn demo_clip(studio: &Studio) -> Clip {
        studio.project.tracks[0]
            .clips
            .iter()
            .find(|c| c.id == 2)
            .unwrap()
            .clone()
    }

    fn demo_midi(studio: &Studio) -> MidiClip {
        match demo_clip(studio).kind {
            ClipKind::Midi(midi) => midi,
            ClipKind::Audio(_) => panic!("demo clip is MIDI"),
        }
    }

    #[test]
    fn midi_right_trim_then_extend_restores_every_note_and_controller() {
        let mut studio = midi_trim_studio(0);
        let before = demo_clip(&studio);
        studio.apply_clip_trim(2, ClipTrimEdge::Right, -4 * PPQ);
        let trimmed = demo_clip(&studio);
        assert_eq!(trimmed.duration.ticks(), 4 * PPQ);
        assert_eq!(
            trimmed.kind, before.kind,
            "notes and controllers are untouched"
        );
        studio.apply_clip_trim(2, ClipTrimEdge::Right, 4 * PPQ);
        assert_eq!(demo_clip(&studio), before);
        // Down to the one-tick minimum and back out: everything returns.
        studio.apply_clip_trim(2, ClipTrimEdge::Right, -100 * PPQ);
        assert_eq!(demo_clip(&studio).duration.ticks(), 1);
        studio.apply_clip_trim(2, ClipTrimEdge::Right, 8 * PPQ - 1);
        assert_eq!(demo_clip(&studio), before);
    }

    #[test]
    fn midi_left_trim_then_extend_restores_every_note() {
        let mut studio = midi_trim_studio(4 * PPQ);
        let before = demo_clip(&studio);
        let durations: Vec<i64> = demo_midi(&studio)
            .notes
            .iter()
            .map(|n| n.duration.ticks())
            .collect();
        studio.apply_clip_trim(2, ClipTrimEdge::Left, 2 * PPQ);
        let trimmed = demo_clip(&studio);
        assert_eq!(
            (trimmed.start.ticks(), trimmed.duration.ticks()),
            (6 * PPQ, 6 * PPQ)
        );
        let midi = demo_midi(&studio);
        assert_eq!(midi.notes.len(), 8, "hidden notes are kept");
        assert_eq!(midi.notes[0].start.ticks(), -2 * PPQ);
        assert_eq!(
            midi.notes[2].start.ticks(),
            0,
            "a note at the cut stays visible at tick 0"
        );
        assert_eq!(
            midi.notes
                .iter()
                .map(|n| n.duration.ticks())
                .collect::<Vec<_>>(),
            durations,
            "edge drags never change note lengths"
        );
        assert_eq!(midi.controllers[0].points[0].time.ticks(), -2 * PPQ);
        studio.apply_clip_trim(2, ClipTrimEdge::Left, -2 * PPQ);
        assert_eq!(demo_clip(&studio), before);
        // To the one-tick minimum and back out again.
        studio.apply_clip_trim(2, ClipTrimEdge::Left, 100 * PPQ);
        let minimum = demo_clip(&studio);
        assert_eq!(minimum.duration.ticks(), 1);
        assert_eq!(minimum.start.ticks(), 12 * PPQ - 1);
        studio.apply_clip_trim(2, ClipTrimEdge::Left, -(8 * PPQ - 1));
        assert_eq!(demo_clip(&studio), before);
    }

    #[test]
    fn midi_left_extend_past_earliest_note_reveals_empty_time() {
        let mut studio = midi_trim_studio(4 * PPQ);
        studio.apply_clip_trim(2, ClipTrimEdge::Left, -100 * PPQ);
        let clip = demo_clip(&studio);
        assert_eq!(
            clip.start.ticks(),
            0,
            "only the timeline start limits the edge"
        );
        assert_eq!(clip.duration.ticks(), 12 * PPQ);
        let midi = demo_midi(&studio);
        assert_eq!(
            midi.notes[0].start.ticks(),
            4 * PPQ,
            "notes stay where they were"
        );
        assert_eq!(midi.controllers[0].points[0].time.ticks(), 4 * PPQ);
    }

    #[test]
    fn hidden_notes_are_silent_in_schedule_and_export() {
        let mut studio = midi_trim_studio(0);
        // Hide two notes on each side: the window keeps notes 2..=5.
        studio.apply_clip_trim(2, ClipTrimEdge::Left, 2 * PPQ);
        studio.apply_clip_trim(2, ClipTrimEdge::Right, -2 * PPQ);
        assert_eq!(demo_midi(&studio).notes.len(), 8);
        let node = Studio::track_midi_node(1).unwrap();
        let mut pitches: Vec<u8> = studio
            .compiled_midi_events()
            .iter()
            .filter_map(|(_, command)| match command {
                EngineCommand::NoteOn { node: n, note, .. } if *n == node => Some(*note),
                _ => None,
            })
            .collect();
        pitches.sort_unstable();
        assert_eq!(pitches, vec![62, 63, 64, 65]);
        studio.selected_track = Some(1);
        studio.selected_clip = Some(2);
        let (bytes, _) = studio.midi_export_bytes(false).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        let mut exported: Vec<u8> = imported
            .tracks
            .iter()
            .flat_map(|t| t.clip.notes.iter().map(|n| n.pitch))
            .collect();
        exported.sort_unstable();
        assert_eq!(exported, vec![62, 63, 64, 65]);
    }

    #[test]
    fn split_keeps_hidden_notes_on_the_right_side() {
        let mut project = Project::new("Split", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut midi = MidiClip::new(vec![
            note(-PPQ, PPQ / 2), // hidden by an earlier left trim
            note(0, PPQ),
            note(3 * PPQ, PPQ),
            note(5 * PPQ, PPQ), // hidden by an earlier right trim
        ]);
        let lane = midi.controller_mut(ControllerTarget::Cc(1));
        lane.points = vec![
            ControllerPoint {
                time: MusicalTime::from_ticks(-PPQ),
                value: 0.2,
                step: false,
                discontinuity: false,
            },
            ControllerPoint {
                time: MusicalTime::from_ticks(PPQ),
                value: 0.6,
                step: false,
                discontinuity: false,
            },
            ControllerPoint {
                time: MusicalTime::from_ticks(6 * PPQ),
                value: 1.0,
                step: false,
                discontinuity: false,
            },
        ];
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::from_ticks(8 * PPQ),
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        let plan = SplitPlan {
            left_ticks: 2 * PPQ,
            source_advance_frames: 0,
            right_frames: 0,
        };
        assert!(split_clip_in_project(
            &mut project,
            1,
            2,
            3,
            8 * PPQ,
            12 * PPQ,
            plan
        ));
        let clips = &project.tracks[0].clips;
        let ClipKind::Midi(left) = &clips[0].kind else {
            panic!("left MIDI")
        };
        let ClipKind::Midi(right) = &clips[1].kind else {
            panic!("right MIDI")
        };
        let starts = |m: &MidiClip| m.notes.iter().map(|n| n.start.ticks()).collect::<Vec<_>>();
        assert_eq!(starts(left), vec![-PPQ, 0], "hidden-left notes stay left");
        assert_eq!(
            starts(right),
            vec![PPQ, 3 * PPQ],
            "hidden-right notes go right, rebased"
        );
        assert_eq!(clips[1].duration.ticks(), 2 * PPQ);
        assert_eq!(left.controllers[0].points[0].time.ticks(), -PPQ);
        assert_eq!(
            right.controllers[0].points.last().unwrap().time.ticks(),
            4 * PPQ
        );
    }

    #[test]
    fn stretch_double_then_half_is_identity_for_even_ticks() {
        let mut studio = midi_trim_studio(PPQ);
        let before = demo_clip(&studio);
        let stretch = |num, den| ClipAction::Stretch {
            track: 1,
            clip: 2,
            factor_num: num,
            factor_den: den,
        };
        studio.apply_clip_action(stretch(2, 1));
        let doubled = demo_clip(&studio);
        assert_eq!(doubled.start, before.start, "clip start is kept");
        assert_eq!(doubled.duration.ticks(), 16 * PPQ);
        let midi = demo_midi(&studio);
        assert_eq!(midi.notes[1].start.ticks(), 2 * PPQ);
        assert_eq!(midi.notes[1].duration.ticks(), PPQ * 3 / 2);
        assert_eq!(midi.controllers[0].points[1].time.ticks(), 6 * PPQ);
        studio.apply_clip_action(stretch(1, 2));
        assert_eq!(demo_clip(&studio), before);
        // Halving first then doubling is exact for even tick positions.
        studio.apply_clip_action(stretch(1, 2));
        studio.apply_clip_action(stretch(2, 1));
        assert_eq!(demo_clip(&studio), before);
        // Notes never shrink below one tick.
        let mut tiny = MidiClip::new(vec![note(0, 1)]);
        let mut length = MusicalTime::from_ticks(1);
        stretch_midi_clip(&mut length, &mut tiny, 1, 2);
        assert_eq!((length.ticks(), tiny.notes[0].duration.ticks()), (1, 1));
    }

    #[test]
    fn undo_after_midi_trim_restores_clip() {
        let mut studio = midi_trim_studio(2 * PPQ);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.apply_clip_trim(2, ClipTrimEdge::Left, PPQ);
        let after_left = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, after_left, false);
        studio.apply_clip_trim(2, ClipTrimEdge::Right, -3 * PPQ);
        let after_right = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, after_right, false);
        let trimmed = studio.project.clone();
        studio.history_step(false);
        studio.history_step(false);
        assert_eq!(
            studio.project, before,
            "notes, controllers and edges restored exactly"
        );
        studio.history_step(true);
        studio.history_step(true);
        assert_eq!(studio.project, trimmed);
    }

    #[test]
    fn audio_trim_preview_columns_map_to_fixed_source_frames() {
        // Committed clip starts on screen at x = 100 and plays from frame 1000.
        let frame = |x| audio_preview_source_frame(x, 100.0, 1_000, 50.0, 100_000);
        assert_eq!(frame(100.0), Some(1_000));
        assert_eq!(frame(140.0), Some(3_000));
        // A left-trim preview moves the rect's left edge to 140: the column
        // there still shows frame 3000, so the waveform does not slide.
        let (left, width) =
            clip_preview_bounds(100.0, 400.0, 0.0, Some((ClipTrimEdge::Left, 40.0)), 14.0);
        assert_eq!(frame(left), Some(3_000));
        // The right edge column is the same frame with or without the preview.
        assert_eq!(frame(left + width - 1.0), frame(499.0));
        // Extending left past the source start draws nothing there.
        assert_eq!(frame(80.0), Some(0));
        assert_eq!(frame(79.0), None);
        // Past the end of the file: nothing.
        assert_eq!(frame(100.0 + 99_000.0 / 50.0), None);
    }

    #[test]
    fn midi_preview_window_follows_the_dragged_edge() {
        // 4 beats at 40 px per beat; content anchored at x = 100.
        let clip = 4 * PPQ;
        assert_eq!(
            clip_preview_tick_window(clip, false, 100.0, 100.0, 160.0, 40.0),
            (0, clip)
        );
        let (left, width) =
            clip_preview_bounds(100.0, 160.0, 0.0, Some((ClipTrimEdge::Left, 40.0)), 14.0);
        assert_eq!(
            clip_preview_tick_window(clip, true, 100.0, left, width, 40.0),
            (PPQ, clip)
        );
        let (left, width) =
            clip_preview_bounds(100.0, 160.0, 0.0, Some((ClipTrimEdge::Left, -40.0)), 14.0);
        assert_eq!(
            clip_preview_tick_window(clip, true, 100.0, left, width, 40.0),
            (-PPQ, clip)
        );
        let (left, width) =
            clip_preview_bounds(100.0, 160.0, 0.0, Some((ClipTrimEdge::Right, 80.0)), 14.0);
        assert_eq!(
            clip_preview_tick_window(clip, true, 100.0, left, width, 40.0),
            (0, 6 * PPQ)
        );
    }

    #[test]
    fn clip_preview_bounds_keep_right_edge_fixed_for_left_trim() {
        let (x, w) = clip_preview_bounds(100.0, 200.0, 0.0, Some((ClipTrimEdge::Left, 40.0)), 14.0);
        assert_eq!((x, w), (140.0, 160.0));
        assert_eq!(x + w, 300.0);
        let (x, w) =
            clip_preview_bounds(100.0, 200.0, 0.0, Some((ClipTrimEdge::Right, 30.0)), 14.0);
        assert_eq!((x, w), (100.0, 230.0));
        let (x, w) = clip_preview_bounds(100.0, 200.0, -25.0, None, 14.0);
        assert_eq!((x, w), (75.0, 200.0));
    }

    #[test]
    fn frame_tick_conversion_round_trips_within_one_tick() {
        for rate in [44_100_u32, 48_000, 96_000] {
            for bpm in [90.0_f64, 120.0, 137.5] {
                let ticks = 7 * PPQ + 123;
                let frames = frames_for_ticks(ticks, bpm, rate);
                let back = ticks_for_frames(frames, bpm, rate);
                assert!(
                    (back - ticks).abs() <= 1,
                    "rate {rate} bpm {bpm}: {ticks} -> {frames} -> {back}"
                );
            }
        }
    }

    #[test]
    fn clip_context_menu_puts_clip_actions_before_the_track_submenu() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut track_action = None;
        let mut clip_action = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 700.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    clip_context_menu(
                        ui,
                        ClipMenuTarget {
                            track: 1,
                            clip: 2,
                            kind: TrackKind::Midi,
                            parent: None,
                            can_split: true,
                            can_paste_channel: false,
                            audio_reversed: None,
                            color: None,
                            crossfade_curve: None,
                        },
                        &[],
                        &mut track_action,
                        &mut clip_action,
                    );
                });
            },
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let at = |label: &str| {
            labels
                .iter()
                .position(|text| text == label)
                .unwrap_or_else(|| panic!("{label} missing from {labels:?}"))
        };
        assert!(at("CLIP ACTIONS") < at("copy clip"));
        assert!(at("copy clip") < at("duplicate clip"));
        assert!(at("duplicate clip") < at("delete clip…"));
        assert!(
            at("delete clip…") < at("track"),
            "track operations are a submenu after clip actions"
        );
    }

    #[test]
    fn track_compatibility_separates_audio_and_midi() {
        let audio = ClipKind::Audio(AudioClip {
            source: "a.wav".into(),
            warped: false,
            warp: None,
            source_offset_frames: 0,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
        });
        let midi = ClipKind::Midi(MidiClip::default());
        assert!(track_kind_accepts_clip(TrackKind::Audio, &audio));
        assert!(!track_kind_accepts_clip(TrackKind::Midi, &audio));
        assert!(track_kind_accepts_clip(TrackKind::Midi, &midi));
        assert!(!track_kind_accepts_clip(TrackKind::Audio, &midi));
        assert!(!track_kind_accepts_clip(TrackKind::Group, &midi));
    }
}

#[cfg(test)]
mod consolidate_tests {
    use super::*;

    #[test]
    fn midi_consolidate_merges_the_exact_range_and_removes_sources() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let source = studio.project.tracks[0].clips[0].clone();
        let mut second = source.clone();
        second.id = 8;
        second.start = MusicalTime::from_ticks(8 * PPQ);
        second.duration = MusicalTime::from_ticks(2 * PPQ);
        let ClipKind::Midi(midi) = &mut second.kind else {
            panic!("demo is MIDI")
        };
        midi.notes = vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 72,
            velocity: 90,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
        }];
        studio.project.tracks[0].clips.push(second);
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 1, "both sources become one clip");
        let merged = &clips[0];
        assert_eq!(merged.start.ticks(), 0);
        assert_eq!(merged.duration.ticks(), 10 * PPQ, "exact combined range");
        let ClipKind::Midi(midi) = &merged.kind else {
            panic!("merged is MIDI")
        };
        assert_eq!(midi.notes.len(), 9);
        assert!(
            midi.notes
                .iter()
                .any(|note| note.pitch == 72 && note.start.ticks() == 8 * PPQ),
            "the second clip's note is rebased"
        );
        assert_eq!(studio.arrangement_selection, vec![merged.id]);
    }
}

#[cfg(test)]
mod consolidate_window_tests {
    use super::*;

    fn merge_studio() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let source = studio.project.tracks[0].clips[0].clone();
        let mut second = source.clone();
        second.id = 8;
        second.start = MusicalTime::from_ticks(4 * PPQ);
        second.duration = MusicalTime::from_ticks(2 * PPQ);
        let ClipKind::Midi(midi) = &mut second.kind else {
            panic!("demo is MIDI")
        };
        midi.notes = vec![
            MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 72,
                velocity: 90,
                muted: false,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
            },
            // A trim hid this note past the clip's end; it must not reappear.
            MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 74,
                velocity: 90,
                muted: false,
                start: MusicalTime::from_ticks(3 * PPQ),
                duration: MusicalTime::from_ticks(PPQ),
            },
        ];
        studio.project.tracks[0].clips.push(second);
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio
    }

    #[test]
    fn midi_consolidate_drops_notes_hidden_past_each_source_end() {
        let mut studio = merge_studio();
        studio.consolidate_midi_selection(1).unwrap();
        let merged = &studio.project.tracks[0].clips[0];
        let ClipKind::Midi(midi) = &merged.kind else {
            panic!("merged is MIDI")
        };
        assert!(
            midi.notes.iter().all(|note| note.pitch != 74),
            "the note after the second clip's window stays hidden"
        );
        assert!(
            midi.notes
                .iter()
                .any(|note| note.pitch == 72 && note.start.ticks() == 4 * PPQ)
        );
    }

    #[test]
    fn midi_consolidate_keeps_the_controller_value_at_a_left_trimmed_start() {
        let mut studio = merge_studio();
        studio.project.tracks[0].clips.truncate(1);
        let midi = match &mut studio.project.tracks[0].clips[0].kind {
            ClipKind::Midi(midi) => midi,
            ClipKind::Audio(_) => panic!("demo is MIDI"),
        };
        let lane = midi.controller_mut(ControllerTarget::Cc(1));
        // Hidden points before tick 0 still set the value the clip starts at.
        lane.points.push(ControllerPoint {
            time: MusicalTime::from_ticks(-100),
            value: 0.2,
            step: false,
            discontinuity: false,
        });
        lane.points.push(ControllerPoint {
            time: MusicalTime::from_ticks(500),
            value: 0.8,
            step: false,
            discontinuity: false,
        });
        lane.sort();
        studio.arrangement_selection = vec![2];
        studio.selected_clip = Some(2);
        studio.consolidate_midi_selection(1).unwrap();
        let merged = &studio.project.tracks[0].clips[0];
        let ClipKind::Midi(midi) = &merged.kind else {
            panic!("merged is MIDI")
        };
        let lane = midi.controller(ControllerTarget::Cc(1)).unwrap();
        let start = lane.value_at(0).unwrap();
        assert!(
            (start - 0.3).abs() < 0.01,
            "the merged clip keeps the trimmed start value, got {start}"
        );
    }

    #[test]
    fn midi_consolidate_keeps_imported_channel_and_lane_timing() {
        let mut studio = merge_studio();
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.midi_channel = Some(2);
            let lane = midi.controller_mut(ControllerTarget::PitchBend);
            lane.start_at_first = true;
            lane.set_point(290, ControllerTarget::PitchBend.from_raw(10_000), true);
        }
        if let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[1].kind {
            midi.midi_channel = Some(3);
        }
        let before = studio.project.clone();
        let error = studio.consolidate_midi_selection(1).unwrap_err();
        assert!(error.contains("same source channel"), "{error}");
        assert_eq!(studio.project, before, "channel mismatch mutates nothing");
        if let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[1].kind {
            midi.midi_channel = Some(2);
        }
        studio.consolidate_midi_selection(1).unwrap();
        let merged = &studio.project.tracks[0].clips[0];
        let ClipKind::Midi(midi) = &merged.kind else {
            panic!("merged is MIDI")
        };
        assert_eq!(midi.midi_channel, Some(2));
        let lane = midi.controller(ControllerTarget::PitchBend).unwrap();
        assert!(
            lane.start_at_first,
            "imported lane timing mode survived consolidation"
        );
        assert_eq!(lane.points.first().unwrap().time.ticks(), 290);
        let events = studio.compiled_midi_events();
        let at_290 = studio.tick_to_frame(290);
        let at_zero = studio.tick_to_frame(0);
        assert!(events.iter().any(|(at, command)| {
            *at == at_290
                && matches!(
                    command,
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 2,
                        message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000),
                        ..
                    }
                )
        }));
        assert!(!events.iter().any(|(at, command)| {
            *at == at_zero
                && matches!(
                    command,
                    daw_engine::EngineCommand::LiveMidi {
                        message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(10_000),
                        ..
                    }
                )
        }));
        studio.selected_track = Some(1);
        studio.selected_clip = Some(merged.id);
        let (bytes, _) = studio.midi_export_bytes(false).unwrap();
        let exported = daw_core::import_midi(&bytes).unwrap();
        let member = exported
            .tracks
            .iter()
            .find(|track| track.channel == 2)
            .expect("channel-2 exported track");
        let lane = member
            .clip
            .controller(ControllerTarget::PitchBend)
            .expect("exported imported bend lane");
        assert!(
            lane.points.iter().any(|point| point.time.ticks() == 290),
            "points {:?}, merged duration {}",
            lane.points,
            merged.duration.ticks()
        );
        assert!(!lane.points.iter().any(|point| {
            point.time.ticks() == 0 && ControllerTarget::PitchBend.to_raw(point.value) == 10_000
        }));
    }

    #[test]
    fn midi_consolidate_preserves_internal_clip_controller_resets() {
        let mut studio = merge_studio();
        let first_duration = 4 * daw_core::PPQ;
        let second_duration = 2 * daw_core::PPQ;
        for (index, clip) in studio.project.tracks[0].clips.iter_mut().enumerate() {
            clip.start = MusicalTime::from_ticks(index as i64 * first_duration);
            clip.duration = MusicalTime::from_ticks(if index == 0 {
                first_duration
            } else {
                second_duration
            });
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.midi_channel = Some(2);
            midi.controllers.clear();
        }
        let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
            panic!()
        };
        let first_bend = first.controller_mut(ControllerTarget::PitchBend);
        first_bend.start_at_first = true;
        first_bend.set_point(0, ControllerTarget::PitchBend.from_raw(12_288), true);
        let first_sustain = first.controller_mut(ControllerTarget::Cc(64));
        first_sustain.start_at_first = true;
        first_sustain.set_point(0, ControllerTarget::Cc(64).from_raw(127), true);
        let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
            panic!()
        };
        let second_bend = second.controller_mut(ControllerTarget::PitchBend);
        second_bend.start_at_first = true;
        second_bend.set_point(290, ControllerTarget::PitchBend.from_raw(7_000), true);
        second.notes.push(daw_core::MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(240),
            velocity: 100,
            muted: false,
        });
        let trajectory = |studio: &Studio| {
            let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
            clips.sort_by_key(|clip| clip.start.ticks());
            let mut pitch = Vec::new();
            let mut sustain = Vec::new();
            for clip in clips {
                let ClipKind::Midi(midi) = &clip.kind else {
                    continue;
                };
                for event in
                    daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
                {
                    let at = clip.start.ticks().saturating_add(event.tick);
                    let target = match event.target {
                        ControllerTarget::PitchBend => &mut pitch,
                        ControllerTarget::Cc(64) => &mut sustain,
                        _ => continue,
                    };
                    if target.last().is_none_or(|&(_, raw)| raw != event.raw) {
                        target.push((at, event.raw));
                    }
                }
            }
            (pitch, sustain)
        };
        let before = trajectory(&studio);
        assert_eq!(
            before.0,
            vec![
                (0, 12_288),
                (first_duration, 8192),
                (first_duration + 290, 7_000),
                (6 * daw_core::PPQ, 8192)
            ],
            "fixture begins with an internal clip-end reset"
        );
        assert_eq!(
            before.1,
            vec![(0, 127), (first_duration, 0)],
            "fixture begins with an internal sustain reset"
        );
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "consolidation must preserve internal clip-end controller resets and holds"
        );
    }

    #[test]
    fn midi_consolidate_preserves_authored_lane_ramps_and_holds_with_gaps() {
        let mut studio = merge_studio();
        // Give the second clip a gap after the first, with no controller lane
        // of its own so the authored lane's hold and reset must survive.
        let first_duration = 4 * daw_core::PPQ;
        studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(first_duration);
        studio.project.tracks[0].clips[1].start =
            MusicalTime::from_ticks(first_duration + 2 * daw_core::PPQ);
        studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(2 * daw_core::PPQ);
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.controllers.clear();
            midi.midi_channel = None;
        }
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            first.notes.clear();
            let bend = first.controller_mut(ControllerTarget::PitchBend);
            bend.set_point(0, ControllerTarget::PitchBend.from_raw(6_000), false);
            bend.set_point(
                first_duration / 2,
                ControllerTarget::PitchBend.from_raw(10_000),
                false,
            );
        }
        if let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind {
            second.notes.clear();
        }
        let trajectory = |studio: &Studio| {
            let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
            clips.sort_by_key(|clip| clip.start.ticks());
            let mut events = Vec::new();
            for clip in clips {
                let ClipKind::Midi(midi) = &clip.kind else {
                    continue;
                };
                for event in
                    daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
                {
                    if event.target == ControllerTarget::PitchBend {
                        events.push((clip.start.ticks().saturating_add(event.tick), event.raw));
                    }
                }
            }
            events
        };
        let before = trajectory(&studio);
        assert!(
            before
                .iter()
                .any(|&(tick, raw)| tick == first_duration && raw == 8192)
        );
        assert!(before.iter().any(|&(tick, raw)| tick >= first_duration / 2
            && tick < first_duration
            && raw == 10_000));
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "consolidation must preserve authored ramp samples and hold until the reset"
        );
        let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
            panic!("merged is MIDI")
        };
        let bend = merged.controller(ControllerTarget::PitchBend).unwrap();
        let mid = bend
            .value_at(first_duration / 2 + first_duration / 4)
            .unwrap();
        assert_eq!(
            ControllerTarget::PitchBend.to_raw(mid),
            10_000,
            "authored lane must hold after its last ramp point, not ramp toward reset"
        );
    }

    #[test]
    fn midi_consolidate_preserves_a_touching_ramp_endpoint_before_reset() {
        let mut studio = merge_studio();
        let duration = 480;
        studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(duration);
        studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(duration);
        studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(240);
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.controllers.clear();
            midi.midi_channel = None;
        }
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            let bend = first.controller_mut(ControllerTarget::PitchBend);
            bend.set_point(0, ControllerTarget::PitchBend.from_raw(6_000), false);
            bend.set_point(
                duration,
                ControllerTarget::PitchBend.from_raw(10_000),
                false,
            );
        }
        let trajectory = |studio: &Studio| {
            let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
            clips.sort_by_key(|clip| clip.start.ticks());
            let mut events = Vec::new();
            for clip in clips {
                let ClipKind::Midi(midi) = &clip.kind else {
                    continue;
                };
                for event in
                    daw_core::clip_controller_events(&midi.controllers, clip.duration.ticks(), true)
                {
                    if event.target == ControllerTarget::PitchBend {
                        events.push((clip.start.ticks().saturating_add(event.tick), event.raw));
                    }
                }
            }
            events
        };
        let before = trajectory(&studio);
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "touching ramp endpoint and clip-end reset must keep exact densified events"
        );
    }

    #[test]
    fn midi_consolidate_refuses_mismatched_groove_or_scale() {
        let mut studio = merge_studio();
        studio.project.tracks[0].clips[1].groove = Some(daw_core::groove::ClipGroove::new(
            daw_core::groove::GrooveTemplate::Swing16,
            60.0,
            1,
        ));
        let before = studio.project.clone();
        let error = studio.consolidate_midi_selection(1).unwrap_err();
        assert!(error.contains("same groove"), "{error}");
        assert_eq!(studio.project, before, "a rejected merge mutates nothing");
    }

    #[test]
    fn moving_a_clip_into_an_overlap_enables_the_default_crossfade() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let mut first = studio.project.tracks[0].clips[0].clone();
        first.id = 10;
        first.kind = ClipKind::Audio(daw_core::AudioClip::new("a.wav".into()));
        first.start = MusicalTime::ZERO;
        first.duration = MusicalTime::from_ticks(4 * PPQ);
        let mut second = first.clone();
        second.id = 11;
        second.start = MusicalTime::from_ticks(6 * PPQ);
        second.duration = MusicalTime::from_ticks(2 * PPQ);
        studio.project.tracks[0].clips = vec![first, second];
        // Neither legacy clip starts with a stored fade.
        assert_eq!(demo_crossfade(&studio, 10), None);
        assert_eq!(demo_crossfade(&studio, 11), None);
        studio.arrangement_selection = vec![11];
        studio.selected_clip = Some(11);
        studio.move_arrangement_selection(-3 * PPQ);
        assert_eq!(demo_crossfade(&studio, 10), None);
        assert_eq!(
            demo_crossfade(&studio, 11),
            Some(0),
            "the clip moved into the overlap gets the default whole-overlap fade"
        );

        // A legacy overlap untouched by the edit must keep the plain sum.
        studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(2 * PPQ);
        if let ClipKind::Audio(audio) = &mut studio.project.tracks[0].clips[1].kind {
            audio.crossfade_in_ms = None;
        }
        studio.enable_overlap_crossfades(&[]);
        assert_eq!(demo_crossfade(&studio, 11), None);
    }

    fn demo_crossfade(studio: &Studio, id: u64) -> Option<u32> {
        studio.project.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id == id)
            .and_then(|clip| match &clip.kind {
                ClipKind::Audio(audio) => audio.crossfade_in_ms,
                ClipKind::Midi(_) => None,
            })
    }

    #[test]
    fn midi_consolidate_preserves_touching_non_resetting_cc_ramps() {
        for target in [ControllerTarget::Cc(7), ControllerTarget::Cc(10)] {
            let mut studio = merge_studio();
            let duration = 480;
            studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
            studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(duration);
            studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(duration);
            studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(240);
            for clip in &mut studio.project.tracks[0].clips {
                let ClipKind::Midi(midi) = &mut clip.kind else {
                    panic!("demo is MIDI")
                };
                midi.notes.clear();
                midi.controllers.clear();
                midi.midi_channel = None;
            }
            {
                let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                    panic!("demo is MIDI")
                };
                let lane = first.controller_mut(target);
                lane.set_point(0, target.from_raw(20), false);
                lane.set_point(duration, target.from_raw(100), false);
            }
            {
                let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
                    panic!("demo is MIDI")
                };
                second
                    .controller_mut(target)
                    .set_point(0, target.from_raw(40), false);
            }
            let trajectory = |studio: &Studio| {
                let mut clips: Vec<_> = studio.project.tracks[0].clips.iter().collect();
                clips.sort_by_key(|clip| clip.start.ticks());
                let mut events = Vec::new();
                for clip in clips {
                    let ClipKind::Midi(midi) = &clip.kind else {
                        continue;
                    };
                    for event in daw_core::clip_controller_events(
                        &midi.controllers,
                        clip.duration.ticks(),
                        true,
                    ) {
                        if event.target == target {
                            events.push((clip.start.ticks() + event.tick, event.raw));
                        }
                    }
                }
                events
            };
            let before = trajectory(&studio);
            assert!(
                before.len() > 8,
                "expected a densified authored ramp, not a flat lane: {before:?}"
            );
            assert!(
                before.iter().any(|&(tick, raw)| tick < duration && raw > target.to_raw(target.from_raw(50))),
                "authored ramp should rise toward 100 before the boundary: {before:?}"
            );
            studio.arrangement_selection = vec![2, 8];
            studio.selected_clip = Some(8);
            studio.consolidate_midi_selection(1).unwrap();
            let after = trajectory(&studio);
            assert_eq!(
                after, before,
                "consolidating touching non-resetting {target:?} ramps must preserve every earlier sampled value"
            );
            let ClipKind::Midi(merged) = &studio.project.tracks[0].clips[0].kind else {
                panic!("merged is MIDI")
            };
            let lane = merged.controller(target).expect("merged lane");
            assert_eq!(
                target.to_raw(lane.value_at(duration - 1).unwrap()),
                before
                    .iter()
                    .rfind(|&&(tick, _)| tick < duration)
                    .map(|&(_, raw)| raw)
                    .unwrap(),
                "the earlier ramp endpoint must stay held until the new clip's start value"
            );
        }
    }
    #[test]
    fn midi_consolidate_materializes_expression_only_internal_resets() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        use daw_engine::live_plugin::LiveMidiMessage;
        for gap in [false, true] {
            let mut studio = merge_studio();
            let first_duration = 480;
            let second_duration = 240;
            let second_start = first_duration + if gap { 240 } else { 0 };
            studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
            studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(first_duration);
            studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(second_start);
            studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(second_duration);
            for clip in &mut studio.project.tracks[0].clips {
                let ClipKind::Midi(midi) = &mut clip.kind else {
                    panic!("demo is MIDI")
                };
                midi.controllers.clear();
                midi.notes.clear();
                midi.midi_channel = Some(2);
            }
            {
                let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                    panic!("demo is MIDI")
                };
                first.notes.push(daw_core::MidiNote {
                    expression: Some(NoteExpression {
                        channel: Some(2),
                        pitch: vec![
                            NoteExpressionPoint {
                                tick: 0,
                                value: 12_288,
                            },
                            NoteExpressionPoint {
                                tick: first_duration,
                                value: 8192,
                            },
                        ],
                        timbre: vec![
                            NoteExpressionPoint {
                                tick: 0,
                                value: 110,
                            },
                            NoteExpressionPoint {
                                tick: first_duration,
                                value: 64,
                            },
                        ],
                        ..Default::default()
                    }),
                    step: Default::default(),
                    pitch: 60,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(first_duration),
                    velocity: 100,
                    muted: false,
                });
            }
            {
                let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
                    panic!("demo is MIDI")
                };
                second.notes.push(daw_core::MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch: 64,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(second_duration),
                    velocity: 100,
                    muted: false,
                });
            }
            let trajectory = |studio: &Studio| {
                studio
                    .compiled_midi_events()
                    .into_iter()
                    .filter_map(|(frame, command)| match command {
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message,
                            ..
                        } => match message {
                            LiveMidiMessage::PitchBend(_)
                            | LiveMidiMessage::ControlChange(74, _) => Some((frame, message)),
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let before = trajectory(&studio);
            let boundary = studio.tick_to_frame(first_duration);
            assert!(
                before.iter().any(|&(frame, message)| {
                    frame == boundary && message == LiveMidiMessage::PitchBend(8192)
                }) && before.iter().any(|&(frame, message)| {
                    frame == boundary && message == LiveMidiMessage::ControlChange(74, 64)
                }),
                "fixture must reset expression at the first clip end: {before:?}"
            );
            studio.arrangement_selection = vec![2, 8];
            studio.selected_clip = Some(8);
            studio.consolidate_midi_selection(1).unwrap();
            let after = trajectory(&studio);
            assert_eq!(
                after, before,
                "consolidating expression-only clips must preserve internal resets (gap={gap})"
            );
        }
    }

    #[test]
    fn midi_consolidate_preserves_member_cc74_ramps_for_touching_and_gapped_clips() {
        for gap in [false, true] {
            let mut studio = merge_studio();
            let first_duration = 480;
            let second_duration = 240;
            let second_start = first_duration + if gap { 240 } else { 0 };
            studio.project.tracks[0].clips[0].start = MusicalTime::ZERO;
            studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(first_duration);
            studio.project.tracks[0].clips[1].start = MusicalTime::from_ticks(second_start);
            studio.project.tracks[0].clips[1].duration = MusicalTime::from_ticks(second_duration);
            for clip in &mut studio.project.tracks[0].clips {
                let ClipKind::Midi(midi) = &mut clip.kind else {
                    panic!("demo is MIDI")
                };
                midi.notes.clear();
                midi.controllers.clear();
                midi.midi_channel = Some(2);
            }
            {
                let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                    panic!("demo is MIDI")
                };
                let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
                lane.midi_channel = Some(2);
                lane.start_at_first = true;
                lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
                lane.set_point(
                    first_duration,
                    ControllerTarget::Cc(74).from_raw(110),
                    false,
                );
                first.controllers.push(lane);
            }
            let trajectory = |studio: &Studio| {
                studio
                    .compiled_midi_events()
                    .into_iter()
                    .filter_map(|(frame, command)| match command {
                        daw_engine::EngineCommand::LiveMidi {
                            channel: 2,
                            message:
                                daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value),
                            ..
                        } => Some((frame, value)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let before = trajectory(&studio);
            assert!(
                before.iter().any(|&(_, value)| value >= 100),
                "fixture must ramp member CC74 upward: {before:?}"
            );
            studio.arrangement_selection = vec![2, 8];
            studio.selected_clip = Some(8);
            studio.consolidate_midi_selection(1).unwrap();
            let after = trajectory(&studio);
            assert_eq!(
                after, before,
                "consolidating member CC74 ramps must preserve the complete event stream (gap={gap})"
            );
        }
    }
}

#[cfg(test)]
mod consolidation_equivalence_tests {
    use super::*;
    use daw_core::groove::{ClipGroove, GrooveTemplate};

    fn two_clips() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let source = studio.project.tracks[0].clips[0].clone();
        let mut second = source.clone();
        second.id = 8;
        second.start = MusicalTime::from_ticks(480);
        second.duration = MusicalTime::from_ticks(240);
        let ClipKind::Midi(midi) = &mut second.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.controllers.clear();
        midi.midi_channel = None;
        studio.project.tracks[0].clips.push(second);
        let first = &mut studio.project.tracks[0].clips[0];
        first.start = MusicalTime::ZERO;
        first.duration = MusicalTime::from_ticks(480);
        let ClipKind::Midi(midi) = &mut first.kind else {
            panic!("demo is MIDI")
        };
        midi.notes.clear();
        midi.controllers.clear();
        midi.midi_channel = None;
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio
    }

    #[test]
    fn expression_reset_over_a_neutral_authored_cc74_ramp_preserves_every_sample() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        let mut studio = two_clips();
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
            lane.midi_channel = Some(2);
            lane.start_at_first = true;
            lane.set_point(0, ControllerTarget::Cc(74).from_raw(68), false);
            lane.set_point(480, ControllerTarget::Cc(74).from_raw(64), false);
            first.controllers.push(lane);
            first.notes.push(MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(2),
                    timbre: vec![
                        NoteExpressionPoint {
                            tick: 0,
                            value: 110,
                        },
                        NoteExpressionPoint {
                            tick: 120,
                            value: 64,
                        },
                    ],
                    ..Default::default()
                }),
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            });
        }
        {
            let ClipKind::Midi(second) = &mut studio.project.tracks[0].clips[1].kind else {
                panic!("demo is MIDI")
            };
            second.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 64,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(240),
                velocity: 100,
                muted: false,
            });
        }
        let trajectory = |studio: &Studio| {
            let mut trajectory = studio
                .compiled_midi_events()
                .into_iter()
                .filter_map(|(frame, command)| match command {
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 2,
                        message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value),
                        ..
                    } => Some((frame, value)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            // An explicit boundary event carrying the already current value
            // does not change the trajectory; collapse duplicate-valued steps.
            trajectory.dedup_by(|later, earlier| later.1 == earlier.1);
            trajectory
        };
        let before = trajectory(&studio);
        assert!(
            before.len() > 4,
            "fixture must contain a densified ramp and reset: {before:?}"
        );
        assert!(before.iter().any(|&(_, value)| value == 68));
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "the expression-derived endpoint replacement must keep the authored CC74 ramp"
        );
    }

    #[test]
    fn displaced_or_probabilistic_and_grooved_notes_are_rejected_before_mutation() {
        for (label, apply, expected) in [
            (
                "step offset",
                (|note: &mut MidiNote| note.step.offset_ticks = 120) as fn(&mut MidiNote),
                "step offsets",
            ),
            (
                "probability",
                (|note: &mut MidiNote| note.step.probability = 50) as fn(&mut MidiNote),
                "step offsets, chance",
            ),
        ] {
            let mut studio = two_clips();
            {
                let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                    panic!("demo is MIDI")
                };
                let mut note = MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch: 60,
                    start: MusicalTime::from_ticks(450),
                    duration: MusicalTime::from_ticks(10),
                    velocity: 100,
                    muted: false,
                };
                apply(&mut note);
                first.notes.push(note);
            }
            let before = studio.project.clone();
            let error = studio.consolidate_midi_selection(1).unwrap_err();
            assert!(error.contains(expected), "{label}: {error}");
            assert_eq!(
                studio.project, before,
                "{label}: rejected merge must mutate nothing"
            );
        }
        // Even matching active groove metadata cannot preserve internal clip
        // boundary clamping, so consolidation rejects until committed.
        let mut studio = two_clips();
        let groove = ClipGroove::new(GrooveTemplate::Swing16, 65.0, 3);
        studio.project.tracks[0].clips[0].groove = Some(groove);
        studio.project.tracks[0].clips[1].groove = Some(groove);
        let before = studio.project.clone();
        let error = studio.consolidate_midi_selection(1).unwrap_err();
        assert!(error.contains("commit groove"), "{error}");
        assert_eq!(studio.project, before);
    }
}

#[cfg(test)]
mod consolidation_neutral_lane_note_reset_tests {
    use super::*;
    use daw_core::model::{NoteExpression, NoteExpressionPoint};

    #[test]
    fn consolidation_emits_boundary_reset_over_neutral_lane_with_nonneutral_note() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let source = studio.project.tracks[0].clips[0].clone();
        let mut second = source.clone();
        second.id = 8;
        second.start = MusicalTime::from_ticks(480);
        second.duration = MusicalTime::from_ticks(240);
        studio.project.tracks[0].clips = vec![source, second];
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.controllers.clear();
            midi.midi_channel = None;
        }
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(480);
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
            lane.midi_channel = Some(2);
            lane.start_at_first = false;
            lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
            first.controllers.push(lane);
            first.notes.push(MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(2),
                    timbre: vec![NoteExpressionPoint {
                        tick: 0,
                        value: 110,
                    }],
                    ..Default::default()
                }),
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::from_ticks(120),
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            });
        }
        {
            let ClipKind::Midi(later) = &mut studio.project.tracks[0].clips[1].kind else {
                panic!("demo is MIDI")
            };
            let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
            lane.midi_channel = Some(2);
            lane.start_at_first = false;
            lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
            later.controllers.push(lane);
            later.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 64,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(240),
                velocity: 100,
                muted: false,
            });
        }
        let trajectory = |studio: &Studio| {
            let mut values = studio
                .compiled_midi_events()
                .into_iter()
                .filter_map(|(frame, command)| match command {
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 2,
                        message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value),
                        ..
                    } => Some((frame, value)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            values.dedup_by(|later, earlier| later.1 == earlier.1);
            values
        };
        let before = trajectory(&studio);
        assert!(
            before.iter().any(|&(_, value)| value == 110),
            "fixture must emit the nonneutral note timbre: {before:?}"
        );
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "boundary reset must survive neutral authored lane dedup and nonneutral note"
        );
    }

    #[test]
    fn consolidation_boundary_reset_preserves_following_second_clip_ramp() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let source = studio.project.tracks[0].clips[0].clone();
        let mut second = source.clone();
        second.id = 8;
        second.start = MusicalTime::from_ticks(480);
        second.duration = MusicalTime::from_ticks(240);
        studio.project.tracks[0].clips = vec![source, second];
        for clip in &mut studio.project.tracks[0].clips {
            let ClipKind::Midi(midi) = &mut clip.kind else {
                panic!("demo is MIDI")
            };
            midi.notes.clear();
            midi.controllers.clear();
            midi.midi_channel = None;
        }
        studio.project.tracks[0].clips[0].duration = MusicalTime::from_ticks(480);
        {
            let ClipKind::Midi(first) = &mut studio.project.tracks[0].clips[0].kind else {
                panic!("demo is MIDI")
            };
            let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
            lane.midi_channel = Some(2);
            lane.start_at_first = false;
            lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
            first.controllers.push(lane);
            first.notes.push(MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(2),
                    timbre: vec![NoteExpressionPoint {
                        tick: 0,
                        value: 110,
                    }],
                    ..Default::default()
                }),
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::from_ticks(120),
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            });
        }
        {
            let ClipKind::Midi(later) = &mut studio.project.tracks[0].clips[1].kind else {
                panic!("demo is MIDI")
            };
            let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
            lane.midi_channel = Some(2);
            lane.start_at_first = false;
            lane.set_point(0, ControllerTarget::Cc(74).from_raw(64), false);
            lane.set_point(120, ControllerTarget::Cc(74).from_raw(100), false);
            later.controllers.push(lane);
            later.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 64,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(240),
                velocity: 100,
                muted: false,
            });
        }
        let trajectory = |studio: &Studio| {
            let mut values = studio
                .compiled_midi_events()
                .into_iter()
                .filter_map(|(frame, command)| match command {
                    daw_engine::EngineCommand::LiveMidi {
                        channel: 2,
                        message: daw_engine::live_plugin::LiveMidiMessage::ControlChange(74, value),
                        ..
                    } => Some((frame, value)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            values.dedup_by(|later, earlier| later.1 == earlier.1);
            values
        };
        let before = trajectory(&studio);
        assert!(
            before.iter().any(|&(_, value)| value == 110),
            "fixture must emit the nonneutral note timbre: {before:?}"
        );
        studio.arrangement_selection = vec![2, 8];
        studio.selected_clip = Some(8);
        studio.consolidate_midi_selection(1).unwrap();
        let after = trajectory(&studio);
        assert_eq!(
            after, before,
            "boundary reset must not step the incoming start point and suppress the following ramp"
        );
        let boundary = studio.tick_to_frame(480);
        let ramp_end = studio.tick_to_frame(600);
        assert!(
            after.iter().any(|&(frame, value)| {
                frame >= boundary && frame < ramp_end && value > 64 && value < 100
            }),
            "second clip CC74 ramp missing after boundary reset: {after:?}"
        );
    }
}
