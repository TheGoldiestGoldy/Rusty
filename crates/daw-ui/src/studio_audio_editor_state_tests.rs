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
    let editor = &mut studio.audio_editor;
    editor.start_marker_drag(Some(WarpMarkerDrag {
        clip: 2,
        source_frame: 100,
        tick: 480,
    }));
    assert!(editor.apply_zoom(4.0, 120.0));
    editor.set_import_tempo_notice(Some(PathBuf::from("loop.wav")));
    editor.tempo_analyses.done.insert(analysed, None);
    let project = studio.project.clone();

    studio.install_project_at(None, project, HashMap::new(), vec![]);

    let editor = &mut studio.audio_editor;
    // Resets: a clip in the new project may reuse the old clip's ID.
    assert_eq!(editor.selected_marker(), None);
    assert_eq!(editor.marker_drag(), None);
    // Stays: view settings, and analyses keyed by audio content.
    assert_eq!(editor.zoom(), 4.0);
    assert_eq!(editor.take_pending_scroll(), Some(120.0));
    assert_eq!(
        editor.import_tempo_notice(),
        Some(PathBuf::from("loop.wav"))
    );
    assert!(editor.tempo_analyses.done.contains_key(&analysed));
}
