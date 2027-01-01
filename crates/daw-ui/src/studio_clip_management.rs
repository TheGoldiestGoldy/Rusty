// SPDX-License-Identifier: GPL-3.0-or-later
// Non-destructive clip editing operations. Audio split and left trim persist a
// source offset, so the resulting clips play the correct part of the original
// WAV. The source file itself is never rewritten.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClipAction {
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
pub(super) enum ClipTrimEdge {
    Left,
    Right,
}

#[derive(Clone, Copy)]
pub(super) struct ClipMenuTarget<'a> {
    pub(super) track: u64,
    pub(super) clip: u64,
    /// The channel's name.
    pub(super) name: &'a str,
    /// How many highlighted clips its rows act on, this one among them.
    pub(super) several: usize,
    pub(super) kind: TrackKind,
    pub(super) parent: Option<u64>,
    pub(super) can_split: bool,
    pub(super) can_paste_channel: bool,
    /// `Some(reversed)` for an audio clip, `None` for MIDI.
    pub(super) audio_reversed: Option<bool>,
    pub(super) color: Option<daw_core::TimelineColor>,
    pub(super) crossfade_curve: Option<daw_core::CrossfadeCurve>,
    /// A clip of the Session grid. The grid shows no colour of a clip and
    /// has no crossfades, so its menu offers neither.
    pub(super) session: bool,
}

pub(super) fn clip_context_menu(
    ui: &mut egui::Ui,
    target: ClipMenuTarget<'_>,
    groups: &[GroupMenuEntry],
    track_action: &mut Option<TrackAction>,
    clip_action: &mut Option<ClipAction>,
) {
    let ClipMenuTarget {
        track,
        clip,
        name,
        several,
        kind,
        parent,
        can_split,
        can_paste_channel,
        audio_reversed,
        color,
        crossfade_curve,
        session,
    } = target;
    // Several clips can differ, so no choice is marked as the current one.
    let alone = several == 1;
    // The clip's own actions first, with the key that does the same; then
    // what it looks and sounds like; then the one that removes it.
    if ui
        .add(EgMenuItem::new("copy").keys("ctrl+c"))
        .help(
            "COPY CLIP",
            "copy what is highlighted. ctrl+v pastes it at the playhead.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::Copy { track, clip });
        ui.close();
    }
    if ui
        .add(EgMenuItem::new("duplicate").keys("ctrl+d"))
        .help(
            "DUPLICATE CLIP",
            "place a copy right after what is highlighted.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::Duplicate { track, clip });
        ui.close();
    }
    if ui
        .add_enabled(
            can_split,
            EgMenuItem::new("split at playhead").keys(if can_split { "s" } else { "" }),
        )
        .help(
            "SPLIT",
            "cut in two at the playhead. the audio file is not changed.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::SplitAtPlayhead { track, clip });
        ui.close();
    }
    if let Some(reversed) = audio_reversed
        && ui
            .add(
                EgMenuItem::new("reverse")
                    .keys("r")
                    .selected(alone && reversed),
            )
            .help(
                "REVERSE",
                "play backwards. the audio file is not changed. click again to undo.",
            )
            .clicked()
    {
        *clip_action = Some(ClipAction::ToggleReverse { track, clip });
        ui.close();
    }
    if ui
        .add(EgMenuItem::new("consolidate"))
        .help(
            "CONSOLIDATE",
            "render the selected audio clips (lane only) or merge selected midi clips into one clip over the exact range.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::Consolidate { track, clip });
        ui.close();
    }
    if audio_reversed.is_some()
        && ui
            .add(EgMenuItem::new(if alone {
                "slice to drum rack…"
            } else {
                "slice the clicked clip…"
            }))
            .help(
                "SLICE TO DRUM RACK",
                "cut this clip into pads on a new DRUM RACK track with a midi clip that plays it back.",
            )
            .clicked()
    {
        *clip_action = Some(ClipAction::SliceToDrumRack { track, clip });
        ui.close();
    }
    eg_menu_rule(ui);
    let crossfade_curve = crossfade_curve.filter(|_| !session);
    if !session {
        eg_submenu(ui, EgMenuItem::new("colour"), |ui| {
            if ui
                .add(
                    EgMenuItem::new("channel colour")
                        .swatch(None)
                        .selected(alone && color.is_none()),
                )
                .help("CLIP COLOUR", "follow the channel's colour.")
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
                let name = choice.label().to_lowercase();
                if ui
                    .add(
                        EgMenuItem::new(&name)
                            .swatch(Some(eg_timeline_color(choice)))
                            .selected(alone && color == Some(choice)),
                    )
                    .help(
                        "CLIP COLOUR",
                        "a colour of its own, whatever the channel's is.",
                    )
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
    }
    if let Some(curve) = crossfade_curve {
        eg_submenu(ui, EgMenuItem::new("crossfade curve"), |ui| {
            for (label, choice) in [
                ("equal power", daw_core::CrossfadeCurve::EqualPower),
                ("linear", daw_core::CrossfadeCurve::Linear),
            ] {
                if ui
                    .add(EgMenuItem::new(label).selected(alone && curve == choice))
                    .help(
                        "CROSSFADE CURVE",
                        "equal power uses sin/cos and boosts correlated material up to +3 dB; linear sums to unity.",
                    )
                    .clicked()
                {
                    *clip_action = Some(ClipAction::SetCrossfadeCurve {
                        track,
                        clip,
                        curve: choice,
                    });
                    ui.close();
                }
            }
        });
    }
    if kind == TrackKind::Midi {
        const STRETCH_HELP: &str =
            "time-stretch midi: notes play faster or slower. edge-drag only trims.";
        eg_submenu(ui, EgMenuItem::new("stretch"), |ui| {
            for (label, factor_num, factor_den) in
                [("double length ×2", 2, 1), ("half length ×½", 1, 2)]
            {
                if ui
                    .add(EgMenuItem::new(label))
                    .help("STRETCH", STRETCH_HELP)
                    .clicked()
                {
                    *clip_action = Some(ClipAction::Stretch {
                        track,
                        clip,
                        factor_num,
                        factor_den,
                    });
                    ui.close();
                }
            }
        })
        .help("STRETCH", STRETCH_HELP);
    }
    eg_menu_rule(ui);
    if ui
        .add(EgMenuItem::new("delete").keys("del"))
        .help(
            "DELETE CLIP",
            "remove what is highlighted. ctrl+z brings it back, and audio files stay on disk.",
        )
        .clicked()
    {
        *clip_action = Some(ClipAction::Delete { track, clip });
        ui.close();
    }
    eg_menu_rule(ui);
    // Track-wide operations stay reachable from the clip, but as a submenu:
    // the right-clicked clip owns the first level.
    // The keys act on the clip, so the rows of the channel show none.
    let row = if alone {
        "channel".to_owned()
    } else {
        format!("channel {}", menu_name(name))
    };
    eg_submenu(ui, EgMenuItem::new(row), |ui| {
        eg_menu_without_keys(ui, |ui| {
            track_context_menu(
                ui,
                ChannelMenuTarget {
                    track,
                    name,
                    kind,
                    group: parent,
                    several: 1,
                },
                groups,
                can_paste_channel,
                track_action,
            );
        });
    });
}

/// Convert a pointer/tick delta into a snapped tick delta. Snap stays at the
/// arrangement's 1/16 grid; disabling snap keeps the sub-tick drag resolution.
pub(super) fn snapped_tick_delta(raw_ticks: i64, snap: bool, quantum: i64) -> i64 {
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
pub(super) struct SplitPlan {
    pub(super) left_ticks: i64,
    pub(super) source_advance_frames: u64,
    /// Timeline frames of the right-hand part (reversed clips split their
    /// source from the far end).
    pub(super) right_frames: u64,
}

pub(super) fn plan_split(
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
pub(super) fn clip_preview_bounds(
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
pub(super) fn audio_preview_source_frame(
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
pub(super) fn clip_preview_tick_window(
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

pub(super) struct ArrangementSplit {
    pub(super) track: u64,
    pub(super) clip: u64,
    pub(super) begin: i64,
    pub(super) end: i64,
    pub(super) plan: SplitPlan,
}

/// Apply an already-planned split. Kept as a pure project transform so tests
/// can assert exact tick/frame boundaries without an audio device.
pub(super) fn split_clip_in_project(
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

pub(super) fn tick_at_project_frame(
    tempo_map: &daw_core::TempoMap,
    sample_rate: u32,
    frame: u64,
) -> i64 {
    tempo_map.tick_at_frame(frame, sample_rate).unwrap_or(0)
}

impl Studio {
    pub(super) fn arrangement_tracks_editable(
        &mut self,
        ids: impl IntoIterator<Item = u64>,
    ) -> bool {
        self.view == View::Session || self.arrangement_tracks_unfrozen(ids)
    }

    /// Check callers that write Arrangement clips regardless of the visible view.
    pub(super) fn arrangement_tracks_unfrozen(
        &mut self,
        ids: impl IntoIterator<Item = u64>,
    ) -> bool {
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

    pub(super) fn selected_arrangement_editable(&mut self) -> bool {
        let ids: Vec<_> = self
            .selected_arrangement_clips()
            .map(|(track, _)| track.id)
            .collect();
        self.arrangement_tracks_editable(ids)
    }

    pub(super) fn tick_at_frame(&self, frame: u64) -> i64 {
        tick_at_project_frame(&self.project.tempo_map, self.sample_rate, frame)
    }

    /// Apply a right-edge trim or left-edge trim to one clip. The caller has
    /// already converted pixels into a tick delta and applied snap.
    pub(super) fn apply_clip_trim(&mut self, clip_id: u64, edge: ClipTrimEdge, tick_delta: i64) {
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

    pub(super) fn arrangement_clip_selected(&self, id: u64) -> bool {
        self.selected_clip == Some(id)
            || (self.view == View::Arrangement
                && self.arrangement_selection.last().copied() == self.selected_clip
                && self.arrangement_selection.contains(&id))
    }

    /// Used for both Arrangement and Session. Queued imports may restore a
    /// newer edit selection after routing all files in the batch.
    pub(super) fn select_imported_clip(&mut self, track: u64, clip: u64) {
        self.selected_track = Some(track);
        self.selected_clip = Some(clip);
        self.edit_focus = EditFocus::Clips;
    }

    pub(super) fn select_arrangement_clip(
        &mut self,
        track: u64,
        clip: u64,
        toggle: bool,
        keep_group: bool,
    ) {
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

    pub(super) fn selected_arrangement_clips(&self) -> impl Iterator<Item = (&Track, &Clip)> {
        self.project.tracks.iter().flat_map(move |track| {
            track.clips.iter().filter_map(move |clip| {
                self.arrangement_clip_selected(clip.id)
                    .then_some((track, clip))
            })
        })
    }

    pub(super) fn clear_arrangement_selection(&mut self) {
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
    pub(super) fn create_empty_midi_clip_at(&mut self, track_id: u64, x_offset: f32) {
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
        self.begin_structural_edit();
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
        self.finish_structural_edit();
    }

    pub(super) fn copy_selected_clip(&mut self) -> bool {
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

    pub(super) fn paste_clip(&mut self) {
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

    pub(super) fn insert_clip_copies(
        &mut self,
        mut clips: Vec<(u64, Clip)>,
        delta: i64,
        duplicate: bool,
    ) {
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
        self.begin_structural_edit();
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
        self.finish_structural_edit();
    }

    pub(super) fn delete_selected_clip(&mut self) {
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

    pub(super) fn duplicate_selected_clip(&mut self) {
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

    pub(super) fn split_selected_clip(&mut self) {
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
        self.begin_structural_edit();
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
        self.finish_structural_edit();
    }

    pub(super) fn move_arrangement_selection(&mut self, delta: i64) {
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

    pub(super) fn arrangement_move_delta(&self, pixels: f32) -> i64 {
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
        if self.audio_take_present() || self.midi_take_present() {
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
        let next_id = clip_id.checked_add(1).ok_or("no clip ids remain")?;
        let selected: Vec<u64> = clips.iter().map(|clip| clip.id).collect();
        let Some(track_index) = self.project.tracks.iter().position(|item| item.id == track) else {
            return Err("the source track was removed".into());
        };
        self.begin_structural_edit();
        self.next_id = next_id;
        let target = &mut self.project.tracks[track_index];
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
        self.finish_structural_edit();
        Ok(())
    }

    pub(super) fn apply_clip_action(&mut self, action: ClipAction) {
        self.edit_focus = EditFocus::Clips;
        match action {
            ClipAction::Copy { track, clip } => {
                let clips = self.menu_clips(track, clip);
                if clips.is_empty() {
                    return;
                }
                self.status = if clips.len() == 1 {
                    "clip copied. ctrl+v pastes at the playhead.".into()
                } else {
                    format!(
                        "copied {} clips. ctrl+v pastes at the playhead.",
                        clips.len()
                    )
                };
                self.editor_clipboard_text = Some(format!("rusty clips · {}", clips.len()));
                self.clip_clipboard = clips;
            }
            ClipAction::Delete { track, clip } => self.delete_clips_from_menu(track, clip),
            ClipAction::ToggleReverse { track, clip } => {
                let targets = self.menu_clip_ids(track, clip);
                self.toggle_reverse(&targets);
            }
            ClipAction::SliceToDrumRack { track, clip } => {
                self.slice_dialog = Some(SliceDialog::new(SliceTarget::Clip { track, clip }));
            }
            ClipAction::Duplicate { track, clip } => {
                let mut clips = self.menu_clips(track, clip);
                if self.view != View::Session {
                    self.duplicate_arrangement_clips(clips);
                } else if let Some((track, source)) = clips.pop() {
                    self.copy_into_session(track, source);
                }
            }
            ClipAction::Stretch {
                track,
                clip,
                factor_num,
                factor_den,
            } => {
                let targets = self.menu_clip_ids(track, clip);
                if !self.arrangement_tracks_editable(targets.iter().map(|(track, _)| *track)) {
                    return;
                }
                self.begin_structural_edit();
                let mut stretched = 0;
                for (track, clip) in targets {
                    let clips = self.project.track_mut(track).into_iter();
                    let target = clips
                        .flat_map(|track| track.all_clips_mut())
                        .find(|item| item.id == clip);
                    if let Some(target) = target
                        && let ClipKind::Midi(midi) = &mut target.kind
                    {
                        stretch_midi_clip(&mut target.duration, midi, factor_num, factor_den);
                        stretched += 1;
                    }
                }
                if stretched > 0 {
                    if !self.arrangement_clip_selected(clip) {
                        self.selected_clip = Some(clip);
                    }
                    self.dirty = true;
                    let clips = if stretched == 1 { "clip" } else { "clips" };
                    let length = if factor_num > factor_den {
                        "double"
                    } else {
                        "half"
                    };
                    self.status = format!("stretched midi {clips} to {length} length");
                    self.restart_for_edit();
                }
                self.finish_structural_edit();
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
            // Both act on arrangement clips. A Session clip has neither, and
            // Rusty must not say that it changed one.
            ClipAction::SetColor { track, clip, color } => {
                let mut changed = false;
                for target in self.menu_arrangement_clips_mut(track, clip) {
                    target.color = color;
                    changed = true;
                }
                if changed {
                    self.dirty = true;
                    self.status = "clip colour updated".into();
                }
            }
            ClipAction::SetCrossfadeCurve { track, clip, curve } => {
                let mut changed = false;
                for target in self.menu_arrangement_clips_mut(track, clip) {
                    if let ClipKind::Audio(audio) = &mut target.kind {
                        audio.crossfade_curve = curve;
                        // Choosing a curve is an explicit request to use a fade.
                        audio.crossfade_in_ms.get_or_insert(0);
                        changed = true;
                    }
                }
                if changed {
                    self.dirty = true;
                    self.restart_for_edit();
                    self.status = "crossfade curve updated".into();
                }
            }
            ClipAction::SplitAtPlayhead { track, clip } => {
                if self.view == View::Session {
                    return;
                }
                let tick = self.tick_at_frame(self.playhead_frame);
                let splits = self
                    .menu_clips(track, clip)
                    .iter()
                    .filter_map(|(track, source)| self.plan_clip_split(*track, source, tick))
                    .collect();
                self.apply_arrangement_splits(splits);
            }
        }
    }

    /// The clips that a menu on `clip` is about: all highlighted ones when it
    /// is one of several, else only itself.
    fn menu_clip_ids(&self, track: u64, clip: u64) -> Vec<(u64, u64)> {
        if self.view == View::Session || !self.arrangement_clip_selected(clip) {
            return vec![(track, clip)];
        }
        self.selected_arrangement_clips()
            .map(|(track, clip)| (track.id, clip.id))
            .collect()
    }

    fn menu_clips(&self, track: u64, clip: u64) -> Vec<(u64, Clip)> {
        let ids = self.menu_clip_ids(track, clip);
        let tracks = self.project.tracks.iter();
        let clips = tracks.flat_map(|track| track.all_clips().map(move |clip| (track.id, clip)));
        clips
            .filter(|(track, clip)| ids.contains(&(*track, clip.id)))
            .map(|(track, clip)| (track, clip.clone()))
            .collect()
    }

    fn menu_arrangement_clips_mut(
        &mut self,
        track: u64,
        clip: u64,
    ) -> impl Iterator<Item = &mut Clip> {
        let ids = self.menu_clip_ids(track, clip);
        self.project.tracks.iter_mut().flat_map(move |track| {
            let id = track.id;
            let ids = ids.clone();
            let clips = track.clips.iter_mut();
            clips.filter(move |clip| ids.contains(&(id, clip.id)))
        })
    }

    /// A clip's menu deletes it, or all highlighted clips it is among. The menu
    /// asks first, unless the delete warnings are off; the Delete key never
    /// asks.
    fn delete_clips_from_menu(&mut self, track: u64, clip: u64) {
        let clips = self.menu_clip_ids(track, clip);
        if !self.arrangement_tracks_editable(clips.iter().map(|(track, _)| *track)) {
            return;
        }
        if self.settings.delete_warnings.ask() {
            self.clip_delete = clips;
        } else {
            self.delete_clips(&clips);
        }
    }

    /// Remove one clip from the Session grid, or clips from the arrangement.
    fn delete_clips(&mut self, clips: &[(u64, u64)]) {
        if let &[(track, clip)] = clips
            && self.project.tracks.iter().any(|owner| {
                owner.id == track && owner.session_slots.values().any(|item| item.id == clip)
            })
        {
            self.delete_session_clip(track, clip);
        } else {
            self.delete_arrangement_clips(clips);
        }
    }

    pub(super) fn draw_clip_delete_window(&mut self, ctx: &egui::Context) {
        let question = match self.clip_delete.len() {
            0 => return,
            1 => "delete this clip?".to_owned(),
            several => format!("delete these {several} clips?"),
        };
        let mut answer = None;
        eg_window("delete clip")
            .id(egui::Id::new("delete_clip_dialog"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(&question);
                ui.weak(if self.clip_delete.len() == 1 {
                    "ctrl+z brings it back. an audio file stays on disk."
                } else {
                    "ctrl+z brings them back. audio files stay on disk."
                });
                answer = delete_answer(ui, "delete");
                delete_question_tick(ui, &mut self.settings.delete_warnings);
            });
        let Some(deleted) = answer else { return };
        let clips = std::mem::take(&mut self.clip_delete);
        if deleted {
            self.delete_clips(&clips);
        }
        self.delete_question_answered(deleted);
    }
}

#[cfg(test)]
#[path = "studio_clip_edit_tests.rs"]
mod clip_edit_tests;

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
#[path = "studio_consolidate_window_tests.rs"]
mod consolidate_window_tests;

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
#[path = "studio_consolidation_neutral_lane_note_reset_tests.rs"]
mod consolidation_neutral_lane_note_reset_tests;
