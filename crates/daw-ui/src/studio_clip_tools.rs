// SPDX-License-Identifier: GPL-3.0-or-later
// Audio clip tools: reverse, varispeed repitch, slice to Drum Rack.
//
// All three are non-destructive: reverse and repitch are two fields of the
// clip that the engine reads at playback and export (`ClipPlayback`); slicing
// writes a new MIDI track whose DRUM RACK pads point at spans of the one
// shared source file, so no audio is copied into the project.

use super::*;

/// Timeline length after a repitch: the same source range at a new rate.
fn repitched_duration_ticks(old_ticks: i64, old_rate: f64, new_rate: f64) -> i64 {
    if !(old_rate.is_finite() && new_rate.is_finite()) || old_rate <= 0.0 || new_rate <= 0.0 {
        return old_ticks.max(1);
    }
    ((old_ticks as f64 * old_rate / new_rate).round() as i64).max(1)
}

/// Source frame an arrangement column shows for a reversed or repitched
/// clip. Plain clips use [`audio_preview_source_frame`] unchanged. Uses the
/// engine's own mapping: the visible region is `length * rate` source
/// frames from the offset, cut at the source end, read backwards if reversed.
pub(super) fn audio_clip_preview_source_frame(
    audio: &AudioClip,
    column_x: f32,
    content_x: f32,
    frames_per_pixel: f64,
    length_frames: u64,
    source_frames: u64,
) -> Option<u64> {
    if audio.is_plain_playback() {
        return audio_preview_source_frame(
            column_x,
            content_x,
            audio.source_offset_frames,
            frames_per_pixel,
            source_frames,
        );
    }
    let rate = audio.playback_rate();
    let offset = audio.source_offset_frames as f64;
    let relative = f64::from(column_x - content_x) * frames_per_pixel;
    let available = (source_frames as f64 - offset).max(0.0);
    let region = (length_frames as f64 * rate).min(available);
    let frame = if audio.reversed {
        offset + region - 1.0 - relative * rate
    } else {
        offset + relative * rate
    };
    (frame.is_finite() && frame >= 0.0 && frame < source_frames as f64)
        .then_some(frame.floor() as u64)
}

/// Short tag for the clip title band: `REV`, `+3 ST`, or both.
pub(super) fn audio_clip_tag(audio: &AudioClip) -> Option<String> {
    let mut parts = Vec::new();
    if audio.reversed {
        parts.push("REV".to_string());
    }
    if audio.pitch_semitones != 0.0 || audio.fine_cents != 0.0 {
        let st = audio.pitch_semitones + audio.fine_cents / 100.0;
        parts.push(if audio.fine_cents == 0.0 {
            format!("{st:+.0} ST")
        } else {
            format!("{st:+.2} ST")
        });
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Result of trimming a reversed or repitched audio clip's edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AudioTrimPlan {
    /// Ticks the edge actually moved (same sign as requested).
    pub(super) applied: i64,
    /// Source offset after the trim.
    pub(super) offset: u64,
}

/// Trim planning for clips that are not plain forward playback. Trims work
/// in source frames: the source offset moves by the removed timeline frames
/// times the rate. A reversed clip plays its region from the end, so its
/// edges swap roles: the left edge shortens the region from the far end and
/// leaves the offset alone, the right edge moves the offset.
/// `requested` is the tick delta the edge was dragged (for the left edge the
/// caller has already clamped it to the clip). `frame_at_tick` maps absolute
/// ticks to frames.
pub(super) fn plan_audio_trim(
    audio: &AudioClip,
    source_frames: u64,
    edge: ClipTrimEdge,
    requested: i64,
    start: i64,
    duration: i64,
    frame_at_tick: &impl Fn(i64) -> u64,
) -> Option<AudioTrimPlan> {
    if requested == 0 {
        return None;
    }
    let rate = audio.playback_rate();
    let offset = audio.source_offset_frames as i64;
    let in_source = |value: i64| {
        (0..source_frames as i64)
            .contains(&value)
            .then_some(value as u64)
    };
    let end = start.saturating_add(duration);
    let fits = |applied: i64| -> Option<u64> {
        match edge {
            ClipTrimEdge::Left => {
                let moved = frame_at_tick(start.saturating_add(applied)) as i64
                    - frame_at_tick(start) as i64;
                if audio.reversed {
                    Some(audio.source_offset_frames)
                } else {
                    in_source(offset + (moved as f64 * rate).round() as i64)
                }
            }
            ClipTrimEdge::Right => {
                let new_end = end.saturating_add(applied);
                if new_end <= start {
                    return None;
                }
                if audio.reversed {
                    let grown = frame_at_tick(new_end) as i64 - frame_at_tick(end) as i64;
                    in_source(offset - (grown as f64 * rate).round() as i64)
                } else {
                    let length = frame_at_tick(new_end).saturating_sub(frame_at_tick(start));
                    let available = source_frames.saturating_sub(audio.source_offset_frames);
                    (length as f64 * rate <= available as f64).then_some(audio.source_offset_frames)
                }
            }
        }
    };
    // Largest move, in the requested direction, that still fits the source.
    let sign = requested.signum();
    let (mut low, mut high) = (0_i64, requested.abs());
    while low < high {
        let mid = low + (high - low) / 2 + (high - low) % 2;
        if fits(sign * mid).is_some() {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let applied = sign * low;
    (applied != 0).then(|| AudioTrimPlan {
        applied,
        offset: fits(applied).unwrap_or(audio.source_offset_frames),
    })
}

/// How the slice dialog cuts the clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SliceChoice {
    Equal4,
    Equal8,
    Equal16,
    GridEighth,
    GridSixteenth,
    Transients,
}

impl SliceChoice {
    pub(super) const ALL: [Self; 6] = [
        Self::Equal4,
        Self::Equal8,
        Self::Equal16,
        Self::GridEighth,
        Self::GridSixteenth,
        Self::Transients,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Equal4 => "4 equal slices",
            Self::Equal8 => "8 equal slices",
            Self::Equal16 => "16 equal slices",
            Self::GridEighth => "by grid: 1/8 notes",
            Self::GridSixteenth => "by grid: 1/16 notes",
            Self::Transients => "by transients",
        }
    }
}

/// What the slice dialog cuts.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum SliceTarget {
    Clip { track: u64, clip: u64 },
    Sample(PathBuf),
}

#[derive(Clone, Debug)]
pub(super) struct SliceDialog {
    pub(super) target: SliceTarget,
    pub(super) choice: SliceChoice,
    /// Transient detector sensitivity, 0..=1.
    pub(super) sensitivity: f32,
}

impl SliceDialog {
    pub(super) fn new(target: SliceTarget) -> Self {
        Self {
            target,
            choice: SliceChoice::Transients,
            sensitivity: 0.5,
        }
    }
}

/// The span of source that is sliced, and where its MIDI clip goes.
pub(super) struct SliceSource {
    pub(super) path: PathBuf,
    /// First and one-past-last source frame of the sliced span.
    pub(super) region: (u64, u64),
    /// Source frames per timeline frame (clip repitch), 1 for a sample.
    pub(super) rate: f64,
    /// Pad tune that reproduces the clip's repitch.
    pub(super) tune_st: f32,
    pub(super) start_tick: i64,
    pub(super) duration_ticks: i64,
    pub(super) name: String,
}

/// One pad per slice, each a span of the shared source `path`.
fn slice_rack(
    path: &Path,
    region_start: u64,
    starts: &[u64],
    region_end: u64,
    sample_rate: u32,
    tune_st: f32,
) -> DrumRackState {
    let mut rack = DrumRackState::default();
    for (index, pad) in rack.pads.iter_mut().enumerate().take(starts.len()) {
        let end = starts
            .get(index + 1)
            .map_or(region_end, |next| region_start + next);
        pad.sample = Some(SampleRef::File {
            path: path.to_path_buf(),
        });
        pad.region = Some(daw_core::PadRegion {
            start_frame: region_start + starts[index],
            end_frame: end,
            rate: sample_rate,
        });
        pad.tune_st = tune_st.clamp(-24.0, 24.0);
    }
    rack
}

/// `Some(reversed)` for an audio clip, `None` for MIDI.
pub(super) fn audio_reversed(kind: &ClipKind) -> Option<bool> {
    match kind {
        ClipKind::Audio(audio) => Some(audio.reversed),
        ClipKind::Midi(_) => None,
    }
}

impl Studio {
    /// Audio clips the clip shortcuts act on: the multi-selection in the
    /// arrangement, the selected slot in Session.
    pub(super) fn selected_audio_clips(&self) -> Vec<(u64, u64)> {
        let audio = |clip: &Clip| matches!(clip.kind, ClipKind::Audio(_));
        if self.view == View::Session {
            return self
                .selected_clip_pair()
                .filter(|(_, clip)| audio(clip))
                .map(|(track, clip)| vec![(track.id, clip.id)])
                .unwrap_or_default();
        }
        self.selected_arrangement_clips()
            .filter(|(_, clip)| audio(clip))
            .map(|(track, clip)| (track.id, clip.id))
            .collect()
    }

    /// Reverse (or un-reverse) clips. A mixed selection becomes all reversed.
    pub(super) fn toggle_reverse(&mut self, clips: &[(u64, u64)]) -> bool {
        if !self.arrangement_tracks_editable(clips.iter().map(|(track, _)| *track)) {
            return false;
        }
        let states: Vec<bool> = clips
            .iter()
            .filter_map(|&(track, clip)| {
                let track = self.project.tracks.iter().find(|t| t.id == track)?;
                match &track.all_clips().find(|c| c.id == clip)?.kind {
                    ClipKind::Audio(audio) => Some(audio.reversed),
                    ClipKind::Midi(_) => None,
                }
            })
            .collect();
        if states.is_empty() {
            return false;
        }
        let reverse = !states.iter().all(|reversed| *reversed);
        for &(track, clip) in clips {
            if let Some(ClipKind::Audio(audio)) = self
                .project
                .track_mut(track)
                .and_then(|t| t.all_clips_mut().find(|c| c.id == clip))
                .map(|c| &mut c.kind)
            {
                audio.reversed = reverse;
            }
        }
        self.dirty = true;
        self.status = if reverse {
            "reversed clip"
        } else {
            "clip plays forward again"
        }
        .into();
        self.restart_for_edit();
        true
    }

    /// Set one clip's repitch. In the arrangement the clip keeps its source
    /// range, so its length changes with the speed; a Session clip keeps its
    /// loop length.
    pub(super) fn set_audio_pitch(
        &mut self,
        track: u64,
        clip: u64,
        semitones: f32,
        cents: f32,
    ) -> bool {
        if !self.arrangement_tracks_editable([track]) {
            return false;
        }
        let session = self.view == View::Session;
        let Some(target) = self
            .project
            .track_mut(track)
            .and_then(|t| t.all_clips_mut().find(|c| c.id == clip))
        else {
            return false;
        };
        let ClipKind::Audio(audio) = &mut target.kind else {
            return false;
        };
        if audio.warp.as_ref().is_some_and(|warp| warp.map.is_some()) {
            self.error = Some(
                "use warp pitch to transpose a mapped clip while preserving its timing".into(),
            );
            return false;
        }
        let semitones = semitones.clamp(-AudioClip::PITCH_RANGE_ST, AudioClip::PITCH_RANGE_ST);
        let cents = cents.clamp(-AudioClip::FINE_RANGE_CENTS, AudioClip::FINE_RANGE_CENTS);
        if audio.pitch_semitones == semitones && audio.fine_cents == cents {
            return false;
        }
        let old_rate = audio.playback_rate();
        audio.pitch_semitones = semitones;
        audio.fine_cents = cents;
        let new_rate = audio.playback_rate();
        if !session {
            target.duration = MusicalTime::from_ticks(repitched_duration_ticks(
                target.duration.ticks(),
                old_rate,
                new_rate,
            ));
        }
        self.dirty = true;
        self.restart_for_edit();
        true
    }

    /// Ctrl+Up / Ctrl+Down on the selected audio clips (+Shift: octaves).
    pub(super) fn nudge_selected_pitch(&mut self, steps: f32) -> bool {
        let clips = self.selected_audio_clips();
        if !self.arrangement_tracks_editable(clips.iter().map(|(track, _)| *track)) {
            return false;
        }
        let mut changed = false;
        for (track, clip) in clips {
            let current = self
                .project
                .tracks
                .iter()
                .find(|t| t.id == track)
                .and_then(|t| t.all_clips().find(|c| c.id == clip))
                .and_then(|c| match &c.kind {
                    ClipKind::Audio(a) => Some((a.pitch_semitones, a.fine_cents)),
                    ClipKind::Midi(_) => None,
                });
            if let Some((st, cents)) = current {
                changed |= self.set_audio_pitch(track, clip, st + steps, cents);
            }
        }
        if changed {
            self.status = "repitched clip (speed and length change together)".into();
        }
        changed
    }

    /// Work out the span, tempo-based timing and name of what is sliced.
    fn resolve_slice_source(&mut self, target: &SliceTarget) -> Result<SliceSource, String> {
        match target {
            SliceTarget::Clip { track, clip } => {
                let found = self
                    .project
                    .tracks
                    .iter()
                    .find(|t| t.id == *track)
                    .and_then(|t| t.all_clips().find(|c| c.id == *clip))
                    .ok_or("that clip no longer exists")?;
                let ClipKind::Audio(audio) = &found.kind else {
                    return Err("only audio clips can be sliced".into());
                };
                if audio.reversed {
                    return Err("turn reverse off before slicing this clip".into());
                }
                let (audio, start, duration) =
                    (audio.clone(), found.start.ticks(), found.duration.ticks());
                self.decode_cached(&audio.source)?;
                let source_len = self.media.get(&audio.source).map_or(0, |m| m.frames());
                let rate = audio.playback_rate();
                let length_frames = self
                    .tick_to_frame(start + duration)
                    .saturating_sub(self.tick_to_frame(start));
                let from = audio.source_offset_frames.min(source_len);
                let to = (from + (length_frames as f64 * rate).round() as u64).min(source_len);
                Ok(SliceSource {
                    name: audio
                        .source
                        .file_stem()
                        .map_or_else(|| "slices".into(), |s| s.to_string_lossy().into_owned()),
                    path: audio.source.clone(),
                    region: (from, to),
                    rate,
                    tune_st: audio.pitch_semitones + audio.fine_cents / 100.0,
                    start_tick: start,
                    duration_ticks: duration,
                })
            }
            SliceTarget::Sample(path) => {
                self.decode_cached(path)?;
                let len = self.media.get(path).map_or(0, |m| m.frames());
                let bar = self.bar_ticks().max(1);
                let start = self.tick_at_frame(self.playhead_frame) / bar * bar;
                let start_frame = self.tick_to_frame(start);
                let end = self.tick_at_frame(start_frame + len);
                Ok(SliceSource {
                    name: path
                        .file_stem()
                        .map_or_else(|| "slices".into(), |s| s.to_string_lossy().into_owned()),
                    path: path.clone(),
                    region: (0, len),
                    rate: 1.0,
                    tune_st: 0.0,
                    start_tick: start,
                    duration_ticks: (end - start).max(1),
                })
            }
        }
    }

    /// Cut a clip or library sample into pads. One new MIDI track with a
    /// DRUM RACK and one MIDI clip, all in a single edit (one undo step).
    fn slice_to_drum_rack(&mut self, dialog: &SliceDialog) -> Result<(), String> {
        if self.visible_clip_count() >= self.visible_clip_limit()
            || self.project.tracks.len() >= MAX_TRACKS
        {
            return Err(format!(
                "limit: at most {} clips and {MAX_TRACKS} tracks",
                self.visible_clip_limit()
            ));
        }
        let source = self.resolve_slice_source(&dialog.target)?;
        let (from, to) = source.region;
        if to <= from {
            return Err("there is no audio in this clip to slice".into());
        }
        let samples = self
            .media
            .get(&source.path)
            .ok_or("the audio is not decoded yet")?
            .resident_frames()?;
        let step_frames = |beats: f64| {
            let bpm = self
                .project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .map_or(120.0, |t| t.bpm());
            60.0 / bpm * f64::from(self.sample_rate) * beats * source.rate
        };
        let mode = match dialog.choice {
            SliceChoice::Equal4 => daw_engine::slicing::SliceMode::Equal(4),
            SliceChoice::Equal8 => daw_engine::slicing::SliceMode::Equal(8),
            SliceChoice::Equal16 => daw_engine::slicing::SliceMode::Equal(16),
            SliceChoice::GridEighth => daw_engine::slicing::SliceMode::Grid {
                step_frames: step_frames(0.5),
            },
            SliceChoice::GridSixteenth => daw_engine::slicing::SliceMode::Grid {
                step_frames: step_frames(0.25),
            },
            SliceChoice::Transients => daw_engine::slicing::SliceMode::Transients {
                sensitivity: dialog.sensitivity,
            },
        };
        let span = &samples[from as usize..to as usize];
        let starts = daw_engine::slicing::slice_starts(span, self.sample_rate, mode);
        if starts.is_empty() {
            return Err("there is no audio in this clip to slice".into());
        }
        // MIDI time is whole ticks (about 25 frames at 120 BPM), so a cut that
        // falls between ticks would replay late or early. Move each cut to the
        // nearest tick's exact frame (a few frames, inside the silence before
        // an attack) so the notes land on the slice starts to the sample.
        let origin_frame = self.tick_to_frame(source.start_tick);
        let tick_of = |slice_start: u64| -> i64 {
            let frame = origin_frame + (slice_start as f64 / source.rate).round() as u64;
            (self.tick_at_frame(frame) - source.start_tick).clamp(0, source.duration_ticks)
        };
        let mut starts: Vec<u64> = starts
            .iter()
            .map(|&begin| {
                let tick = source.start_tick + tick_of(begin);
                let timeline = self.tick_to_frame(tick).saturating_sub(origin_frame);
                ((timeline as f64 * source.rate).round() as u64).min(to - from - 1)
            })
            .collect();
        starts[0] = 0;
        starts.dedup();
        let rack = slice_rack(
            &source.path,
            from,
            &starts,
            to,
            self.sample_rate,
            source.tune_st,
        );

        // Notes sit where each slice began on the timeline, so the pattern
        // plays the original back. Each lasts until the next slice.
        let notes: Vec<MidiNote> = starts
            .iter()
            .enumerate()
            .map(|(index, &begin)| {
                let start = tick_of(begin);
                let end = starts
                    .get(index + 1)
                    .map_or(source.duration_ticks, |&next| tick_of(next));
                MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch: daw_core::DRUM_FIRST_NOTE + index as u8,
                    start: MusicalTime::from_ticks(start),
                    duration: MusicalTime::from_ticks((end - start).max(1)),
                    // Full velocity: pads scale linearly, so this is the original level.
                    velocity: 127,
                    muted: false,
                }
            })
            .collect();

        let track_id = self.next_id;
        let clip_id = self.next_id + 1;
        self.next_id += 2;
        let mut track = Track::new(track_id, format!("{} slices", source.name), TrackKind::Midi);
        track.instrument = Some(BuiltinInstrument::drum_rack(rack));
        let mut midi = MidiClip::new(notes);
        midi.step_view = Some(false);
        let clip = Clip {
            id: clip_id,
            start: MusicalTime::from_ticks(source.start_tick),
            duration: MusicalTime::from_ticks(source.duration_ticks),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let session = self.view == View::Session;
        if session {
            let scene = self
                .project
                .session
                .as_ref()
                .and_then(|s| s.scenes.first().copied())
                .ok_or("add a scene before slicing in session")?;
            let mut clip = clip;
            clip.start = MusicalTime::ZERO;
            track.session_slots.insert(scene, clip);
        } else {
            track.clips.push(clip);
        }
        self.project.tracks.push(track);
        self.selected_track = Some(track_id);
        self.selected_clip = Some(clip_id);
        self.arrangement_selection.clear();
        self.piano_selected = None;
        self.dirty = true;
        self.soundfont_rebuild_pending = true;
        self.status = format!(
            "sliced into {} pads on a new DRUM RACK track. ctrl+z undoes it.",
            starts.len()
        );
        self.restart_for_edit();
        Ok(())
    }

    /// The "Slice to Drum Rack" window.
    pub(super) fn draw_slice_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.slice_dialog.clone() else {
            return;
        };
        let mut run = false;
        let mut close = false;
        eg_window("slice to drum rack")
            .id(egui::Id::new("slice_to_drum_rack"))
            .collapsible(false).resizable(false)
            .show(ctx, |ui| {
                ui.weak("cuts the audio into pads on a new DRUM RACK track, with a midi clip that plays it back in order. the audio file is not copied or changed.");
                ui.add_space(4.0);
                for choice in SliceChoice::ALL {
                    ui.radio_value(&mut dialog.choice, choice, choice.label())
                        .help("SLICE MODE", match choice {
                            SliceChoice::Equal4 | SliceChoice::Equal8 | SliceChoice::Equal16 =>
                                "cut into this many slices of the same length.",
                            SliceChoice::GridEighth | SliceChoice::GridSixteenth =>
                                "cut at every grid step at the project tempo, up to 16 slices.",
                            SliceChoice::Transients =>
                                "cut where the sound hits: up to 16 slices, at least 50 ms apart.",
                        });
                }
                if dialog.choice == SliceChoice::Transients {
                    ui.horizontal(|ui| {
                        let readout = format!("{:.0}%", dialog.sensitivity * 100.0);
                        eg_param_knob(ui, "slice-sensitivity", &mut dialog.sensitivity, 0.0..=1.0, 0.5,
                            "sense", &readout, false)
                            .help("SENSITIVITY",
                                "low finds only the loudest hits. high also cuts at quiet bumps.");
                    });
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("slice").help("SLICE",
                        "make the DRUM RACK track. ctrl+z undoes it in one step.").clicked() {
                        run = true;
                    }
                    if ui.button("cancel").clicked() { close = true; }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) { close = true; }
            });
        if run {
            match self.slice_to_drum_rack(&dialog) {
                Ok(()) => self.slice_dialog = None,
                Err(error) => {
                    self.error = Some(error);
                    self.slice_dialog = None;
                }
            }
        } else if close {
            self.slice_dialog = None;
        } else {
            self.slice_dialog = Some(dialog);
        }
    }
}

#[cfg(test)]
#[path = "studio_clip_tool_tests.rs"]
mod clip_tool_tests;
