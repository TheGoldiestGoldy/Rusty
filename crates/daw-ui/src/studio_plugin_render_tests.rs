// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

struct Fixture {
    dir: PathBuf,
    request: PathBuf,
    input: PathBuf,
    output: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("rusty-render-job-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let request = dir.join("request.json");
        let input = dir.join("input.wav");
        let output = dir.join("output.wav");
        for path in [&request, &input, &output] {
            fs::write(path, b"partial").unwrap();
        }
        Self {
            dir,
            request,
            input,
            output,
        }
    }

    fn files(&self) -> RenderFiles {
        RenderFiles {
            request: Some(self.request.clone()),
            input: Some(self.input.clone()),
            output: Some(self.output.clone()),
        }
    }

    /// Which of request, input and output are still there.
    fn left(&self) -> [bool; 3] {
        [&self.request, &self.input, &self.output].map(|path| path.exists())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_panicking_render_leaves_none_of_its_files() {
    let fixture = Fixture::new("panic");
    let files = fixture.files();
    let (tx, rx) = mpsc::channel();
    let worker =
        std::thread::spawn(move || run_render_job(files, tx, || panic!("render worker died")));
    assert_eq!(rx.recv(), Err(mpsc::RecvError));
    assert_eq!(fixture.left(), [false; 3]);
    assert!(worker.join().is_err());
}

#[test]
fn a_failed_render_leaves_none_of_its_files() {
    let fixture = Fixture::new("failed");
    let (tx, rx) = mpsc::channel();
    run_render_job(fixture.files(), tx, || Err("no".into()));
    assert_eq!(rx.recv(), Ok(Err("no".into())));
    assert_eq!(fixture.left(), [false; 3]);
}

#[test]
fn a_finished_render_keeps_only_its_output() {
    let fixture = Fixture::new("finished");
    let (tx, rx) = mpsc::channel();
    let output = fixture.output.clone();
    run_render_job(fixture.files(), tx, || Ok(output));
    assert_eq!(rx.recv(), Ok(Ok(fixture.output.clone())));
    assert_eq!(fixture.left(), [false, false, true]);
}

#[test]
fn files_the_render_did_not_create_are_left_alone() {
    let fixture = Fixture::new("foreign");
    let files = RenderFiles {
        request: None,
        input: None,
        output: None,
    };
    let (tx, _rx) = mpsc::channel();
    run_render_job(files, tx, || Err("no".into()));
    assert_eq!(fixture.left(), [true; 3]);
}

/// The VST3 fixture's second class is half as loud as its first.
#[test]
#[ignore = "requires the VST3 fixture bundle in RUSTY_TEST_VST3_BUNDLE"]
fn a_vst3_export_plays_the_chosen_class() {
    let bundle =
        PathBuf::from(std::env::var_os("RUSTY_TEST_VST3_BUNDLE").expect("VST3 fixture bundle"));
    super::plugin_param_tests::with_required_fixture(|_| {
        let home = std::env::temp_dir().join(format!("rusty-vst3-export-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let previous = std::env::var_os("HOME");
        // SAFETY: this ignored test is run by itself, and restores HOME.
        unsafe { std::env::set_var("HOME", &home) };
        let source = home.join("half.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(&source, spec).unwrap();
        for _ in 0..9_600 {
            wav.write_sample(0.5_f32).unwrap();
        }
        wav.finalize().unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        // A new studio has demo tracks; the render takes the selected clip.
        studio.project.tracks.clear();
        studio.add_audio(source);
        studio.selected_clip = Some(studio.project.tracks[0].clips[0].id);
        studio.plugin_catalog.select(bundle);
        studio
            .plugin_catalog
            .choose_class("5C1D2E304B6F4A119D0E7A521F3B8C44".into());
        studio.plugin_render_start();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while studio.plugin_catalog.rendering() {
            assert!(std::time::Instant::now() < deadline, "{}", studio.status);
            std::thread::sleep(std::time::Duration::from_millis(20));
            studio.poll_plugin_job();
        }
        assert_eq!(studio.error, None);
        let rendered = studio
            .status
            .strip_prefix("plug-in audio render complete: ")
            .map(PathBuf::from);
        let peak = studio
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter_map(|clip| match &clip.kind {
                ClipKind::Audio(audio) if audio.source.starts_with(&home) => Some(&audio.source),
                _ => None,
            })
            .filter(|path| path.file_name().is_some_and(|name| name != "half.wav"))
            .map(|path| {
                hound::WavReader::open(path)
                    .unwrap()
                    .samples::<f32>()
                    .fold(0.0_f32, |peak, sample| peak.max(sample.unwrap().abs()))
            })
            .next();
        // SAFETY: as above.
        unsafe {
            match previous {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
        }
        let _ = fs::remove_dir_all(&home);
        assert_eq!(peak, Some(0.125), "{rendered:?}");
    });
}
