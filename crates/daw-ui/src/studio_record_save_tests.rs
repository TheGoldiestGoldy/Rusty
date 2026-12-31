// SPDX-License-Identifier: GPL-3.0-or-later
//! Save and Record pressed in quick succession. Neither press waits for the
//! other longer than it has to, and none is lost.

use super::*;
use crate::studio::studio_saving::saving_tests::{Folder, hold, set_volume, status_line};

/// The polls of one frame, in the order of `Studio::update`.
fn frame(studio: &mut Studio, ctx: &egui::Context) {
    studio.poll_track_input(ctx);
    if studio.recorder.is_some() {
        studio.poll_recording_input();
    }
    studio.poll_publication_live_rebuild();
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    studio.poll_save(ctx);
    std::thread::sleep(Duration::from_millis(1));
}

fn until(studio: &mut Studio, ctx: &egui::Context, what: &str, done: impl Fn(&Studio) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(studio) {
        frame(studio, ctx);
        assert!(
            Instant::now() < deadline,
            "{what}: {:?} {}",
            studio.error,
            studio.status
        );
    }
}

fn takes_in(path: &Path) -> usize {
    let bytes = std::fs::read(path).unwrap();
    let project = daw_core::load_project_bytes(&bytes).unwrap().project;
    project.tracks[0].clips.len()
}

/// A saved song with two armed tracks and a take that has just been stopped.
fn stopped_take(folder: &Folder) -> (Studio, impl Sized) {
    let name = folder.0.file_name().unwrap().to_string_lossy();
    let (mut studio, dir, devices) = two_armed_audio_studio(48_000, &name);
    studio.recovery.set_state_root(folder.0.join("state"));
    studio.start_save(folder.song());
    studio.wait_for_save();
    record_and_stop(&mut studio);
    (studio, (dir, devices))
}

fn record_and_stop(studio: &mut Studio) {
    studio.toggle_recording();
    assert!(studio.recorder.is_some(), "{:?}", studio.error);
    let mut sink = take_fake_fanout_sink();
    let (_, _, bytes) = fixture_bytes(48_000, 1, 512);
    pulseaudio::RecordSink::write(&mut sink, &bytes);
    drop(sink);
    studio.stop_playback();
    assert!(studio.recorder_is_finalizing());
}

fn next_take_runs(studio: &Studio) -> bool {
    studio.recorder.is_some() && !studio.recorder_is_finalizing()
}

/// Stop, Ctrl+S, Record, and the same with the last two the other way round.
#[test]
fn a_save_between_two_takes_holds_the_first_and_both_presses_count() {
    for save_first in [true, false] {
        let folder = Folder::new(if save_first { "s-r" } else { "r-s" });
        let fanout = FakeFanoutGuard::enable().enable_transport();
        let ctx = eg_test_context();
        let (mut studio, _kept) = stopped_take(&folder);
        if save_first {
            studio.save_project(false);
        }
        studio.toggle_recording();
        if !save_first {
            studio.save_project(false);
        }
        assert!(studio.save_waits() && studio.recorder_has_queued_intent());
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("rusty saves when the take ends"), "{line}");
        assert!(line.contains("record queued"), "{line}");

        until(&mut studio, &ctx, "the next take", next_take_runs);
        assert_eq!(fanout.transport_starts(), 2);
        until(&mut studio, &ctx, "the save", |s| !s.save_unfinished());
        assert!(next_take_runs(&studio), "the save did not wait for its end");
        assert_eq!(takes_in(&folder.song()), 1);
        assert_eq!(studio.error, None);
        let line = status_line(&ctx, &mut studio);
        assert!(!line.contains("saved"), "a take runs: {line}");
        assert!(line.contains("recording"), "{line}");
    }
}

/// The disk is still slow when the next take starts. The save that was asked
/// for before it is made beside it, not after it.
#[test]
fn a_save_that_waits_for_another_one_is_made_beside_the_next_take() {
    for pressed_again in [false, true] {
        let folder = Folder::new(if pressed_again { "again" } else { "beside" });
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        let ctx = eg_test_context();
        let (mut studio, _kept) = stopped_take(&folder);
        studio.start_save(folder.song());
        let first = hold(&mut studio);
        studio.save_project(false);
        studio.toggle_recording();
        until(&mut studio, &ctx, "the next take", next_take_runs);
        if pressed_again {
            studio.save_project(false);
        }
        assert!(studio.save_waits());
        first.end(&ctx, &mut studio);
        until(&mut studio, &ctx, "the save", |s| s.save_job.is_none());
        assert!(next_take_runs(&studio));
        assert_eq!(takes_in(&folder.song()), 1);
        assert_eq!(studio.save_waits(), pressed_again, "only for this take");
        let line = status_line(&ctx, &mut studio);
        let waits = line.contains("rusty saves when the take ends");
        assert_eq!(waits, pressed_again, "{line}");

        let mut sink = take_fake_fanout_sink();
        let (_, _, bytes) = fixture_bytes(48_000, 2, 512);
        pulseaudio::RecordSink::write(&mut sink, &bytes);
        drop(sink);
        studio.stop_playback();
        until(&mut studio, &ctx, "the end", |studio| {
            studio.recorder.is_none() && !studio.save_unfinished()
        });
        assert_eq!(takes_in(&folder.song()), 1 + usize::from(pressed_again));
        assert_eq!(studio.dirty, !pressed_again);
    }
}

/// A Record press waits for an input that is still opening, and a held save
/// ends well, badly, or gives the song its first file.
#[test]
fn a_waiting_record_press_outlives_the_end_of_a_save() {
    for end in ["well", "badly", "first file", "cancelled"] {
        let folder = Folder::new(&end.replace(' ', "-"));
        let _fanout = FakeFanoutGuard::enable().enable_transport();
        let ctx = eg_test_context();
        let (mut studio, _dir, _devices) = two_armed_audio_studio(48_000, end);
        studio.recovery.set_state_root(folder.0.join("state"));
        if end != "first file" {
            studio.start_save(folder.song());
            studio.wait_for_save();
        }
        set_volume(&mut studio, 0.5);
        folder.allow_writing(end != "badly");
        studio.start_save(folder.song());
        let save = hold(&mut studio);
        let meter = super::record_start_tests::slow_idle_input(&mut studio, 1);
        studio.toggle_recording();
        let far = Instant::now() + Duration::from_secs(3_600);
        studio.pending_queued_resume.as_mut().unwrap().ready_since = far;
        // Opening another song is refused, which is no reason to drop a take.
        studio.new_project_request(NewProjectTarget::Blank);
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("saving song.rusty"), "{end}: {line}");
        assert!(line.contains("record queued"), "{end}: {line}");

        save.end(&ctx, &mut studio);
        assert!(studio.recorder_has_queued_intent(), "{end}");
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("record queued"), "{end}: {line}");
        let told = if end == "badly" {
            "song.rusty is not saved"
        } else {
            "saved "
        };
        assert!(line.contains(told), "{end}: {line}");

        if end == "cancelled" {
            studio.stop_playback();
            meter.send(()).unwrap();
            for _ in 0..100 {
                frame(&mut studio, &ctx);
            }
            assert!(studio.recorder.is_none() && !studio.recorder_has_queued_intent());
            assert!(!studio.dirty && !studio.save_unfinished());
            let line = status_line(&ctx, &mut studio);
            assert!(line.contains("saved "), "{line}");
            continue;
        }
        meter.send(()).unwrap();
        until(&mut studio, &ctx, end, next_take_runs);
        let line = status_line(&ctx, &mut studio);
        assert!(line.contains("recording"), "{end}: {line}");
        assert_eq!(line.contains("is not saved"), end == "badly", "{line}");
        assert!(!line.contains("saved ") || end == "badly", "{end}: {line}");
        assert_eq!(studio.project_path, Some(folder.song()));
    }
}

/// Record is cancelled while the last take is being kept. The save stays.
#[test]
fn a_cancelled_record_press_leaves_the_save_alone() {
    let folder = Folder::new("cancel-record");
    let _fanout = FakeFanoutGuard::enable().enable_transport();
    let ctx = eg_test_context();
    let (mut studio, _kept) = stopped_take(&folder);
    studio.save_project(false);
    studio.toggle_recording();
    studio.stop_playback();
    assert!(!studio.recorder_has_queued_intent() && studio.save_waits());
    until(&mut studio, &ctx, "the save", |studio| {
        studio.recorder.is_none() && !studio.save_unfinished()
    });
    for _ in 0..50 {
        frame(&mut studio, &ctx);
    }
    assert!(studio.recorder.is_none());
    assert_eq!(takes_in(&folder.song()), 1);
    assert!(!studio.dirty);
    let line = status_line(&ctx, &mut studio);
    assert!(line.contains("saved "), "{line}");
}

/// A song without a file: the window that asks for one would hold the keys
/// that stop the take, so it comes after it.
#[test]
fn no_file_window_opens_over_a_take_that_is_about_to_start() {
    let folder = Folder::new("ask-later");
    let _fanout = FakeFanoutGuard::enable().enable_transport();
    let ctx = eg_test_context();
    let (mut studio, _kept) = stopped_take(&folder);
    studio.project_path = None;
    studio.save_project(false);
    studio.toggle_recording();
    until(&mut studio, &ctx, "the next take", next_take_runs);
    assert!(studio.file_window.is_none() && studio.save_waits());
    let line = status_line(&ctx, &mut studio);
    assert!(
        line.contains("asks where to save when the take ends"),
        "{line}"
    );
}
