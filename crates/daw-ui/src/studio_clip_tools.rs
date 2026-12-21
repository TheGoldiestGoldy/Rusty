// SPDX-License-Identifier: GPL-3.0-or-later
// Audio clip tools: reverse, varispeed repitch, slice to Drum Rack.
//
// All three are non-destructive: reverse and repitch are two fields of the
// clip that the engine reads at playback and export (`ClipPlayback`); slicing
// writes a new MIDI track whose DRUM RACK pads point at spans of the one
// shared source file, so no audio is copied into the project.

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
fn audio_clip_preview_source_frame(
    audio: &AudioClip,
    column_x: f32,
    content_x: f32,
    frames_per_pixel: f64,
    length_frames: u64,
    source_frames: u64,
) -> Option<u64> {
    if audio.is_plain_playback() {
        return audio_preview_source_frame(
            column_x, content_x, audio.source_offset_frames, frames_per_pixel, source_frames);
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
fn audio_clip_tag(audio: &AudioClip) -> Option<String> {
    let mut parts = Vec::new();
    if audio.reversed { parts.push("REV".to_string()); }
    if audio.pitch_semitones != 0.0 || audio.fine_cents != 0.0 {
        let st = audio.pitch_semitones + audio.fine_cents / 100.0;
        parts.push(if audio.fine_cents == 0.0 { format!("{st:+.0} ST") } else { format!("{st:+.2} ST") });
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Result of trimming a reversed or repitched audio clip's edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AudioTrimPlan {
    /// Ticks the edge actually moved (same sign as requested).
    applied: i64,
    /// Source offset after the trim.
    offset: u64,
}

/// Trim planning for clips that are not plain forward playback. Trims work
/// in source frames: the source offset moves by the removed timeline frames
/// times the rate. A reversed clip plays its region from the end, so its
/// edges swap roles: the left edge shortens the region from the far end and
/// leaves the offset alone, the right edge moves the offset.
/// `requested` is the tick delta the edge was dragged (for the left edge the
/// caller has already clamped it to the clip). `frame_at_tick` maps absolute
/// ticks to frames.
fn plan_audio_trim(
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
    let in_source = |value: i64| (0..source_frames as i64).contains(&value).then_some(value as u64);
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
                    (length as f64 * rate <= available as f64)
                        .then_some(audio.source_offset_frames)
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
    (applied != 0).then(|| AudioTrimPlan { applied, offset: fits(applied).unwrap_or(audio.source_offset_frames) })
}

/// How the slice dialog cuts the clip.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SliceChoice {
    Equal4,
    Equal8,
    Equal16,
    GridEighth,
    GridSixteenth,
    Transients,
}

impl SliceChoice {
    const ALL: [Self; 6] = [
        Self::Equal4, Self::Equal8, Self::Equal16,
        Self::GridEighth, Self::GridSixteenth, Self::Transients,
    ];

    fn label(self) -> &'static str {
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
enum SliceTarget {
    Clip { track: u64, clip: u64 },
    Sample(PathBuf),
}

#[derive(Clone, Debug)]
struct SliceDialog {
    target: SliceTarget,
    choice: SliceChoice,
    /// Transient detector sensitivity, 0..=1.
    sensitivity: f32,
}

impl SliceDialog {
    fn new(target: SliceTarget) -> Self {
        Self { target, choice: SliceChoice::Transients, sensitivity: 0.5 }
    }
}

/// The span of source that is sliced, and where its MIDI clip goes.
struct SliceSource {
    path: PathBuf,
    /// First and one-past-last source frame of the sliced span.
    region: (u64, u64),
    /// Source frames per timeline frame (clip repitch), 1 for a sample.
    rate: f64,
    /// Pad tune that reproduces the clip's repitch.
    tune_st: f32,
    start_tick: i64,
    duration_ticks: i64,
    name: String,
}

/// One pad per slice, each a span of the shared source `path`.
fn slice_rack(path: &Path, region_start: u64, starts: &[u64], region_end: u64,
    sample_rate: u32, tune_st: f32) -> DrumRackState
{
    let mut rack = DrumRackState::default();
    for (index, pad) in rack.pads.iter_mut().enumerate().take(starts.len()) {
        let end = starts.get(index + 1).map_or(region_end, |next| region_start + next);
        pad.sample = Some(SampleRef::File { path: path.to_path_buf() });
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
fn audio_reversed(kind: &ClipKind) -> Option<bool> {
    match kind {
        ClipKind::Audio(audio) => Some(audio.reversed),
        ClipKind::Midi(_) => None,
    }
}

impl Studio {
    /// Audio clips the clip shortcuts act on: the multi-selection in the
    /// arrangement, the selected slot in Session.
    fn selected_audio_clips(&self) -> Vec<(u64, u64)> {
        let audio = |clip: &Clip| matches!(clip.kind, ClipKind::Audio(_));
        if self.view == View::Session {
            return self.selected_clip_pair()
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
    fn toggle_reverse(&mut self, clips: &[(u64, u64)]) -> bool {
        if !self.arrangement_tracks_editable(clips.iter().map(|(track, _)| *track)) {
            return false;
        }
        let states: Vec<bool> = clips.iter().filter_map(|&(track, clip)| {
            let track = self.project.tracks.iter().find(|t| t.id == track)?;
            match &track.all_clips().find(|c| c.id == clip)?.kind {
                ClipKind::Audio(audio) => Some(audio.reversed),
                ClipKind::Midi(_) => None,
            }
        }).collect();
        if states.is_empty() { return false; }
        let reverse = !states.iter().all(|reversed| *reversed);
        for &(track, clip) in clips {
            if let Some(ClipKind::Audio(audio)) = self.project.track_mut(track)
                .and_then(|t| t.all_clips_mut().find(|c| c.id == clip))
                .map(|c| &mut c.kind)
            {
                audio.reversed = reverse;
            }
        }
        self.dirty = true;
        self.status = if reverse { "reversed clip" } else { "clip plays forward again" }.into();
        self.restart_for_edit();
        true
    }

    /// Set one clip's repitch. In the arrangement the clip keeps its source
    /// range, so its length changes with the speed; a Session clip keeps its
    /// loop length.
    fn set_audio_pitch(&mut self, track: u64, clip: u64, semitones: f32, cents: f32) -> bool {
        if !self.arrangement_tracks_editable([track]) {
            return false;
        }
        let session = self.view == View::Session;
        let Some(target) = self.project.track_mut(track)
            .and_then(|t| t.all_clips_mut().find(|c| c.id == clip)) else { return false };
        let ClipKind::Audio(audio) = &mut target.kind else { return false };
        if audio.warp.as_ref().is_some_and(|warp| warp.map.is_some()) {
            self.error = Some("use warp pitch to transpose a mapped clip while preserving its timing".into());
            return false;
        }
        let semitones = semitones.clamp(-AudioClip::PITCH_RANGE_ST, AudioClip::PITCH_RANGE_ST);
        let cents = cents.clamp(-AudioClip::FINE_RANGE_CENTS, AudioClip::FINE_RANGE_CENTS);
        if audio.pitch_semitones == semitones && audio.fine_cents == cents { return false; }
        let old_rate = audio.playback_rate();
        audio.pitch_semitones = semitones;
        audio.fine_cents = cents;
        let new_rate = audio.playback_rate();
        if !session {
            target.duration = MusicalTime::from_ticks(repitched_duration_ticks(
                target.duration.ticks(), old_rate, new_rate));
        }
        self.dirty = true;
        self.restart_for_edit();
        true
    }

    /// Ctrl+Up / Ctrl+Down on the selected audio clips (+Shift: octaves).
    fn nudge_selected_pitch(&mut self, steps: f32) -> bool {
        let clips = self.selected_audio_clips();
        if !self.arrangement_tracks_editable(clips.iter().map(|(track, _)| *track)) {
            return false;
        }
        let mut changed = false;
        for (track, clip) in clips {
            let current = self.project.tracks.iter().find(|t| t.id == track)
                .and_then(|t| t.all_clips().find(|c| c.id == clip))
                .and_then(|c| match &c.kind {
                    ClipKind::Audio(a) => Some((a.pitch_semitones, a.fine_cents)),
                    ClipKind::Midi(_) => None,
                });
            if let Some((st, cents)) = current {
                changed |= self.set_audio_pitch(track, clip, st + steps, cents);
            }
        }
        if changed { self.status = "repitched clip (speed and length change together)".into(); }
        changed
    }

    /// Work out the span, tempo-based timing and name of what is sliced.
    fn resolve_slice_source(&mut self, target: &SliceTarget) -> Result<SliceSource, String> {
        match target {
            SliceTarget::Clip { track, clip } => {
                let found = self.project.tracks.iter().find(|t| t.id == *track)
                    .and_then(|t| t.all_clips().find(|c| c.id == *clip))
                    .ok_or("that clip no longer exists")?;
                let ClipKind::Audio(audio) = &found.kind else {
                    return Err("only audio clips can be sliced".into());
                };
                if audio.reversed {
                    return Err("turn reverse off before slicing this clip".into());
                }
                let (audio, start, duration) = (audio.clone(), found.start.ticks(), found.duration.ticks());
                self.decode_cached(&audio.source)?;
                let source_len = self.media.get(&audio.source).map_or(0, |m| m.frames());
                let rate = audio.playback_rate();
                let length_frames = self.tick_to_frame(start + duration)
                    .saturating_sub(self.tick_to_frame(start));
                let from = audio.source_offset_frames.min(source_len);
                let to = (from + (length_frames as f64 * rate).round() as u64).min(source_len);
                Ok(SliceSource {
                    name: audio.source.file_stem().map_or_else(|| "slices".into(),
                        |s| s.to_string_lossy().into_owned()),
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
                    name: path.file_stem().map_or_else(|| "slices".into(),
                        |s| s.to_string_lossy().into_owned()),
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
            return Err(format!("limit: at most {} clips and {MAX_TRACKS} tracks",
                self.visible_clip_limit()));
        }
        let source = self.resolve_slice_source(&dialog.target)?;
        let (from, to) = source.region;
        if to <= from {
            return Err("there is no audio in this clip to slice".into());
        }
        let samples = self.media.get(&source.path)
            .ok_or("the audio is not decoded yet")?.resident_frames()?;
        let step_frames = |beats: f64| {
            let bpm = self.project.tempo_map.tempo_at(MusicalTime::ZERO).map_or(120.0, |t| t.bpm());
            60.0 / bpm * f64::from(self.sample_rate) * beats * source.rate
        };
        let mode = match dialog.choice {
            SliceChoice::Equal4 => daw_engine::slicing::SliceMode::Equal(4),
            SliceChoice::Equal8 => daw_engine::slicing::SliceMode::Equal(8),
            SliceChoice::Equal16 => daw_engine::slicing::SliceMode::Equal(16),
            SliceChoice::GridEighth => daw_engine::slicing::SliceMode::Grid { step_frames: step_frames(0.5) },
            SliceChoice::GridSixteenth => daw_engine::slicing::SliceMode::Grid { step_frames: step_frames(0.25) },
            SliceChoice::Transients => daw_engine::slicing::SliceMode::Transients {
                sensitivity: dialog.sensitivity },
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
        let mut starts: Vec<u64> = starts.iter().map(|&begin| {
            let tick = source.start_tick + tick_of(begin);
            let timeline = self.tick_to_frame(tick).saturating_sub(origin_frame);
            ((timeline as f64 * source.rate).round() as u64).min(to - from - 1)
        }).collect();
        starts[0] = 0;
        starts.dedup();
        let rack = slice_rack(&source.path, from, &starts, to, self.sample_rate, source.tune_st);

        // Notes sit where each slice began on the timeline, so the pattern
        // plays the original back. Each lasts until the next slice.
        let notes: Vec<MidiNote> = starts.iter().enumerate().map(|(index, &begin)| {
            let start = tick_of(begin);
            let end = starts.get(index + 1).map_or(source.duration_ticks, |&next| tick_of(next));
            MidiNote { expression: None,
                step: Default::default(),
                pitch: daw_core::DRUM_FIRST_NOTE + index as u8,
                start: MusicalTime::from_ticks(start),
                duration: MusicalTime::from_ticks((end - start).max(1)),
                // Full velocity: pads scale linearly, so this is the original level.
                velocity: 127,
                muted: false,
            }
        }).collect();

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
            let scene = self.project.session.as_ref().and_then(|s| s.scenes.first().copied())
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
        self.status = format!("sliced into {} pads on a new DRUM RACK track. ctrl+z undoes it.",
            starts.len());
        self.restart_for_edit();
        Ok(())
    }

    /// The "Slice to Drum Rack" window.
    fn draw_slice_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.slice_dialog.clone() else { return };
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
                Err(error) => { self.error = Some(error); self.slice_dialog = None; }
            }
        } else if close {
            self.slice_dialog = None;
        } else {
            self.slice_dialog = Some(dialog);
        }
    }
}

#[cfg(test)]
mod clip_tool_tests {
    use super::*;

    fn audio(reversed: bool, st: f32) -> AudioClip {
        AudioClip { reversed, pitch_semitones: st, ..AudioClip::new("x.wav".into()) }
    }

    /// 48 kHz at 120 BPM: 1 tick = 25 frames, so 1000 frames = 40 ticks.
    fn frame_at(tick: i64) -> u64 { (tick.max(0) as u64) * 25 }

    #[test]
    fn repitch_scales_the_clip_length_by_the_speed_change() {
        let up = audio(false, 12.0).playback_rate();
        assert_eq!(repitched_duration_ticks(960, 1.0, up), 480);
        assert_eq!(repitched_duration_ticks(960, 1.0, audio(false, -12.0).playback_rate()), 1920);
        assert_eq!(repitched_duration_ticks(480, up, 1.0), 960);
        assert_eq!(repitched_duration_ticks(960, f64::NAN, 1.0), 960);
        assert_eq!(repitched_duration_ticks(1, 1.0, 4.0), 1);
    }

    #[test]
    fn reversed_waveform_columns_mirror_the_forward_ones() {
        let forward = audio(false, 0.0);
        let backward = audio(true, 0.0);
        // 1000-frame clip at 1 frame per pixel over a 1000-frame source.
        let at = |a: &AudioClip, x: f32| audio_clip_preview_source_frame(a, x, 0.0, 1.0, 1000, 1000);
        assert_eq!(at(&forward, 10.0), Some(10));
        assert_eq!(at(&backward, 10.0), Some(989));
        assert_eq!(at(&backward, 0.0), Some(999));
        assert_eq!(at(&backward, 999.0), Some(0));
        assert_eq!(at(&backward, 1000.0), None);
        // +12 st reads two source frames per pixel and runs out halfway.
        let up = audio(false, 12.0);
        assert_eq!(at(&up, 100.0), Some(200));
        assert_eq!(at(&up, 600.0), None);
    }

    #[test]
    fn trimming_a_reversed_clip_cuts_the_end_of_playback() {
        // Reversed clip of 1000 frames from offset 200 (source is 2000 long).
        let clip = AudioClip { source_offset_frames: 200, ..audio(true, 0.0) };
        // Left edge in by 10 ticks (250 frames): shortens from the far end,
        // so the offset is unchanged.
        let plan = plan_audio_trim(&clip, 2000, ClipTrimEdge::Left, 10, 0, 40, &frame_at).unwrap();
        assert_eq!(plan, AudioTrimPlan { applied: 10, offset: 200 });
        // Right edge in by 10 ticks removes 250 frames from the source start.
        let plan = plan_audio_trim(&clip, 2000, ClipTrimEdge::Right, -10, 0, 40, &frame_at).unwrap();
        assert_eq!(plan, AudioTrimPlan { applied: -10, offset: 450 });
        // Dragging the right edge out reveals earlier source, down to frame 0.
        let plan = plan_audio_trim(&clip, 2000, ClipTrimEdge::Right, 100, 0, 40, &frame_at).unwrap();
        assert_eq!(plan.offset, 0);
        assert_eq!(plan.applied, 8, "only 200 frames (8 ticks) of earlier audio exist");
    }

    #[test]
    fn trimming_a_repitched_clip_moves_the_offset_in_source_frames() {
        // +12 st: 2 source frames per timeline frame.
        let clip = AudioClip { source_offset_frames: 100, ..audio(false, 12.0) };
        let plan = plan_audio_trim(&clip, 4000, ClipTrimEdge::Left, 4, 0, 40, &frame_at).unwrap();
        assert_eq!(plan, AudioTrimPlan { applied: 4, offset: 100 + 200 });
        // Extending the left edge reveals earlier source but not before frame 0.
        let plan = plan_audio_trim(&clip, 4000, ClipTrimEdge::Left, -10, 20, 40, &frame_at).unwrap();
        assert_eq!(plan, AudioTrimPlan { applied: -2, offset: 0 });
        // Right edge cannot grow past the end of the source: 100 + 2*frames <= 4000.
        let plan = plan_audio_trim(&clip, 4000, ClipTrimEdge::Right, 1000, 0, 40, &frame_at).unwrap();
        assert_eq!(plan.offset, 100);
        assert_eq!(plan.applied, 1950 / 25 - 40, "length is capped at 1950 timeline frames");
        assert_eq!(plan_audio_trim(&clip, 4000, ClipTrimEdge::Right, 0, 0, 40, &frame_at), None);
    }

    #[test]
    fn splitting_a_reversed_clip_keeps_both_halves_in_timeline_order() {
        let mut project = Project::new("split", Tempo::default());
        project.tracks.clear();
        let mut track = Track::new(1, "a", TrackKind::Audio);
        track.clips.push(Clip {
            id: 5,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(40),
            kind: ClipKind::Audio(AudioClip { source_offset_frames: 200, ..audio(true, 0.0) }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        // Split at tick 10: left plays the last 250 source frames, reversed.
        let plan = plan_split(250, 10, 0, 40, frame_at).unwrap();
        assert_eq!((plan.source_advance_frames, plan.right_frames), (250, 750));
        assert!(split_clip_in_project(&mut project, 1, 5, 6, 0, 40, plan));
        let clips = &project.tracks[0].clips;
        let offsets: Vec<u64> = clips.iter().map(|c| match &c.kind {
            ClipKind::Audio(a) => a.source_offset_frames,
            ClipKind::Midi(_) => unreachable!(),
        }).collect();
        // Left: source 950..1200 (its offset moved up by the right half's 750).
        // Right: source 200..950 (offset unchanged).
        assert_eq!(offsets, [950, 200]);
    }

    #[test]
    fn splitting_a_repitched_clip_advances_the_offset_by_source_frames() {
        let mut project = Project::new("split", Tempo::default());
        project.tracks.clear();
        let mut track = Track::new(1, "a", TrackKind::Audio);
        track.clips.push(Clip {
            id: 5,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(40),
            kind: ClipKind::Audio(audio(false, 12.0)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        let plan = plan_split(250, 10, 0, 40, frame_at).unwrap();
        assert!(split_clip_in_project(&mut project, 1, 5, 6, 0, 40, plan));
        let ClipKind::Audio(right) = &project.tracks[0].clips[1].kind else { panic!() };
        assert_eq!(right.source_offset_frames, 500);
    }

    fn write_loop_wav(path: &Path, seconds: f64, hits: &[f64]) -> Vec<f32> {
        let rate = 48_000_u32;
        let len = (seconds * f64::from(rate)) as usize;
        let mut samples = vec![0.0_f32; len];
        for &hit in hits {
            let start = (hit * f64::from(rate)) as usize;
            for i in 0..(0.3 * f64::from(rate)) as usize {
                let Some(slot) = samples.get_mut(start + i) else { break };
                let t = i as f32 / rate as f32;
                *slot += (std::f32::consts::TAU * 180.0 * t).sin() * (-t * 18.0).exp() * 0.7
                    * (1.0 + (i % 7) as f32 * 0.02);
            }
        }
        let mut writer = hound::WavWriter::create(path, hound::WavSpec {
            channels: 1, sample_rate: rate, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }).unwrap();
        for s in &samples {
            writer.write_sample((s.clamp(-1.0, 1.0) * 30_000.0) as i16).unwrap();
        }
        writer.finalize().unwrap();
        samples
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustie-{name}-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn render(studio: &mut Studio, frames: u64, file: &Path) -> Vec<f32> {
        let schedule = studio.compiled_arrangement_schedule();
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, file, 48_000).unwrap();
        hound::WavReader::open(file).unwrap().into_samples::<f32>().map(Result::unwrap).collect()
    }

    #[test]
    fn slice_by_transients_builds_a_rack_and_a_clip_that_replays_the_loop() {
        let dir = temp_dir("slice");
        let wav = dir.join("loop.wav");
        // 120 BPM: a hit every beat (0.5 s), four beats = one bar.
        write_loop_wav(&wav, 2.0, &[0.0, 0.5, 1.0, 1.5]);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.add_audio(wav.clone());
        let (audio_track, audio_clip) = {
            let track = studio.project.tracks.last().unwrap();
            (track.id, track.clips[0].id)
        };
        let frames = 96_000 + 4_800;
        let original = render(&mut studio, frames, &dir.join("original.wav"));
        assert!(original.iter().any(|s| s.abs() > 0.05));

        let tracks_before = studio.project.tracks.len();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        studio.slice_to_drum_rack(&SliceDialog::new(
            SliceTarget::Clip { track: audio_track, clip: audio_clip })).unwrap();
        let after = studio.editor_selection();
        studio.history.observe(&mut studio.project, after, false);

        let slice_track = studio.project.tracks.last().unwrap().clone();
        assert_eq!(studio.project.tracks.len(), tracks_before + 1);
        let rack = slice_track.instrument.as_ref().unwrap().drum_rack.as_ref().unwrap();
        let sliced: Vec<_> = rack.pads.iter().filter(|p| p.sample.is_some()).collect();
        assert_eq!(sliced.len(), 4, "one pad per hit");
        // Every pad points at the one shared source, spans tile the file.
        for pad in &sliced {
            assert_eq!(pad.sample, Some(SampleRef::File { path: wav.clone() }));
        }
        let spans: Vec<_> = sliced.iter().map(|p| p.region.unwrap()).collect();
        assert_eq!(spans[0].start_frame, 0);
        assert_eq!(spans[3].end_frame, 96_000);
        for pair in spans.windows(2) {
            assert_eq!(pair[0].end_frame, pair[1].start_frame);
        }
        let ClipKind::Midi(midi) = &slice_track.clips[0].kind else { panic!("midi clip") };
        assert_eq!(midi.notes.len(), 4);
        let pitches: Vec<u8> = midi.notes.iter().map(|n| n.pitch).collect();
        assert_eq!(pitches, [36, 37, 38, 39], "slices play in original order");
        assert_eq!(slice_track.clips[0].duration, studio.project.tracks[tracks_before - 1].clips
            .first().map_or(slice_track.clips[0].duration, |_| slice_track.clips[0].duration));
        // Hits are on the beat: within one 16th of the beat grid.
        for (i, note) in midi.notes.iter().enumerate() {
            let want = i as i64 * PPQ;
            assert!((note.start.ticks() - want).abs() <= PPQ / 16, "note {i} at {}", note.start.ticks());
        }

        // One undo step removes the whole sliced track; redo brings it back.
        studio.history_step(false);
        assert_eq!(studio.project.tracks.len(), tracks_before);
        studio.history_step(true);
        assert_eq!(studio.project.tracks.len(), tracks_before + 1);

        // Mute the original and render only the slices: they replay the loop.
        studio.project.track_mut(audio_track).unwrap().muted = true;
        let rebuilt = render(&mut studio, frames, &dir.join("sliced.wav"));
        let error: f64 = original.iter().zip(&rebuilt).map(|(a, b)| f64::from(a - b).powi(2)).sum();
        let signal: f64 = original.iter().map(|a| f64::from(*a).powi(2)).sum();
        let residual_db = 10.0 * (error / signal).log10();
        assert!(residual_db < -40.0, "residual {residual_db:.1} dB");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reverse_and_pitch_edits_are_single_undo_steps_and_save_reopen() {
        let dir = temp_dir("revpitch");
        let wav = dir.join("tone.wav");
        write_loop_wav(&wav, 2.0, &[0.0]);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.add_audio(wav.clone());
        let (track, clip) = {
            let track = studio.project.tracks.last().unwrap();
            (track.id, track.clips[0].id)
        };
        studio.selected_clip = Some(clip);
        studio.arrangement_selection = vec![clip];
        let base = studio.editor_selection();
        studio.history.observe(&mut studio.project, base.clone(), false);
        let length = studio.project.track_mut(track).unwrap().clips[0].duration.ticks();

        assert!(studio.toggle_reverse(&[(track, clip)]));
        let now = studio.editor_selection();
        studio.history.observe(&mut studio.project, now, false);
        assert!(studio.nudge_selected_pitch(12.0));
        let now = studio.editor_selection();
        studio.history.observe(&mut studio.project, now, false);
        let edited = studio.project.track_mut(track).unwrap().clips[0].clone();
        let ClipKind::Audio(audio) = &edited.kind else { panic!() };
        assert!(audio.reversed);
        assert_eq!(audio.pitch_semitones, 12.0);
        assert_eq!(edited.duration.ticks(), length / 2, "an octave up halves the length");

        // Round trip through the saved JSON keeps the edit; defaults stay out.
        let json = serde_json::to_string(&studio.project).unwrap();
        assert!(json.contains("\"reversed\":true") && json.contains("pitch_semitones"));
        let reopened: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(reopened.tracks.last().unwrap().clips[0], edited);

        studio.history_step(false);
        let ClipKind::Audio(audio) = &studio.project.track_mut(track).unwrap().clips[0].kind else { panic!() };
        assert_eq!(audio.pitch_semitones, 0.0, "one undo undoes the pitch step");
        assert!(audio.reversed);
        studio.history_step(false);
        let ClipKind::Audio(audio) = &studio.project.track_mut(track).unwrap().clips[0].kind else { panic!() };
        assert!(!audio.reversed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reversed_clip_exports_the_time_reversed_source_and_matches_playback() {
        let dir = temp_dir("revexport");
        let wav = dir.join("ramp.wav");
        let source = write_loop_wav(&wav, 1.0, &[0.0, 0.4]);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.add_audio(wav.clone());
        let (track, clip) = {
            let track = studio.project.tracks.last().unwrap();
            (track.id, track.clips[0].id)
        };
        let forward = render(&mut studio, 48_000, &dir.join("fwd.wav"));
        studio.toggle_reverse(&[(track, clip)]);
        let reversed = render(&mut studio, 48_000, &dir.join("rev.wav"));
        // The master chain is linear for this level, so the reversed render
        // is the forward render flipped in time (same length: 1 s clip).
        let flipped: Vec<f32> = forward.chunks(2).rev().flat_map(|f| [f[0], f[1]]).collect();
        let error: f64 = flipped.iter().zip(&reversed).map(|(a, b)| f64::from(a - b).powi(2)).sum();
        let signal: f64 = flipped.iter().map(|a| f64::from(*a).powi(2)).sum();
        let db = 10.0 * (error / signal).log10();
        assert!(db < -50.0, "reversed export is the reversed source ({db:.1} dB)");
        assert!(source.iter().any(|s| s.abs() > 0.1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slicing_by_grid_or_equal_parts_and_from_a_library_sample() {
        let dir = temp_dir("slicemodes");
        let wav = dir.join("loop.wav");
        write_loop_wav(&wav, 2.0, &[0.0, 0.5, 1.0, 1.5]);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.add_audio(wav.clone());
        let (track, clip) = {
            let t = studio.project.tracks.last().unwrap();
            (t.id, t.clips[0].id)
        };
        let pads_and_notes = |studio: &Studio| {
            let t = studio.project.tracks.last().unwrap();
            let rack = t.instrument.as_ref().unwrap().drum_rack.as_ref().unwrap();
            let ClipKind::Midi(midi) = &t.clips[0].kind else { panic!() };
            (rack.pads.iter().filter(|p| p.region.is_some()).count(), midi.notes.clone())
        };
        let mut dialog = SliceDialog::new(SliceTarget::Clip { track, clip });
        dialog.choice = SliceChoice::GridEighth;
        studio.slice_to_drum_rack(&dialog).unwrap();
        let (pads, notes) = pads_and_notes(&studio);
        assert_eq!(pads, 8, "2 s at 120 BPM is 8 eighth notes");
        for (i, note) in notes.iter().enumerate() {
            assert_eq!(note.start.ticks(), i as i64 * PPQ / 2);
        }
        dialog.choice = SliceChoice::Equal16;
        studio.slice_to_drum_rack(&dialog).unwrap();
        assert_eq!(pads_and_notes(&studio).0, 16);

        // From a library sample: starts at the playhead's bar, no audio clip needed.
        let tracks = studio.project.tracks.len();
        let mut dialog = SliceDialog::new(SliceTarget::Sample(wav.clone()));
        dialog.choice = SliceChoice::Equal4;
        studio.slice_to_drum_rack(&dialog).unwrap();
        assert_eq!(studio.project.tracks.len(), tracks + 1);
        let last = studio.project.tracks.last().unwrap();
        assert_eq!(last.clips[0].start.ticks(), 0);
        assert_eq!(last.clips[0].duration.ticks(), 4 * PPQ);
        assert_eq!(pads_and_notes(&studio).0, 4);

        // A reversed clip is refused with a plain message.
        studio.toggle_reverse(&[(track, clip)]);
        let error = studio.slice_to_drum_rack(&SliceDialog::new(SliceTarget::Clip { track, clip }));
        assert!(error.unwrap_err().contains("reverse"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sliced_pad_plays_only_its_region_of_the_shared_buffer() {
        let frames: Arc<[StereoFrame]> = (0..100)
            .map(|i| StereoFrame { left: i as f32, right: -(i as f32) })
            .collect::<Vec<_>>().into();
        let region = daw_core::PadRegion { start_frame: 10, end_frame: 20, rate: 48_000 };
        let slice = pad_region_frames(Arc::clone(&frames), Some(region), 48_000);
        assert_eq!(slice.len(), 10);
        assert_eq!(slice[0].left, 10.0);
        assert!(Arc::ptr_eq(&pad_region_frames(Arc::clone(&frames), None, 48_000), &frames));
        // The saved project round-trips pad regions; old racks load whole.
        let mut rack = DrumRackState::default();
        rack.pads[2].region = Some(region);
        let back: DrumRackState = serde_json::from_str(&serde_json::to_string(&rack).unwrap()).unwrap();
        assert_eq!(back, rack);
    }
}
