// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const BEAT: i64 = PPQ;

/// A trim stops at the start of the song, so moving first would give a clip
/// that starts earlier and runs longer.
#[test]
fn a_trim_is_applied_before_a_move_in_the_same_frame() {
    let ctx = egui::Context::default();
    let mut studio = Studio::with_sample_rate(48_000);
    let mut track = Track::new(1, "Keys", TrackKind::Midi);
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::from_ticks(BEAT),
        duration: MusicalTime::from_ticks(4 * BEAT),
        kind: ClipKind::Midi(MidiClip::default()),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    });
    studio.project.tracks = vec![track];
    studio.snap = false;
    studio.select_arrangement_clip(1, 2, false, false);
    let two_beats = 2.0 * studio.zoom;
    let actions = ArrangementActions {
        drop_trim: Some((2, ClipTrimEdge::Left, -two_beats)),
        drop_move: Some((2, two_beats)),
        ..Default::default()
    };
    let mut pending = Some(actions);
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let frame = ArrangementFrame {
                marker_ui: MarkerUiState::load(ui.ctx()),
                marker_press: None,
                marker_lane_rect: None,
                last_viewport: None,
                row_spans: Vec::new(),
                keyboard_clip_request: None,
                grid_now: studio.effective_arrange_grid(),
                snap_now: false,
            };
            if let Some(actions) = pending.take() {
                studio.apply_arrangement(ui, actions, frame);
            }
        });
    });
    let clip = &studio.project.tracks[0].clips[0];
    assert_eq!(
        (clip.start.ticks(), clip.duration.ticks()),
        (2 * BEAT, 5 * BEAT)
    );
}
