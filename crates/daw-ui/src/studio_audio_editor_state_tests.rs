// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn a_new_project_resets_marker_selection_and_drag_and_keeps_the_rest() {
    let mut studio = Studio::with_sample_rate(48_000);
    let analysed = (
        daw_engine::media::AssetId {
            content_digest: [7; 32],
            sample_rate: std::num::NonZeroU32::new(48_000).unwrap(),
        },
        48_000,
    );
    studio.warp_marker_selected = Some((2, 100));
    studio.warp_marker_drag = Some(WarpMarkerDrag {
        clip: 2,
        source_frame: 100,
        tick: 480,
    });
    studio.audio_zoom = 4.0;
    studio.pending_audio_scroll = Some(120.0);
    studio.import_tempo_notice = Some(PathBuf::from("loop.wav"));
    studio.tempo_analyses.done.insert(analysed, None);
    let project = studio.project.clone();

    studio.install_project_at(None, project, HashMap::new(), vec![]);

    // Resets: a clip in the new project may reuse the old clip's ID.
    assert_eq!(studio.warp_marker_selected, None);
    assert_eq!(studio.warp_marker_drag, None);
    // Stays: view settings, and analyses keyed by audio content.
    assert_eq!(studio.audio_zoom, 4.0);
    assert_eq!(studio.pending_audio_scroll, Some(120.0));
    assert_eq!(studio.import_tempo_notice, Some(PathBuf::from("loop.wav")));
    assert!(studio.tempo_analyses.done.contains_key(&analysed));
}
