// SPDX-License-Identifier: GPL-3.0-or-later
// UX19-02: empty MIDI lane creation gestures, validation, preview and reveal.
// Included by studio_views.rs so it shares the Studio module and private fields.

use super::*;

const MIDI_LANE_DRAG_STATE_ID: &str = "arrangement_midi_lane_clip_drag";
/// A collapsed editor is restored to its normal height when a new clip opens.
const MIDI_CLIP_COLLAPSED_DETAIL_HEIGHT: f32 = 220.0;

#[derive(Clone, Debug)]
pub(super) struct MidiLaneClipDrag {
    pub(super) track: u64,
    pub(super) origin: Pos2,
    pub(super) origin_raw_tick: i64,
    pub(super) lane_top: f32,
    pub(super) lane_bottom: f32,
    pub(super) snap: EditGestureSnap<ArrangeGrid>,
    pub(super) signature: TimeSignature,
    pub(super) meters: Vec<(u32, TimeSignature)>,
    pub(super) project_token: u64,
    /// The pointer left the originating row, so the gesture is a marquee.
    pub(super) band_fallback: bool,
}

fn midi_lane_drag_id() -> egui::Id {
    egui::Id::new(MIDI_LANE_DRAG_STATE_ID)
}

pub(super) fn midi_lane_menu_x_id(track_id: u64) -> egui::Id {
    egui::Id::new(("arrangement_midi_lane_menu_x", track_id))
}

pub(super) fn midi_lane_drag_state(ctx: &egui::Context) -> Option<MidiLaneClipDrag> {
    ctx.data(|data| data.get_temp::<MidiLaneClipDrag>(midi_lane_drag_id()))
}

pub(super) fn store_midi_lane_drag_state(ctx: &egui::Context, state: MidiLaneClipDrag) {
    ctx.data_mut(|data| data.insert_temp(midi_lane_drag_id(), state));
}

pub(super) fn clear_midi_lane_drag_state(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<MidiLaneClipDrag>(midi_lane_drag_id()));
}

pub(super) fn midi_lane_drag_active(ctx: &egui::Context) -> bool {
    midi_lane_drag_state(ctx).is_some()
}

pub(super) fn midi_lane_project_prefix(
    identity: u64,
    project_name: &str,
    track_count: usize,
    time_signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
    next_id: u64,
    history_revision: u64,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    identity.hash(&mut hasher);
    project_name.hash(&mut hasher);
    track_count.hash(&mut hasher);
    time_signature.numerator.hash(&mut hasher);
    time_signature.denominator.hash(&mut hasher);
    meter_changes.len().hash(&mut hasher);
    for &(bar, meter) in meter_changes {
        bar.hash(&mut hasher);
        meter.numerator.hash(&mut hasher);
        meter.denominator.hash(&mut hasher);
    }
    next_id.hash(&mut hasher);
    history_revision.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn midi_lane_track_token(prefix: u64, track: &Track) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    prefix.hash(&mut hasher);
    track.id.hash(&mut hasher);
    let kind = match track.kind {
        TrackKind::Audio => 0_u8,
        TrackKind::Midi => 1,
        TrackKind::Group => 2,
        TrackKind::Return => 3,
        TrackKind::Master => 4,
    };
    kind.hash(&mut hasher);
    track.frozen.is_some().hash(&mut hasher);
    track.clips.len().hash(&mut hasher);
    for clip in &track.clips {
        clip.id.hash(&mut hasher);
        clip.start.ticks().hash(&mut hasher);
        clip.duration.ticks().hash(&mut hasher);
    }
    hasher.finish()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn midi_lane_drag_token(
    identity: u64,
    project_name: &str,
    time_signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
    next_id: u64,
    history_revision: u64,
    tracks: &[Track],
    track_id: u64,
) -> u64 {
    let prefix = midi_lane_project_prefix(
        identity,
        project_name,
        tracks.len(),
        time_signature,
        meter_changes,
        next_id,
        history_revision,
    );
    match tracks.iter().find(|track| track.id == track_id) {
        Some(track) => midi_lane_track_token(prefix, track),
        None => prefix,
    }
}

/// Same clip hit area as the lane click fallback, shared by the drag start so
/// dragging a clip never begins a new clip gesture.
#[allow(clippy::too_many_arguments)]
pub(super) fn lane_pointer_over_clip(
    track: &Track,
    pos: Pos2,
    canvas_left: f32,
    row_y: f32,
    row_h: f32,
    zoom: f32,
    selected_clip: Option<u64>,
    arrangement_selection: &[u64],
    move_preview: f32,
    resize_preview: Option<(u64, f32)>,
    resize_drag: Option<ClipTrimEdge>,
) -> bool {
    let is_selected = |id: u64| {
        selected_clip == Some(id)
            || (arrangement_selection.last().copied() == selected_clip
                && arrangement_selection.contains(&id))
    };
    track.clips.iter().any(|clip| {
        let start = clip.start.ticks() as f32 / PPQ as f32;
        let duration = clip.duration.ticks() as f32 / PPQ as f32;
        let start_x = canvas_left + TRACK_HEADER_W + start * zoom;
        let full_width = (duration * zoom).max(14.0);
        let preview_x = if is_selected(clip.id) {
            move_preview
        } else {
            0.0
        };
        let trim_preview = resize_preview
            .filter(|(clip_id, _)| *clip_id == clip.id)
            .zip(resize_drag)
            .map(|((_, delta), edge)| (edge, delta));
        let (preview_left, preview_width) =
            clip_preview_bounds(start_x, full_width, preview_x, trim_preview, 14.0);
        let x = preview_left.max(canvas_left + TRACK_HEADER_W);
        pos.x >= x
            && pos.x <= x + preview_width
            && pos.y >= row_y + 6.0
            && pos.y <= row_y + row_h - 6.0
    })
}

pub(super) fn midi_lane_drag_range(drag: &MidiLaneClipDrag, pointer_x: f32) -> (i64, i64) {
    let raw_other = drag
        .origin_raw_tick
        .saturating_add(drag.snap.raw_ticks(pointer_x - drag.origin.x));
    let origin = snap_timeline_tick(
        drag.signature,
        &drag.meters,
        drag.snap.grid,
        drag.snap.enabled,
        drag.origin_raw_tick,
    );
    let other = snap_timeline_tick(
        drag.signature,
        &drag.meters,
        drag.snap.grid,
        drag.snap.enabled,
        raw_other,
    );
    (origin.min(other), origin.max(other))
}

fn midi_clip_position_label(
    meters: &[(u32, TimeSignature)],
    signature: TimeSignature,
    tick: i64,
) -> String {
    let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(meters, signature, tick.max(0));
    if offset == 0 {
        return format!("bar {}", bar + 1);
    }
    let meter = daw_core::meter::meter_at(meters, signature, bar);
    let beat_ticks = (PPQ * 4 / i64::from(meter.denominator.max(1))).max(1);
    let beat = offset / beat_ticks + 1;
    let remainder = offset % beat_ticks;
    if remainder == 0 {
        format!("bar {} beat {}", bar + 1, beat)
    } else {
        format!("bar {} beat {}+{remainder}t", bar + 1, beat)
    }
}

pub(super) fn midi_clip_duration_label(
    meters: &[(u32, TimeSignature)],
    signature: TimeSignature,
    start: i64,
    end: i64,
) -> String {
    let start = start.max(0);
    let length = end.saturating_sub(start).max(0);
    if length == 0 {
        return "0 ticks".into();
    }
    let end_tick = start.saturating_add(length);
    let (start_bar, start_offset) =
        daw_core::meter::bar_and_offset_of_tick(meters, signature, start);
    let (end_bar, end_offset) =
        daw_core::meter::bar_and_offset_of_tick(meters, signature, end_tick);
    if start_offset == 0 && end_offset == 0 && end_bar > start_bar {
        let bars = end_bar - start_bar;
        return if bars == 1 {
            "1 bar".into()
        } else {
            format!("{bars} bars")
        };
    }
    if !meters.is_empty() {
        return format!("{length} ticks");
    }
    let meter = daw_core::meter::meter_at(meters, signature, start_bar);
    let beat_ticks = (PPQ * 4 / i64::from(meter.denominator.max(1))).max(1);
    if length % beat_ticks == 0 {
        let beats = length / beat_ticks;
        return if beats == 1 {
            "1 beat".into()
        } else {
            format!("{beats} beats")
        };
    }
    format!("{length} ticks")
}

pub(super) fn midi_clip_range_label(
    meters: &[(u32, TimeSignature)],
    signature: TimeSignature,
    start: i64,
    end: i64,
) -> String {
    format!(
        "{} → {} · {}",
        midi_clip_position_label(meters, signature, start),
        midi_clip_position_label(meters, signature, end),
        midi_clip_duration_label(meters, signature, start, end)
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_midi_lane_drag_preview(
    painter: &egui::Painter,
    lanes_left: f32,
    row_y: f32,
    row_h: f32,
    zoom: f32,
    clip_rect: Rect,
    start: i64,
    end: i64,
    label: &str,
    valid: bool,
) {
    let x_of = |tick: i64| {
        lanes_left + (tick.max(0) as f64 / PPQ as f64 * f64::from(zoom.max(f32::EPSILON))) as f32
    };
    let x0 = x_of(start).max(lanes_left);
    let x1 = x_of(end).max(x0);
    let rect = Rect::from_min_size(
        Pos2::new(x0, row_y + 6.0),
        Vec2::new((x1 - x0).max(1.0), (row_h - 12.0).max(1.0)),
    );
    let clipped = painter.with_clip_rect(clip_rect);
    let tone = if valid { EG_EMBER } else { EG_AMBER };
    clipped.rect_filled(
        rect,
        2.0,
        tone.gamma_multiply(if valid { 0.18 } else { 0.10 }),
    );
    clipped.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0_f32, tone),
        egui::StrokeKind::Inside,
    );
    let label_pos = Pos2::new(
        (x0.max(clip_rect.left()) + 6.0).min((clip_rect.right() - 8.0).max(clip_rect.left())),
        row_y + 18.0,
    );
    clipped.text(
        label_pos,
        egui::Align2::LEFT_CENTER,
        label,
        eg_mono(9.5),
        if valid { EG_BONE } else { EG_AMBER },
    );
}

fn midi_lane_overlap_message(
    meters: &[(u32, TimeSignature)],
    signature: TimeSignature,
    clips: &[Clip],
    start: i64,
    conflict: &Clip,
) -> String {
    let conflict_bar =
        daw_core::meter::bar_and_offset_of_tick(meters, signature, conflict.start.ticks()).0 + 1;
    let (bar, _) = daw_core::meter::bar_and_offset_of_tick(meters, signature, start.max(0));
    let mut free = None;
    for offset in 1..=256 {
        let next = bar + offset;
        let at = daw_core::meter::bar_start_tick(meters, signature, next);
        let len = daw_core::meter::bar_ticks(daw_core::meter::meter_at(meters, signature, next));
        let blocked = clips.iter().any(|clip| {
            clip.start.ticks() < at + len && clip.start.ticks() + clip.duration.ticks() > at
        });
        if !blocked {
            free = Some(next);
            break;
        }
    }
    match free {
        Some(free) => format!(
            "a midi clip does not fit here: clip {} occupies bar {}. the next free bar is bar {}.",
            conflict.id,
            conflict_bar,
            free + 1
        ),
        None => format!(
            "a midi clip does not fit here: clip {} occupies bar {}. no free bar was found nearby.",
            conflict.id, conflict_bar
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn midi_lane_span_problem_for(
    tracks: &[Track],
    time_signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
    read_only: bool,
    recording: bool,
    next_id: u64,
    track_id: u64,
    start: i64,
    end: i64,
) -> Option<String> {
    let start = start.max(0);
    let end = end.max(0);
    if read_only {
        return Some("this project is open read-only".into());
    }
    if recording {
        return Some("stop the current take before adding a midi clip.".into());
    }
    let Some(track) = tracks.iter().find(|track| track.id == track_id) else {
        return Some("that track is no longer available".into());
    };
    if track.kind != TrackKind::Midi {
        return Some("midi clips can only be created on midi lanes".into());
    }
    if track.frozen.is_some() {
        return Some(format!(
            "unfreeze '{}' before editing its arrangement clips",
            track.name
        ));
    }
    let clip_count: usize = tracks.iter().map(|track| track.clips.len()).sum();
    if clip_count.saturating_add(1) > MAX_CLIPS {
        return Some(format!("maximum {MAX_CLIPS} clips"));
    }
    if next_id.checked_add(1).is_none() {
        return Some("no clip ids available".into());
    }
    if end <= start {
        return Some("drag further to set a clip length".into());
    }
    let conflict = track.clips.iter().find(|clip| {
        clip.start.ticks() < end && clip.start.ticks().saturating_add(clip.duration.ticks()) > start
    });
    conflict.map(|conflict| {
        midi_lane_overlap_message(meter_changes, time_signature, &track.clips, start, conflict)
    })
}

impl Studio {
    fn clear_midi_lane_creation_error(&mut self) {
        if self.error.as_deref().is_some_and(|message| {
            message.starts_with("a midi clip does not fit here")
                || message.starts_with("a one-bar midi clip does not fit here")
                || message.starts_with("drag further to set a clip length")
                || message == "stop the current take before adding a midi clip."
                || message.starts_with("select a midi track to create a midi clip")
                || message.starts_with("unfreeze '")
                || message == "no clip ids available"
        }) {
            self.error = None;
        }
    }

    /// Pure validation shared by the drag preview and its commit. Never touches
    /// project data or the error line.
    fn midi_lane_span_problem(&self, track_id: u64, start: i64, end: i64) -> Option<String> {
        midi_lane_span_problem_for(
            &self.project.tracks,
            self.project.time_signature,
            &self.project.meter_changes,
            self.read_only.is_some(),
            self.audio_take_active(),
            self.next_id,
            track_id,
            start,
            end,
        )
    }

    /// One validated creation path for a custom-length empty MIDI clip.
    pub(super) fn create_midi_clip_span(&mut self, track_id: u64, start: i64, end: i64) -> bool {
        let start = start.max(0);
        let end = end.max(0);
        if let Some(error) = self.midi_lane_span_problem(track_id, start, end) {
            self.error = Some(error);
            return false;
        }
        let Some(track_index) = self
            .project
            .tracks
            .iter()
            .position(|track| track.id == track_id && track.kind == TrackKind::Midi)
        else {
            return false;
        };
        self.begin_structural_edit();
        let id = self.next_id;
        self.next_id += 1;
        let clip = Clip {
            id,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(end - start),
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
        self.select_detail_tab(Detail::Clip, false);
        self.dirty = true;
        self.clear_midi_lane_creation_error();
        let (bar, _) = daw_core::meter::bar_and_offset_of_tick(
            &self.project.meter_changes,
            self.project.time_signature,
            start,
        );
        self.status = format!("new midi clip · bar {}", bar + 1);
        self.reveal_created_midi_clip(id);
        self.finish_structural_edit();
        true
    }

    /// One-bar creation wrapper used by double-click, the lane menu and the
    /// keyboard shortcut. It reuses `create_empty_midi_clip_at` and adds the
    /// same recording/kind preflight and editor reveal.
    pub(super) fn create_midi_clip_from_lane(&mut self, track_id: u64, x_offset: f32) -> bool {
        if self.read_only.is_some() {
            self.error = Some("this project is open read-only".into());
            return false;
        }
        if self.audio_take_active() {
            self.error = Some("stop the current take before adding a midi clip.".into());
            return false;
        }
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            self.error = Some("that track is no longer available".into());
            return false;
        };
        if track.kind != TrackKind::Midi {
            self.error = Some("midi clips can only be created on midi lanes".into());
            return false;
        }
        let before = track.clips.len();
        let frozen_name = if track.frozen.is_some() {
            Some(track.name.clone())
        } else {
            None
        };
        if let Some(name) = frozen_name {
            self.error = Some(format!(
                "unfreeze '{}' before editing its arrangement clips",
                name
            ));
            return false;
        }
        let clip_count: usize = self
            .project
            .tracks
            .iter()
            .map(|track| track.clips.len())
            .sum();
        if clip_count.saturating_add(1) > MAX_CLIPS {
            self.error = Some(format!("maximum {MAX_CLIPS} clips"));
            return false;
        }
        // Check the id counter before the inherited one-bar creator so an
        // exhausted counter never reaches its increment, matching the drag
        // path's refusal message and preflight order.
        if self.next_id.checked_add(1).is_none() {
            self.error = Some("no clip ids available".into());
            return false;
        }
        self.create_empty_midi_clip_at(track_id, x_offset);
        let created = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| track.clips.len() > before);
        if created && let Some(id) = self.selected_clip {
            self.clear_midi_lane_creation_error();
            self.reveal_created_midi_clip(id);
        }
        created
    }

    /// Reveal the new clip in a useful Piano Roll even if the editor was
    /// collapsed to its minimum height or showed another tab.
    fn reveal_created_midi_clip(&mut self, clip_id: u64) {
        let is_midi = self.selected_clip == Some(clip_id)
            && self
                .selected_clip_pair()
                .is_some_and(|(_, clip)| matches!(clip.kind, ClipKind::Midi(_)));
        if !is_midi {
            return;
        }
        if self.detail != Detail::Clip {
            self.select_detail_tab(Detail::Clip, false);
        }
        self.edit_focus = EditFocus::Clips;
        self.piano_note_owned = true;
        self.piano_keyboard_focus = true;
        if self.detail_height < MIDI_CLIP_COLLAPSED_DETAIL_HEIGHT {
            self.detail_height = DETAIL_DEFAULT_HEIGHT;
        }
        // A new clip gets a fresh view centered on C4 and the start of the clip.
        self.piano_scroll_clip = None;
        self.piano_view.pending_scroll = Some(0.0);
    }

    /// Ctrl+I at the playhead on the selected MIDI track. Returns the lane
    /// request; all modal/text/typing guards match the editor shortcuts.
    pub(super) fn midi_lane_keyboard_request(&mut self, ctx: &egui::Context) -> Option<(u64, f32)> {
        if ctx.wants_keyboard_input() || egui::Popup::is_any_open(ctx) {
            return None;
        }
        if self.new_project_prompt.is_some()
            || self.settings.open
            || self.show_devices
            || self.piano_tool_dialog.is_some()
            || self.templates.dialog_open()
            || self.recovery.sessions_open()
            || self.recovery.recover_list().is_some()
            || self.missing_media.is_open()
            || self.track_rename.is_some()
            || self.marker_rename.is_some()
            || self.computer_key_remap.is_some()
        {
            return None;
        }
        let triggered =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::I));
        if !triggered {
            return None;
        }
        self.pending_empty_lane_seek = None;
        let selected = self.selected_track.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Midi)
        });
        let Some(track_id) = selected else {
            self.error = Some("select a midi track to create a midi clip at the playhead".into());
            return None;
        };
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        let x_offset = (tick as f64 / PPQ as f64 * f64::from(self.zoom)) as f32;
        Some((track_id, x_offset))
    }
}
