// SPDX-License-Identifier: GPL-3.0-or-later
// The note of a running take: what it says, and how long it stays.

use super::*;
use crate::studio::studio_recording::recorder_tests::{
    ManualCapture, TestTakeDir, fixture_bytes, two_armed_audio_studio,
};
use std::os::unix::fs::MetadataExt;

pub(in crate::studio) const RATE: u32 = 48_000;
/// Where the takes of these tests are armed, so that a clip at zero is wrong.
pub(in crate::studio) const ARMED_AT: u64 = 24_000;
const LIMIT: Duration = Duration::from_secs(10);

/// A song with two armed tracks whose takes, autosaves and notes all lie in
/// one folder of this test.
pub(in crate::studio) struct Rig {
    pub(in crate::studio) studio: Studio,
    pub(in crate::studio) take: TestTakeDir,
    pub(in crate::studio) paths: Vec<PathBuf>,
}

pub(in crate::studio) fn rig(tag: &str) -> Rig {
    let (mut studio, take, _) = two_armed_audio_studio(RATE, tag);
    studio.recovery.set_state_root(take.dir.join("state"));
    studio.settings.config_dir = Some(take.dir.join("config"));
    let paths = vec![take.dir.join("rhythm.wav"), take.dir.join("lead.wav")];
    Rig {
        studio,
        take,
        paths,
    }
}

impl Rig {
    /// Start a take on both tracks and give it half a second of sound.
    pub(in crate::studio) fn record(&mut self) {
        let frames = RATE as usize / 2;
        let mut capture = ManualCapture::new(
            &self.paths,
            &[(1, InputChannelMap::Mono(0)), (2, InputChannelMap::Mono(1))],
            2,
            RATE,
            frames + 64,
        );
        let (_, _, bytes) = fixture_bytes(RATE, 1, frames);
        capture.feed_blocks(&bytes, &[512, 1, 257], 0);
        capture.install_at(&mut self.studio, ARMED_AT, None);
    }

    /// Every note on disk, after the worker has done what it was sent.
    pub(in crate::studio) fn notes(&mut self) -> Vec<TakeNote> {
        self.studio.recovery.takes.finish(LIMIT);
        fs::read_dir(self.take.dir.join("state/takes"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|item| item.path().extension().is_some_and(|kind| kind == "json"))
            .map(|item| serde_json::from_slice(&fs::read(item.path()).unwrap()).unwrap())
            .collect()
    }

    /// An autosave of the song as it is now, written completely.
    pub(in crate::studio) fn autosave(&mut self) -> PathBuf {
        self.studio.start_autosave();
        self.studio.recovery.wait_for_autosave(LIMIT).unwrap()
    }
}

#[test]
fn a_running_take_has_a_note_with_its_lanes() {
    let mut rig = rig("note-lanes");
    rig.record();
    rig.studio.note_running_take();
    let notes = rig.notes();
    let [note] = notes.as_slice() else {
        panic!("one note: {notes:?}")
    };
    assert_eq!(note.owner.pid, std::process::id());
    assert_eq!(note.rate, RATE);
    assert_eq!(note.folder, rig.studio.autosave_dir());
    let tracks: Vec<_> = note.lanes.iter().map(|lane| lane.track).collect();
    assert_eq!(tracks, [1, 2]);
    for (lane, path) in note.lanes.iter().zip(&rig.paths) {
        assert_eq!(&lane.path, path);
        assert_eq!(lane.start, Some((ARMED_AT, 0)));
        let file = fs::metadata(partial_path(path)).unwrap();
        assert_eq!(lane.inode, Some(file.ino()));
    }
    rig.studio.finish_recording();
}

#[test]
fn a_take_cut_off_in_a_clean_song_has_an_autosave_to_start_from() {
    let mut rig = rig("note-clean");
    rig.record();
    assert!(!rig.studio.dirty);
    let ctx = egui::Context::default();
    rig.studio.note_running_take();
    let deadline = Instant::now() + LIMIT;
    while rig.studio.recovery.last_autosave_file().is_none() {
        assert!(Instant::now() < deadline, "{:?}", rig.studio.error);
        rig.studio.poll_autosave(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let written = rig.studio.recovery.last_autosave_file().unwrap();
    let song = load_project_bytes(&fs::read(written).unwrap()).unwrap();
    assert!(crate::project_media::referenced_paths(&song.project).is_empty());
    rig.studio.finish_recording();
}

#[test]
fn a_note_stays_until_an_autosave_that_began_later_holds_the_take() {
    let mut rig = rig("note-autosave");
    rig.record();
    rig.studio.note_running_take();
    // This one begins before the take is in the song and ends after.
    rig.studio.start_autosave();
    rig.studio.finish_recording();
    assert!(rig.studio.error.is_none(), "{:?}", rig.studio.error);
    assert!(rig.studio.recovery.wait_for_autosave(LIMIT).is_some());
    assert_eq!(rig.notes().len(), 1);
    rig.autosave();
    assert_eq!(rig.notes(), []);
}

#[test]
fn a_save_that_holds_the_take_removes_its_note() {
    let mut rig = rig("note-save");
    rig.record();
    rig.studio.note_running_take();
    rig.studio.finish_recording();
    let song = rig.take.dir.join("Song.rusty");
    rig.studio.start_save_with_media(song, false);
    rig.studio.wait_for_save();
    assert!(rig.studio.error.is_none(), "{:?}", rig.studio.error);
    assert_eq!(rig.notes(), []);
}

#[test]
fn a_take_that_did_not_reach_the_song_keeps_its_note() {
    let mut rig = rig("note-left-out");
    rig.record();
    rig.studio.note_running_take();
    rig.studio.project.tracks.clear();
    rig.studio.finish_recording();
    rig.autosave();
    assert_eq!(rig.notes().len(), 1);
}
