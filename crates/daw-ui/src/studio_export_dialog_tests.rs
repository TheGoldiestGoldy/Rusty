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

/// Turning a quiet file up must not uncover a missing ending.
#[test]
fn normalizing_judges_silence_against_the_loudest_sample() {
    let folder = Folder::new("normalize");
    let export_at = |level: f32, feedback: f32, normalize| {
        let name = format!("{level}-{feedback}-{}", normalize == ExportNormalize::Off);
        let mut studio = echo(&folder, 48_000, vec![delay(DelaySync::Bar, feedback)]);
        fixture(&folder.0.join("quiet.wav"), 48_000, 2_400, |_| level);
        studio.project.tracks[0].clips[0] = printed_clip(2, folder.0.join("quiet.wav"), 0, 4 * PPQ);
        let options = ExportOptions {
            normalize,
            ..sheet(&mut studio)
        };
        let folder = folder.sub(&name);
        export(&mut studio, options, &folder);
        (frames(&folder.join("song.wav")), warns(&mut studio))
    };
    // The second echo, 40 dB further down, is lost only without normalizing.
    assert_eq!(export_at(0.0025, 0.01, ExportNormalize::Off).0, 199_200);
    let (quiet, _) = export_at(0.0025, 0.01, ExportNormalize::Peak);
    let (loud, _) = export_at(0.25, 0.01, ExportNormalize::Peak);
    assert!(
        quiet > 384_000 && quiet.abs_diff(loud) <= 2,
        "{quiet} {loud}"
    );
    // The same for the echo that the limit cuts off.
    assert!(!export_at(0.0005, 0.6, ExportNormalize::Off).1);
    assert!(export_at(0.0005, 0.6, ExportNormalize::Peak).1);
}

#[test]
fn the_warning_names_up_to_three_files() {
    let warning = |cut: usize| {
        let files: Vec<_> = (1..=6)
            .map(|index| {
                let measured = ExportMeasurement {
                    peak: 0.0,
                    lufs: None,
                    ending_cut: index <= cut,
                };
                (format!("{index}.wav"), measured)
            })
            .collect();
        cut_ending_warning(&files)
    };
    assert_eq!(warning(0), None);
    for (cut, names) in [
        (1, "cut off in 1.wav:"),
        (2, "cut off in 1.wav and 2.wav:"),
        (3, "cut off in 1.wav, 2.wav and 3.wav:"),
        (5, "cut off in 1.wav, 2.wav, 3.wav and 2 more:"),
    ] {
        let warning = warning(cut).unwrap();
        assert!(warning.contains(names), "{warning}");
    }
}

const LABEL: &str = "keep the ending until it is silent (max 10 s, longer if a device needs it)";

/// A loader that is still at work. The second value lets it finish and says
/// whether it had to finish by itself, because the interface waited for it.
fn held<T: Send + 'static>(result: T) -> (std::sync::mpsc::Receiver<T>, impl FnOnce() -> bool) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let loader = std::thread::spawn(move || {
        let waited = released.recv_timeout(Duration::from_secs(10)).is_err();
        let _ = sender.send(result);
        waited
    });
    (receiver, move || {
        let _ = release.send(());
        loader.join().unwrap()
    })
}

/// The export window builds no graph and waits for no loader, neither when
/// it opens nor after an edit while it is open.
#[test]
fn the_window_builds_no_graph_and_waits_for_no_loader() {
    let folder = Folder::new("loading");
    for multi in [false, true] {
        let ctx = eg_test_context();
        let hall = BuiltinEffect::new(BuiltinEffectKind::PlateHall);
        let mut studio = echo(&folder, 48_000, vec![hall.clone()]);
        let sample = SampleRef::File {
            path: folder.0.join("keys"),
        };
        let mut keys = Track::new(2, "Keys", TrackKind::Midi);
        let loaded: Box<dyn FnOnce() -> bool> = if multi {
            keys.instrument = Some(BuiltinInstrument::multisampler(MultiSamplerState {
                sfz: Some(sample.clone()),
                ..Default::default()
            }));
            let (receiver, loaded) = held(Ok(Default::default()));
            let slot = MultiSlot::Loading(receiver, Default::default());
            studio.multi_samples.slots.insert(sample, slot);
            Box::new(loaded)
        } else {
            keys.instrument = Some(BuiltinInstrument::sampler(daw_core::SamplerState {
                sample: Some(sample.clone()),
                ..Default::default()
            }));
            let frames: Arc<[StereoFrame]> = vec![StereoFrame::ZERO; 64].into();
            let (receiver, loaded) = held(Ok(NativeSample {
                peaks: native_sample_peaks(&frames),
                frames,
            }));
            studio.native_samples.set_rate(48_000);
            let slot = NativeSampleSlot::Loading(receiver);
            studio.native_samples.slots.insert(sample, slot);
            Box::new(loaded)
        };
        studio.project.tracks.push(keys);

        let builds = studio.precision_graph_builds;
        studio.open_arrangement_export();
        draw(&ctx, &mut studio, Vec::new());
        draw(&ctx, &mut studio, Vec::new());
        studio.project.tracks[0].effects.push(hall);
        let selection = EditorSelection::default();
        let revision = studio.history.revision();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_ne!(studio.history.revision(), revision, "an edit");
        draw(&ctx, &mut studio, Vec::new());
        let texts = draw(&ctx, &mut studio, Vec::new());
        assert!(!loaded(), "the window waited for the loader");
        assert_eq!(studio.precision_graph_builds, builds, "a graph was built");
        assert!(texts.iter().any(|(text, _)| text == LABEL), "{texts:?}");
    }
}

#[test]
fn a_choice_that_cannot_be_saved_says_so_and_holds_until_rusty_closes() {
    let folder = Folder::new("unwritable");
    let file = folder.0.join("a-file");
    fs::write(&file, b"").unwrap();
    let ctx = eg_test_context();
    let mut studio = echo(&folder, 48_000, Vec::new());
    studio.settings = AppSettings::load(Some(file.join("config")));
    studio.open_arrangement_export();
    click(&ctx, &mut studio, "keep the ending");
    let error = studio.error.take().unwrap();
    assert!(error.starts_with("could not save"), "{error}");
    studio.open_arrangement_export();
    assert!(!studio.export_dialog.as_ref().unwrap().until_silence);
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

/// One beat of a dry sound and of an LDR-3. Automation raises the limit of
/// the LDR-3 stem only, so the dry stem is rendered shorter than the ending
/// they share.
fn ladder(folder: &Folder) -> Studio {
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
        .push(audio_track(600, "Dry", &wav, 1, Vec::new()));
    studio
}

fn stems(studio: &mut Studio) -> ExportOptions {
    ExportOptions {
        content: ExportContent::Stems,
        ..sheet(studio)
    }
}

#[test]
fn a_stem_with_a_shorter_limit_is_filled_with_silence() {
    let folder = Folder::new("limits");
    let mut studio = ladder(&folder);
    let mut options = stems(&mut studio);
    for (index, (format, rate, expected)) in [
        (ExportFormat::WavFloat, None, 753_258),
        (ExportFormat::WavFloat, Some(44_100), 692_056),
        (ExportFormat::Wav16, None, 753_258),
        (ExportFormat::Wav24, None, 753_258),
        (ExportFormat::Flac24, None, 753_258),
        (ExportFormat::Mp3Cbr, None, 753_258),
    ]
    .into_iter()
    .enumerate()
    {
        options.format = format;
        options.rate = rate;
        let folder = folder.sub(&index.to_string());
        export(&mut studio, options.clone(), &folder);
        let [dry, ladder] = ["Dry", "Ladder"].map(|name| {
            let path = folder.join(format!("song - {name}.{}", format.extension()));
            let mut pcm = Vec::new();
            let rate = rate.unwrap_or(48_000);
            daw_engine::audio_file::decode_to_chunks(&path, rate, |frames| {
                pcm.extend(frames.iter().map(|frame| frame.left.abs()));
                Ok(())
            })
            .unwrap();
            pcm
        });
        let label = format.label();
        assert_eq!(dry.len(), ladder.len(), "{label}");
        // MP3 adds a little at both ends.
        let extra = if format == ExportFormat::Mp3Cbr {
            4_000
        } else {
            0
        };
        assert!(
            (expected..=expected + extra).contains(&dry.len()),
            "{label}: {}",
            dry.len()
        );
        let limit = expected * 504 / 753;
        assert!(dry[limit..].iter().all(|&s| s < 0.0001), "{label}");
        assert!(ladder[limit..].iter().any(|&s| s > 0.0002), "{label}");
        assert!(!warns(&mut studio));
    }
}

/// Bytes in a folder and below it.
fn used(folder: &Path) -> u64 {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let data = entry.metadata().unwrap();
            if data.is_dir() {
                used(&entry.path())
            } else {
                data.len()
            }
        })
        .sum()
}

/// A disk of the size written in `capacity`, two folders above the stage. It
/// notes each question in `asked`.
fn small_disk(stage: &Path) -> Option<u64> {
    use std::io::Write;
    let target = stage.parent().unwrap();
    let folder = target.parent().unwrap();
    let capacity: u64 = fs::read_to_string(folder.join("capacity"))
        .unwrap()
        .parse()
        .unwrap();
    let mut asked = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("asked"))
        .unwrap();
    asked.write_all(b"?").unwrap();
    Some(capacity.saturating_sub(used(target)))
}

/// Run the job step by step and return the most it had on the disk at once.
fn most_space(studio: &mut Studio, options: &ExportOptions, target: &Path) -> u64 {
    studio
        .start_arrangement_export(options.clone(), Some(target.to_path_buf()))
        .unwrap();
    let mut job = studio.export_job.take().unwrap();
    let converts = options.rate.is_some_and(|rate| rate != job.rate);
    let mut most = 0;
    while job.completed.len() < job.outputs.len() {
        let before = used(target);
        studio.launch_export_output(&mut job).unwrap();
        match job.result.take().unwrap().recv().unwrap().unwrap() {
            ExportStep::Rendered(frames, cut) => job.rendered.push((frames, cut)),
            ExportStep::Encoded(measured) => {
                let output = &job.outputs[job.completed.len()].name;
                let file = fs::metadata(job.stage.join(output)).unwrap().len();
                // The files here are floats, so a conversion is as large. So is
                // the render if this same step made it.
                let beside = u64::from(converts) + u64::from(!options.until_silence);
                most = most.max(before + file * (1 + beside));
                job.completed.push(measured);
            }
        }
        most = most.max(used(target));
        let left_over = fs::read_dir(&job.stage).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains("converted")
        });
        assert!(!left_over, "a converted render stays behind");
    }
    most
}

fn export_on_small_disk(
    studio: &mut Studio,
    options: &ExportOptions,
    folder: &Folder,
    capacity: u64,
) -> Option<String> {
    let target = folder.sub("small");
    let _ = fs::remove_file(folder.0.join("asked"));
    fs::write(folder.0.join("capacity"), capacity.to_string()).unwrap();
    studio
        .start_arrangement_export(options.clone(), Some(target.clone()))
        .unwrap();
    studio.export_job.as_mut().unwrap().free = small_disk;
    finish(studio);
    let error = studio.error.take();
    if error.is_some() {
        assert_eq!(used(&target), 0);
    }
    assert_eq!(fs::read(folder.0.join("asked")).unwrap(), b"?", "{error:?}");
    fs::remove_dir_all(target).unwrap();
    error
}

#[test]
fn stems_that_fit_are_never_refused_and_the_rest_before_the_first_render() {
    let folder = Folder::new("ten-stems");
    let wav = folder.0.join("blip.wav");
    fixture(&wav, 48_000, 2_400, |_| 0.25);
    let mut studio = song(48_000, 120.0);
    for id in 0..10 {
        let track = audio_track(1 + 2 * id, &format!("Track {id}"), &wav, 2, Vec::new());
        studio.project.tracks.push(track);
    }
    let mut options = stems(&mut studio);
    for (index, (until_silence, rate)) in [(true, None), (false, None), (true, Some(96_000))]
        .into_iter()
        .enumerate()
    {
        options.until_silence = until_silence;
        options.rate = rate;
        let target = folder.sub(&format!("roomy-{index}"));
        let most = most_space(&mut studio, &options, &target);
        // Exactly enough, then a hundredth too little.
        let error = export_on_small_disk(&mut studio, &options, &folder, most);
        assert_eq!(error, None, "case {index}, {most} bytes");
        let error = export_on_small_disk(&mut studio, &options, &folder, most * 99 / 100);
        assert!(
            error.is_some_and(|error| error.starts_with("not enough space")),
            "case {index}, {most} bytes"
        );
    }
}

#[test]
fn one_stem_with_a_long_limit_does_not_count_for_the_others() {
    let folder = Folder::new("long-first");
    let mut studio = ladder(&folder);
    let wav = folder.0.join("blip.wav");
    for id in 0..8 {
        let track = audio_track(700 + 2 * id, &format!("Track {id}"), &wav, 1, Vec::new());
        studio.project.tracks.push(track);
    }
    let options = stems(&mut studio);
    let target = folder.sub("roomy");
    let most = most_space(&mut studio, &options, &target);
    let error = export_on_small_disk(&mut studio, &options, &folder, most);
    assert_eq!(error, None, "{most} bytes");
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
        assert!(error.starts_with("the disk filled up"), "{file}: {error}");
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
