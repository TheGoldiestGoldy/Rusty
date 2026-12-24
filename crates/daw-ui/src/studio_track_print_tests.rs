// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn wait_for_print(studio: &mut Studio) {
    let until = Instant::now() + Duration::from_secs(8);
    while studio.track_print_job.is_some() {
        assert!(Instant::now() < until, "track render timed out");
        studio.poll_track_print();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(studio.error.is_none(), "{:?}", studio.error);
}

fn capture(studio: &mut Studio) -> Vec<f32> {
    let compiled = studio.compiled_plugin_export_graph().unwrap();
    let schedule = studio.compiled_arrangement_schedule();
    let mut pcm = Vec::new();
    stream_export(compiled, &schedule, 0, 24_000, false, |chunk| {
        pcm.extend_from_slice(chunk);
        Ok(())
    })
    .unwrap();
    pcm
}

#[test]
fn frozen_audio_keeps_mixer_automation_and_only_taps_to_active_monitors() {
    let directory = std::env::temp_dir().join(format!("rusty-frozen-tap-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let wav = directory.join("render.wav");
    write_export_wav(
        &wav,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(vec![0.25; 4096])),
    )
    .unwrap();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("Frozen mixer", Tempo::default());
    let source = Track::new(1, "Input", TrackKind::Audio);
    let mut frozen = Track::new(2, "Frozen", TrackKind::Audio);
    let mut listener = Track::new(3, "Listener", TrackKind::Audio);
    let tap = |track_id| {
        Some(AudioInputTap::Track {
            track_id,
            stage: TrackTapStage::PostFx,
        })
    };
    frozen.input_tap = tap(source.id);
    listener.input_tap = tap(frozen.id);
    frozen.frozen = Some(daw_core::FrozenRender {
        path: wav,
        frames: 2048,
    });
    frozen.live_inserts.push(daw_core::ClapLiveInsert {
        uid: 4,
        bundle: "unused.clap".into(),
        class_id: "unused".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    for (target, value) in [
        (AutomationTarget::Volume, 0.5),
        (AutomationTarget::Pan, -1.0),
    ] {
        let mut lane = AutomationLane::new(target);
        lane.set_point(MusicalTime::ZERO, value);
        frozen.automation.push(lane);
    }
    let audio_node = Studio::track_audio_node(frozen.id).unwrap();
    let insert_bus = Studio::live_audio_bus_node(frozen.id).unwrap();
    let monitor = Studio::monitor_node(frozen.id).unwrap();
    assert_eq!(Studio::track_mix_nodes(&frozen, false), [audio_node]);
    assert_eq!(Studio::track_mix_nodes(&frozen, true), [insert_bus]);
    studio.project.tracks = vec![source, frozen, listener];

    let graph = studio.compiled_graph_with_live(true).unwrap();
    assert!(graph.node_ids().any(|id| id == audio_node));
    assert!(graph.node_ids().all(|id| id != monitor && id != insert_bus));
    let listener_tap = Studio::tap_input_node(3).unwrap();
    assert!(graph.delay_for_route(audio_node, listener_tap).is_some());
    drop(graph);

    let curves = studio.compiled_automation_curves();
    assert_eq!(curves.len(), 2);
    assert!(curves.iter().all(|curve| curve.node == audio_node));
    let pcm = capture(&mut studio);
    assert_eq!(&pcm[..2], &[0.125, 0.0]);

    studio.view = View::Session;
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert!(graph.node_ids().any(|id| id == monitor));
    assert!(graph.node_ids().any(|id| id == insert_bus));
    studio.view = View::Arrangement;
    studio.change_frozen_track(2, false).unwrap();
    assert_eq!(studio.project.tracks[1].input_tap, tap(1));
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert!(graph.node_ids().any(|id| id == monitor));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn group_bounce_keeps_nested_audio_and_transfers_nested_solo() {
    let directory =
        std::env::temp_dir().join(format!("rusty-nested-bounce-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let wav = directory.join("nested.wav");
    write_export_wav(
        &wav,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(vec![0.25; 4096])),
    )
    .unwrap();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("Nested bounce", Tempo::default());
    studio.project_path = Some(directory.join("Song.rusty"));
    studio.next_id = 100;
    let group = Track::new(1, "Outer", TrackKind::Group);
    let mut subgroup = Track::new(2, "Inner", TrackKind::Group);
    subgroup.group_id = Some(1);
    subgroup.volume = 0.5;
    let mut nested = Track::new(3, "Nested source", TrackKind::Audio);
    nested.group_id = Some(2);
    nested.solo = true;
    nested.clips.push(printed_clip(4, wav, 0, PPQ));
    let unrelated = Track::new(5, "Unrelated", TrackKind::Audio);
    studio.project.tracks = vec![group, subgroup, nested, unrelated];

    let reference = capture(&mut studio);
    assert_eq!(&reference[..2], &[0.125, 0.125]);
    studio.print_track(1, TrackPrint::Bounce).unwrap();
    wait_for_print(&mut studio);
    assert!(
        !studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == 3)
            .unwrap()
            .solo
    );
    assert!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == 100)
            .unwrap()
            .solo
    );
    assert_eq!(capture(&mut studio), reference);
    studio.history_step(false);
    assert!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == 3)
            .unwrap()
            .solo
    );
    assert_eq!(capture(&mut studio), reference);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn consolidate_rejects_a_frozen_track_before_any_mutation() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project_path = Some(std::env::temp_dir().join("song.rusty"));
    studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
        path: "frozen.wav".into(),
        frames: 1,
    });
    studio.arrangement_selection = vec![2];
    studio.selected_clip = Some(2);
    let before = studio.project.clone();
    let error = studio.print_track(1, TrackPrint::Consolidate).unwrap_err();
    assert!(error.contains("unfreeze"), "{error}");
    assert_eq!(studio.project, before);
}

#[test]
fn audio_consolidate_replaces_the_selection_with_one_exact_length_clip() {
    let directory = std::env::temp_dir().join(format!("rusty-consolidate-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let wav = directory.join("tone.wav");
    write_export_wav(
        &wav,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(vec![0.25; 96_000])),
    )
    .unwrap();

    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("Consolidate", Tempo::default());
    studio.project_path = Some(directory.join("Song.rusty"));
    studio.next_id = 100;
    studio.decode_cached(&wav).unwrap();
    let mut track = Track::new(1, "Guitar", TrackKind::Audio);
    let mut first = printed_clip(4, wav.clone(), 0, PPQ);
    let mut second = printed_clip(5, wav.clone(), 2 * PPQ, 3 * PPQ);
    if let (ClipKind::Audio(a), ClipKind::Audio(b)) = (&mut first.kind, &mut second.kind) {
        a.source_offset_frames = 0;
        b.source_offset_frames = 0;
    }
    track.clips = vec![first, second];
    track
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    studio.project.tracks = vec![track];
    studio.arrangement_selection = vec![4, 5];
    studio.selected_clip = Some(5);

    studio.print_track(1, TrackPrint::Consolidate).unwrap();
    wait_for_print(&mut studio);
    let track = &studio.project.tracks[0];
    assert_eq!(track.clips.len(), 1);
    assert_eq!(track.clips[0].start.ticks(), 0);
    assert_eq!(
        track.clips[0].duration.ticks(),
        3 * PPQ,
        "the consolidated clip spans the exact selected range"
    );
    assert_eq!(
        track.effects.len(),
        1,
        "the original channel chain stays editable"
    );
    assert_eq!(studio.arrangement_selection, vec![track.clips[0].id]);
    assert!(wav.exists(), "the source media is unchanged");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn frozen_media_reopens_after_a_relative_save_project_move_and_save_as() {
    let directory =
        PathBuf::from("target").join(format!("rusty-freeze-path-{}", std::process::id()));
    let original = directory.join("original");
    let moved = directory.join("moved");
    fs::create_dir_all(&original).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project_path = Some(original.join("Song.rusty"));
    let track = studio.project.tracks[0].id;
    assert_eq!(studio.project.tracks[0].kind, TrackKind::Midi);
    studio.print_track(track, TrackPrint::Freeze).unwrap();
    wait_for_print(&mut studio);
    let frozen_pcm = capture(&mut studio);
    assert!(frozen_pcm.iter().any(|sample| sample.abs() > 0.01));
    studio.save_project(false);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let saved = load_project_bytes(&fs::read(original.join("Song.rusty")).unwrap()).unwrap();
    let render = saved.project.tracks[0].frozen.as_ref().unwrap();
    assert!(render.path.starts_with("media"));

    fs::rename(&original, &moved).unwrap();
    studio.load_project_path(moved.join("Song.rusty"));
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(capture(&mut studio), frozen_pcm);

    let destination = directory.join("Copy.rusty");
    studio.start_save(destination.clone());
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(capture(&mut studio), frozen_pcm);
    studio.load_project_path(destination);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(capture(&mut studio), frozen_pcm);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn brief201_legacy_frozen_path_opens_and_prepares_media_at_open_and_boot() {
    let directory =
        PathBuf::from("target").join(format!("rusty-legacy-freeze-path-{}", std::process::id()));
    let media = directory.join("media");
    fs::create_dir_all(&media).unwrap();
    let wav = media.join("frozen.wav");
    write_export_wav(
        &wav,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(vec![0.25; 4096])),
    )
    .unwrap();
    let wav_absolute = std::path::absolute(&wav).unwrap();
    let project_path = directory.join("Song.rusty");
    let mut project = Project::new("Legacy freeze", Tempo::default());
    let mut frozen_track = Track::new(1, "Frozen", TrackKind::Audio);
    frozen_track.frozen = Some(daw_core::FrozenRender {
        path: wav.clone(),
        frames: 2048,
    });
    project.tracks.push(frozen_track);
    fs::write(&project_path, serde_json::to_vec(&project).unwrap()).unwrap();

    // The early writer saved a path prefixed with the project's relative folder.
    // Boot receives a relative argument and File Open may receive an absolute one.
    let boot =
        load_project_for_boot(project_path.clone(), 48_000, true, &BootCounter::default()).unwrap();
    assert!(boot.missing.is_empty(), "{:?}", boot.missing);
    assert!(boot.media.contains_key(&wav_absolute));
    let mut studio = Studio::with_sample_rate(48_000);
    studio.load_project_path(std::path::absolute(&project_path).unwrap());
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert!(studio.media.contains_key(&wav_absolute));
    assert_eq!(&capture(&mut studio)[..2], &[0.25, 0.25]);

    // Current portable form is preferred and missing frozen media is reported at Open.
    let frozen = project.tracks[0].frozen.as_mut().unwrap();
    frozen.path = PathBuf::from("media").join("frozen.wav");
    fs::write(&project_path, serde_json::to_vec(&project).unwrap()).unwrap();
    studio.load_project_path(project_path.clone());
    assert!(studio.media.contains_key(&wav_absolute));
    fs::remove_file(wav).unwrap();
    studio.load_project_path(project_path.clone());
    assert!(
        studio
            .error
            .as_deref()
            .is_some_and(|error| error.contains("frozen.wav"))
    );
    let boot = load_project_for_boot(project_path, 48_000, true, &BootCounter::default()).unwrap();
    assert_eq!(boot.missing.len(), 1);
    assert!(
        boot.missing[0]
            .path
            .to_string_lossy()
            .contains("frozen.wav")
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn brief201_legacy_frozen_fallback_stays_inside_project_and_prefers_portable_path() {
    let directory =
        std::env::temp_dir().join(format!("rusty-freeze-fallback-{}", std::process::id()));
    let project = directory.join("project");
    fs::create_dir_all(project.join("media")).unwrap();
    let outside = directory.join("outside.wav");
    fs::write(&outside, []).unwrap();
    let legacy = project.join("media").join("old.wav");
    std::os::unix::fs::symlink(&outside, &legacy).unwrap();
    let saved = Path::new("project/media/old.wav");
    let primary = project.join(saved);

    assert_eq!(
        Studio::resolve_relative_frozen_path(&project, saved),
        primary
    );
    fs::remove_file(&legacy).unwrap();
    fs::write(&legacy, []).unwrap();
    assert_eq!(
        Studio::resolve_relative_frozen_path(&project, saved),
        legacy
    );

    fs::create_dir_all(primary.parent().unwrap()).unwrap();
    fs::write(&primary, []).unwrap();
    assert_eq!(
        Studio::resolve_relative_frozen_path(&project, saved),
        primary
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn brief201_whole_track_and_group_bounce_keep_calibrated_leading_frames() {
    let directory =
        std::env::temp_dir().join(format!("rusty-calibrated-bounce-{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let wav = directory.join("source.wav");
    let mut source = vec![0.0; 4096];
    source[..32].fill(0.25);
    write_export_wav(
        &wav,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(source)),
    )
    .unwrap();

    for grouped in [false, true] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Calibrated bounce", Tempo::default());
        studio.project_path = Some(directory.join("Song.rusty"));
        studio.next_id = 100;
        let mut track = Track::new(2, "Source", TrackKind::Audio);
        let mut clip = printed_clip(3, wav.clone(), PPQ / 4, PPQ / 2);
        let ClipKind::Audio(audio) = &mut clip.kind else {
            unreachable!()
        };
        audio.placement_offset_ns = -1_000_000;
        track.clips.push(clip);
        if grouped {
            track.group_id = Some(1);
            studio
                .project
                .tracks
                .push(Track::new(1, "Parent", TrackKind::Group));
        }
        studio.project.tracks.push(track);

        let reference = capture(&mut studio);
        let first = 2 * (6000 - 48);
        assert_eq!(&reference[first..first + 2], &[0.25, 0.25]);
        let target = if grouped { 1 } else { 2 };
        studio.print_track(target, TrackPrint::Bounce).unwrap();
        wait_for_print(&mut studio);
        assert!(
            capture(&mut studio) == reference,
            "bounce moved or lost audio"
        );

        // Explicit ranges must keep their authored bounds, even if a clip began early.
        studio.arrangement_selection.clear();
        studio.selected_clip = Some(3);
        studio
            .print_track(target, TrackPrint::BounceSelection)
            .unwrap();
        let pending = studio.track_print_job.as_ref().unwrap();
        assert_eq!((pending.start_tick, pending.end_tick), (PPQ / 4, PPQ / 2));
        wait_for_print(&mut studio);

        studio.arrangement_selection.clear();
        studio.selected_clip = None;
        studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
            start: MusicalTime::from_ticks(PPQ / 4),
            end: MusicalTime::from_ticks(PPQ / 2),
            enabled: true,
        });
        studio
            .print_track(target, TrackPrint::BounceSelection)
            .unwrap();
        let pending = studio.track_print_job.as_ref().unwrap();
        assert_eq!((pending.start_tick, pending.end_tick), (PPQ / 4, PPQ / 2));
        wait_for_print(&mut studio);
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
#[ignore = "requires /usr/lib/clap/lsp-plugins.clap and RUSTY_PLUGIN_WORKER"]
fn frozen_lsp_track_replays_the_same_samples_without_an_insert_worker() {
    let directory = std::env::temp_dir().join(format!("rusty-frozen-lsp-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let source = directory.join("source.wav");
    write_export_wav(
        &source,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(vec![0.25; 4096])),
    )
    .unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("Track freeze", Tempo::default());
    studio.project_path = Some(directory.join("Song.rusty"));
    let mut track = Track::new(1, "Limiter", TrackKind::Audio);
    track.clips.push(printed_clip(2, source, 0, PPQ));
    track.live_inserts.push(daw_core::ClapLiveInsert {
        uid: 3,
        bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
        class_id: "in.lsp-plug.limiter_stereo".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    studio.project.tracks.push(track);
    let reference = capture(&mut studio);
    assert!(reference.iter().any(|sample| sample.abs() > 0.01));
    studio.print_track(1, TrackPrint::Freeze).unwrap();
    wait_for_print(&mut studio);
    let frozen = studio.compiled_graph_with_live(true).unwrap();
    assert!(!studio.live_plugin_runtimes.contains_key(&1));
    drop(frozen);
    assert_eq!(capture(&mut studio), reference);
    studio.change_frozen_track(1, false).unwrap();
    assert_eq!(capture(&mut studio), reference);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn freeze_bounce_and_flatten_reuse_the_rendered_arrangement_samples() {
    let directory = std::env::temp_dir().join(format!("rusty-print-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = Project::new("Track print", Tempo::default());
    studio.project_path = Some(directory.join("Song.rusty"));
    studio.next_id = 100;
    let hit = directory.join("pulse.wav");
    write_export_wav(
        &hit,
        48_000,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(vec![0.25; 4096])),
    )
    .unwrap();
    let mut rack = daw_core::DrumRackState::default();
    rack.pads[0].sample = Some(daw_core::SampleRef::File { path: hit });
    let mut track = Track::new(1, "Drums", TrackKind::Midi);
    track.instrument = Some(BuiltinInstrument::drum_rack(rack));
    track.volume = 0.6;
    track.pan = -0.3;
    track.clips.push(Clip {
        id: 2,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Midi(daw_core::MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 36,
            velocity: 100,
            muted: false,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
        }])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    studio.project.tracks.push(track);
    studio.project.tracks[0].solo = true;
    let original = capture(&mut studio);
    assert!(original.iter().any(|sample| sample.abs() > 0.01));
    studio.print_track(1, TrackPrint::Bounce).unwrap();
    wait_for_print(&mut studio);
    assert!(studio.project.tracks[0].muted);
    assert_eq!(studio.project.tracks[1].kind, TrackKind::Audio);
    assert_eq!(capture(&mut studio), original);
    studio.history_step(false);
    assert_eq!(studio.project.tracks.len(), 1);
    assert!(!studio.project.tracks[0].muted);
    studio.history_step(true);
    assert_eq!(capture(&mut studio), original);
    studio.history_step(false);
    studio.print_track(1, TrackPrint::Freeze).unwrap();
    wait_for_print(&mut studio);
    assert!(studio.project.tracks[0].frozen.is_some());
    assert_eq!(capture(&mut studio), original);
    studio.change_frozen_track(1, false).unwrap();
    assert_eq!(capture(&mut studio), original);
    studio.print_track(1, TrackPrint::Freeze).unwrap();
    wait_for_print(&mut studio);
    studio.change_frozen_track(1, true).unwrap();
    assert!(studio.project.tracks[0].frozen.is_none());
    assert_eq!(studio.project.tracks[0].kind, TrackKind::Audio);
    assert_eq!(capture(&mut studio), original);
    fs::remove_dir_all(directory).unwrap();
}
