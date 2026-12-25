// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

/// One second in: the playhead is off the right of a narrow view.
const PLAY_TICK: i64 = 64 * PPQ;

fn follow_scroll(follow: bool, playing: bool) -> Option<f32> {
    let ctx = egui::Context::default();
    let mut actions = ArrangementActions::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(4_000.0, 400.0));
            let zoom = 40.0;
            draw_lane_playhead(
                ui,
                ui.painter(),
                LanePlayhead {
                    canvas,
                    viewport: Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 400.0)),
                    timeline_height: TIMELINE_TOP,
                    play_x: TRACK_HEADER_W + PLAY_TICK as f32 / PPQ as f32 * zoom,
                    play_tick: PLAY_TICK,
                    zoom,
                    playing,
                    follow,
                },
                &mut actions,
            );
        });
    });
    actions.follow_scroll
}

#[test]
fn only_a_playing_song_with_follow_on_scrolls_to_the_playhead() {
    // 64 beats at 40 points, less 15% of the 800 point view.
    assert_eq!(follow_scroll(true, true), Some(2_440.0));
    assert_eq!(follow_scroll(false, true), None);
    assert_eq!(follow_scroll(true, false), None);
}
