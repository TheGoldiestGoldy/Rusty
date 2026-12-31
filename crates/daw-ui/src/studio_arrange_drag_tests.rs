// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn every_gesture() -> ArrangeDrag {
    let snap = EditGestureSnap {
        grid: ArrangeGrid::Bar,
        enabled: true,
        px_per_quarter: 56.0,
        scroll_x: 0.0,
        time_origin_x: 140.0,
    };
    let bracket = Some(LoopDrag {
        kind: LoopDragKind::Start,
    });
    ArrangeDrag {
        header_click: Some((1, Pos2::new(14.0, 25.0))),
        held_channel: Some((1, 3)),
        arrange_gesture: Some(ArrangeGesture::MoveTracks(vec![1])),
        clip_drag_preview: Some((2, 4.0)),
        clip_drag_origin_x: Some(10.0),
        clip_gesture_snap: Some(snap),
        ruler_gesture: Some(RulerGesture {
            snap,
            before: (None, None),
        }),
        clip_resize_drag: Some(ClipTrimEdge::Left),
        clip_resize_preview: Some((2, 4.0)),
        loop_drag: bracket,
        punch_drag: bracket,
        crossfade_drag: Some(3),
        arrangement_plain_press: true,
    }
}

#[test]
fn cancel_clip_leaves_the_other_gestures_alone() {
    let mut drag = every_gesture();
    drag.cancel_clip();
    assert!(drag.clip_drag_preview.is_none() && drag.clip_drag_origin_x.is_none());
    assert!(drag.clip_gesture_snap.is_none());
    assert!(drag.clip_resize_drag.is_none() && drag.clip_resize_preview.is_none());
    assert!(drag.arrange_gesture.is_some() && drag.ruler_gesture.is_some());
    assert!(drag.loop_drag.is_some() && drag.punch_drag.is_some());
    assert_eq!(drag.crossfade_drag, Some(3));
    assert!(drag.arrangement_plain_press);
}

#[test]
fn a_new_project_forgets_every_gesture() {
    let mut drag = every_gesture();
    drag.reset_for_project();
    assert!(drag.header_click.is_none() && drag.held_channel.is_none());
    assert!(!drag.is_dragging() && !drag.plain_press());
    assert!(drag.clip_drag_origin_x.is_none() && drag.clip_resize_preview.is_none());
    assert!(drag.loop_drag.is_none() && drag.punch_drag.is_none());
}
