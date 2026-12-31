// SPDX-License-Identifier: GPL-3.0-or-later
//! Clip, ruler and track gestures in progress on the Arrangement.

use super::*;

/// What letting go of a dragged clip commits: clip id and pixel displacement.
#[derive(Debug, PartialEq)]
pub(super) enum ClipRelease {
    Trim(Option<(u64, ClipTrimEdge, f32)>),
    Move(Option<(u64, f32)>),
}

/// State of the drags the Arrangement owns. None of it is saved.
#[derive(Default)]
pub(super) struct ArrangeDrag {
    /// Last primary release on a header. egui counts clicks across different widgets.
    pub(super) header_click: Option<(u64, Pos2)>,
    /// (Selected row, visible channel) while the two differ in Arrangement.
    pub(super) held_channel: Option<(u64, u64)>,
    /// Track move or rubber band in progress.
    arrange_gesture: Option<ArrangeGesture>,
    clip_drag_preview: Option<(u64, f32)>,
    clip_drag_origin_x: Option<f32>,
    /// Snap parameters frozen when the current clip move or trim started.
    clip_gesture_snap: Option<EditGestureSnap<ArrangeGrid>>,
    /// Loop or punch bracket drag in progress (frozen snap, original brackets).
    ruler_gesture: Option<RulerGesture>,
    clip_resize_drag: Option<ClipTrimEdge>,
    clip_resize_preview: Option<(u64, f32)>,
    /// Loop bracket drag on the ruler.
    loop_drag: Option<LoopDrag>,
    punch_drag: Option<LoopDrag>,
    /// Incoming clip whose crossfade handle is being dragged.
    crossfade_drag: Option<u64>,
    /// The current primary press began, and has stayed, without modifiers.
    arrangement_plain_press: bool,
}

impl ArrangeDrag {
    /// Forget every gesture: a release can arrive in the replacement project.
    pub(super) fn reset_for_project(&mut self) {
        *self = Self::default();
    }

    /// Whether a gesture owns the pointer.
    #[cfg(test)]
    pub(super) fn is_dragging(&self) -> bool {
        self.arrange_gesture.is_some()
            || self.ruler_gesture.is_some()
            || self.clip_drag_preview.is_some()
            || self.clip_resize_drag.is_some()
            || self.clip_gesture_snap.is_some()
            || self.crossfade_drag.is_some()
    }

    /// Whether a clip or bracket drag holds the timeline's scale.
    pub(super) fn timing_drag_active(&self) -> bool {
        self.clip_gesture_snap.is_some() || self.ruler_gesture.is_some()
    }

    pub(super) fn gesture(&self) -> Option<&ArrangeGesture> {
        self.arrange_gesture.as_ref()
    }

    pub(super) fn start_gesture(&mut self, gesture: ArrangeGesture) {
        self.arrange_gesture = Some(gesture);
    }

    pub(super) fn end_gesture(&mut self) {
        self.arrange_gesture = None;
    }

    pub(super) fn note_pointer(&mut self, input: &egui::InputState) {
        if input.pointer.primary_pressed() {
            self.arrangement_plain_press = input.modifiers == egui::Modifiers::NONE;
        }
        if input.modifiers != egui::Modifiers::NONE || input.pointer.secondary_down() {
            self.arrangement_plain_press = false;
        }
    }

    pub(super) fn plain_press(&self) -> bool {
        self.arrangement_plain_press
    }

    /// Start a clip move, or a trim when `edge` is given. `snap` stays frozen
    /// until the gesture ends.
    pub(super) fn start_clip(
        &mut self,
        press_x: f32,
        snap: EditGestureSnap<ArrangeGrid>,
        edge: Option<ClipTrimEdge>,
    ) {
        self.clip_drag_origin_x = Some(press_x);
        self.clip_gesture_snap = Some(snap);
        self.clip_resize_drag = edge;
    }

    pub(super) fn drag_clip(&mut self, clip_id: u64, delta: f32) {
        if self.clip_resize_drag.is_some() {
            self.clip_resize_preview = Some((clip_id, delta));
        } else {
            self.clip_drag_preview = Some((clip_id, delta));
        }
    }

    /// Let go of `clip_id`. The frozen snap stays for the commit.
    pub(super) fn release_clip(&mut self, clip_id: u64, pointer_x: Option<f32>) -> ClipRelease {
        let released_delta = pointer_x
            .zip(self.clip_drag_origin_x.take())
            .map(|(x, origin)| x - origin);
        let resize_preview_for_clip = self
            .clip_resize_preview
            .is_some_and(|(id, _)| id == clip_id);
        if let Some(edge) = self.clip_resize_drag.filter(|_| resize_preview_for_clip) {
            let trim = self
                .clip_resize_preview
                .take()
                .map(|(id, delta)| (id, edge, released_delta.unwrap_or(delta)));
            self.clip_resize_drag = None;
            ClipRelease::Trim(trim)
        } else {
            ClipRelease::Move(
                self.clip_drag_preview
                    .take()
                    .map(|(id, delta)| (id, released_delta.unwrap_or(delta))),
            )
        }
    }

    /// Cancel an in-progress clip move or trim without committing it.
    pub(super) fn cancel_clip(&mut self) {
        self.clip_drag_preview = None;
        self.clip_drag_origin_x = None;
        self.clip_resize_preview = None;
        self.clip_resize_drag = None;
        self.clip_gesture_snap = None;
    }

    pub(super) fn release_clip_snap(&mut self) {
        self.clip_gesture_snap = None;
    }

    /// The snap frozen for the clip gesture in progress.
    pub(super) fn clip_snap(&self) -> Option<EditGestureSnap<ArrangeGrid>> {
        self.clip_gesture_snap
    }

    /// A clip drag captured its press position and has not ended.
    pub(super) fn clip_drag_started(&self) -> bool {
        self.clip_drag_origin_x.is_some()
    }

    /// A clip preview or trim owns the pointer, so no rubber band starts.
    pub(super) fn clip_claims_pointer(&self) -> bool {
        self.clip_drag_preview.is_some() || self.clip_resize_drag.is_some()
    }

    pub(super) fn move_preview(&self) -> Option<(u64, f32)> {
        self.clip_drag_preview
    }

    pub(super) fn resize_preview(&self) -> Option<(u64, f32)> {
        self.clip_resize_preview
    }

    pub(super) fn resize_edge(&self) -> Option<ClipTrimEdge> {
        self.clip_resize_drag
    }

    pub(super) fn trim_preview_for(&self, clip_id: u64) -> Option<(ClipTrimEdge, f32)> {
        self.clip_resize_preview
            .filter(|(id, _)| *id == clip_id)
            .zip(self.clip_resize_drag)
            .map(|((_, delta), edge)| (edge, delta))
    }

    /// The snap frozen for the loop or punch drag in progress.
    pub(super) fn ruler_snap(&self) -> Option<EditGestureSnap<ArrangeGrid>> {
        self.ruler_gesture.map(|gesture| gesture.snap)
    }

    pub(super) fn loop_drag_mut(&mut self) -> &mut Option<LoopDrag> {
        &mut self.loop_drag
    }

    pub(super) fn punch_drag_mut(&mut self) -> &mut Option<LoopDrag> {
        &mut self.punch_drag
    }

    /// Freeze the snap from the frame a bracket drag begins until it ends.
    pub(super) fn sync_ruler(&mut self, gesture: RulerGesture) {
        if self.loop_drag.is_some() || self.punch_drag.is_some() {
            self.ruler_gesture.get_or_insert(gesture);
        } else {
            self.ruler_gesture = None;
        }
    }

    /// Drop the bracket drag in progress, handing back what to restore.
    pub(super) fn cancel_ruler(&mut self) -> Option<RulerGesture> {
        let gesture = self.ruler_gesture.take()?;
        self.loop_drag = None;
        self.punch_drag = None;
        Some(gesture)
    }

    pub(super) fn start_crossfade(&mut self, clip_id: u64) {
        self.crossfade_drag = Some(clip_id);
    }

    pub(super) fn end_crossfade(&mut self) {
        self.crossfade_drag = None;
    }
}

#[cfg(test)]
#[path = "studio_arrange_drag_tests.rs"]
mod tests;
