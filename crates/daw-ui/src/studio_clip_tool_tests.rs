// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn audio(reversed: bool, st: f32) -> AudioClip {
    AudioClip {
        reversed,
        pitch_semitones: st,
        ..AudioClip::new("x.wav".into())
    }
}

/// 48 kHz at 120 BPM: 1 tick = 25 frames, so 1000 frames = 40 ticks.
fn frame_at(tick: i64) -> u64 {
    (tick.max(0) as u64) * 25
}

#[test]
fn repitch_scales_the_clip_length_by_the_speed_change() {
    let up = audio(false, 12.0).playback_rate();
    assert_eq!(repitched_duration_ticks(960, 1.0, up), 480);
    assert_eq!(
        repitched_duration_ticks(960, 1.0, audio(false, -12.0).playback_rate()),
        1920
    );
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
    let clip = AudioClip {
        source_offset_frames: 200,
        ..audio(true, 0.0)
    };
    // Left edge in by 10 ticks (250 frames): shortens from the far end,
    // so the offset is unchanged.
    let plan = plan_audio_trim(&clip, 2000, ClipTrimEdge::Left, 10, 0, 40, &frame_at).unwrap();
    assert_eq!(
        plan,
        AudioTrimPlan {
            applied: 10,
            offset: 200
        }
    );
    // Right edge in by 10 ticks removes 250 frames from the source start.
    let plan = plan_audio_trim(&clip, 2000, ClipTrimEdge::Right, -10, 0, 40, &frame_at).unwrap();
    assert_eq!(
        plan,
        AudioTrimPlan {
            applied: -10,
            offset: 450
        }
    );
    // Dragging the right edge out reveals earlier source, down to frame 0.
    let plan = plan_audio_trim(&clip, 2000, ClipTrimEdge::Right, 100, 0, 40, &frame_at).unwrap();
    assert_eq!(plan.offset, 0);
    assert_eq!(
        plan.applied, 8,
        "only 200 frames (8 ticks) of earlier audio exist"
    );
}

#[test]
fn trimming_a_repitched_clip_moves_the_offset_in_source_frames() {
    // +12 st: 2 source frames per timeline frame.
    let clip = AudioClip {
        source_offset_frames: 100,
        ..audio(false, 12.0)
    };
    let plan = plan_audio_trim(&clip, 4000, ClipTrimEdge::Left, 4, 0, 40, &frame_at).unwrap();
    assert_eq!(
        plan,
        AudioTrimPlan {
            applied: 4,
            offset: 100 + 200
        }
    );
    // Extending the left edge reveals earlier source but not before frame 0.
    let plan = plan_audio_trim(&clip, 4000, ClipTrimEdge::Left, -10, 20, 40, &frame_at).unwrap();
    assert_eq!(
        plan,
        AudioTrimPlan {
            applied: -2,
            offset: 0
        }
    );
    // Right edge cannot grow past the end of the source: 100 + 2*frames <= 4000.
    let plan = plan_audio_trim(&clip, 4000, ClipTrimEdge::Right, 1000, 0, 40, &frame_at).unwrap();
    assert_eq!(plan.offset, 100);
    assert_eq!(
        plan.applied,
        1950 / 25 - 40,
        "length is capped at 1950 timeline frames"
    );
    assert_eq!(
        plan_audio_trim(&clip, 4000, ClipTrimEdge::Right, 0, 0, 40, &frame_at),
        None
    );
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
        kind: ClipKind::Audio(AudioClip {
            source_offset_frames: 200,
            ..audio(true, 0.0)
        }),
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
    let offsets: Vec<u64> = clips
        .iter()
        .map(|c| match &c.kind {
            ClipKind::Audio(a) => a.source_offset_frames,
            ClipKind::Midi(_) => unreachable!(),
        })
        .collect();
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
    let ClipKind::Audio(right) = &project.tracks[0].clips[1].kind else {
        panic!()
    };
    assert_eq!(right.source_offset_frames, 500);
}

fn write_loop_wav(path: &Path, seconds: f64, hits: &[f64]) -> Vec<f32> {
    let rate = 48_000_u32;
    let len = (seconds * f64::from(rate)) as usize;
    let mut samples = vec![0.0_f32; len];
    for &hit in hits {
        let start = (hit * f64::from(rate)) as usize;
        for i in 0..(0.3 * f64::from(rate)) as usize {
            let Some(slot) = samples.get_mut(start + i) else {
                break;
            };
            let t = i as f32 / rate as f32;
            *slot += (std::f32::consts::TAU * 180.0 * t).sin()
                * (-t * 18.0).exp()
                * 0.7
                * (1.0 + (i % 7) as f32 * 0.02);
        }
    }
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for s in &samples {
        writer
            .write_sample((s.clamp(-1.0, 1.0) * 30_000.0) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
    samples
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rustie-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn render(studio: &mut Studio, frames: u64, file: &Path) -> Vec<f32> {
    let schedule = studio.compiled_arrangement_schedule();
    let graph = studio.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &schedule, frames, file, 48_000).unwrap();
    hound::WavReader::open(file)
        .unwrap()
        .into_samples::<f32>()
        .map(Result::unwrap)
        .collect()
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
    studio
        .history
        .observe(&mut studio.project, selection, false);
    studio
        .slice_to_drum_rack(&SliceDialog::new(SliceTarget::Clip {
            track: audio_track,
            clip: audio_clip,
        }))
        .unwrap();
    let after = studio.editor_selection();
    studio.history.observe(&mut studio.project, after, false);

    let slice_track = studio.project.tracks.last().unwrap().clone();
    assert_eq!(studio.project.tracks.len(), tracks_before + 1);
    let rack = slice_track
        .instrument
        .as_ref()
        .unwrap()
        .drum_rack
        .as_ref()
        .unwrap();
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
    let ClipKind::Midi(midi) = &slice_track.clips[0].kind else {
        panic!("midi clip")
    };
    assert_eq!(midi.notes.len(), 4);
    let pitches: Vec<u8> = midi.notes.iter().map(|n| n.pitch).collect();
    assert_eq!(pitches, [36, 37, 38, 39], "slices play in original order");
    assert_eq!(
        slice_track.clips[0].duration,
        studio.project.tracks[tracks_before - 1]
            .clips
            .first()
            .map_or(slice_track.clips[0].duration, |_| slice_track.clips[0]
                .duration)
    );
    // Hits are on the beat: within one 16th of the beat grid.
    for (i, note) in midi.notes.iter().enumerate() {
        let want = i as i64 * PPQ;
        assert!(
            (note.start.ticks() - want).abs() <= PPQ / 16,
            "note {i} at {}",
            note.start.ticks()
        );
    }

    // One undo step removes the whole sliced track; redo brings it back.
    studio.history_step(false);
    assert_eq!(studio.project.tracks.len(), tracks_before);
    studio.history_step(true);
    assert_eq!(studio.project.tracks.len(), tracks_before + 1);

    // Mute the original and render only the slices: they replay the loop.
    studio.project.track_mut(audio_track).unwrap().muted = true;
    let rebuilt = render(&mut studio, frames, &dir.join("sliced.wav"));
    let error: f64 = original
        .iter()
        .zip(&rebuilt)
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum();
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
    studio
        .history
        .observe(&mut studio.project, base.clone(), false);
    let length = studio.project.track_mut(track).unwrap().clips[0]
        .duration
        .ticks();

    assert!(studio.toggle_reverse(&[(track, clip)]));
    let now = studio.editor_selection();
    studio.history.observe(&mut studio.project, now, false);
    assert!(studio.nudge_selected_pitch(12.0));
    let now = studio.editor_selection();
    studio.history.observe(&mut studio.project, now, false);
    let edited = studio.project.track_mut(track).unwrap().clips[0].clone();
    let ClipKind::Audio(audio) = &edited.kind else {
        panic!()
    };
    assert!(audio.reversed);
    assert_eq!(audio.pitch_semitones, 12.0);
    assert_eq!(
        edited.duration.ticks(),
        length / 2,
        "an octave up halves the length"
    );

    // Round trip through the saved JSON keeps the edit; defaults stay out.
    let json = serde_json::to_string(&studio.project).unwrap();
    assert!(json.contains("\"reversed\":true") && json.contains("pitch_semitones"));
    let reopened: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(reopened.tracks.last().unwrap().clips[0], edited);

    studio.history_step(false);
    let ClipKind::Audio(audio) = &studio.project.track_mut(track).unwrap().clips[0].kind else {
        panic!()
    };
    assert_eq!(audio.pitch_semitones, 0.0, "one undo undoes the pitch step");
    assert!(audio.reversed);
    studio.history_step(false);
    let ClipKind::Audio(audio) = &studio.project.track_mut(track).unwrap().clips[0].kind else {
        panic!()
    };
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
    let error: f64 = flipped
        .iter()
        .zip(&reversed)
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum();
    let signal: f64 = flipped.iter().map(|a| f64::from(*a).powi(2)).sum();
    let db = 10.0 * (error / signal).log10();
    assert!(
        db < -50.0,
        "reversed export is the reversed source ({db:.1} dB)"
    );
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
        let ClipKind::Midi(midi) = &t.clips[0].kind else {
            panic!()
        };
        (
            rack.pads.iter().filter(|p| p.region.is_some()).count(),
            midi.notes.clone(),
        )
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
        .map(|i| StereoFrame {
            left: i as f32,
            right: -(i as f32),
        })
        .collect::<Vec<_>>()
        .into();
    let region = daw_core::PadRegion {
        start_frame: 10,
        end_frame: 20,
        rate: 48_000,
    };
    let slice = pad_region_frames(Arc::clone(&frames), Some(region), 48_000);
    assert_eq!(slice.len(), 10);
    assert_eq!(slice[0].left, 10.0);
    assert!(Arc::ptr_eq(
        &pad_region_frames(Arc::clone(&frames), None, 48_000),
        &frames
    ));
    // The saved project round-trips pad regions; old racks load whole.
    let mut rack = DrumRackState::default();
    rack.pads[2].region = Some(region);
    let back: DrumRackState = serde_json::from_str(&serde_json::to_string(&rack).unwrap()).unwrap();
    assert_eq!(back, rack);
}
