// SPDX-License-Identifier: GPL-3.0-or-later
//! Saves and autosaves beside takes with real writer threads. A song in a file
//! never names a take that still runs, and no take loses a frame to them.

use super::*;
use crate::studio::studio_saving::saving_tests::{Folder, set_volume, status_line};

const RATE: u32 = 48_000;
/// One beat at 120 bpm, which is also one pass of the loop takes.
const BEAT: usize = 24_000;

/// Every kind of audio take.
const KINDS: [&str; 7] = [
    "one track",
    "two tracks",
    "count-in",
    "punch",
    "loop",
    "slot",
    "another track",
];

/// A saved song with a take that runs.
struct Take {
    studio: Studio,
    ctx: egui::Context,
    hear: Box<dyn FnMut(std::ops::Range<usize>)>,
    heard: usize,
    _kept: Box<dyn std::any::Any>,
}

/// What the input hears at `frame`. No two frames of a test are alike.
fn sound_at(frame: usize) -> f32 {
    (frame + 1) as f32 / 16_777_216.0
}

fn start(kind: &str, folder: &Folder) -> Take {
    let name = folder.0.file_name().unwrap().to_string_lossy();
    let (mut studio, dir, devices) = two_armed_audio_studio(RATE, &name);
    if kind != "two tracks" {
        studio.project.tracks.truncate(1);
        studio.selected_track = Some(1);
    }
    let beats = |start, end| {
        Some(daw_core::ArrangementLoop {
            start: MusicalTime::from_ticks(start * PPQ),
            end: MusicalTime::from_ticks(end * PPQ),
            enabled: true,
        })
    };
    match kind {
        "count-in" => studio.project.count_in_bars = 1,
        "punch" => studio.project.punch_range = beats(4, 8),
        "loop" => studio.project.arrangement_loop = beats(0, 1),
        "slot" => studio.project.session = Some(daw_core::Session::default()),
        _ => {}
    }
    studio.history = ProjectHistory::new(&studio.project);
    studio.recovery.set_state_root(folder.0.join("state"));
    studio.start_save(folder.song());
    studio.wait_for_save();
    assert_eq!(studio.error, None, "{kind}");
    // Rusty looks for inputs every 2 seconds, and these are made up. They stay
    // while a slow disk holds the test up.
    studio.capture_devices.as_mut().unwrap().0 += Duration::from_secs(3_600);

    let fanout = FakeFanoutGuard::enable().enable_transport();
    let hear: Box<dyn FnMut(std::ops::Range<usize>)> = match kind {
        "slot" | "another track" => hear_the_song(&mut studio, kind == "slot"),
        "two tracks" => {
            studio.toggle_recording();
            hear_an_input(take_fake_fanout_sink())
        }
        _ => {
            let buffer = RATE as usize * TAKE_BUFFER_SECONDS;
            let sink = open_fake_single_input(&mut studio, &devices[0], buffer);
            studio.toggle_recording();
            hear_an_input(sink)
        }
    };
    assert!(studio.recorder.is_some(), "{kind}: {:?}", studio.error);
    Take {
        studio,
        ctx: eg_test_context(),
        hear,
        heard: 0,
        _kept: Box::new((dir, fanout)),
    }
}

fn hear_an_input(mut sink: impl pulseaudio::RecordSink) -> Box<dyn FnMut(std::ops::Range<usize>)> {
    Box::new(move |frames| {
        let sounds: Vec<u8> = frames
            .flat_map(|frame| [sound_at(frame), -sound_at(frame)])
            .flat_map(f32::to_le_bytes)
            .collect();
        for block in sounds.chunks(256 * 8) {
            sink.write(block);
        }
    })
}

/// A take of what the song plays, into a Session slot or the arrangement.
fn hear_the_song(studio: &mut Studio, slot: bool) -> Box<dyn FnMut(std::ops::Range<usize>)> {
    let mut builder = GraphBuilder::new(RATE);
    builder
        .add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ))
        .add_node(NodeSpec::master(MASTER_ID))
        .route(1, MASTER_ID, 0.5);
    let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
    let target = SessionRecordTarget {
        track: 1,
        scene: 1,
        overdub: None,
        bars: None,
    };
    let plan = if slot {
        studio.session_record_plan(target)
    } else {
        studio.plan_at(0, None)
    };
    let path = next_take_path(1).unwrap();
    let (recording, capture) = studio
        .prepare_track_take(path, 1, AudioInputTap::Master, Some(plan))
        .unwrap();
    studio.session_record_target = slot.then_some(target);
    studio.recorder = Some(recording);
    controller.start_track_capture(capture).unwrap();
    let (start_frame, count_in) = (plan.start, plan.count_in);
    controller
        .immediate(if slot {
            EngineCommand::BeginSessionRecording {
                ticket: 1,
                start_frame,
                count_in,
            }
        } else {
            EngineCommand::BeginRecording {
                start_frame,
                count_in,
            }
        })
        .unwrap();
    Box::new(move |frames| {
        let _ = &controller;
        engine.process_interleaved(&mut vec![0.0; 2 * frames.len()], 2);
    })
}

impl Take {
    fn hear(&mut self, frames: usize) {
        (self.hear)(self.heard..self.heard + frames);
        self.heard += frames;
    }

    /// The polls of one frame, in the order of `Studio::update`.
    fn frame(&mut self) {
        let studio = &mut self.studio;
        studio.poll_autosave(&self.ctx);
        studio.poll_track_input(&self.ctx);
        if studio.recorder.is_some() {
            studio.poll_recording_input();
        }
        studio.poll_publication_live_rebuild();
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        studio.poll_save(&self.ctx);
        std::thread::sleep(Duration::from_millis(1));
    }

    /// Frames until `done`. A take that runs goes on hearing something, or
    /// Rusty would take its input for a dead one.
    fn until(&mut self, what: &str, done: impl Fn(&Studio) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(&self.studio) {
            if self.runs() {
                self.hear(64);
            }
            self.frame();
            assert!(
                Instant::now() < deadline,
                "{what}: {:?} {}",
                self.studio.error,
                self.studio.status
            );
        }
    }

    /// The disk stands still for that many seconds of sound. The writers are
    /// held where they share their peaks with the screen. False when a frame
    /// found no room meanwhile. The writers go on then, or the take that ends
    /// would wait for them for ever.
    fn hear_while_the_disk_stands_still(&mut self, seconds: usize) -> bool {
        let recording = self.studio.recorder.as_ref().unwrap();
        let (clock, tap) = (Arc::clone(&recording.clock), recording.tap.clone());
        let control = recording.preview.control.lock().unwrap();
        let mut writers = vec![Arc::clone(&recording.preview)];
        writers.extend(
            control
                .secondary
                .iter()
                .map(|lane| Arc::clone(&lane.preview)),
        );
        drop(control);
        let held: Vec<_> = writers
            .iter()
            .map(|writer| writer.bins.lock().unwrap())
            .collect();
        for _ in 0..2 * seconds {
            self.hear(RATE as usize / 2);
            if clock.group_fault.load(Ordering::Acquire)
                || tap.as_ref().is_some_and(|tap| tap.interrupted())
            {
                return false;
            }
            self.frame();
        }
        drop(held);
        true
    }

    /// Every frame that was heard is in the files of the take, in its order.
    fn assert_whole(&self, kind: &str) {
        let track = |index: usize| -> Vec<PathBuf> {
            let track = &self.studio.project.tracks[index];
            if kind == "loop" {
                return passes(&self.studio.project)
                    .into_iter()
                    .map(|(path, _)| path)
                    .collect();
            }
            let clips = track.clips.iter().chain(track.session_slots.values());
            clips
                .map(|clip| {
                    let ClipKind::Audio(audio) = &clip.kind else {
                        panic!("audio take")
                    };
                    audio.source.clone()
                })
                .collect()
        };
        if matches!(kind, "slot" | "another track") {
            let [path] = track(0).try_into().unwrap();
            let wav = hound::WavReader::open(path).unwrap();
            assert_eq!(wav.duration() as usize, self.heard, "{kind}");
            return;
        }
        for (index, sign) in [1.0, -1.0].into_iter().enumerate() {
            if index < self.studio.project.tracks.len() {
                let files = track(index);
                let bits: Vec<_> = files
                    .iter()
                    .flat_map(|path| read_mono_bits(path, RATE))
                    .collect();
                let all: Vec<_> = (0..self.heard).map(|at| sign * sound_at(at)).collect();
                assert_lane_bits(&bits, &all);
            }
        }
    }

    fn runs(&self) -> bool {
        self.studio.recorder.is_some() && !self.studio.recorder_is_finalizing()
    }

    /// The end of the take. A punch take ends by itself at the punch-out.
    fn stop(&mut self, kind: &str) {
        if kind == "punch" {
            self.studio.playing = false;
            let recording = self.studio.recorder.as_ref().unwrap();
            let clock = &recording.clock;
            clock.timed_finished.store(true, Ordering::Release);
        } else {
            self.studio.stop_playback();
        }
        self.until(&format!("{kind}: the end"), |studio| {
            studio.recorder.is_none()
        });
        assert_eq!(self.studio.error, None, "{kind}");
    }
}

/// The song at `path`, and how many parts of takes it holds.
fn song_in(path: &Path) -> (Project, usize) {
    let bytes = fs::read(path).unwrap();
    let song = daw_core::load_project_bytes(&bytes).unwrap().project;
    let parts = song
        .tracks
        .iter()
        .map(|track| track.clips.len() + track.take_lanes.len() + track.session_slots.len())
        .sum();
    let named = String::from_utf8_lossy(&bytes).contains("Take-");
    assert_eq!(named, parts > 0, "a file of a take, but no part of it");
    (song, parts)
}

/// The lanes of a loop take on track 1, in the order of their passes.
fn passes(song: &Project) -> Vec<(PathBuf, bool)> {
    let lanes = song.tracks[0].take_lanes.iter();
    lanes
        .map(|lane| {
            let ClipKind::Audio(audio) = &lane.take.kind else {
                panic!("audio take")
            };
            (audio.source.clone(), lane.partial)
        })
        .collect()
}

#[test]
fn the_song_saved_during_a_take_names_no_file_of_it() {
    for kind in KINDS {
        let folder = Folder::new(&format!("names-{}", kind.replace(' ', "-")));
        let mut take = start(kind, &folder);
        take.hear(BEAT);
        set_volume(&mut take.studio, 0.5);
        take.studio.save_project(false);
        take.until(kind, |studio| studio.save_job.is_none());
        assert!(take.runs(), "{kind}: the save ended the take");
        let (song, parts) = song_in(&folder.song());
        assert_eq!(song.tracks[0].volume, 0.5, "{kind}: the save waited");
        assert_eq!(parts, 0, "{kind}");
        assert!(take.studio.save_waits(), "{kind}: the take is to follow");
        let line = status_line(&take.ctx, &mut take.studio);
        assert!(!line.contains("saved"), "{kind}: {line}");

        take.hear(BEAT);
        take.stop(kind);
        take.until(kind, |studio| !studio.save_unfinished());
        let (song, parts) = song_in(&folder.song());
        assert!(parts > 0, "{kind}: the take is not in the file");
        assert!(!take.studio.dirty, "{kind}");
        assert_eq!(song.tracks, take.studio.project.tracks, "{kind}");
        take.assert_whole(kind);
    }
}

/// A disk that other programs keep busy neither ends a take nor tears it.
#[test]
fn a_disk_that_stands_still_for_8_seconds_costs_a_take_nothing() {
    for kind in KINDS {
        let folder = Folder::new(&format!("still-{}", kind.replace(' ', "-")));
        let mut take = start(kind, &folder);
        take.hear(BEAT);
        assert!(take.hear_while_the_disk_stands_still(8), "{kind}: torn");
        assert!(take.runs(), "{kind}: {:?}", take.studio.error);
        take.hear(BEAT);
        take.stop(kind);
        take.assert_whole(kind);
    }
}

/// All of it at once: passes that are finished, a save in the middle, and a
/// writer that falls 8 seconds behind.
#[test]
fn a_loop_take_keeps_every_pass_beside_a_save_and_a_disk_that_stands_still() {
    let folder = Folder::new("loop-still");
    let mut take = start("loop", &folder);
    take.hear(2 * BEAT + BEAT / 2);
    set_volume(&mut take.studio, 0.5);
    take.studio.save_project(false);
    assert!(take.hear_while_the_disk_stands_still(8), "a pass is torn");
    take.until("the save", |studio| studio.save_job.is_none());
    assert!(take.runs(), "{:?}", take.studio.error);
    let (song, parts) = song_in(&folder.song());
    assert_eq!((song.tracks[0].volume, parts), (0.5, 0));

    take.studio.recovery.restart_autosave_clock();
    let before = take.studio.recovery.last_autosave_file();
    take.stop("loop");
    take.assert_whole("loop");
    let all = passes(&take.studio.project);
    assert_eq!(all.len(), take.heard.div_ceil(BEAT));
    take.until("the autosave", |studio| {
        studio.recovery.last_autosave_file() != before
    });
    let written = take.studio.recovery.last_autosave_file().unwrap();
    assert_eq!(passes(&song_in(&written).0), all);
    take.until("the last save", |studio| !studio.save_unfinished());
    assert_eq!(passes(&song_in(&folder.song()).0), all);
}

/// The sound is in its own file, but the song does not hold it yet.
#[test]
fn a_finished_take_is_not_called_saved_before_the_song_holds_it() {
    for kind in KINDS {
        let folder = Folder::new(&format!("words-{}", kind.replace(' ', "-")));
        let mut take = start(kind, &folder);
        take.hear(BEAT);
        take.stop(kind);
        let line = status_line(&take.ctx, &mut take.studio);
        assert!(line.contains("recorded"), "{kind}: {line}");
        assert!(!line.contains("saved"), "{kind}: {line}");
        take.studio.save_project(false);
        take.until(kind, |studio| !studio.save_unfinished());
        let line = status_line(&take.ctx, &mut take.studio);
        assert!(line.contains("saved "), "{kind}: {line}");
    }
}

/// A disk that stands still for longer than the buffer ends the take. What
/// Rusty says about the part it kept does not call it saved either.
#[test]
fn a_take_that_is_cut_short_is_not_called_saved_before_the_song_holds_it() {
    for kind in KINDS {
        let folder = Folder::new(&format!("short-{}", kind.replace(' ', "-")));
        let mut take = start(kind, &folder);
        take.hear(BEAT);
        assert!(!take.hear_while_the_disk_stands_still(12), "{kind}");
        take.studio.playing = false;
        take.until(kind, |studio| studio.recorder.is_none());
        let parts = take.studio.project.tracks.iter();
        let parts = parts.map(|track| track.clips.len() + track.session_slots.len());
        assert!(parts.sum::<usize>() > 0, "{kind}: nothing was kept");
        let line = status_line(&take.ctx, &mut take.studio);
        assert!(take.studio.error.is_some(), "{kind}: {line}");
        assert!(!line.contains("saved"), "{kind}: {line}");
    }
}

/// Stop, Record, and the autosave of the first take can't be written. That is
/// no reason to lose the second one, and it stays on the screen.
#[test]
fn a_failed_autosave_does_not_cancel_the_next_take() {
    let folder = Folder::new("no-copy");
    let mut take = start("two tracks", &folder);
    let autosaves = take.studio.recovery.autosaves_root();
    let _ = fs::remove_dir_all(&autosaves);
    fs::write(&autosaves, b"in the way").unwrap();
    take.hear(BEAT);
    set_volume(&mut take.studio, 0.5);
    take.studio.start_autosave();
    take.until("the failed autosave", |studio| {
        studio.recovery.autosave_job().is_none()
    });
    let line = status_line(&take.ctx, &mut take.studio);
    assert!(line.contains("autosave warning"), "{line}");
    let first = take.studio.recorder.as_ref().unwrap().clock.generation;

    take.studio.stop_playback();
    take.studio.toggle_recording();
    assert!(take.studio.recorder_has_queued_intent());
    let next_runs = |studio: &Studio| {
        let next = studio.recorder.as_ref();
        next.is_some_and(|next| next.clock.generation != first)
    };
    take.until("the next take", next_runs);
    assert!(take.runs());
    (take.hear, take.heard) = (hear_an_input(take_fake_fanout_sink()), 0);
    take.hear(BEAT);
    for _ in 0..50 {
        // However long these frames take, its input never falls silent.
        take.hear(64);
        take.frame();
    }
    assert!(take.runs(), "{:?}", take.studio.error);
    // Another message, or the start of a take, can clear the red one.
    for error in [take.studio.error.clone(), None] {
        take.studio.error = error;
        let line = status_line(&take.ctx, &mut take.studio);
        assert!(line.contains("autosave warning"), "{line}");
    }
    take.studio.error = Some("something about the take".into());
    let line = status_line(&take.ctx, &mut take.studio);
    let at = |text| line.find(text).expect(text);
    let (red, warning) = (at("something about the take"), at("autosave warning"));
    assert!(red < warning, "it pushes the red message aside: {line}");
    take.studio.error = None;

    // The next one that works ends the warning.
    fs::remove_file(&autosaves).unwrap();
    take.studio.stop_playback();
    take.until("the second end", |studio| studio.recorder.is_none());
    take.until("an autosave", |studio| {
        studio.recovery.last_autosave_file().is_some()
    });
    let line = status_line(&take.ctx, &mut take.studio);
    assert!(!line.contains("autosave warning"), "{line}");
    assert_eq!(take.studio.project.tracks[0].clips.len(), 2);
}

#[test]
fn a_save_during_a_loop_take_holds_no_pass_of_it() {
    let folder = Folder::new("loop-pass");
    let mut take = start("loop", &folder);
    take.hear(BEAT + BEAT / 2);
    take.until("the first pass", |studio| {
        let recording = studio.recorder.as_ref().unwrap();
        let passes = recording.passes.as_ref().unwrap();
        passes.completed.lock().unwrap().len() == 1
    });
    set_volume(&mut take.studio, 0.5);
    take.studio.save_project(false);
    take.until("the save", |studio| studio.save_job.is_none());
    assert!(take.runs());
    let (song, parts) = song_in(&folder.song());
    assert_eq!((song.tracks[0].volume, parts), (0.5, 0));

    take.hear(BEAT);
    take.stop("loop");
    take.until("the last save", |studio| !studio.save_unfinished());
    let (song, _) = song_in(&folder.song());
    // The take goes on hearing while the disk is slow, so it can have more
    // than the three passes asked for here.
    let partial: Vec<_> = passes(&song).iter().map(|(_, partial)| *partial).collect();
    let mut expected = vec![false; take.heard.div_ceil(BEAT)];
    *expected.last_mut().unwrap() = !take.heard.is_multiple_of(BEAT);
    assert_eq!(partial, expected);
}

/// Stop was pressed and the disk is slow: the take comes into the song in a
/// moment, so a save waits for it and holds it.
#[test]
fn a_save_pressed_while_a_take_is_being_kept_holds_it() {
    let folder = Folder::new("being-kept");
    let ctx = eg_test_context();
    let (mut studio, _dir, _devices) = two_armed_audio_studio(RATE, "being-kept");
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let _free_gate = ReleaseGateOnDrop(Arc::clone(&gate));
    studio.recovery.set_state_root(folder.0.join("state"));
    studio.start_save(folder.song());
    studio.wait_for_save();
    let path = next_take_path(1).unwrap();
    install_blocked_finalizing_take(&mut studio, &path, RATE, 64, Arc::clone(&gate));
    studio.save_project(false);
    for _ in 0..3 {
        studio.poll_recording_input();
        studio.poll_save(&ctx);
        assert!(studio.save_job.is_none() && studio.save_waits());
    }
    release_blocked_gate(&gate);
    let deadline = Instant::now() + Duration::from_secs(20);
    while studio.recorder.is_some() || studio.save_unfinished() {
        assert!(Instant::now() < deadline, "{:?}", studio.error);
        studio.poll_recording_input();
        studio.poll_save(&ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(song_in(&folder.song()).1, 1);
}

/// The minute since the last autosave has just begun, and the take is in no
/// file of the song.
#[test]
fn a_finished_take_is_autosaved_at_once() {
    for kind in KINDS {
        let folder = Folder::new(&format!("kept-{}", kind.replace(' ', "-")));
        let mut take = start(kind, &folder);
        take.studio.recovery.restart_autosave_clock();
        take.hear(BEAT);
        take.stop(kind);
        // The one of the song as it was while the take ran lacks it. The one
        // with the take is long there before the minute is over.
        take.until(kind, |studio| {
            studio
                .recovery
                .last_autosave_file()
                .is_some_and(|written| song_in(&written).1 > 0)
        });

        // Edits after it wait for their minute again.
        set_volume(&mut take.studio, 0.5);
        for _ in 0..20 {
            take.frame();
            assert!(take.studio.recovery.autosave_job().is_none(), "{kind}");
        }
    }
}

/// The same for notes and for a Session performance.
#[test]
fn a_finished_take_without_sound_is_autosaved_at_once() {
    for kind in ["notes", "performance"] {
        let folder = Folder::new(kind);
        let mut studio = if kind == "notes" {
            let mut studio = Studio::with_sample_rate(RATE);
            let map = studio.project.tempo_map.clone();
            let mut notes = MidiTake::new(studio.project.tracks[0].id, 0, RATE, map);
            notes.note_on(0, 60, 100, 1_000);
            studio.midi_take = Some(notes);
            studio.playhead_frame = u64::from(RATE);
            studio
        } else {
            session_performance_tests::h02_pending_session_capture()
        };
        studio.recovery.set_state_root(folder.0.join("state"));
        studio.recovery.restart_autosave_clock();
        let before = studio.project.tracks[0].clips.len();
        if kind == "notes" {
            studio.finish_midi_take();
        } else {
            studio.stop_after_stream_failure();
        }
        assert_eq!(studio.error, None, "{kind}");
        assert!(studio.midi_take.is_none() && studio.session_performance.is_none());
        let ctx = egui::Context::default();
        studio.poll_autosave(&ctx);
        assert!(studio.recovery.autosave_job().is_some(), "{kind}");
        crate::studio::backup_tests::finish_autosave(&mut studio);
        let written = studio.recovery.last_autosave_file().unwrap();
        let song = daw_core::load_project_bytes(&fs::read(written).unwrap()).unwrap();
        let clips = song.project.tracks[0].clips.len();
        assert_eq!(clips, before + 1, "{kind}");
    }
}
