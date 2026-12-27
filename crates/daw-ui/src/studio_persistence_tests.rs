// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
#[test]
fn autosave_marks_only_success_and_ignores_a_previous_project() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.dirty = true;
    studio.recovery.restart_autosave_clock();
    let ctx = egui::Context::default();

    let (tx, rx) = autosave_mpsc::channel();
    tx.send(Err("disk full".into())).unwrap();
    studio.recovery.set_autosave_job(AutosaveJob {
        revision: Some(7),
        rx,
    });
    studio.poll_autosave(&ctx);
    assert_eq!(studio.recovery.autosaved_revision(), 0);
    assert!(studio.recovery.autosave_job().is_none());
    assert!(studio.error.as_deref().unwrap().contains("disk full"));

    let (tx, rx) = autosave_mpsc::channel();
    drop(tx);
    studio.recovery.set_autosave_job(AutosaveJob {
        revision: Some(7),
        rx,
    });
    studio.poll_autosave(&ctx);
    assert_eq!(studio.recovery.autosaved_revision(), 0);
    assert!(studio.recovery.autosave_job().is_none());
    assert!(
        studio
            .error
            .as_deref()
            .unwrap()
            .contains("stopped unexpectedly")
    );

    let (tx, rx) = autosave_mpsc::channel();
    tx.send(Ok(PathBuf::from("autosave.rusty"))).unwrap();
    studio.recovery.set_autosave_job(AutosaveJob {
        revision: Some(7),
        rx,
    });
    studio.poll_autosave(&ctx);
    assert_eq!(studio.recovery.autosaved_revision(), 7);

    let (tx, rx) = autosave_mpsc::channel();
    studio.recovery.set_autosave_job(AutosaveJob {
        revision: Some(8),
        rx,
    });
    let mut project = studio.project.clone();
    project.name = "Next song".into();
    studio.install_project(
        PathBuf::from("next.rusty"),
        project,
        HashMap::new(),
        Vec::new(),
    );
    assert!(studio.recovery.autosave_job().unwrap().revision.is_none());
    tx.send(Ok(PathBuf::from("old-song.rusty"))).unwrap();
    studio.poll_autosave(&ctx);
    assert_eq!(
        studio.recovery.autosaved_revision(),
        studio.history.revision()
    );
    assert!(studio.recovery.autosave_job().is_none());
}

#[test]
fn native_project_open_and_save_keep_existing_data_on_invalid_paths() {
    let dir = std::env::temp_dir().join(format!("rusty-persistence-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.name = "Safe project".into();
    let path = dir.join("song.rusty");
    studio.project_path = Some(path.clone());
    studio.dirty = true;
    studio.save_project(false);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);

    let corrupt = dir.join("corrupt.rusty");
    std::fs::write(&corrupt, b"{").unwrap();
    studio.load_project_path(corrupt);
    assert!(studio.error.is_some());
    assert_eq!(studio.project.name, "Safe project");
    assert_eq!(studio.project_path.as_ref(), Some(&path));

    let legacy = dir.join("old.slate.json");
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&legacy, &bytes).unwrap();
    studio.load_project_path(legacy.clone());
    assert!(
        studio
            .error
            .as_deref()
            .unwrap()
            .contains(".rusty extension")
    );
    assert_eq!(studio.project_path.as_ref(), Some(&path));
    studio.project_path = Some(legacy.clone());
    studio.project.name = "Do not overwrite".into();
    studio.save_project(false);
    assert!(
        studio
            .error
            .as_deref()
            .unwrap()
            .contains(".rusty extension")
    );
    assert!(studio.save_job.is_none());
    assert_eq!(std::fs::read(&legacy).unwrap(), bytes);

    studio.load_project_path(path);
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(studio.project.name, "Safe project");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn atomic_save_preserves_complete_file_and_leaves_no_temps() {
    let base = std::env::temp_dir().join(format!("rustie-atomic-save-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let dest = base.join("recording-project.rusty");
    std::fs::write(&dest, b"{old}").unwrap();
    let next = b"{\"project\":\"new\",\"tracks\":[1,2,3]}";
    atomic_save_project(&dest, next).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), next);
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1);
    let _ = std::fs::remove_file(dest);
    let _ = std::fs::remove_dir(base);
}

#[test]
fn save_as_uses_a_project_folder_unless_already_inside_it() {
    assert_eq!(
        project_folder_target(Path::new("/music/Song.rusty")).unwrap(),
        PathBuf::from("/music/Song/Song.rusty")
    );
    assert_eq!(
        project_folder_target(Path::new("/music/Song/Song.rusty")).unwrap(),
        PathBuf::from("/music/Song/Song.rusty")
    );
    assert!(project_folder_target(Path::new("/music/Song.slate.json")).is_err());
}

fn media_test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rusty-220-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_media_take(path: &Path, sample: f32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut wav = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for _ in 0..512 {
        wav.write_sample(sample).unwrap();
        wav.write_sample(-sample).unwrap();
    }
    wav.finalize().unwrap();
}

fn media_track(id: u64, clip_id: u64, source: PathBuf) -> Track {
    let mut track = Track::new(id, "Audio", TrackKind::Audio);
    track.clips.push(Clip {
        id: clip_id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(AudioClip::new(source)),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    track
}

#[test]
fn collect_all_and_save_copies_media_and_matches_export_after_reopen() {
    let dir = media_test_dir("collect");
    let source = dir.join("Samples/take.wav");
    write_media_take(&source, 0.25);
    let original = std::fs::read(&source).unwrap();
    let project_dir = dir.join("Song");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_file = project_dir.join("Song.rusty");

    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Song", daw_core::time::Tempo::default());
    studio
        .project
        .tracks
        .push(media_track(1, 2, source.clone()));
    studio.project_path = Some(project_file.clone());
    studio.dirty = true;
    studio.decode_cached(&source).unwrap();
    let before = dir.join("before.wav");
    let graph = studio.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &before, 48_000).unwrap();

    studio.start_save_with_media(project_file.clone(), true);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    assert_eq!(
        std::fs::read(&source).unwrap(),
        original,
        "collect changed the external source"
    );
    let collected = project_dir.join("media/take.wav");
    assert_eq!(std::fs::read(&collected).unwrap(), original);
    let saved = std::fs::read_to_string(&project_file).unwrap();
    assert!(saved.contains("media/take.wav"), "{saved}");
    assert!(
        !saved.contains(&source.to_string_lossy().to_string()),
        "{saved}"
    );
    let manifest = crate::project_media::read_manifest(&project_file).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert!(!manifest.assets[0].path.is_absolute());

    let mut reopened = Studio::with_sample_rate(48_000);
    reopened.load_project_path(project_file.clone());
    assert!(reopened.error.is_none(), "{:?}", reopened.error);
    assert!(reopened.missing_media.files().is_empty());
    let after = dir.join("after.wav");
    let graph = reopened.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &after, 48_000).unwrap();
    assert_eq!(
        std::fs::read(&before).unwrap(),
        std::fs::read(&after).unwrap(),
        "export changed after collect and cold reopen"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn save_as_keeps_the_checksum_of_a_missing_file() {
    let dir = media_test_dir("saveas");
    let source = dir.join("external/take.wav");
    write_media_take(&source, 0.2);
    let old_dir = dir.join("Old");
    std::fs::create_dir_all(&old_dir).unwrap();
    let old_file = old_dir.join("Song.rusty");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Song", daw_core::time::Tempo::default());
    studio
        .project
        .tracks
        .push(media_track(1, 2, source.clone()));
    studio.project_path = Some(old_file.clone());
    studio.dirty = true;
    studio.decode_cached(&source).unwrap();
    studio.start_save_with_media(old_file.clone(), false);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let expected = crate::project_media::read_manifest(&old_file)
        .unwrap()
        .assets[0]
        .clone();

    std::fs::remove_file(&source).unwrap();
    let new_dir = dir.join("New");
    let new_file = new_dir.join("Song.rusty");
    studio.start_save_with_media(new_file.clone(), false);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let carried = crate::project_media::read_manifest(&new_file).unwrap();
    assert_eq!(carried.assets.len(), 1);
    assert_eq!(carried.assets[0].path, source);
    assert_eq!(carried.assets[0].quick_xxh3, expected.quick_xxh3);
    assert_eq!(carried.assets[0].full_xxh3_128, expected.full_xxh3_128);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_foreign_manifest_does_not_block_the_project_save() {
    let dir = media_test_dir("foreign");
    let project_dir = dir.join("Song");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_file = project_dir.join("Song.rusty");
    let foreign = project_dir.join("manifest.json");
    std::fs::write(&foreign, b"another tool's manifest").unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Song", daw_core::time::Tempo::default());
    studio.project_path = Some(project_file.clone());
    studio.dirty = true;
    studio.start_save_with_media(project_file.clone(), false);
    studio.wait_for_save();
    assert!(project_file.exists());
    assert_eq!(std::fs::read(&foreign).unwrap(), b"another tool's manifest");
    assert!(
        studio
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("media manifest was left untouched"),
        "{:?}",
        studio.error
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn missing_external_media_relinks_by_hash_or_skips_silently() {
    let dir = media_test_dir("relink");
    let source = dir.join("external/take.wav");
    write_media_take(&source, 0.3);
    let project_dir = dir.join("Song");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_file = project_dir.join("Song.rusty");

    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Song", daw_core::time::Tempo::default());
    studio
        .project
        .tracks
        .push(media_track(1, 2, source.clone()));
    studio.project_path = Some(project_file.clone());
    studio.dirty = true;
    studio.decode_cached(&source).unwrap();
    let before = dir.join("before.wav");
    let graph = studio.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &before, 48_000).unwrap();
    studio.start_save_with_media(project_file.clone(), false);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let manifest = crate::project_media::read_manifest(&project_file).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert!(manifest.assets[0].path.is_absolute());

    let renamed = dir.join("external/renamed.wav");
    std::fs::rename(&source, &renamed).unwrap();
    let mut reopened = Studio::with_sample_rate(48_000);
    reopened.load_project_path(project_file.clone());
    assert_eq!(reopened.missing_media.files().len(), 1);
    assert!(reopened.missing_media.files()[0].expected.is_some());

    // Skip keeps the reference and renders silence instead of failing.
    let skipped = dir.join("skipped.wav");
    let graph = reopened.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(
        graph,
        &ArrangementSchedule::default(),
        512,
        &skipped,
        48_000,
    )
    .unwrap();
    let mut wav = hound::WavReader::open(&skipped).unwrap();
    assert!(
        wav.samples::<f32>()
            .all(|sample| sample.unwrap().abs() < 1e-6)
    );
    assert!(matches!(
        &reopened.project.tracks[0].clips[0].kind,
        ClipKind::Audio(audio) if audio.source == source
    ));

    reopened.relink_missing_media(&source, renamed.clone());
    assert!(reopened.error.is_none(), "{:?}", reopened.error);
    assert!(reopened.missing_media.files().is_empty());
    assert!(matches!(
        &reopened.project.tracks[0].clips[0].kind,
        ClipKind::Audio(audio) if audio.source == renamed
    ));
    // Saving after relink drops the stale path instead of accumulating it.
    reopened.start_save_with_media(project_file.clone(), false);
    reopened.wait_for_save();
    let manifest = crate::project_media::read_manifest(&project_file).unwrap();
    assert_eq!(manifest.assets.len(), 1);
    assert_eq!(manifest.assets[0].path, renamed);
    let after = dir.join("after.wav");
    let graph = reopened.compiled_graph_with_live(false).unwrap();
    render_mix_to_wav(graph, &ArrangementSchedule::default(), 512, &after, 48_000).unwrap();
    assert_eq!(
        std::fs::read(&before).unwrap(),
        std::fs::read(&after).unwrap(),
        "relinked project does not match the original export"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_save_without_a_plugins_latest_state_is_written_but_stays_unsaved() {
    let dir = media_test_dir("uncaptured");
    let path = dir.join("Song.rusty");
    let mut studio = Studio::with_sample_rate(48_000);
    studio.dirty = true;
    studio.start_save(path.clone());
    studio.save_job.as_mut().unwrap().uncaptured = vec!["Synth on Keys: worker stopped".into()];
    studio.pending_after_save = Some(NewProjectTarget::Blank);
    studio.wait_for_save();
    assert!(path.is_file());
    assert_eq!(studio.project_path.as_deref(), Some(path.as_path()));
    assert!(studio.dirty, "the file lacks the plug-in's settings");
    assert!(studio.error.as_deref().unwrap().contains("Synth on Keys"));
    std::fs::remove_dir_all(dir).unwrap();
}
