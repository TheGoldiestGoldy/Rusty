// SPDX-License-Identifier: GPL-3.0-or-later
// Warp marker editing and loop tempo proposals for the audio clip editor.
//
// Every command edits the clip's saved 240 map through `daw_core::warp_edit`
// and publishes once, so each is one undo step. Tempo analysis runs on a
// worker thread and only ever proposes: nothing changes a clip until the
// user applies it.

type TempoAnalysisKey = (daw_engine::media::AssetId, u32);

/// Loop tempo of prepared sources, analysed once per asset and sample rate.
struct TempoAnalyses {
    done: HashMap<TempoAnalysisKey, Option<Arc<daw_engine::tempo::TempoEstimate>>>,
    /// Generation of the analysis in flight for each key. A result that
    /// arrives with another generation was superseded and is dropped.
    pending: HashMap<TempoAnalysisKey, u64>,
    next_generation: u64,
    sender: std::sync::mpsc::Sender<(
        TempoAnalysisKey,
        u64,
        Option<daw_engine::tempo::TempoEstimate>,
    )>,
    receiver: std::sync::mpsc::Receiver<(
        TempoAnalysisKey,
        u64,
        Option<daw_engine::tempo::TempoEstimate>,
    )>,
}

impl TempoAnalyses {
    /// Frames handed to the flux stage at a time.
    const CHUNK_FRAMES: usize = 65_536;

    fn new() -> Self {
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
    fn poll(&mut self) {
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
    fn request(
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
    fn forget(&mut self, asset: daw_engine::media::AssetId) {
        self.done.retain(|key, _| key.0 != asset);
        self.pending.retain(|key, _| key.0 != asset);
    }

    #[cfg(test)]
    fn wait(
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
struct WarpMarkerDrag {
    clip: u64,
    source_frame: u64,
    /// Clip-local tick the marker would land on if released now.
    tick: i64,
}

/// Where the waveform of the open clip sits on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WarpEditorGeometry {
    /// Screen x of the clip's first frame (moves with the scroll offset).
    left: f32,
    /// Output frames per pixel (changes with the zoom).
    frames_per_pixel: f64,
    clip_start_tick: i64,
    duration_ticks: i64,
}

/// Pointer input on the waveform, already reduced to what the editor does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum WarpPointer {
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
        let source_frames = self.media.get(&audio.source).map_or(0, |media| media.frames());
        let validation = self.arrangement_audio_placement(&candidate, audio).and_then(|placement| {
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
    fn warp_apply_beats(&mut self, clip_id: u64, source_frames: &[u64]) -> bool {
        self.edit_warp_map(clip_id, |map| {
            map.insert_missing_markers(source_frames)
                .map(|added| added > 0)
        })
    }

    /// "Warp from here (straight)".
    fn warp_straighten_from(&mut self, clip_id: u64, source_frame: u64) -> bool {
        self.edit_warp_map(clip_id, |map| {
            map.straighten_from(source_frame).map(|removed| removed > 0)
        })
    }

    /// "Set 1.1.1 here": the chosen marker becomes the clip's first frame, so
    /// it is the clip's local bar 1 beat 1. The audio stays where it is on
    /// the timeline; tempo and other clips are untouched.
    fn warp_set_downbeat(&mut self, clip_id: u64, source_frame: u64) -> bool {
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
    fn poll_import_tempo(&mut self) -> bool {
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
    fn warp_beat_proposals(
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
    fn warp_x_at_tick(&self, geometry: WarpEditorGeometry, tick: i64) -> f32 {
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
    fn warp_preview_map(&self, clip_id: u64, map: &daw_core::WarpMap) -> daw_core::WarpMap {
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
    fn warp_pointer(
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
mod warp_marker_tests {
    use super::*;

    const RATE: u32 = 48_000;
    /// Two bars of 4/4 at 90 BPM.
    const SOURCE_FRAMES: u64 = 256_000;
    const BEAT_FRAMES: u64 = 32_000;
    /// The beat this brief moves, and its distinct level.
    const MOVED_BEAT: u64 = 2;
    const MOVED_LEVEL: f32 = 0.9;
    const OTHER_LEVEL: f32 = 0.5;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusty-warp-markers-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Eight clicks at 90 BPM from frame 0, 48 kHz float mono. The click on
    /// beat `MOVED_BEAT` (source frame 64,000) is louder than the others.
    fn write_click_loop(path: &Path) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..SOURCE_FRAMES {
            let phase = i % BEAT_FRAMES;
            let level = if i / BEAT_FRAMES == MOVED_BEAT {
                MOVED_LEVEL
            } else {
                OTHER_LEVEL
            };
            let click = if phase < 48 {
                level * (1.0 - phase as f32 / 64.0)
            } else {
                0.0
            };
            writer.write_sample(click).unwrap();
        }
        writer.finalize().unwrap();
    }

    /// A 120 BPM project with one Tonal clip of the click loop following
    /// tempo from 90 BPM: 256,000 source frames over 7,680 ticks.
    fn studio_with_loop(wav: &Path, clip_start: i64) -> (Studio, u64, u64) {
        write_click_loop(wav);
        let mut studio = Studio::with_sample_rate(RATE);
        studio.view = View::Arrangement;
        studio
            .project
            .tracks
            .retain(|track| track.kind != TrackKind::Midi);
        studio.decode_cached(wav).unwrap();
        let mut audio = daw_core::AudioClip::new(wav.to_path_buf());
        audio.warp = Some(daw_core::WarpSettings {
            mode: daw_core::WarpMode::Tonal,
            follow_tempo: true,
            source_bpm: Some(90.0),
            stretch_ratio: Some(1.0),
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: None,
            engine_rev: daw_core::WARP_ENGINE_REV,
        });
        let mut track = Track::new(91, "LOOP", TrackKind::Audio);
        track.clips.push(Clip {
            id: 700,
            start: MusicalTime::from_ticks(clip_start),
            duration: MusicalTime::from_ticks(PPQ * 8),
            kind: ClipKind::Audio(audio),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        studio.next_id = 1_000;
        studio.selected_clip = Some(700);
        studio.arrangement_selection = vec![700];
        observe(&mut studio);
        (studio, 91, 700)
    }

    /// What the app does once per frame: record the project as an undo step
    /// if it changed.
    fn observe(studio: &mut Studio) {
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
    }

    fn ticks(studio: &Studio, clip: u64) -> Vec<(u64, i64)> {
        studio
            .warp_saved_map(clip)
            .map(|map| {
                map.anchors
                    .iter()
                    .map(|anchor| (anchor.source_frame, anchor.tick))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn clip_of(studio: &Studio, clip: u64) -> Clip {
        studio
            .project
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .find(|c| c.id == clip)
            .unwrap()
            .clone()
    }

    /// A geometry that is neither unzoomed nor unscrolled: 37.5 output
    /// frames per pixel with the clip's first frame 1,234.5 px off screen.
    fn zoomed(clip_start: i64) -> WarpEditorGeometry {
        WarpEditorGeometry {
            left: -1_234.5,
            frames_per_pixel: 37.5,
            clip_start_tick: clip_start,
            duration_ticks: PPQ * 8,
        }
    }

    #[test]
    fn marker_commands_leave_session_slots_unchanged() {
        let dir = temp_dir("session-slot");
        let (mut studio, track, clip) = studio_with_loop(&dir.join("loop.wav"), 0);
        let target = studio.project.track_mut(track).unwrap();
        let audio = target.clips.pop().unwrap();
        target.session_slots.insert(0, audio.clone());

        assert_eq!(studio.warp_add_marker_at_tick(clip, 1_920), None);
        assert!(studio.error.as_deref().unwrap().contains("arrangement"));
        assert_eq!(clip_of(&studio, clip), audio);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn each_marker_command_is_one_undo_step_and_a_no_op_is_none() {
        let dir = temp_dir("undo");
        let (mut studio, _, clip) = studio_with_loop(&dir.join("loop.wav"), 0);
        let start = studio.history.revision();
        let step = |studio: &mut Studio, expect: u64, what: &str| {
            observe(studio);
            assert_eq!(studio.history.revision(), start + expect, "{what}");
        };

        // Add on the current interpolation: one step, timing unchanged.
        assert_eq!(studio.warp_add_marker_at_tick(clip, 1_920), Some(64_000));
        step(&mut studio, 1, "add");
        assert_eq!(studio.warp_add_marker_at_tick(clip, 3_840), Some(128_000));
        step(&mut studio, 2, "second add");
        assert_eq!(
            ticks(&studio, clip),
            [(0, 0), (64_000, 1_920), (128_000, 3_840), (256_000, 7_680)]
        );

        // No-ops and refusals: no step.
        assert_eq!(
            studio.warp_add_marker_at_tick(clip, 1_920),
            None,
            "duplicate"
        );
        assert!(!studio.warp_move_marker(clip, 64_000, 1_920), "same place");
        assert!(!studio.warp_move_marker(clip, 0, 500), "endpoint");
        assert!(!studio.warp_delete_marker(clip, 256_000), "endpoint");
        assert!(!studio.warp_delete_marker(clip, 999), "no such marker");
        assert!(!studio.warp_apply_beats(clip, &[0, 64_000, 128_000, 256_000]));
        assert!(!studio.warp_set_downbeat(clip, 0), "already the downbeat");
        studio.error = None;
        step(&mut studio, 2, "no-ops");

        // A legal move adds one step. A move whose clamped position would
        // exceed the renderable speed leaves both the map and history intact.
        assert!(studio.warp_move_marker(clip, 64_000, 2_880));
        step(&mut studio, 3, "move");
        let before = ticks(&studio, clip);
        for tick in [0, 9_999] {
            assert!(!studio.warp_move_marker(clip, 64_000, tick));
            assert!(studio.error.as_deref().unwrap().contains("supported range"));
            assert_eq!(ticks(&studio, clip), before);
            step(&mut studio, 3, "unrenderable drag");
        }
        studio.history_step(false);
        assert_eq!(ticks(&studio, clip)[1], (64_000, 1_920), "undo the move");
        studio.history_step(true);
        assert_eq!(ticks(&studio, clip)[1], (64_000, 2_880), "redo the move");
        let moved = studio.history.revision();

        // Apply adds only what is missing, as one step.
        let beats: Vec<u64> = (0..8).map(|beat| beat * BEAT_FRAMES).collect();
        assert!(studio.warp_apply_beats(clip, &beats));
        observe(&mut studio);
        assert_eq!(studio.history.revision(), moved + 1, "apply");
        assert_eq!(ticks(&studio, clip).len(), 9);
        assert_eq!(
            ticks(&studio, clip)[2],
            (64_000, 2_880),
            "existing anchor kept"
        );

        // Straighten: the prefix and the end stay, one step.
        let before = ticks(&studio, clip);
        assert!(studio.warp_straighten_from(clip, 96_000));
        observe(&mut studio);
        assert_eq!(studio.history.revision(), moved + 2, "straighten");
        let after = ticks(&studio, clip);
        assert_eq!(after[..4], before[..4]);
        assert_eq!(after.len(), 5);
        assert_eq!(after[4], (256_000, 7_680));
        assert!(
            !studio.warp_straighten_from(clip, 96_000),
            "already straight"
        );

        // Delete: the neighbours reconnect, one step, and undo restores it.
        assert!(studio.warp_delete_marker(clip, 96_000));
        observe(&mut studio);
        assert_eq!(studio.history.revision(), moved + 3, "delete");
        assert_eq!(ticks(&studio, clip).len(), 4);
        studio.history_step(false);
        assert_eq!(ticks(&studio, clip), after);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn set_downbeat_makes_the_chosen_marker_local_zero_in_one_step() {
        let dir = temp_dir("downbeat");
        // The clip starts at bar 2 beat 2 of the project.
        let clip_start = 5 * PPQ;
        let (mut studio, track, clip) = studio_with_loop(&dir.join("loop.wav"), clip_start);
        let other = {
            let mut other = clip_of(&studio, clip);
            other.id = 701;
            other.start = MusicalTime::from_ticks(40 * PPQ);
            studio
                .project
                .track_mut(track)
                .unwrap()
                .clips
                .push(other.clone());
            other
        };
        observe(&mut studio);
        let tempo = studio.project.tempo_map.clone();
        studio.warp_add_marker_at_tick(clip, 1_920).unwrap();
        studio.warp_add_marker_at_tick(clip, 3_840).unwrap();
        observe(&mut studio);
        let revision = studio.history.revision();

        assert!(studio.warp_set_downbeat(clip, 64_000));
        observe(&mut studio);
        assert_eq!(studio.history.revision(), revision + 1, "one undo step");
        let edited = clip_of(&studio, clip);
        let ClipKind::Audio(audio) = &edited.kind else {
            panic!()
        };
        // The chosen frame is the clip's first frame, at local tick zero, and
        // it still sounds at the same place on the timeline.
        assert_eq!(audio.source_offset_frames, 64_000);
        assert_eq!(edited.start.ticks(), clip_start + 1_920);
        assert_eq!(edited.duration.ticks(), 7_680 - 1_920);
        assert_eq!(
            ticks(&studio, clip),
            [(64_000, 0), (128_000, 1_920), (256_000, 5_760)]
        );
        assert_eq!(
            studio.project.tempo_map, tempo,
            "project tempo is untouched"
        );
        assert_eq!(clip_of(&studio, 701), other, "other clips are untouched");

        studio.history_step(false);
        assert_eq!(clip_of(&studio, clip).start.ticks(), clip_start);
        assert_eq!(ticks(&studio, clip).len(), 4);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn editor_pointer_edits_markers_at_a_zoomed_scrolled_view_with_snap_on_and_off() {
        let dir = temp_dir("pointer");
        let clip_start = 5 * PPQ;
        let (mut studio, _, clip) = studio_with_loop(&dir.join("loop.wav"), clip_start);
        let geometry = zoomed(clip_start);
        // 120 BPM at 48 kHz: 24,000 output frames per beat, 640 px here.
        let x_of_beat = |beat: f32| geometry.left + beat * 24_000.0 / 37.5;
        assert_eq!(studio.warp_x_at_tick(geometry, 1_920), x_of_beat(2.0));
        assert_eq!(studio.warp_tick_at_x(geometry, x_of_beat(2.0)), 1_920);
        let start = studio.history.revision();

        // Double-click adds at the displayed source position.
        assert!(studio.warp_pointer(clip, geometry, WarpPointer::DoubleClick(x_of_beat(2.0))));
        assert!(studio.warp_pointer(clip, geometry, WarpPointer::DoubleClick(x_of_beat(4.0))));
        assert_eq!(
            ticks(&studio, clip),
            [(0, 0), (64_000, 1_920), (128_000, 3_840), (256_000, 7_680)]
        );
        assert_eq!(studio.warp_marker_selected, Some((clip, 128_000)));
        // A second double-click on a marker adds nothing.
        assert!(!studio.warp_pointer(
            clip,
            geometry,
            WarpPointer::DoubleClick(x_of_beat(2.0) + 3.0)
        ));
        observe(&mut studio);
        let added = studio.history.revision();
        assert_eq!(
            added,
            start + 1,
            "both adds landed before the frame was observed"
        );

        // Snap on: a drag released near beat 3 lands exactly on it. The drag
        // previews locally and publishes once, on release.
        studio.snap = true;
        assert!(!studio.warp_pointer(clip, geometry, WarpPointer::DragStart(x_of_beat(2.0) - 4.0)));
        for x in [x_of_beat(2.3), x_of_beat(2.7), x_of_beat(3.0) + 9.0] {
            assert!(!studio.warp_pointer(clip, geometry, WarpPointer::DragMove(x)));
            observe(&mut studio);
            assert_eq!(
                studio.history.revision(),
                added,
                "a drag in flight is not an edit"
            );
            assert_eq!(ticks(&studio, clip)[1], (64_000, 1_920));
        }
        let drag = studio.warp_marker_drag.unwrap();
        assert_eq!((drag.source_frame, drag.tick), (64_000, 2_880));
        let saved = studio.warp_saved_map(clip).unwrap();
        assert_eq!(
            studio.warp_preview_map(clip, &saved).anchors[1].tick,
            2_880,
            "the editor draws the marker where it would land"
        );
        assert!(studio.warp_pointer(clip, geometry, WarpPointer::DragEnd));
        observe(&mut studio);
        assert_eq!(
            studio.history.revision(),
            added + 1,
            "one step for the whole drag"
        );
        assert_eq!(ticks(&studio, clip)[1], (64_000, 2_880));
        assert_eq!(studio.warp_marker_drag, None);

        // Snap off: the marker lands under the pointer, off the grid.
        studio.snap = false;
        let free_x = x_of_beat(2.0) + 100.0;
        let free_tick = studio.warp_tick_at_x(geometry, free_x);
        assert_eq!(free_tick, 1_920 + 150);
        studio.warp_pointer(clip, geometry, WarpPointer::DragStart(x_of_beat(3.0)));
        studio.warp_pointer(clip, geometry, WarpPointer::DragMove(free_x));
        assert!(studio.warp_pointer(clip, geometry, WarpPointer::DragEnd));
        assert_eq!(ticks(&studio, clip)[1], (64_000, free_tick));
        observe(&mut studio);

        // A drag across the neighbour clamps one tick inside it.
        studio.warp_pointer(clip, geometry, WarpPointer::DragStart(free_x));
        studio.warp_pointer(clip, geometry, WarpPointer::DragMove(x_of_beat(6.0)));
        assert_eq!(studio.warp_marker_drag.unwrap().tick, 3_839);
        // Escape cancels: nothing changes and there is no step.
        let before = studio.history.revision();
        assert!(!studio.warp_pointer(clip, geometry, WarpPointer::DragCancel));
        assert!(!studio.warp_pointer(clip, geometry, WarpPointer::DragEnd));
        observe(&mut studio);
        assert_eq!(studio.history.revision(), before);
        assert_eq!(ticks(&studio, clip)[1], (64_000, free_tick));

        // A drag that starts on the waveform, not on a marker, moves nothing.
        studio.warp_pointer(clip, geometry, WarpPointer::DragStart(x_of_beat(5.5)));
        studio.warp_pointer(clip, geometry, WarpPointer::DragMove(x_of_beat(1.0)));
        assert!(!studio.warp_pointer(clip, geometry, WarpPointer::DragEnd));

        // Right-click deletes an interior marker; elsewhere it does nothing.
        assert!(!studio.warp_pointer(clip, geometry, WarpPointer::SecondaryClick(x_of_beat(6.5))));
        assert!(!studio.warp_pointer(clip, geometry, WarpPointer::SecondaryClick(geometry.left)));
        assert!(studio.warp_pointer(
            clip,
            geometry,
            WarpPointer::SecondaryClick(x_of_beat(4.0) - 2.0)
        ));
        assert_eq!(
            ticks(&studio, clip),
            [(0, 0), (64_000, free_tick), (256_000, 7_680)]
        );
        observe(&mut studio);
        assert_eq!(studio.history.revision(), before + 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unsupported_modes_and_unknown_clips_refuse_marker_edits() {
        let dir = temp_dir("guards");
        let (mut studio, track, clip) = studio_with_loop(&dir.join("loop.wav"), 0);
        let before = studio.project.clone();
        let set_mode = |studio: &mut Studio, mode| {
            let target = studio.project.track_mut(track).unwrap();
            let ClipKind::Audio(audio) = &mut target.clips[0].kind else {
                panic!()
            };
            audio.warp.as_mut().unwrap().mode = mode;
        };
        for mode in [daw_core::WarpMode::Off, daw_core::WarpMode::Repitch] {
            set_mode(&mut studio, mode);
            assert_eq!(
                studio.warp_add_marker_at_tick(clip, 1_920),
                None,
                "{mode:?}"
            );
            assert!(studio.error.take().is_some());
            assert!(ticks(&studio, clip).is_empty(), "{mode:?} stored no map");
        }
        set_mode(&mut studio, daw_core::WarpMode::Tonal);
        assert_eq!(studio.project, before);
        // A MIDI clip id or an unknown id is ignored.
        assert_eq!(studio.warp_add_marker_at_tick(4_242, 1_920), None);
        assert_eq!(studio.project, before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn warp_edit_retains_source_media() {
        let dir = temp_dir("media");
        let wav = dir.join("loop.wav");
        let (mut studio, _, clip) = studio_with_loop(&wav, 0);
        let bytes = fs::read(&wav).unwrap();
        let source = match &clip_of(&studio, clip).kind {
            ClipKind::Audio(audio) => audio.source.clone(),
            ClipKind::Midi(_) => panic!(),
        };

        studio.warp_add_marker_at_tick(clip, 1_920).unwrap();
        studio.warp_add_marker_at_tick(clip, 3_840).unwrap();
        assert!(studio.warp_move_marker(clip, 64_000, 2_880));
        assert!(studio.warp_apply_beats(clip, &[160_000, 192_000]));
        assert!(studio.warp_straighten_from(clip, 128_000));
        observe(&mut studio);
        let edited = clip_of(&studio, clip);

        // The file on disk is untouched and the clip still points at it.
        assert_eq!(fs::read(&wav).unwrap(), bytes, "the source file changed");
        let ClipKind::Audio(audio) = &edited.kind else {
            panic!()
        };
        assert_eq!(audio.source, source);
        assert_eq!(audio.source_offset_frames, 0);
        assert!(!audio.warped);

        // Saved and reopened, the edit and the reference survive, and the
        // reopened project still decodes the same file.
        let json = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&json).unwrap().project;
        let reopened_clip = reopened
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .find(|c| c.id == clip)
            .unwrap();
        assert_eq!(reopened_clip, &edited);
        assert_eq!(
            ticks(&studio, clip),
            [(0, 0), (64_000, 2_880), (128_000, 3_840), (256_000, 7_680)]
        );
        let mut again = Studio::with_sample_rate(RATE);
        again.project = reopened;
        again.decode_cached(&source).unwrap();
        assert_eq!(again.media.get(&source).unwrap().frames(), SOURCE_FRAMES);
        assert_eq!(fs::read(&wav).unwrap(), bytes);

        // Undo back to the unmapped clip leaves the file alone as well.
        for _ in 0..8 {
            studio.history_step(false);
        }
        assert!(ticks(&studio, clip).is_empty());
        assert_eq!(fs::read(&wav).unwrap(), bytes);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn detected_beats_are_proposals_until_applied_and_stale_results_are_dropped() {
        let dir = temp_dir("tempo");
        let wav = dir.join("loop.wav");
        let (mut studio, _, clip) = studio_with_loop(&wav, 0);
        let asset = Arc::clone(&studio.media.get(&wav).unwrap().asset);
        let before = studio.project.clone();
        let revision = studio.history.revision();

        let estimate = studio
            .tempo_analyses
            .wait(&asset, RATE)
            .expect("a clean 90 BPM loop has a tempo");
        assert!(
            (estimate.bpm - 90.0).abs() <= 1.0,
            "measured {}",
            estimate.bpm
        );
        let (looped, beats) = studio.warp_beat_proposals(clip).unwrap();
        assert_eq!(looped.whole_bars, Some(2), "two whole bars of 4/4");
        assert_eq!(looped.bpm, 90.0);
        assert_eq!(
            beats,
            (0..8).map(|beat| beat * BEAT_FRAMES).collect::<Vec<u64>>()
        );
        println!(
            "TEMPO measured={:.3} looped={:.3} confidence={:.3} score={:.3} half={:?} double={:?}",
            estimate.bpm, looped.bpm, looped.confidence, looped.score, looped.half, looped.double
        );

        // Analysis and proposals alone change nothing: no map, no duration
        // change, no undo step.
        observe(&mut studio);
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.revision(), revision);

        // Import and the editor ask the same cache, so they agree.
        let again = studio
            .tempo_analyses
            .request(&asset, RATE)
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&again, &estimate));

        // Apply is the only thing that writes markers, as one step, and it
        // keeps an anchor the user already placed.
        studio.warp_add_marker_at_tick(clip, 1_920).unwrap();
        assert!(studio.warp_move_marker(clip, 64_000, 2_880));
        observe(&mut studio);
        let revision = studio.history.revision();
        assert!(studio.warp_apply_beats(clip, &beats));
        observe(&mut studio);
        assert_eq!(studio.history.revision(), revision + 1);
        let applied = ticks(&studio, clip);
        assert_eq!(applied.len(), 9);
        assert_eq!(applied[2], (64_000, 2_880));
        // Asking again proposes the same beats and changes no markers.
        let (_, beats) = studio.warp_beat_proposals(clip).unwrap();
        assert!(!studio.warp_apply_beats(clip, &beats));
        assert_eq!(ticks(&studio, clip), applied);

        // A file replaced while its analysis is in flight: the late result
        // belongs to the old request and is dropped.
        let mut analyses = TempoAnalyses::new();
        assert!(analyses.request(&asset, RATE).is_none());
        analyses.forget(asset.id());
        std::thread::sleep(Duration::from_millis(400));
        analyses.poll();
        assert!(analyses.done.is_empty(), "a superseded result was kept");
        assert!(analyses.pending.is_empty());
        // The next request starts over and completes normally.
        assert!(analyses.wait(&asset, RATE).is_some());
        let _ = fs::remove_dir_all(dir);
    }

    const OUTPUT_FRAMES: u64 = 192_000;

    /// Offline export of the arrangement, decoded back from the lossless
    /// file: interleaved stereo float.
    fn export(studio: &mut Studio, file: &Path) -> Vec<f32> {
        let schedule = studio.compiled_arrangement_schedule();
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        render_mix_to_wav_compensated(
            compiled.graph,
            &schedule,
            OUTPUT_FRAMES,
            compiled.latency_frames,
            file,
            RATE,
            compiled.runtimes,
        )
        .unwrap();
        hound::WavReader::open(file)
            .unwrap()
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    /// The live playback graph from frame 0 in `block` frame callbacks, with
    /// the time each callback took.
    fn play(studio: &mut Studio, samples: usize, block: usize) -> (Vec<f32>, Vec<Duration>) {
        let schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::with_capacity(samples + block * 2);
        let mut times = Vec::new();
        let mut buffer = vec![0.0_f32; block * 2];
        let period = Duration::from_secs_f64(block as f64 / f64::from(RATE));
        while played.len() < samples {
            let began = std::time::Instant::now();
            engine.process_interleaved(&mut buffer, 2);
            times.push(began.elapsed());
            played.extend_from_slice(&buffer);
            std::thread::sleep(period);
        }
        played.truncate(samples);
        (played, times)
    }

    /// Frame of the loudest left-channel sample in `range`, and its level.
    fn loudest(pcm: &[f32], range: std::ops::Range<usize>) -> (usize, f32) {
        range
            .map(|frame| (frame, pcm[frame * 2].abs()))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    }

    #[test]
    fn moved_marker_moves_the_transient_in_playback_and_export() {
        let dir = temp_dir("moved");
        let (mut studio, _, clip) = studio_with_loop(&dir.join("loop.wav"), 0);
        let frame_at = |studio: &Studio, tick: i64| {
            studio
                .project
                .tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick), RATE)
                .unwrap()
        };
        assert_eq!(frame_at(&studio, 1_920), 48_000);
        assert_eq!(frame_at(&studio, 2_880), 72_000);
        assert_eq!(frame_at(&studio, 3_840), 96_000);
        assert_eq!(frame_at(&studio, 7_680), OUTPUT_FRAMES);

        // The chosen marker and its neighbour, on the unedited timing. The
        // beat between them (source frame 96,000) stays unmarked.
        assert_eq!(studio.warp_add_marker_at_tick(clip, 1_920), Some(64_000));
        assert_eq!(studio.warp_add_marker_at_tick(clip, 3_840), Some(128_000));
        observe(&mut studio);
        let original = ticks(&studio, clip);
        assert_eq!(
            original,
            [(0, 0), (64_000, 1_920), (128_000, 3_840), (256_000, 7_680)]
        );
        let before = export(&mut studio, &dir.join("before.wav"));
        assert_eq!(before.len(), OUTPUT_FRAMES as usize * 2);

        // The louder click identifies source frame 64,000.
        let whole = 0..OUTPUT_FRAMES as usize;
        let (before_frame, before_level) = loudest(&before, whole.clone());
        assert!(
            before_frame.abs_diff(48_000) <= 1_000,
            "before the move the marked transient was at {before_frame}, expected 48000"
        );
        let (before_neighbour, _) = loudest(&before, 93_000..99_000);

        // Move it by dragging in the editor, as the user does.
        let geometry = zoomed(0);
        let x = |tick: i64| studio.warp_x_at_tick(geometry, tick);
        let (from, to) = (x(1_920), x(2_880));
        studio.snap = true;
        studio.warp_pointer(clip, geometry, WarpPointer::DragStart(from));
        studio.warp_pointer(clip, geometry, WarpPointer::DragMove(to + 5.0));
        assert!(studio.warp_pointer(clip, geometry, WarpPointer::DragEnd));
        observe(&mut studio);
        let edited = ticks(&studio, clip);
        assert_eq!(
            edited,
            [(0, 0), (64_000, 2_880), (128_000, 3_840), (256_000, 7_680)]
        );
        let after = export(&mut studio, &dir.join("after.wav"));
        let (after_frame, after_level) = loudest(&after, whole);
        assert!(
            after_frame.abs_diff(72_000) <= 1_000,
            "after the move the marked transient was at {after_frame}, expected 72000"
        );
        let (old_place, old_level) = loudest(&after, 45_000..51_000);
        assert!(
            old_level < after_level * 0.5,
            "the transient is still near 48000: {old_level} at {old_place}, moved peak {after_level}"
        );
        // The neighbour at tick 3,840 and both ends stay where they were.
        let (after_neighbour, neighbour_level) = loudest(&after, 93_000..99_000);
        assert!(after_neighbour.abs_diff(96_000) <= 1_000 && neighbour_level > 0.2);
        assert!(before_neighbour.abs_diff(96_000) <= 1_000);
        assert!(
            loudest(&after, 0..3_000).1 > 0.2,
            "the first click is missing"
        );
        let tail = OUTPUT_FRAMES as usize - 30_000..OUTPUT_FRAMES as usize;
        assert!(loudest(&after, tail).1 > 0.2, "the last click is missing");
        assert!(after.iter().all(|sample| sample.is_finite()));
        println!(
            "WARP_MOVE before_frame={before_frame} before_level={before_level:.3} \
             after_frame={after_frame} after_level={after_level:.3} old_window_level={old_level:.3} \
             neighbour_before={before_neighbour} neighbour_after={after_neighbour}"
        );

        // Playback and export are the same PCM: same float samples, same
        // start, same gain, for every sample of the two bars.
        let (played, _) = play(&mut studio, after.len(), 441);
        let first = after.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(
            first, None,
            "playback and export differ from sample {first:?}"
        );

        // Undo restores the original map and timing; redo brings the edit back.
        studio.history_step(false);
        assert_eq!(ticks(&studio, clip), original);
        let undone = export(&mut studio, &dir.join("undone.wav"));
        assert!(undone == before, "undo did not restore the original audio");
        studio.history_step(true);
        assert_eq!(ticks(&studio, clip), edited);
        let redone = export(&mut studio, &dir.join("redone.wav"));
        assert!(redone == after, "redo did not reproduce the edit");

        // Saved and reopened, the same edit renders the same PCM.
        let json = daw_core::project_to_json(&studio.project, false).unwrap();
        let mut reopened = Studio::with_sample_rate(RATE);
        reopened.view = View::Arrangement;
        reopened.project = daw_core::load_project_bytes(&json).unwrap().project;
        reopened.decode_cached(&dir.join("loop.wav")).unwrap();
        assert_eq!(ticks(&reopened, clip), edited);
        let again = export(&mut reopened, &dir.join("reopened.wav"));
        assert!(again == after, "the reopened project renders differently");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_warped_clips_load_and_refuse_marker_edits() {
        let dir = temp_dir("legacy");
        let (mut studio, track, clip) = studio_with_loop(&dir.join("loop.wav"), 0);
        {
            let target = studio.project.track_mut(track).unwrap();
            let ClipKind::Audio(audio) = &mut target.clips[0].kind else {
                panic!()
            };
            // What projects from before the warp block carry.
            audio.warped = true;
            audio.warp = None;
        }
        let json = daw_core::project_to_json(&studio.project, false).unwrap();
        let loaded = daw_core::load_project_bytes(&json).unwrap().project;
        let loaded_clip = loaded
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .find(|c| c.id == clip)
            .unwrap();
        assert_eq!(loaded_clip, &clip_of(&studio, clip));
        let before = studio.project.clone();
        assert_eq!(studio.warp_add_marker_at_tick(clip, 1_920), None);
        assert!(studio.error.take().is_some());
        let geometry = zoomed(0);
        for event in [
            WarpPointer::DoubleClick(geometry.left + 640.0),
            WarpPointer::DragStart(geometry.left + 640.0),
            WarpPointer::DragMove(geometry.left + 900.0),
            WarpPointer::DragEnd,
            WarpPointer::SecondaryClick(geometry.left + 640.0),
        ] {
            assert!(!studio.warp_pointer(clip, geometry, event));
        }
        studio.error = None;
        assert_eq!(studio.project, before);
        let pcm = export(&mut studio, &dir.join("legacy.wav"));
        assert!(
            pcm.iter().any(|sample| sample.abs() > 0.05),
            "the legacy clip is silent"
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// Callback timing with 16 stretched tracks, each playing the edited
    /// map. Run in a release build:
    /// `cargo test -p daw-ui --release sixteen_stretched_tracks -- --ignored --nocapture`
    #[test]
    #[ignore = "timing measurement; run in a release build"]
    fn sixteen_stretched_tracks_callback_timing() {
        let dir = temp_dir("sixteen");
        let (mut studio, track, clip) = studio_with_loop(&dir.join("loop.wav"), 0);
        studio.warp_add_marker_at_tick(clip, 1_920).unwrap();
        studio.warp_add_marker_at_tick(clip, 3_840).unwrap();
        assert!(studio.warp_move_marker(clip, 64_000, 2_880));
        let template = studio.project.track_mut(track).unwrap().clone();
        for index in 1..16_u64 {
            let mut copy = template.clone();
            copy.id = 9_100 + index;
            copy.name = format!("LOOP {index}");
            copy.clips[0].id = 7_000 + index;
            studio.project.tracks.push(copy);
        }
        const BLOCK: usize = 256;
        let (played, mut times) = play(&mut studio, OUTPUT_FRAMES as usize * 2, BLOCK);
        assert!(
            played.iter().any(|sample| sample.abs() > 0.05),
            "the tracks are silent"
        );
        times.sort();
        let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        let budget = Duration::from_secs_f64(BLOCK as f64 / f64::from(RATE));
        let misses = times.iter().filter(|time| **time > budget).count();
        println!(
            "WARP_16_TRACKS rate={RATE} block={BLOCK} callbacks={} budget_us={} p50_us={} p99_us={} max_us={} misses={misses}",
            times.len(),
            budget.as_micros(),
            at(0.5).as_micros(),
            at(0.99).as_micros(),
            times.last().unwrap().as_micros()
        );
        let _ = fs::remove_dir_all(dir);
    }
}
