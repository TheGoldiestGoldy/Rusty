// SPDX-License-Identifier: GPL-3.0-or-later
// Fake backend rejections over the private test output. No real device.

use super::*;

/// A studio with its own preference folder and an open 128-frame stream.
fn open_studio(tag: &str) -> (Studio, PathBuf) {
    let dir = std::env::temp_dir().join(format!("rusty-buffer-trial-{tag}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.backend = Backend::Alsa;
    studio.settings.alsa_output = None;
    studio.settings.config_dir = Some(dir.clone());
    studio.warm_output_once();
    assert!(
        studio.parked_driver.is_some(),
        "private output did not open"
    );
    (studio, dir)
}

fn reject(sizes: &[u32]) {
    TEST_REJECT_BUFFERS.with(|rejected| *rejected.borrow_mut() = sizes.to_vec());
}

/// What the next interface frames do: the delayed reopen, then the rest.
fn frames(studio: &mut Studio) {
    let ctx = eg_test_context();
    for _ in 0..2 {
        studio.warm_output_once();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.update_with_drop_release(ctx, None)
        });
    }
}

fn saved(dir: &Path) -> Option<u32> {
    saved_buffer_frames(&dir.join("audio-buffer-frames"))
}

fn assert_stream_at(studio: &Studio, size: u32) {
    assert_eq!(studio.buffer_frames, size);
    let driver = studio.current_audio_driver().expect("no output stream");
    assert_eq!(driver.info().sample_rate, studio.sample_rate);
    if let Some(parked) = &studio.parked_driver {
        assert_eq!(parked.buffer_frames, size);
    }
}

fn assert_told(studio: &Studio, rejected: u32) {
    let error = studio.error.as_deref().unwrap_or_default();
    assert!(
        error.contains(&format!("{rejected} frames"))
            && error.contains("fake backend rejects")
            && error.contains("128 frames is back"),
        "user was not told: {error:?}"
    );
}

#[test]
fn a_stopped_change_that_cannot_open_restores_the_old_buffer_and_stream() {
    let (mut studio, dir) = open_studio("stopped");
    save_buffer_frames(&dir.join("audio-buffer-frames"), 128).unwrap();
    reject(&[256]);
    studio.set_buffer_frames(256);
    frames(&mut studio);
    assert_stream_at(&studio, 128);
    assert_eq!(saved(&dir), Some(128));
    assert!(!studio.playing);
    assert_told(&studio, 256);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_change_leaves_no_preference_where_none_was_saved() {
    let (mut studio, dir) = open_studio("unsaved");
    reject(&[256]);
    studio.set_buffer_frames(256);
    frames(&mut studio);
    assert_stream_at(&studio, 128);
    assert!(!dir.join("audio-buffer-frames").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_change_while_playing_that_cannot_open_resumes_with_the_old_buffer() {
    let (mut studio, dir) = open_studio("playing");
    studio.start_playback();
    assert!(studio.playing, "{:?}", studio.error);
    studio.playhead_frame = 12_000;
    reject(&[256]);
    studio.set_buffer_frames(256);
    assert!(
        studio.playing,
        "playback did not resume: {:?}",
        studio.error
    );
    assert!(studio.driver.is_some());
    assert_stream_at(&studio, 128);
    assert!(studio.playhead_frame >= 12_000);
    assert_eq!(saved(&dir), None);
    assert_told(&studio, 256);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stop_during_a_delayed_reopen_keeps_the_restore_stopped() {
    let (mut studio, dir) = open_studio("delayed-stop");
    studio.start_playback();
    assert!(studio.playing, "{:?}", studio.error);
    reject(&[256]);
    // A publication still in flight holds the restart back.
    studio.publication_rebuild_needed = true;
    studio.set_buffer_frames(256);
    assert!(studio.current_audio_driver().is_none());
    studio.stop_playback();
    frames(&mut studio);
    assert!(!studio.playing, "playback restarted after stop");
    assert_stream_at(&studio, 128);
    assert_told(&studio, 256);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_backend_that_does_not_take_the_size_is_a_failed_change() {
    use daw_engine::driver::BufferSelection;
    let (studio, dir) = open_studio("shortfall");
    let mut info = studio.current_audio_driver().unwrap().info().clone();
    info.buffer_selection = BufferSelection::Fixed;
    assert_eq!(shortfall(&info, None), None);
    info.buffer_selection = BufferSelection::Unsupported {
        requested: 32,
        min: 64,
        max: 1024,
    };
    assert!(shortfall(&info, None).unwrap().contains("64-1024"));
    info.buffer_selection = BufferSelection::Fixed;
    assert!(
        shortfall(&info, Some("no server"))
            .unwrap()
            .contains("no server")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_newer_change_that_fails_restores_the_last_buffer_that_opened() {
    let (mut studio, dir) = open_studio("superseded-fail");
    save_buffer_frames(&dir.join("audio-buffer-frames"), 128).unwrap();
    reject(&[512]);
    // 256 never opens before 512 replaces it, so it is not a working size.
    studio.set_buffer_frames(256);
    studio.set_buffer_frames(512);
    frames(&mut studio);
    assert_stream_at(&studio, 128);
    assert_eq!(saved(&dir), Some(128));
    assert_told(&studio, 512);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_newer_change_is_not_undone_by_the_one_it_replaced() {
    let (mut studio, dir) = open_studio("superseded-ok");
    reject(&[256]);
    studio.set_buffer_frames(256);
    studio.set_buffer_frames(512);
    frames(&mut studio);
    assert_stream_at(&studio, 512);
    assert_eq!(saved(&dir), Some(512));
    assert_eq!(studio.error, None);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_later_output_change_ends_the_buffer_trial() {
    let (mut studio, dir) = open_studio("route");
    reject(&[256]);
    studio.set_buffer_frames(256);
    // The failure after this belongs to the new route, not only the buffer.
    studio.settings.preferred_sample_rate = Some(48_000);
    frames(&mut studio);
    assert_eq!(studio.buffer_frames, 256);
    assert_eq!(saved(&dir), Some(256));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_change_made_to_repair_silent_audio_is_kept() {
    let (mut studio, dir) = open_studio("repair");
    studio.drop_all_drivers();
    reject(&[256]);
    studio.set_buffer_frames(256);
    frames(&mut studio);
    assert_eq!(studio.buffer_frames, 256);
    assert_eq!(saved(&dir), Some(256));
    fs::remove_dir_all(dir).unwrap();
}
