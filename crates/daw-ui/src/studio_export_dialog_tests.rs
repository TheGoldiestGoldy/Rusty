// SPDX-License-Identifier: GPL-3.0-or-later
//! Whole-song export keeps the ending. The frame counts were measured from
//! WAVs written by the build before this change, with the tail box ticked.

use super::*;
use daw_core::DelaySync;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rusty-ending-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn sub(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(path: &Path, rate: u32, frames: u32, sample: impl Fn(u32) -> f32) {
    let pcm = (0..frames).flat_map(|i| [sample(i); 2]).collect();
    write_export_wav(
        path,
        rate,
        None,
        DitherMode::Truncation,
        std::iter::once(Ok(pcm)),
    )
    .unwrap();
}

fn delay(sync: DelaySync, feedback: f32) -> BuiltinEffect {
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Delay);
    effect.wet = 0.5;
    effect.beat.delay_sync = sync;
    effect.beat.feedback = feedback;
    effect
}

fn song(rate: u32, bpm: f64) -> Studio {
    let mut studio = Studio::with_sample_rate(rate);
    studio.view = View::Arrangement;
    studio.project = Project::new("song", Tempo::from_bpm(bpm).unwrap());
    studio.next_id = 1000;
    studio
}

fn audio_track(id: u64, name: &str, wav: &Path, beats: i64, effects: Vec<BuiltinEffect>) -> Track {
    let mut track = Track::new(id, name, TrackKind::Audio);
    track
        .clips
        .push(printed_clip(id + 1, wav.to_path_buf(), 0, beats * PPQ));
    track.effects = effects;
    track
}

/// Four seconds of song: a 50 ms sound with one repeat every bar of 4 s.
fn echo(folder: &Folder, rate: u32, effects: Vec<BuiltinEffect>) -> Studio {
    let wav = folder.0.join(format!("blip-{rate}.wav"));
    fixture(&wav, rate, rate / 20, |_| 0.25);
    let mut studio = song(rate, 60.0);
    studio
        .project
        .tracks
        .push(audio_track(1, "Echo", &wav, 4, effects));
    studio
}

/// Two seconds of tone into a delay that rings far past the limit.
fn ring(folder: &Folder) -> Studio {
    let wav = folder.0.join("tone.wav");
    fixture(&wav, 48_000, 96_000, |i| {
        (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.25
    });
    let mut studio = song(48_000, 120.0);
    let effects = vec![delay(DelaySync::D8Dotted, 0.95)];
    studio
        .project
        .tracks
        .push(audio_track(1, "Ring", &wav, 4, effects));
    studio
}

/// The choices of a newly opened export window.
fn sheet(studio: &mut Studio) -> ExportOptions {
    studio.open_arrangement_export();
    studio.export_dialog.take().unwrap()
}

fn finish(studio: &mut Studio) {
    let limit = Instant::now() + Duration::from_secs(240);
    while studio.export_job.is_some() {
        assert!(Instant::now() < limit, "export timed out");
        studio.poll_arrangement_export();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn export(studio: &mut Studio, options: ExportOptions, folder: &Path) {
    studio
        .start_arrangement_export(options, Some(folder.to_path_buf()))
        .unwrap();
    finish(studio);
    assert!(studio.error.is_none(), "{:?}", studio.error);
}

fn samples(path: &Path) -> Vec<f32> {
    hound::WavReader::open(path)
        .unwrap()
        .into_samples::<f32>()
        .map(Result::unwrap)
        .collect()
}

fn frames(path: &Path) -> usize {
    samples(path).len() / 2
}

/// Every text and its place after drawing the export windows once.
fn draw(ctx: &egui::Context, studio: &mut Studio, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
    fn collect(shape: &egui::Shape, texts: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                texts.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, texts)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| studio.arrangement_export_window(ctx));
    let mut texts = Vec::new();
    for shape in &output.shapes {
        collect(&shape.shape, &mut texts);
    }
    texts
}

fn click(ctx: &egui::Context, studio: &mut Studio, label: &str) {
    draw(ctx, studio, Vec::new());
    let texts = draw(ctx, studio, Vec::new());
    let place = texts
        .iter()
        .find(|(text, _)| text.contains(label))
        .unwrap_or_else(|| panic!("no {label:?} in {texts:?}"))
        .1
        .center();
    draw(ctx, studio, vec![egui::Event::PointerMoved(place)]);
    for pressed in [true, false] {
        let event = egui::Event::PointerButton {
            pos: place,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        draw(ctx, studio, vec![event]);
    }
}

/// Whether the finished export warns, both in its window and the status line.
fn warns(studio: &mut Studio) -> bool {
    let ctx = eg_test_context();
    draw(&ctx, studio, Vec::new());
    let window = draw(&ctx, studio, Vec::new())
        .iter()
        .any(|(text, _)| text.contains("cut off"));
    assert_eq!(
        window,
        studio.status.contains("cut off"),
        "{}",
        studio.status
    );
    window
}

#[test]
fn whole_song_keeps_the_ending_by_default() {
    let folder = Folder::new("default");
    let mut studio = echo(&folder, 48_000, vec![delay(DelaySync::Bar, 0.01)]);
    let options = sheet(&mut studio);
    let kept = folder.sub("kept");
    export(&mut studio, options.clone(), &kept);
    let kept = samples(&kept.join("song.wav"));
    assert_eq!(kept.len() / 2, 392_164);
    assert!(!warns(&mut studio));
    // Almost four quiet seconds lie before this last repeat.
    assert!(
        kept[2 * 194_400..2 * 384_000]
            .iter()
            .all(|s| s.abs() <= 0.0001)
    );
    assert!(kept[2 * 384_000..].iter().any(|s| s.abs() > 0.001));

    let short = ExportOptions {
        until_silence: false,
        ..options
    };
    let folder = folder.sub("short");
    export(&mut studio, short, &folder);
    let short = samples(&folder.join("song.wav"));
    assert_eq!(short.len() / 2, 216_000);
    assert!(
        kept[..short.len()] == short,
        "the start of the file changed"
    );
}

#[test]
fn a_song_without_a_tail_ends_with_its_last_clip() {
    let folder = Folder::new("dry");
    let mut studio = echo(&folder, 48_000, Vec::new());
    let options = sheet(&mut studio);
    export(&mut studio, options, &folder.0);
    assert_eq!(frames(&folder.0.join("song.wav")), 192_000);
    assert!(!warns(&mut studio));
}

#[test]
fn long_feedback_stops_at_the_limit_and_says_so() {
    let folder = Folder::new("ring");
    let mut studio = ring(&folder);
    let options = sheet(&mut studio);
    export(&mut studio, options, &folder.0);
    assert_eq!(frames(&folder.0.join("song.wav")), 576_000);
    assert!(warns(&mut studio));
}

#[test]
fn a_limit_in_the_quiet_between_two_repeats_still_warns() {
    let folder = Folder::new("quiet-limit");
    let mut studio = echo(&folder, 48_000, vec![delay(DelaySync::Bar, 0.6)]);
    let options = sheet(&mut studio);
    export(&mut studio, options, &folder.0);
    assert_eq!(frames(&folder.0.join("song.wav")), 586_278);
    assert!(warns(&mut studio), "the repeat at 16 s is lost");
}

#[test]
fn the_ending_is_as_long_at_every_rate() {
    for (rate, expected) in [(44_100, 360_300), (48_000, 392_164), (96_000, 784_328)] {
        let folder = Folder::new(&format!("rate-{rate}"));
        let mut studio = echo(&folder, rate, vec![delay(DelaySync::Bar, 0.01)]);
        let options = sheet(&mut studio);
        export(&mut studio, options, &folder.0);
        assert_eq!(frames(&folder.0.join("song.wav")), expected, "{rate} Hz");
    }
    for (rate, expected) in [(44_100, 360_301), (96_000, 784_328)] {
        let folder = Folder::new(&format!("file-{rate}"));
        let mut studio = echo(&folder, 48_000, vec![delay(DelaySync::Bar, 0.01)]);
        let options = ExportOptions {
            rate: Some(rate),
            ..sheet(&mut studio)
        };
        export(&mut studio, options, &folder.0);
        assert_eq!(
            frames(&folder.0.join("song.wav")),
            expected,
            "file {rate} Hz"
        );
    }
}

#[test]
fn a_loop_bracket_and_a_clip_range_are_exact() {
    let folder = Folder::new("exact");
    let mut studio = ring(&folder);
    studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
        start: MusicalTime::from_ticks(PPQ),
        end: MusicalTime::from_ticks(3 * PPQ),
        enabled: true,
    });
    studio.selected_clip = Some(2);
    for (range, name, expected) in [
        (ExportRange::Loop, "loop", 48_000),
        (ExportRange::Selection, "clip", 96_000),
    ] {
        let mut files = Vec::new();
        for until_silence in [true, false] {
            let options = ExportOptions {
                range,
                until_silence,
                ..sheet(&mut studio)
            };
            let folder = folder.sub(&format!("{name}-{until_silence}"));
            export(&mut studio, options, &folder);
            assert!(!warns(&mut studio));
            files.push(samples(&folder.join("song.wav")));
        }
        assert_eq!(files[0].len() / 2, expected, "{name}");
        assert!(files[0] == files[1], "{name}");
    }
}

#[test]
fn stems_share_the_longest_ending() {
    let folder = Folder::new("stems");
    let mut studio = echo(&folder, 48_000, vec![delay(DelaySync::Bar, 0.01)]);
    let wav = folder.0.join("blip-48000.wav");
    studio
        .project
        .tracks
        .insert(0, audio_track(10, "Dry", &wav, 4, Vec::new()));
    let options = ExportOptions {
        content: ExportContent::Stems,
        ..sheet(&mut studio)
    };
    export(&mut studio, options, &folder.0);
    let lengths = ["Dry", "Echo"].map(|name| frames(&folder.0.join(format!("song - {name}.wav"))));
    assert_eq!(lengths, [392_164; 2]);
}

/// Automation raises the limit of the LDR-3 stem only, so the dry stem is
/// rendered shorter than the ending they share.
#[test]
fn a_stem_with_a_shorter_limit_is_filled_with_silence() {
    let folder = Folder::new("limits");
    let wav = folder.0.join("blip.wav");
    fixture(&wav, 48_000, 2_400, |_| 0.25);
    let mut studio = song(48_000, 120.0);
    studio.assign_native_device(BuiltinKind::Ladder, 0);
    let id = studio.selected_track.unwrap();
    let uid = studio.instrument_key(id).unwrap().1;
    let track = studio.project.track_mut(id).unwrap();
    track.name = "Ladder".into();
    track.clips = vec![Clip {
        kind: ClipKind::Midi(MidiClip {
            notes: vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                velocity: 100,
                muted: false,
            }],
            ..Default::default()
        }),
        ..printed_clip(500, PathBuf::new(), 0, PPQ)
    }];
    let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
        device_uid: uid,
        param: 27,
    });
    lane.set_point(MusicalTime::ZERO, 0.5);
    track.automation.push(lane);
    studio
        .project
        .tracks
        .insert(0, audio_track(600, "Dry", &wav, 1, Vec::new()));
    let mut options = ExportOptions {
        content: ExportContent::Stems,
        ..sheet(&mut studio)
    };
    for (name, rate, expected) in [("same", None, 753_258), ("other", Some(44_100), 692_056)] {
        options.rate = rate;
        let folder = folder.sub(name);
        export(&mut studio, options.clone(), &folder);
        let [dry, ladder] =
            ["Dry", "Ladder"].map(|name| samples(&folder.join(format!("song - {name}.wav"))));
        assert_eq!([dry.len() / 2, ladder.len() / 2], [expected; 2], "{name}");
        let limit = 2 * expected * 504 / 753;
        assert!(dry[limit..].iter().all(|sample| sample.abs() < 0.0001));
        assert!(!warns(&mut studio));
    }
}

fn listing(folder: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn a_cancelled_or_failed_export_leaves_the_folder_as_it_was() {
    let folder = Folder::new("failed");
    let mut studio = ring(&folder);
    let target = folder.sub("target");
    fs::write(target.join("mine.wav"), b"mine").unwrap();
    let before = listing(&target);
    let start = |studio: &mut Studio| {
        let options = sheet(studio);
        studio
            .start_arrangement_export(options, Some(target.clone()))
            .unwrap();
        studio.export_job.as_ref().unwrap().stage.clone()
    };

    start(&mut studio);
    studio.poll_arrangement_export();
    let job = studio.export_job.as_ref().unwrap();
    job.cancel.store(true, Ordering::Relaxed);
    finish(&mut studio);
    assert_eq!(studio.status, "export cancelled");
    assert!(listing(&target) == before);

    // The disk fills up while rendering, then while encoding.
    for file in [".source-0.wav", "song.wav"] {
        let stage = start(&mut studio);
        std::os::unix::fs::symlink("/dev/full", stage.join(file)).unwrap();
        finish(&mut studio);
        let error = studio.error.take().unwrap();
        assert!(error.contains("os error 28"), "{file}: {error}");
        assert!(listing(&target) == before, "{file}");
    }

    // Another program saves a file of that name during the export.
    start(&mut studio);
    fs::write(target.join("song.wav"), b"theirs").unwrap();
    let mut before = before;
    before.push(("song.wav".into(), b"theirs".to_vec()));
    finish(&mut studio);
    assert!(studio.error.take().unwrap().contains("publish song.wav"));
    assert!(listing(&target) == before);
}

#[test]
fn a_deliberate_choice_is_kept_and_a_range_does_not_change_it() {
    const LABEL: &str = "keep the ending until it is silent (max 10 s)";
    let folder = Folder::new("choice");
    let config = folder.sub("config");
    let ctx = eg_test_context();
    let mut studio = echo(&folder, 48_000, vec![delay(DelaySync::Bar, 0.01)]);
    studio.settings = AppSettings::load(Some(config.clone()));
    let ticked = |studio: &Studio| studio.export_dialog.as_ref().unwrap().until_silence;

    studio.open_arrangement_export();
    assert!(ticked(&studio), "nothing chosen yet");
    // For a loop the box is off and a click on it does nothing.
    click(&ctx, &mut studio, "loop bracket");
    click(&ctx, &mut studio, LABEL);
    assert_eq!(fs::read_dir(&config).unwrap().count(), 0);
    click(&ctx, &mut studio, "whole song");
    assert!(ticked(&studio));

    for keep in [false, true, false] {
        click(&ctx, &mut studio, LABEL);
        assert_eq!(ticked(&studio), keep);
        // A new window and a new start of Rusty show the same choice.
        studio.settings = AppSettings::load(Some(config.clone()));
        studio.open_arrangement_export();
        assert_eq!(ticked(&studio), keep);
    }
    let options = studio.export_dialog.take().unwrap();
    export(&mut studio, options, &folder.0);
    assert_eq!(frames(&folder.0.join("song.wav")), 216_000);

    let file = fs::read_dir(&config).unwrap().next().unwrap().unwrap();
    fs::write(file.path(), [0xff, 0x00, b'?']).unwrap();
    studio.settings = AppSettings::load(Some(config));
    studio.open_arrangement_export();
    assert!(ticked(&studio), "a damaged file is not a choice");
}
