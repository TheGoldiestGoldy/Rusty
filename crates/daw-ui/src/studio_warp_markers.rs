// SPDX-License-Identifier: GPL-3.0-or-later
// Warp marker editing and loop tempo proposals for the audio clip editor.
//
// Every command edits the clip's saved 240 map through `daw_core::warp_edit`
// and publishes once, so each is one undo step. Tempo analysis runs on a
// worker thread and only ever proposes: nothing changes a clip until the
// user applies it.

use super::*;

pub(super) type TempoAnalysisKey = (daw_engine::media::AssetId, u32);

/// Loop tempo of prepared sources, analysed once per asset and sample rate.
pub(super) struct TempoAnalyses {
    pub(super) done: HashMap<TempoAnalysisKey, Option<Arc<daw_engine::tempo::TempoEstimate>>>,
    /// Generation of the analysis in flight for each key. A result that
    /// arrives with another generation was superseded and is dropped.
    pub(super) pending: HashMap<TempoAnalysisKey, u64>,
    next_generation: u64,
    pub(super) sender: std::sync::mpsc::Sender<(
        TempoAnalysisKey,
        u64,
        Option<daw_engine::tempo::TempoEstimate>,
    )>,
    pub(super) receiver: std::sync::mpsc::Receiver<(
        TempoAnalysisKey,
        u64,
        Option<daw_engine::tempo::TempoEstimate>,
    )>,
}

impl TempoAnalyses {
    /// Frames handed to the flux stage at a time.
    const CHUNK_FRAMES: usize = 65_536;

    pub(super) fn new() -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        Self {
            done: HashMap::new(),
            pending: HashMap::new(),
            next_generation: 0,
            sender,
            receiver,
        }
    }

    /// Collect finished analyses, dropping any that were superseded.
    pub(super) fn poll(&mut self) {
        while let Ok((key, generation, estimate)) = self.receiver.try_recv() {
            if self.pending.get(&key) == Some(&generation) {
                self.pending.remove(&key);
                self.done.insert(key, estimate.map(Arc::new));
            }
        }
    }

    /// The estimate for `asset` if it is known. `Some(None)` means the source
    /// has no clear tempo. `None` means the analysis is still running (it is
    /// started here if needed) or the source is not held in memory.
    pub(super) fn request(
        &mut self,
        asset: &Arc<AudioAsset>,
        rate: u32,
    ) -> Option<Option<Arc<daw_engine::tempo::TempoEstimate>>> {
        self.poll();
        let key = (asset.id(), rate);
        if let Some(done) = self.done.get(&key) {
            return Some(done.clone());
        }
        if self.pending.contains_key(&key) {
            return None;
        }
        let AudioAsset::Resident(resident) = asset.as_ref() else {
            return None;
        };
        let frames = Arc::clone(&resident.frames);
        self.next_generation += 1;
        let generation = self.next_generation;
        self.pending.insert(key, generation);
        let sender = self.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("rusty-tempo".into())
            .spawn(move || {
                let estimate = daw_engine::tempo::detect_tempo_chunked(
                    frames.chunks(Self::CHUNK_FRAMES),
                    rate,
                );
                let _ = sender.send((key, generation, estimate));
            });
        if spawned.is_err() {
            self.pending.remove(&key);
        }
        None
    }

    /// Forget what is known or in flight for `asset`, for a file that was
    /// replaced. A result already on its way is dropped when it arrives.
    pub(super) fn forget(&mut self, asset: daw_engine::media::AssetId) {
        self.done.retain(|key, _| key.0 != asset);
        self.pending.retain(|key, _| key.0 != asset);
    }

    #[cfg(test)]
    pub(super) fn wait(
        &mut self,
        asset: &Arc<AudioAsset>,
        rate: u32,
    ) -> Option<Arc<daw_engine::tempo::TempoEstimate>> {
        for _ in 0..2_000 {
            if let Some(done) = self.request(asset, rate) {
                return done;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("tempo analysis did not finish");
    }
}

/// A warp marker being dragged. The project is untouched until release.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WarpMarkerDrag {
    pub(super) clip: u64,
    pub(super) source_frame: u64,
    /// Clip-local tick the marker would land on if released now.
    pub(super) tick: i64,
}

/// Where the waveform of the open clip sits on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct WarpEditorGeometry {
    /// Screen x of the clip's first frame (moves with the scroll offset).
    pub(super) left: f32,
    /// Output frames per pixel (changes with the zoom).
    pub(super) frames_per_pixel: f64,
    pub(super) clip_start_tick: i64,
    pub(super) duration_ticks: i64,
}

/// Pointer input on the waveform, already reduced to what the editor does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum WarpPointer {
    Click(f32),
    DoubleClick(f32),
    SecondaryClick(f32),
    DragStart(f32),
    DragMove(f32),
    DragEnd,
    DragCancel,
}

/// Pixels around a marker line that still grab it.
const WARP_MARKER_GRAB_PX: f32 = 6.0;

impl Studio {
    fn warp_clip_track(&self, clip_id: u64) -> Option<u64> {
        self.project
            .tracks
            .iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))
            .map(|track| track.id)
    }

    /// The map a marker edit starts from: the saved map, or the straight map
    /// that the clip's follow-tempo or ratio setting already plays. `None`
    /// (with a message) when the clip cannot take markers.
    fn warp_map_for_edit(&mut self, clip_id: u64) -> Option<(u64, daw_core::WarpMap)> {
        let track = self.warp_clip_track(clip_id)?;
        if !self.arrangement_tracks_editable([track])
            || self.captured_clip_edit_blocked("warped", [clip_id])
        {
            return None;
        }
        let Some(clip) = self
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.clips.iter().find(|clip| clip.id == clip_id))
        else {
            self.error = Some("warp markers are only available for arrangement clips".into());
            return None;
        };
        let ClipKind::Audio(audio) = &clip.kind else {
            return None;
        };
        let Some(warp) = audio.stretch_settings() else {
            self.error = Some("set warp to tonal or texture to edit warp markers".into());
            return None;
        };
        let source_frames = match self.media.get(&audio.source) {
            Some(prepared) if matches!(prepared.asset.as_ref(), AudioAsset::Resident(_)) => {
                prepared.frames()
            }
            _ => {
                self.error =
                    Some("warp markers are not available for this clip's audio yet".into());
                return None;
            }
        };
        let duration = clip.duration.ticks();
        let resolved =
            match resolved_warp_map(warp, audio.source_offset_frames, duration, self.sample_rate) {
                Ok(resolved) => resolved,
                Err(error) => {
                    self.error = Some(error);
                    return None;
                }
            };
        let map = match resolved {
            Some(map) => map,
            None => {
                // Not following tempo: the ratio is source frames per
                // timeline frame over the clip's own length.
                let start = clip.start.ticks();
                let clip_frames = self
                    .tick_to_frame(start.saturating_add(duration))
                    .saturating_sub(self.tick_to_frame(start));
                let advance = (clip_frames as f64 * warp.stretch_ratio.unwrap_or(1.0)).round();
                if !(advance.is_finite() && advance >= 1.0) {
                    self.error = Some("the clip is too short for warp markers".into());
                    return None;
                }
                daw_core::WarpMap {
                    sample_rate: self.sample_rate,
                    anchors: vec![
                        daw_core::WarpAnchor {
                            source_frame: audio.source_offset_frames,
                            tick: 0,
                        },
                        daw_core::WarpAnchor {
                            source_frame: audio.source_offset_frames + advance as u64,
                            tick: duration,
                        },
                    ],
                }
            }
        };
        let (first, last) = (*map.anchors.first()?, *map.anchors.last()?);
        if map
            .validate(first.source_frame, last.source_frame, duration)
            .is_err()
            || map
                .tick_to_source(duration, self.sample_rate)
                .is_none_or(|frame| frame > source_frames)
        {
            self.error = Some("the clip plays past the end of its audio".into());
            return None;
        }
        Some((track, map))
    }

    /// Store an edited map on the clip. Publishes only when it differs from
    /// what is saved, so a no-op is not an undo step.
    fn commit_warp_map(&mut self, track: u64, clip_id: u64, map: daw_core::WarpMap) -> bool {
        let Some(target) = self
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .and_then(|track| track.all_clips().find(|clip| clip.id == clip_id))
        else {
            return false;
        };
        let mut candidate = target.clone();
        let ClipKind::Audio(audio) = &mut candidate.kind else {
            return false;
        };
        let Some(warp) = audio.warp.as_mut() else {
            return false;
        };
        if warp.map.as_ref() == Some(&map) {
            return false;
        }
        warp.map = Some(map);
        let ClipKind::Audio(audio) = &candidate.kind else {
            unreachable!();
        };
        let source_frames = self
            .media
            .get(&audio.source)
            .map_or(0, |media| media.frames());
        let validation = self
            .arrangement_audio_placement(&candidate, audio)
            .and_then(|placement| {
                compile_warp_map(
                    audio.warp.as_ref().expect("candidate has warp settings"),
                    &candidate,
                    placement,
                    source_frames,
                    &self.project,
                    self.sample_rate,
                )
            });
        if let Err(error) = validation {
            self.error = Some(error);
            return false;
        }
        let target = self
            .project
            .track_mut(track)
            .and_then(|track| track.all_clips_mut().find(|clip| clip.id == clip_id))
            .expect("validated clip still exists");
        target.kind = candidate.kind;
        self.dirty = true;
        self.restart_for_edit();
        true
    }

    /// Run one marker edit. `edit` returns whether it changed the map.
    fn edit_warp_map(
        &mut self,
        clip_id: u64,
        edit: impl FnOnce(&mut daw_core::WarpMap) -> Result<bool, daw_core::WarpEditError>,
    ) -> bool {
        let Some((track, mut map)) = self.warp_map_for_edit(clip_id) else {
            return false;
        };
        match edit(&mut map) {
            Ok(true) => self.commit_warp_map(track, clip_id, map),
            Ok(false) => false,
            Err(error) => {
                self.error = Some(error.to_string());
                false
            }
        }
    }

    /// Double-click: add a marker under clip-local `tick`.
    fn warp_add_marker_at_tick(&mut self, clip_id: u64, tick: i64) -> Option<u64> {
        let mut added = None;
        self.edit_warp_map(clip_id, |map| {
            let index = map.insert_marker_at_tick(tick)?;
            added = Some(map.anchors[index].source_frame);
            Ok(true)
        })
        .then_some(added)
        .flatten()
    }

    /// Drag release: move the marker keyed by `source_frame` to `tick`.
    fn warp_move_marker(&mut self, clip_id: u64, source_frame: u64, tick: i64) -> bool {
        self.edit_warp_map(clip_id, |map| {
            let before = map.source_to_tick(source_frame, map.sample_rate);
            let applied = map.move_marker(source_frame, tick)?;
            Ok(before != Some(applied))
        })
    }

    /// Right-click: delete the interior marker keyed by `source_frame`.
    fn warp_delete_marker(&mut self, clip_id: u64, source_frame: u64) -> bool {
        self.edit_warp_map(clip_id, |map| map.delete_marker(source_frame).map(|_| true))
    }

    /// Apply: add the proposed beats that are missing, as one edit.
    pub(super) fn warp_apply_beats(&mut self, clip_id: u64, source_frames: &[u64]) -> bool {
        self.edit_warp_map(clip_id, |map| {
            map.insert_missing_markers(source_frames)
                .map(|added| added > 0)
        })
    }

    /// "Warp from here (straight)".
    pub(super) fn warp_straighten_from(&mut self, clip_id: u64, source_frame: u64) -> bool {
        self.edit_warp_map(clip_id, |map| {
            map.straighten_from(source_frame).map(|removed| removed > 0)
        })
    }

    /// "Set 1.1.1 here": the chosen marker becomes the clip's first frame, so
    /// it is the clip's local bar 1 beat 1. The audio stays where it is on
    /// the timeline; tempo and other clips are untouched.
    pub(super) fn warp_set_downbeat(&mut self, clip_id: u64, source_frame: u64) -> bool {
        let Some((track, map)) = self.warp_map_for_edit(clip_id) else {
            return false;
        };
        let Some(tick) = map.source_to_tick(source_frame, map.sample_rate) else {
            self.error = Some(daw_core::WarpEditError::OutOfRange.to_string());
            return false;
        };
        let duration = map.anchors.last().map_or(0, |anchor| anchor.tick);
        if tick <= 0 || tick >= duration {
            return false;
        }
        let start_of = |studio: &Studio| {
            studio
                .project
                .tracks
                .iter()
                .flat_map(|track| track.all_clips())
                .find(|clip| clip.id == clip_id)
                .map(|clip| clip.start)
        };
        let before = start_of(self);
        // The trim works on the saved map, so a map that was only implied by
        // follow tempo is stored first. Both land in the same undo step.
        if self.warp_saved_map(clip_id).as_ref() != Some(&map)
            && !self.commit_warp_map(track, clip_id, map)
        {
            return false;
        }
        self.apply_clip_trim(clip_id, ClipTrimEdge::Left, tick);
        let moved = start_of(self) != before;
        if moved {
            self.dirty = true;
            self.restart_for_edit();
        }
        moved
    }

    /// Announce the tempo of the last imported file once it is known.
    /// Returns true while the analysis is still running.
    pub(super) fn poll_import_tempo(&mut self) -> bool {
        let Some(path) = self.import_tempo_notice.clone() else {
            return false;
        };
        let Some(asset) = self.media.get(&path).map(|media| Arc::clone(&media.asset)) else {
            self.import_tempo_notice = None;
            return false;
        };
        if !matches!(asset.as_ref(), AudioAsset::Resident(_)) {
            self.import_tempo_notice = None;
            return false;
        }
        let Some(estimate) = self.tempo_analyses.request(&asset, self.sample_rate) else {
            return true;
        };
        self.import_tempo_notice = None;
        if let Some(estimate) = estimate {
            self.status = format!(
                "imported audio measures {:.1} bpm, {:.0}% sure · nothing was changed",
                estimate.bpm,
                estimate.confidence * 100.0
            );
        }
        false
    }

    /// Detected tempo for the clip's trimmed range in the project meter, and
    /// its beats as source frames in the map's sample rate. `None` while the
    /// analysis runs or when the source has no clear tempo.
    pub(super) fn warp_beat_proposals(
        &mut self,
        clip_id: u64,
    ) -> Option<(daw_engine::tempo::TempoEstimate, Vec<u64>)> {
        let clip = self
            .project
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .find(|clip| clip.id == clip_id)?;
        let ClipKind::Audio(audio) = &clip.kind else {
            return None;
        };
        let asset = Arc::clone(&self.media.get(&audio.source)?.asset);
        let source_frames = asset.frame_count();
        let saved = audio.warp.as_ref().and_then(|warp| warp.map.clone());
        let offset = audio.source_offset_frames;
        let estimate = self.tempo_analyses.request(&asset, self.sample_rate)??;
        // The trimmed range in analysis-rate frames. Without a map the clip
        // plays from its offset to the end of the file.
        let (map_rate, start, end) = match &saved {
            Some(map) => (
                map.sample_rate,
                map.anchors.first()?.source_frame,
                map.anchors.last()?.source_frame,
            ),
            None => (self.sample_rate, offset, source_frames),
        };
        let to_analysis = |frame| daw_engine::tempo::frame_at_rate(frame, map_rate, estimate.rate);
        let (start, end) = (to_analysis(start), to_analysis(end).min(source_frames));
        let signature = self.project.time_signature;
        let beats_per_bar =
            f64::from(signature.numerator) * 4.0 / f64::from(signature.denominator.max(1));
        let looped = estimate.for_loop(start, end, beats_per_bar);
        let beats = looped.beat_frames_at_rate(start, end, map_rate);
        Some((looped, beats))
    }

    fn warp_frame_span(&self, geometry: WarpEditorGeometry, tick: i64) -> u64 {
        self.tick_to_frame(geometry.clip_start_tick.saturating_add(tick))
            .saturating_sub(self.tick_to_frame(geometry.clip_start_tick))
    }

    /// Screen x of clip-local `tick`.
    pub(super) fn warp_x_at_tick(&self, geometry: WarpEditorGeometry, tick: i64) -> f32 {
        geometry.left
            + (self.warp_frame_span(geometry, tick) as f64 / geometry.frames_per_pixel) as f32
    }

    /// Clip-local tick under screen x, before snapping.
    fn warp_tick_at_x(&self, geometry: WarpEditorGeometry, x: f32) -> i64 {
        let local = (f64::from(x - geometry.left) * geometry.frames_per_pixel).max(0.0);
        let frame = self
            .tick_to_frame(geometry.clip_start_tick)
            .saturating_add(local.round() as u64);
        let tick = self
            .project
            .tempo_map
            .tick_at_frame(frame, self.sample_rate)
            .unwrap_or(geometry.clip_start_tick)
            - geometry.clip_start_tick;
        tick.clamp(0, geometry.duration_ticks.max(0))
    }

    /// Clip-local tick under screen x, snapped on the project grid when snap
    /// is on. The grid is the project's, so the snap is in project time.
    fn warp_snapped_tick_at_x(&self, geometry: WarpEditorGeometry, x: f32) -> i64 {
        let project_tick = geometry.clip_start_tick + self.warp_tick_at_x(geometry, x);
        snap_timeline_tick(
            self.project.time_signature,
            &self.project.meter_changes,
            self.effective_arrange_grid(),
            self.snap,
            project_tick,
        ) - geometry.clip_start_tick
    }

    /// The interior marker whose line is nearest to screen x, if within reach.
    fn warp_marker_near(
        &self,
        geometry: WarpEditorGeometry,
        map: &daw_core::WarpMap,
        x: f32,
    ) -> Option<daw_core::WarpAnchor> {
        let interior = map.anchors.get(1..map.anchors.len().saturating_sub(1))?;
        interior
            .iter()
            .map(|anchor| {
                (
                    *anchor,
                    (self.warp_x_at_tick(geometry, anchor.tick) - x).abs(),
                )
            })
            .filter(|(_, distance)| *distance <= WARP_MARKER_GRAB_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(anchor, _)| anchor)
    }

    fn warp_saved_map(&self, clip_id: u64) -> Option<daw_core::WarpMap> {
        self.project
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .find(|clip| clip.id == clip_id)
            .and_then(|clip| match &clip.kind {
                ClipKind::Audio(audio) => audio.warp.as_ref()?.map.clone(),
                ClipKind::Midi(_) => None,
            })
    }

    /// The map as the editor should draw it: the saved map with a marker that
    /// is being dragged shown where it would land.
    pub(super) fn warp_preview_map(
        &self,
        clip_id: u64,
        map: &daw_core::WarpMap,
    ) -> daw_core::WarpMap {
        let mut preview = map.clone();
        if let Some(drag) = self.warp_marker_drag
            && drag.clip == clip_id
        {
            let _ = preview.move_marker(drag.source_frame, drag.tick);
        }
        preview
    }

    /// Apply one pointer event on the open clip's waveform. Returns whether
    /// the project changed.
    pub(super) fn warp_pointer(
        &mut self,
        clip_id: u64,
        geometry: WarpEditorGeometry,
        event: WarpPointer,
    ) -> bool {
        let saved = self.warp_saved_map(clip_id);
        let near = |studio: &Studio, x: f32| {
            saved
                .as_ref()
                .and_then(|map| studio.warp_marker_near(geometry, map, x))
        };
        match event {
            WarpPointer::Click(x) => {
                self.warp_marker_selected =
                    near(self, x).map(|anchor| (clip_id, anchor.source_frame));
                false
            }
            WarpPointer::DoubleClick(x) => {
                if near(self, x).is_some() {
                    return false;
                }
                let tick = self.warp_tick_at_x(geometry, x);
                let Some(source_frame) = self.warp_add_marker_at_tick(clip_id, tick) else {
                    return false;
                };
                self.warp_marker_selected = Some((clip_id, source_frame));
                true
            }
            WarpPointer::SecondaryClick(x) => {
                let Some(anchor) = near(self, x) else {
                    return false;
                };
                self.warp_marker_drag = None;
                if self.warp_marker_selected == Some((clip_id, anchor.source_frame)) {
                    self.warp_marker_selected = None;
                }
                self.warp_delete_marker(clip_id, anchor.source_frame)
            }
            WarpPointer::DragStart(x) => {
                self.warp_marker_drag = near(self, x).map(|anchor| WarpMarkerDrag {
                    clip: clip_id,
                    source_frame: anchor.source_frame,
                    tick: anchor.tick,
                });
                if let Some(drag) = self.warp_marker_drag {
                    self.warp_marker_selected = Some((clip_id, drag.source_frame));
                }
                false
            }
            WarpPointer::DragMove(x) => {
                let (Some(mut drag), Some(map)) = (self.warp_marker_drag, saved.as_ref()) else {
                    return false;
                };
                if drag.clip != clip_id {
                    return false;
                }
                // Snap in project time, then let the map clamp the result
                // strictly inside the neighbouring markers.
                let mut preview = map.clone();
                if let Ok(tick) =
                    preview.move_marker(drag.source_frame, self.warp_snapped_tick_at_x(geometry, x))
                {
                    drag.tick = tick;
                    self.warp_marker_drag = Some(drag);
                }
                false
            }
            WarpPointer::DragEnd => {
                let Some(drag) = self.warp_marker_drag.take() else {
                    return false;
                };
                drag.clip == clip_id && self.warp_move_marker(clip_id, drag.source_frame, drag.tick)
            }
            WarpPointer::DragCancel => {
                self.warp_marker_drag = None;
                false
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_warp_marker_tests.rs"]
mod warp_marker_tests;
