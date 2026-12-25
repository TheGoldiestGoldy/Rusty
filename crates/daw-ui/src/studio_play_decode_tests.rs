// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rusty-play-decode-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn wav(&self, name: &str, frames: u32) -> PathBuf {
        let path = self.0.join(name);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&path, spec).unwrap();
        for frame in 0..frames {
            wav.write_sample((frame % 100) as i16).unwrap();
        }
        wav.finalize().unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn clip(id: u64, source: &Path) -> Clip {
    Clip {
        id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        kind: ClipKind::Audio(AudioClip {
            source: source.to_path_buf(),
            warped: false,
            warp: None,
            source_offset_frames: 0,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }
}

/// One audio track per source, none of them decoded yet.
fn studio_with(folder: &Folder, sources: &[&Path]) -> Studio {
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.backend = Backend::Alsa;
    studio.view = View::Arrangement;
    studio.media_loader = MediaLoader::new(folder.0.join("cache"), true);
    for (at, source) in sources.iter().enumerate() {
        let id = at as u64 + 1;
        let mut track = Track::new(id, "Audio", TrackKind::Audio);
        track.clips.push(clip(100 + id, source));
        studio.project.tracks.push(track);
    }
    studio.next_id = 200;
    studio
}

fn frame(studio: &mut Studio) {
    std::thread::sleep(Duration::from_millis(2));
    studio.poll_plugin_starts(&egui::Context::default());
}

fn finish_wait(studio: &mut Studio) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while studio.plugin_starts.pending().is_some() {
        assert!(Instant::now() < deadline, "the audio never loaded");
        frame(studio);
    }
}

fn press_play_while_held(studio: &mut Studio) {
    studio.start_playback();
    assert!(!studio.playing && studio.driver.is_none());
    assert_eq!(studio.status, LOADING);
    assert_eq!(studio.graph_compiles, 0);
}

#[test]
fn play_waits_for_audio_off_the_interface_thread_and_then_plays() {
    let folder = Folder::new();
    let source = folder.wav("one.wav", 4_800);
    let gate = PrepGateGuard::media(&source, 1);
    let mut studio = studio_with(&folder, &[&source]);
    press_play_while_held(&mut studio);
    // Pressing Play again keeps the one load.
    studio.start_playback();
    frame(&mut studio);
    assert!(!studio.playing);
    gate.release();
    finish_wait(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    assert_eq!(studio.graph_compiles, 1);
    assert_eq!(studio.media_loader.decoder_calls(), 1);
    assert!(studio.media.contains_key(&source));
    assert_ne!(studio.status, LOADING);
}

#[test]
fn stop_and_pause_call_off_a_waiting_play() {
    for pause in [false, true] {
        let folder = Folder::new();
        let source = folder.wav("one.wav", 4_800);
        let gate = PrepGateGuard::media(&source, 1);
        let mut studio = studio_with(&folder, &[&source]);
        press_play_while_held(&mut studio);
        if pause {
            studio.pause_playback();
        } else {
            studio.stop_playback();
        }
        gate.release();
        for _ in 0..50 {
            frame(&mut studio);
        }
        assert!(!studio.playing);
        assert_eq!(studio.graph_compiles, 0);
        assert!(studio.media.is_empty(), "a called-off result was used");
    }
}

#[test]
fn edits_undo_and_save_during_the_wait_are_kept() {
    let folder = Folder::new();
    let first = folder.wav("first.wav", 4_800);
    let added = folder.wav("added.wav", 4_800);
    let gate = PrepGateGuard::media(&first, 1);
    let mut studio = studio_with(&folder, &[&first]);
    press_play_while_held(&mut studio);
    let before = studio.project.clone();
    studio.project.tracks[0].clips.push(clip(150, &added));
    let saved = folder.0.join("saved.rusty");
    studio.save_project_to(saved.clone(), Some(false));
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while studio.save_job.is_some() {
        assert!(Instant::now() < deadline, "never saved");
        std::thread::sleep(Duration::from_millis(2));
        studio.poll_save(&ctx);
    }
    let on_disk = daw_core::load_project_bytes(&fs::read(saved).unwrap())
        .unwrap()
        .project;
    assert_eq!(on_disk.tracks[0].clips.len(), 2);
    gate.release();
    finish_wait(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    assert!(
        studio.media.contains_key(&added),
        "the added clip is silent"
    );
    assert_eq!(studio.project.tracks[0].clips.len(), 2);

    // An undo during the wait leaves nothing to load for the removed clip.
    studio.stop_playback();
    studio.media.clear();
    drop(gate);
    let held = PrepGateGuard::media(&added, 1);
    let compiles = studio.graph_compiles;
    studio.start_playback();
    assert!(!studio.playing);
    studio.project = before;
    held.release();
    finish_wait(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    assert_eq!(studio.graph_compiles, compiles + 1);
    assert_eq!(studio.project.tracks[0].clips.len(), 1);
}

#[test]
fn another_project_never_gets_the_old_load() {
    let folder = Folder::new();
    let source = folder.wav("one.wav", 4_800);
    let gate = PrepGateGuard::media(&source, 1);
    let mut studio = studio_with(&folder, &[&source]);
    press_play_while_held(&mut studio);
    assert!(studio.install_project(
        folder.0.join("other.rusty"),
        Studio::empty_project(),
        HashMap::new(),
        Vec::new(),
    ));
    gate.release();
    for _ in 0..50 {
        frame(&mut studio);
    }
    assert!(!studio.playing && studio.plugin_starts.pending().is_none());
    assert!(studio.media.is_empty());
}

#[test]
fn a_new_sample_rate_during_the_wait_loads_again_at_that_rate() {
    let folder = Folder::new();
    let source = folder.wav("one.wav", 4_800);
    let gate = PrepGateGuard::media(&source, 1);
    let mut studio = studio_with(&folder, &[&source]);
    press_play_while_held(&mut studio);
    studio.switch_sample_rate(44_100);
    gate.release();
    finish_wait(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    assert_eq!(studio.media[&source].asset.id().sample_rate.get(), 44_100);
}

#[test]
fn record_and_its_count_in_wait_for_audio() {
    let folder = Folder::new();
    let source = folder.wav("one.wav", 4_800);
    let gate = PrepGateGuard::media(&source, 1);
    let mut studio = studio_with(&folder, &[&source]);
    studio.computer_keyboard = true;
    studio.project.count_in_bars = 1;
    let mut keys = Track::new(2, "Keys", TrackKind::Midi);
    keys.armed = true;
    studio.project.tracks.push(keys);
    studio.toggle_recording();
    assert!(studio.plugin_starts.pending() == Some(StartRequest::Record));
    assert!(!studio.playing && !studio.midi_take_present());
    // A second press calls it off.
    studio.toggle_recording();
    assert!(studio.plugin_starts.pending().is_none());
    assert_eq!(studio.status, "recording not started");

    studio.toggle_recording();
    assert!(!studio.midi_take_present());
    gate.release();
    finish_wait(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    let take = studio.midi_take.as_ref().expect("the take started");
    assert!(take.timing.is_some_and(|plan| plan.count_in.is_some()));
}

#[test]
fn missing_and_broken_files_do_not_stop_play() {
    let folder = Folder::new();
    let good = folder.wav("good.wav", 4_800);
    let broken = folder.0.join("broken.wav");
    fs::write(&broken, b"not audio at all").unwrap();
    let missing = folder.0.join("missing.wav");
    let mut studio = studio_with(&folder, &[&good, &broken, &missing]);
    studio.start_playback();
    assert!(!studio.playing);
    finish_wait(&mut studio);
    assert!(studio.playing, "{:?}", studio.error);
    let error = studio.error.clone().expect("the broken file is named");
    assert!(error.contains("broken.wav"), "{error}");
    assert_eq!(
        studio.media_loader.decoder_calls(),
        2,
        "the compile decoded the broken file again"
    );

    // Only a missing file: nothing to wait for.
    let mut studio = studio_with(&folder, &[&missing]);
    studio.start_playback();
    assert!(studio.playing, "{:?}", studio.error);
}

#[test]
fn audio_over_the_media_budget_is_still_refused_after_the_wait() {
    let folder = Folder::new();
    let first = folder.wav("first.wav", 90_000);
    let second = folder.wav("second.wav", 91_000);
    let mut studio = studio_with(&folder, &[&first, &second]);
    studio.settings.media_budget_mb = 1;
    studio.start_playback();
    assert!(!studio.playing);
    finish_wait(&mut studio);
    assert!(!studio.playing);
    let error = studio.error.clone().unwrap();
    assert!(error.contains("media budget"), "{error}");
    // What was decoded stays cached, so the next press answers at once.
    studio.start_playback();
    assert!(studio.plugin_starts.pending().is_none());
}

#[test]
fn monitoring_after_stop_does_not_decode_on_the_interface_thread() {
    let folder = Folder::new();
    let source = folder.wav("one.wav", 4_800);
    let gate = PrepGateGuard::media(&source, 1);
    let mut studio = studio_with(&folder, &[&source]);
    studio.start_monitor_driver();
    assert!(studio.driver.is_none());
    assert_eq!(studio.graph_compiles, 0);
    gate.release();
    finish_wait(&mut studio);
    assert!(studio.driver.is_some(), "{:?}", studio.error);
    assert!(!studio.playing);
}

#[test]
fn a_frozen_tracks_clips_are_not_loaded() {
    let folder = Folder::new();
    let render = folder.wav("render.wav", 4_800);
    let source = folder.wav("source.wav", 4_800);
    let broken = folder.0.join("broken.wav");
    fs::write(&broken, b"not audio at all").unwrap();
    for source in [source, broken] {
        let mut studio = studio_with(&folder, &[&source]);
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: render.clone(),
            frames: 4_800,
        });
        studio.decode_cached(&render).unwrap();
        studio.start_playback();
        assert!(studio.plugin_starts.pending().is_none(), "waited");
        assert!(studio.playing, "{:?}", studio.error);
        assert_eq!(studio.error, None);
        assert!(!studio.media.contains_key(&source));
    }
}

#[test]
fn a_rate_that_moved_before_record_resumes_does_not_report_a_failed_take() {
    let folder = Folder::new();
    let source = folder.wav("one.wav", 4_800);
    let gate = PrepGateGuard::media(&source, 1);
    let mut studio = studio_with(&folder, &[&source]);
    studio.settings.preferred_sample_rate = Some(48_000);
    studio.computer_keyboard = true;
    let mut keys = Track::new(2, "Keys", TrackKind::Midi);
    keys.armed = true;
    studio.project.tracks.push(keys);
    studio.toggle_recording();
    assert!(studio.plugin_starts.pending() == Some(StartRequest::Record));
    // Seen only when the waiting request runs, as with a new server rate.
    studio.settings.preferred_sample_rate = Some(44_100);
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(20);
    while studio.plugin_starts.pending().is_some() {
        assert!(Instant::now() < deadline, "the audio never loaded");
        frame(&mut studio);
        assert_ne!(studio.status, "recording not started");
    }
    assert_eq!(studio.sample_rate, 44_100);
    assert!(studio.midi_take_present(), "{:?}", studio.error);
}
