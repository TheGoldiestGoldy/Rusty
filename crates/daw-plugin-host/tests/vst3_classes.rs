// SPDX-License-Identifier: GPL-3.0-or-later
//! A VST3 bundle can hold many processors. The worker lists each of them and
//! renders the one it is asked for.
use std::path::{Path, PathBuf};
use std::process::Command;

/// The fixture's first and second audio classes.
const GAIN: &str = "6E33225254224A00AA69301AF318797D";
const QUIET: &str = "5C1D2E304B6F4A119D0E7A521F3B8C44";

fn fixture_vst3() -> PathBuf {
    if let Some(path) = std::env::var_os("RUSTY_TEST_VST3") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().unwrap();
    for dir in exe.ancestors().skip(1).take(6) {
        let candidate = dir.join("librusty_slow_view_fixture.so");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("build crates/daw-plugin-host/tests/fixtures/rusty-test-vst3 first");
}

fn worker() -> Command {
    Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"))
}

#[test]
#[ignore = "requires the in-tree VST3 fixture built by tests/fixtures/rusty-test-vst3"]
fn inspection_lists_every_audio_class_and_no_controller() {
    let output = worker()
        .arg("inspect-vst3")
        .arg(fixture_vst3())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let listed: Vec<(String, String)> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("format=vst3\t"))
        .map(|line| {
            let field = |key: &str| {
                line.split('\t')
                    .find_map(|field| field.strip_prefix(key))
                    .unwrap()
                    .to_owned()
            };
            (field("uid="), field("name="))
        })
        .collect();
    assert_eq!(
        listed,
        [
            (GAIN.into(), "Gain (vst3-rs example plugin)".into()),
            (QUIET.into(), "Quiet gain".into()),
        ]
    );
}

/// The loudest sample after rendering a steady 0.5 through `class`.
fn rendered_peak(dir: &Path, class: Option<&str>) -> f32 {
    let input = dir.join("in.wav");
    let out = dir.join(format!("out-{}.wav", class.unwrap_or("default")));
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..4_800 {
        wav.write_sample(0.5_f32).unwrap();
    }
    wav.finalize().unwrap();
    let status = worker()
        .arg("render-effect")
        .arg(fixture_vst3())
        .arg(&input)
        .arg(&out)
        .args(class)
        .status()
        .unwrap();
    assert!(status.success());
    hound::WavReader::open(out)
        .unwrap()
        .samples::<f32>()
        .fold(0.0, |peak, sample| peak.max(sample.unwrap().abs()))
}

#[test]
#[ignore = "requires the in-tree VST3 fixture built by tests/fixtures/rusty-test-vst3"]
fn a_clip_render_uses_the_class_it_is_given() {
    let dir = std::env::temp_dir().join(format!("rusty-vst3-classes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let peaks = [None, Some(GAIN), Some(QUIET)].map(|class| rendered_peak(&dir, class));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(peaks, [0.25, 0.25, 0.125]);
}
