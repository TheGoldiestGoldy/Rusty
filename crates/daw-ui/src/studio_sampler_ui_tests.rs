// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn markers_stay_ordered_inside_the_play_region() {
    let mut state = SamplerState::default();
    set_sampler_marker(&mut state, SamplerMarker::Start, 0.9);
    assert!(state.start < state.end);
    set_sampler_marker(&mut state, SamplerMarker::End, 0.1);
    assert!(state.end > state.start);
    let mut state = SamplerState::default();
    set_sampler_marker(&mut state, SamplerMarker::LoopStart, 0.8);
    set_sampler_marker(&mut state, SamplerMarker::LoopEnd, 0.2);
    assert!(state.loop_start < state.loop_end);
    set_sampler_marker(&mut state, SamplerMarker::End, 0.5);
    assert!(state.loop_end <= state.end && state.loop_start <= state.loop_end);
}

fn sine(len: usize, hz: f32, rate: u32) -> Arc<[StereoFrame]> {
    (0..len)
        .map(|i| {
            let value = (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5;
            StereoFrame {
                left: value,
                right: value,
            }
        })
        .collect::<Vec<_>>()
        .into()
}

#[test]
fn filename_note_names_are_read_from_the_stem() {
    assert_eq!(note_name_from_path(Path::new("/x/Piano_C4.wav")), Some(60));
    assert_eq!(note_name_from_path(Path::new("bass_A#2.wav")), Some(46));
    assert_eq!(note_name_from_path(Path::new("pad_Bb3.wav")), Some(58));
    assert_eq!(note_name_from_path(Path::new("no-note-here.wav")), None);
}

#[test]
fn zone_pitch_prefers_yin_and_falls_back_to_the_filename() {
    let rate = 48_000;
    let entries: Vec<(PathBuf, Arc<[StereoFrame]>)> = vec![
        (PathBuf::from("/x/take1.wav"), sine(4_096, 440.0, rate)),
        (PathBuf::from("/x/take2.wav"), sine(4_096, 440.0, rate)),
        (
            PathBuf::from("/x/Piano_C4.wav"),
            vec![StereoFrame::default(); 4_096].into(),
        ),
        (
            PathBuf::from("/x/mystery.wav"),
            vec![StereoFrame::default(); 4_096].into(),
        ),
    ];
    let paths: Vec<PathBuf> = entries.iter().map(|(path, _)| path.clone()).collect();
    let zones = zones_from_files(
        &paths,
        |sample| match sample {
            SampleRef::File { path } => entries
                .iter()
                .find(|(candidate, _)| candidate == path)
                .map(|(_, frames)| frames.clone()),
            _ => None,
        },
        rate,
        &[],
    );
    assert_eq!(zones.len(), 3, "mystery.wav has no pitch and no note name");
    assert_eq!((zones[0].key_low, zones[0].key_high), (69, 69), "YIN A4");
    assert_eq!((zones[1].key_low, zones[1].key_high), (69, 69));
    assert_eq!((zones[0].group, zones[0].seq_position), (1, 1));
    assert_eq!(
        (zones[1].group, zones[1].seq_position),
        (1, 2),
        "the same pitch alternates"
    );
    assert_eq!(zones[2].key_low, 60, "filename note name");
    assert_eq!(zones[2].group, 2, "a different pitch gets its own group");
}

#[test]
fn a_multi_file_zone_drop_is_one_undo_step() {
    let dir = std::env::temp_dir().join(format!("rusty-zone-undo-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    // Two takes of C4 join one round robin; the rest are distinct keys.
    let pitches = [261.63_f32, 261.63, 293.66, 329.63, 392.0];
    let paths: Vec<PathBuf> = pitches
        .iter()
        .enumerate()
        .map(|(index, hz)| {
            let path = dir.join(format!("piano-{index}.wav"));
            let mut writer = hound::WavWriter::create(&path, spec).unwrap();
            for i in 0..4_800 {
                let value =
                    ((i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin() * 12_000.0) as i16;
                writer.write_sample(value).unwrap();
            }
            writer.finalize().unwrap();
            path
        })
        .collect();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.open_in_sampler(paths[0].clone());
    let track = studio.selected_track.unwrap();
    let selection = studio.editor_selection();
    // Commit the open as its own history step.
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, true);
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, false);
    let before = studio.history.undo_len();

    studio.add_sampler_zones(track, &paths);
    let zones = studio
        .project
        .tracks
        .iter()
        .find(|candidate| candidate.id == track)
        .and_then(|track| track.instrument.as_ref())
        .and_then(|instrument| instrument.sampler.as_ref())
        .map(|sampler| sampler.zones.clone())
        .unwrap();
    assert_eq!(zones.len(), 5, "five piano notes become five zones");
    let keys: BTreeSet<u8> = zones.iter().map(|zone| zone.key_low).collect();
    assert_eq!(keys, BTreeSet::from([60, 62, 64, 67]));
    assert_eq!(zones[0].group, zones[1].group, "C4 takes share a group");
    assert_eq!((zones[0].seq_position, zones[1].seq_position), (1, 2));
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, true);
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, false);
    assert_eq!(
        studio.history.undo_len(),
        before + 1,
        "one gesture, one step"
    );

    studio.history.undo(&mut studio.project, selection);
    let after = studio
        .project
        .tracks
        .iter()
        .find(|candidate| candidate.id == track)
        .and_then(|track| track.instrument.as_ref())
        .and_then(|instrument| instrument.sampler.as_ref())
        .map(|sampler| sampler.zones.len())
        .unwrap();
    assert_eq!(after, 0, "one undo removes every zone from the drop");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn sampler_slice_to_keys_single_undo() {
    let dir = std::env::temp_dir().join(format!("rusty-slice-undo-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("break.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..9_600 {
        let value = ((i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin() * 12_000.0) as i16;
        writer.write_sample(value).unwrap();
    }
    writer.finalize().unwrap();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.open_in_sampler(path.clone());
    let track = studio.selected_track.unwrap();
    let sample = SampleRef::File { path };
    studio.native_samples.set_rate(48_000);
    studio.native_samples.frames(&sample, true).unwrap();
    let selection = studio.editor_selection();
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, true);
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, false);

    studio.slice_sampler(track, daw_engine::slicing::SliceMode::Equal(4));
    let slices = studio
        .project
        .tracks
        .iter()
        .find(|candidate| candidate.id == track)
        .and_then(|track| track.instrument.as_ref())
        .and_then(|instrument| instrument.sampler.as_ref())
        .map(|sampler| sampler.slices.clone())
        .unwrap();
    assert_eq!(slices.len(), 4);
    assert_eq!(
        slices.iter().map(|slice| slice.key).collect::<Vec<_>>(),
        vec![36, 37, 38, 39],
        "slices map from C1 up"
    );
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, true);
    studio
        .history
        .observe_frame(&mut studio.project, selection.clone(), false, false);
    studio.history.undo(&mut studio.project, selection);
    let after = studio
        .project
        .tracks
        .iter()
        .find(|candidate| candidate.id == track)
        .and_then(|track| track.instrument.as_ref())
        .and_then(|instrument| instrument.sampler.as_ref())
        .map(|sampler| sampler.slices.len())
        .unwrap();
    assert_eq!(after, 0, "one undo removes the whole slice map");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn open_in_sampler_makes_a_sampler_track_that_renders_offline() {
    let dir = std::env::temp_dir().join(format!("rusty-sampler-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tone.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..4_800 {
        let v = ((i as f32 * 0.05).sin() * 12_000.0) as i16;
        writer.write_sample(v).unwrap();
    }
    writer.finalize().unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    let before = studio.project.tracks.len();
    studio.open_in_sampler(path.clone());
    assert_eq!(studio.project.tracks.len(), before + 1);
    let track_id = studio.selected_track.unwrap();
    assert_eq!(studio.native_kind(track_id), Some(NativeKind::Sampler));
    assert_eq!(studio.project.track_mut(track_id).unwrap().name, "tone");
    // Offline graphs wait for the decode, so the sampler has its sample.
    assert!(studio.compiled_graph_with_live(false).is_ok());
    let sample = SampleRef::File { path };
    assert_eq!(
        studio.native_samples.status(&sample),
        NativeSampleStatus::Ready
    );
    assert_eq!(
        studio.native_samples.ready(&sample).unwrap().frames.len(),
        4_800
    );
    let text = serde_json::to_string(&studio.project).unwrap();
    assert_eq!(
        serde_json::from_str::<Project>(&text).unwrap(),
        studio.project
    );
    let _ = fs::remove_dir_all(dir);
}
