// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Arrangement reported while it drew, and the one place it is applied.

use super::*;

/// What happened while the Arrangement was drawn. Nothing here is applied until
/// the scroll area has closed.
#[derive(Default)]
pub(super) struct ArrangementActions {
    pub(super) toggle_markers_visibility: bool,
    pub(super) tempo_edit: Option<TempoLaneEdit>,
    pub(super) clip_click: Option<(u64, u64, bool)>,
    /// A menu opened on this channel, or on this clip of it.
    pub(super) menu_open: Option<(u64, Option<u64>)>,
    pub(super) drag_selection: Option<(u64, u64, bool)>,
    pub(super) clicked_empty_lane: bool,
    /// Double-click on empty MIDI lane space: (track, x in the lane).
    pub(super) midi_clip_request: Option<(u64, f32)>,
    /// Deliberate empty-lane drag: (track, snapped start, snapped end).
    pub(super) midi_clip_span_request: Option<(u64, i64, i64)>,
    pub(super) selected_track: Option<u64>,
    pub(super) mute_click: Option<u64>,
    /// Tracks whose mute, solo, volume or pan was used.
    pub(super) changed_tracks: Vec<u64>,
    /// New volume and pan values: (track, `Volume` or `Pan`, value).
    pub(super) automation_changes: Vec<(u64, AutomationTarget, f32)>,
    pub(super) solo_click: Option<(u64, bool)>,
    pub(super) drop_move: Option<(u64, f32)>,
    pub(super) drop_trim: Option<(u64, ClipTrimEdge, f32)>,
    pub(super) track_action: Option<TrackAction>,
    pub(super) take_comp: Option<(u64, u64, i64, i64)>,
    pub(super) clip_action: Option<ClipAction>,
    pub(super) input_pick: Option<(u64, InputChoice)>,
    pub(super) arm_toggle: Option<u64>,
    pub(super) monitor_toggle: Option<u64>,
    pub(super) grid_choice: Option<GridChoice>,
    pub(super) library_drop: Option<(Option<u64>, LibraryItem)>,
    pub(super) header_click: Option<(u64, bool)>,
    pub(super) header_drag: Option<u64>,
    pub(super) fold_toggle: Option<u64>,
    pub(super) band_start: Option<Pos2>,
    pub(super) gesture_done: Option<GestureDone>,
    pub(super) open_channel: Option<u64>,
    pub(super) seek_to: Option<u64>,
    pub(super) automation_edit: Option<AutomationEdit>,
    pub(super) automation_target: Option<(u64, AutomationTarget)>,
    pub(super) loop_edit: Option<Option<ArrangementLoop>>,
    pub(super) punch_edit: Option<Option<ArrangementLoop>>,
    pub(super) loop_finished: bool,
    pub(super) zoom_result: Option<(f32, f32)>,
    pub(super) follow_scroll: Option<f32>,
    /// Crossfade length while its handle is dragged: (clip, milliseconds).
    pub(super) crossfade_edit: Option<(u64, Option<u32>)>,
    pub(super) crossfade_commit: bool,
    pub(super) run_insert_time: bool,
    pub(super) run_delete_time: bool,
    pub(super) clear_time_selection: bool,
    pub(super) run_add_marker: bool,
    pub(super) run_loop_markers: bool,
    pub(super) open_markers_list: bool,
    pub(super) pending_marker_rename: Option<u64>,
    pub(super) pending_marker_delete: Option<u64>,
    pub(super) pending_marker_move: Option<(u64, i64)>,
    pub(super) pending_marker_move_to_playhead: Option<u64>,
    pub(super) pending_seek_transport_change: bool,
}

/// Values of the frame just drawn that applying its actions needs.
pub(super) struct ArrangementFrame {
    pub(super) marker_ui: MarkerUiState,
    pub(super) marker_press: Option<Pos2>,
    pub(super) marker_lane_rect: Option<Rect>,
    /// Horizontal offset and width of the scrolled view.
    pub(super) last_viewport: Option<(f32, f32)>,
    pub(super) keyboard_clip_request: Option<(u64, f32)>,
    pub(super) grid_now: ArrangeGrid,
    pub(super) snap_now: bool,
}

impl Studio {
    /// A performance is recording a routed drum mix, which mute and solo
    /// would change.
    pub(super) fn routed_mix_locked(&self) -> bool {
        self.session_performance.is_some() && !self.live_pad_routes.is_empty()
    }

    /// Store what the rows already show: mute, volume, pan and crossfades.
    fn store_row_edits(&mut self, actions: &ArrangementActions) {
        if let Some(id) = actions.mute_click {
            if self.routed_mix_locked() {
                self.status =
                    "end arrangement recording before changing mute on a routed drum mix".into();
            } else if let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == id) {
                track.muted = !track.muted;
            }
        }
        for &(id, target, value) in &actions.automation_changes {
            let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == id) else {
                continue;
            };
            match target {
                AutomationTarget::Volume => track.volume = value,
                AutomationTarget::Pan => track.pan = value,
                _ => {}
            }
        }
        if let Some((id, ms)) = actions.crossfade_edit
            && let Some(clip) = self
                .project
                .tracks
                .iter_mut()
                .flat_map(|track| &mut track.clips)
                .find(|clip| clip.id == id)
            && let ClipKind::Audio(audio) = &mut clip.kind
        {
            audio.crossfade_in_ms = ms;
            self.dirty = true;
        }
    }

    /// Apply one frame's actions. The order matters: later steps read what
    /// earlier ones changed.
    pub(super) fn apply_arrangement(
        &mut self,
        ui: &mut egui::Ui,
        actions: ArrangementActions,
        frame: ArrangementFrame,
    ) {
        // First: every later step expects the values on screen.
        self.store_row_edits(&actions);
        let ArrangementActions {
            toggle_markers_visibility,
            tempo_edit,
            clip_click,
            menu_open,
            drag_selection,
            clicked_empty_lane,
            midi_clip_request,
            midi_clip_span_request,
            selected_track,
            mute_click: _,
            changed_tracks,
            mut automation_changes,
            solo_click,
            drop_move,
            drop_trim,
            track_action,
            take_comp,
            clip_action,
            input_pick,
            arm_toggle,
            monitor_toggle,
            grid_choice,
            library_drop,
            header_click,
            header_drag,
            fold_toggle,
            band_start,
            gesture_done,
            open_channel,
            seek_to,
            automation_edit,
            automation_target,
            mut loop_edit,
            mut punch_edit,
            mut loop_finished,
            zoom_result,
            follow_scroll,
            crossfade_edit: _,
            crossfade_commit,
            run_insert_time,
            run_delete_time,
            clear_time_selection,
            run_add_marker,
            run_loop_markers,
            open_markers_list,
            pending_marker_rename,
            pending_marker_delete,
            pending_marker_move,
            pending_marker_move_to_playhead,
            pending_seek_transport_change,
        } = actions;
        let ArrangementFrame {
            mut marker_ui,
            marker_press,
            marker_lane_rect,
            last_viewport,
            keyboard_clip_request,
            grid_now,
            snap_now,
        } = frame;
        if pending_seek_transport_change && self.note_explicit_transport_change() {
            self.status = "queued recording canceled • resolving lane click".into();
        }
        if crossfade_commit {
            self.restart_for_edit();
        }
        if let Some(viewport) = last_viewport {
            self.arrangement_viewport = Some(viewport);
        }
        if let Some(scroll) = follow_scroll {
            self.pending_arrange_scroll = Some(scroll);
            ui.ctx().request_repaint();
        }
        if clear_time_selection {
            self.time_selection = None;
        }
        // Focus lifecycle after layout: a press outside the marker lane,
        // another keyboard/modal owner or a hidden row clears marker context.
        marker_ui.last_lane = marker_lane_rect;
        if let Some(pos) = marker_press
            && self.marker_rename.is_none()
            && marker_lane_rect.is_none_or(|lane| !lane.contains(pos))
        {
            marker_ui.clear_marker_context();
        }
        if marker_external_keyboard_owner(self, ui.ctx())
            && !marker_ui.rename_closed_this_frame(ui.ctx())
        {
            marker_ui.clear_marker_context();
        }
        if !marker_ui.show {
            marker_ui.clear_marker_context();
        }
        if run_add_marker {
            let before: Vec<u64> = self
                .project
                .markers
                .iter()
                .map(|marker| marker.id)
                .collect();
            self.add_marker_at_playhead();
            if let Some(id) = self
                .project
                .markers
                .iter()
                .find(|marker| !before.contains(&marker.id))
                .map(|marker| marker.id)
            {
                marker_ui.focus_marker(id);
                marker_ui.drag = None;
                marker_ui.pending_jump = None;
            }
        }
        if run_loop_markers {
            self.loop_between_markers();
        }
        if toggle_markers_visibility {
            marker_ui.show = !marker_ui.show;
            marker_ui.clear_marker_context();
            self.status = if marker_ui.show {
                "markers shown".into()
            } else {
                "markers hidden".into()
            };
            ui.ctx().request_repaint();
        }
        if open_markers_list {
            marker_ui.list_open = true;
        }
        if let Some(id) = pending_marker_rename {
            self.begin_marker_rename(id, &mut marker_ui);
        }
        if let Some((id, tick)) = pending_marker_move {
            self.move_marker(id, tick);
        }
        if let Some(id) = pending_marker_move_to_playhead {
            let tick = self.tick_at_frame(self.playhead_frame);
            let snapped = snap_timeline_tick(
                self.project.time_signature,
                &self.project.meter_changes,
                grid_now,
                snap_now,
                tick,
            );
            self.move_marker(id, snapped);
        }
        if let Some(id) = pending_marker_delete
            && self.delete_marker(id)
        {
            if marker_ui.selected == Some(id) {
                marker_ui.clear_marker_context();
            } else if marker_ui.context_target == Some(id) {
                marker_ui.context_target = None;
            }
        }
        self.marker_list(ui.ctx(), &mut marker_ui);
        marker_ui.last_lane = marker_ui.show.then_some(marker_lane_rect).flatten();
        if !marker_ui.show {
            marker_ui.focused = None;
        }
        marker_ui.save(ui.ctx());
        if run_insert_time {
            self.insert_time_selection();
        }
        if run_delete_time {
            self.delete_time_selection();
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape))
            && let Some(gesture) = self.arrange_drag.cancel_ruler()
        {
            let before = (self.project.arrangement_loop, self.project.punch_range);
            (self.project.arrangement_loop, self.project.punch_range) = gesture.before;
            if before != (self.project.arrangement_loop, self.project.punch_range) {
                self.note_recording_plan_changed();
            }
            loop_edit = None;
            punch_edit = None;
            loop_finished = false;
            self.refresh_arrangement_schedule();
        }
        if let Some(edit) = tempo_edit {
            self.apply_tempo_lane_edit(edit);
            self.close_left_number(ui.ctx());
        }
        if let Some(range) = punch_edit
            && self.project.punch_range != range
        {
            self.project.punch_range = range;
            self.dirty = true;
            self.note_recording_plan_changed();
        }
        if let Some(range) = loop_edit {
            self.set_arrangement_loop(range, loop_finished);
        } else if loop_finished {
            self.refresh_arrangement_schedule();
        }
        if let Some(edit) = automation_edit {
            self.apply_automation_edit(edit);
        }
        if let Some((owner, target)) = automation_target {
            self.show_automation_target(ui.ctx(), owner, target);
        }

        // Choosing material to edit must not switch an already open device strip.
        let row_edit = selected_track.is_some()
            || header_click.is_some()
            || header_drag.is_some()
            || clip_click.is_some()
            || menu_open.is_some()
            || drag_selection.is_some()
            || track_action.is_some()
            || matches!(gesture_done, Some(GestureDone::Band(..)));
        let mut keep_channel = if row_edit && self.detail == Detail::Channel {
            self.displayed_channel()
        } else {
            None
        };
        if let Some(id) = selected_track {
            self.master_focus = None;
            self.selected_track = Some(id);
            self.selected_tracks.retain(|track| *track == id);
            self.edit_focus = EditFocus::Clips;
        }
        match menu_open {
            Some((track, Some(clip))) => {
                self.pending_empty_lane_seek = None;
                self.master_focus = None;
                let grouped = self.arrangement_clip_selected(clip);
                self.select_arrangement_clip(track, clip, false, grouped);
                // Only the clip's own channel stays lit beside it.
                self.selected_tracks.retain(|id| *id == track);
            }
            Some((track, None)) => self.focus_menu_channel(track),
            None => {}
        }
        if let Some((track, start, end)) = midi_clip_span_request {
            self.pending_empty_lane_seek = None;
            self.create_midi_clip_span(track, start, end);
        } else if let Some((track, x)) = keyboard_clip_request {
            self.create_midi_clip_from_lane(track, x);
        } else if let Some((track, x)) = midi_clip_request {
            self.pending_empty_lane_seek = None;
            self.create_midi_clip_from_lane(track, x);
        } else if let Some((track, clip, toggle)) = clip_click {
            self.pending_empty_lane_seek = None;
            self.select_arrangement_clip(track, clip, toggle, false);
        } else if let Some((track, clip, keep_group)) = drag_selection {
            self.pending_empty_lane_seek = None;
            self.select_arrangement_clip(track, clip, false, keep_group);
        } else if clicked_empty_lane {
            self.clear_arrangement_selection();
        }
        if let Some(choice) = grid_choice {
            self.apply_grid_choice(choice);
        }
        // A zoom that arrives during a clip drag waits until the drag ends.
        let tempo_dragging = ui.ctx().data(|data| {
            data.get_temp::<EditGestureSnap<ArrangeGrid>>(egui::Id::new(TEMPO_DRAG_FROZEN))
                .is_some()
        });
        let zoom_result = if self.arrange_drag.timing_drag_active()
            || tempo_dragging
            || midi_lane_drag_active(ui.ctx())
        {
            if zoom_result.is_some() {
                self.queued_arrange_zoom = zoom_result;
            }
            None
        } else {
            zoom_result.or(self.queued_arrange_zoom.take())
        };
        if let Some((zoom, scroll_x)) = zoom_result
            && (zoom - self.zoom).abs() > f32::EPSILON
        {
            self.zoom = zoom;
            self.pending_arrange_scroll = Some(scroll_x);
            ui.ctx().request_repaint();
        }
        if let Some((target, item)) = library_drop {
            self.apply_library_drop(target, item);
        }
        if let Some(id) = fold_toggle {
            if !self.folded_arrangement_groups.remove(&id) {
                self.folded_arrangement_groups.insert(id);
            }
            ui.ctx().request_repaint();
        }
        if let Some((id, add)) = header_click {
            self.pending_empty_lane_seek = None;
            let pos = ui.input(|input| input.pointer.interact_pos());
            let previous = self.arrange_drag.header_click;
            self.arrange_drag.header_click = pos.map(|pos| (id, pos));
            if open_channel == Some(id)
                && let (Some((last, at)), Some(pos)) = (previous, pos)
                && last == id
                && at.distance(pos) <= ROW_DOUBLE_CLICK_DISTANCE
            {
                self.open_channel(id);
                keep_channel = None;
            } else {
                self.click_track_header(id, add);
            }
        } else if self.arrange_drag.header_click.is_some()
            && ui.input(|input| input.pointer.any_released())
        {
            self.arrange_drag.header_click = None;
        }
        match gesture_done {
            Some(GestureDone::Move(ids, index)) => {
                self.arrange_drag.end_gesture();
                self.finish_track_move(&ids, index);
            }
            Some(GestureDone::Band(tracks, clips)) => {
                self.arrange_drag.end_gesture();
                let add = ui.input(|input| input.modifiers.shift || input.modifiers.command);
                self.finish_band_selection(tracks, clips, add);
            }
            None => {}
        }
        if let Some(id) = header_drag {
            let mut moving = if self.selected_tracks.contains(&id) {
                self.project
                    .tracks
                    .iter()
                    .map(|track| track.id)
                    .filter(|track| self.selected_tracks.contains(track))
                    .collect()
            } else {
                self.click_track_header(id, false);
                vec![id]
            };
            moving.dedup();
            self.arrange_drag
                .start_gesture(ArrangeGesture::MoveTracks(moving));
        } else if let Some(origin) = band_start
            && !self.arrange_drag.clip_claims_pointer()
        {
            self.arrange_drag
                .start_gesture(ArrangeGesture::Band(origin));
        }
        if self.arrange_drag.gesture().is_some()
            && !ui.input(|input| input.pointer.primary_down() || input.pointer.primary_released())
        {
            self.arrange_drag.end_gesture(); // released outside, or Escape
        }
        if arm_toggle.is_some() && (self.audio_take_present() || self.midi_take_present()) {
            self.status = "stop to change input".into();
        } else if let Some(track) = arm_toggle {
            self.toggle_arm(track);
            let armed = self
                .project
                .tracks
                .iter()
                .find(|t| t.id == track)
                .filter(|t| t.armed)
                .map(|t| t.name.clone());
            self.status = armed.map_or_else(
                || "record arm off".into(),
                |name| format!("{name} armed • press rec to record"),
            );
        }
        if let Some((track, choice)) = input_pick {
            self.apply_track_input(track, choice);
        }
        if let Some(track) = monitor_toggle {
            self.toggle_input_monitor(track);
        }
        if let Some((id, additive)) = solo_click {
            if self.routed_mix_locked() {
                self.status =
                    "end arrangement recording before changing solo on a routed drum mix".into();
            } else {
                self.project.toggle_track_solo(id, additive);
            }
        }
        // Knob reports feed the automation gesture recorder before the mixer
        // reacts, so a touch can bypass or write into the lane it concerns.
        for (track, target, value) in automation_changes.drain(..) {
            self.automation_knob_change(track, target, value);
        }
        if !changed_tracks.is_empty() {
            self.volume_changed(changed_tracks[0]);
        }
        let gesture_done = drop_trim.is_some() || drop_move.is_some();
        if let Some((id, edge, delta)) = drop_trim {
            let frozen = self.current_gesture_snap();
            let raw_ticks = frozen.raw_ticks(delta);
            let tick_delta = if raw_ticks == 0 {
                0
            } else if self.project.meter_changes.is_empty() {
                snapped_tick_delta(
                    raw_ticks,
                    frozen.enabled,
                    frozen.grid.ticks(self.bar_ticks()),
                )
            } else if let Some(clip) = self
                .project
                .tracks
                .iter()
                .flat_map(|t| &t.clips)
                .find(|clip| clip.id == id)
            {
                let start = clip.start.ticks();
                let anchor = match edge {
                    ClipTrimEdge::Left => start,
                    ClipTrimEdge::Right => start.saturating_add(clip.duration.ticks()),
                };
                snap_timeline_tick(
                    self.project.time_signature,
                    &self.project.meter_changes,
                    frozen.grid,
                    frozen.enabled,
                    anchor.saturating_add(raw_ticks),
                ) - anchor
            } else {
                raw_ticks
            };
            self.begin_structural_edit();
            self.apply_clip_trim(id, edge, tick_delta);
            self.finish_structural_edit();
        }
        if let Some((id, delta)) = drop_move
            && self.arrangement_clip_selected(id)
        {
            self.begin_structural_edit();
            self.move_arrangement_selection(self.arrangement_move_delta(delta));
            self.finish_structural_edit();
        }
        if gesture_done {
            self.arrange_drag.release_clip_snap();
        }
        if let Some(frame) = seek_to {
            self.seek_to_frame(frame);
            ui.ctx().request_repaint();
        }
        if let Some(action) = track_action {
            self.apply_track_action(action);
        }
        self.hold_dashboard(keep_channel);
        if let Some((track, take, start, end)) = take_comp
            && let Err(error) = self.comp_select(track, take, start, end)
        {
            self.error = Some(error);
        }
        if let Some(action) = clip_action {
            self.apply_clip_action(action);
        }
        // Resolve an expired click only after this frame's other gestures
        // have had a chance to cancel it. A held press may still become a
        // competing click or drag on a later frame.
        if self.transport_take_active()
            || self.session_performance.is_some()
            || (!clicked_empty_lane && ui.input(|input| input.pointer.primary_released()))
            || egui::Popup::is_any_open(ui.ctx())
            || ui.input(|input| {
                input.pointer.secondary_pressed() || input.pointer.secondary_released()
            })
        {
            self.pending_empty_lane_seek = None;
        }
        if egui::Popup::is_any_open(ui.ctx())
            || ui.input(|input| {
                input.pointer.secondary_pressed() || input.pointer.secondary_released()
            })
        {
            clear_midi_lane_drag_state(ui.ctx());
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.pending_empty_lane_seek = None;
            clear_midi_lane_drag_state(ui.ctx());
        }
        if let Some(PendingEmptyLaneSeek {
            frame, deadline, ..
        }) = self.pending_empty_lane_seek
        {
            let (now, primary_down) = ui.input(|input| (input.time, input.pointer.primary_down()));
            if now < deadline {
                repaint::after(ui.ctx(), Duration::from_secs_f64(deadline - now));
            } else if !primary_down {
                self.seek_to_frame(frame);
                ui.ctx().request_repaint();
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_arrangement_tests.rs"]
mod tests;
