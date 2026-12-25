// SPDX-License-Identifier: GPL-3.0-or-later
//! What the audio clip editor keeps between frames: zoom, warp marker
//! selection and drag, and loop tempo analyses. None of it is saved.

use super::*;

/// State of the audio clip editor.
pub(super) struct AudioEditorState {
    /// Waveform magnification; 1 fits the clip to the panel.
    zoom: f32,
    /// Scroll offset that keeps a zoom anchored on the next frame.
    pending_scroll: Option<f32>,
    /// Loop tempo of prepared sources, analysed off the UI thread.
    tempo_analyses: TempoAnalyses,
    /// File whose detected tempo is announced once its analysis finishes.
    import_tempo_notice: Option<PathBuf>,
    /// Warp marker selected in the editor: clip id and source frame.
    selected_marker: Option<(u64, u64)>,
    /// Warp marker drag in progress; the project changes on release.
    marker_drag: Option<WarpMarkerDrag>,
}

impl Default for AudioEditorState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pending_scroll: None,
            tempo_analyses: TempoAnalyses::new(),
            import_tempo_notice: None,
            selected_marker: None,
            marker_drag: None,
        }
    }
}

impl AudioEditorState {
    /// Drop the marker selection and drag: a clip in the new project may reuse
    /// an old clip's ID. Zoom, analyses and a pending tempo notice stay.
    pub(super) fn reset_for_project(&mut self) {
        self.selected_marker = None;
        self.marker_drag = None;
    }

    pub(super) fn zoom(&self) -> f32 {
        self.zoom
    }

    pub(super) fn reset_zoom(&mut self) {
        self.zoom = 1.0;
    }

    /// Take a new zoom and the scroll offset that anchors it. Returns false,
    /// and keeps nothing, when the zoom did not change.
    pub(super) fn apply_zoom(&mut self, zoom: f32, scroll_x: f32) -> bool {
        let changed = (zoom - self.zoom).abs() > f32::EPSILON;
        if changed {
            self.zoom = zoom;
            self.pending_scroll = Some(scroll_x);
        }
        changed
    }

    pub(super) fn take_pending_scroll(&mut self) -> Option<f32> {
        self.pending_scroll.take()
    }

    /// The selected warp marker: clip id and source frame.
    pub(super) fn selected_marker(&self) -> Option<(u64, u64)> {
        self.selected_marker
    }

    pub(super) fn select_marker(&mut self, marker: Option<(u64, u64)>) {
        self.selected_marker = marker;
    }

    pub(super) fn marker_drag(&self) -> Option<WarpMarkerDrag> {
        self.marker_drag
    }

    /// Begin a drag on the grabbed marker and select it. `None`, a press away
    /// from any marker, ends the drag and leaves the selection alone.
    pub(super) fn start_marker_drag(&mut self, drag: Option<WarpMarkerDrag>) {
        self.marker_drag = drag;
        if let Some(drag) = drag {
            self.selected_marker = Some((drag.clip, drag.source_frame));
        }
    }

    pub(super) fn move_marker_drag(&mut self, drag: WarpMarkerDrag) {
        self.marker_drag = Some(drag);
    }

    /// End the drag and hand it to the caller to commit.
    pub(super) fn take_marker_drag(&mut self) -> Option<WarpMarkerDrag> {
        self.marker_drag.take()
    }

    pub(super) fn cancel_marker_drag(&mut self) {
        self.marker_drag = None;
    }

    /// The map as the editor should draw it: the saved map with a marker that
    /// is being dragged shown where it would land.
    pub(super) fn preview_map(&self, clip_id: u64, map: &daw_core::WarpMap) -> daw_core::WarpMap {
        let mut preview = map.clone();
        if let Some(drag) = self.marker_drag
            && drag.clip == clip_id
        {
            let _ = preview.move_marker(drag.source_frame, drag.tick);
        }
        preview
    }

    /// See [`TempoAnalyses::request`].
    pub(super) fn request_tempo(
        &mut self,
        asset: &Arc<AudioAsset>,
        rate: u32,
    ) -> Option<Option<Arc<daw_engine::tempo::TempoEstimate>>> {
        self.tempo_analyses.request(asset, rate)
    }

    pub(super) fn forget_tempo(&mut self, asset: daw_engine::media::AssetId) {
        self.tempo_analyses.forget(asset);
    }

    pub(super) fn import_tempo_notice(&self) -> Option<PathBuf> {
        self.import_tempo_notice.clone()
    }

    pub(super) fn set_import_tempo_notice(&mut self, path: Option<PathBuf>) {
        self.import_tempo_notice = path;
    }

    #[cfg(test)]
    pub(super) fn tempo_analyses_mut(&mut self) -> &mut TempoAnalyses {
        &mut self.tempo_analyses
    }
}

#[cfg(test)]
#[path = "studio_audio_editor_state_tests.rs"]
mod audio_editor_state_tests;
