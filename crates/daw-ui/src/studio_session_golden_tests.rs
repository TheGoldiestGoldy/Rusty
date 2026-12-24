// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn checksum(studio: &mut Studio, frames: u64) -> (f64, i64) {
    let mut graph = studio.compiled_graph_with_live(false).unwrap();
    let (mut energy, mut hash) = (0.0_f64, 0_i64);
    for frame in 0..frames {
        let out = graph.render_frame(frame);
        energy += f64::from(out.left.abs() + out.right.abs());
        let q = (f64::from(out.left) * 1e5).round() as i64;
        hash = hash.wrapping_mul(31).wrapping_add(q);
    }
    (energy, hash)
}

#[test]
fn session_fixture_renders_like_before_the_lane_refactor() {
    let bytes = include_bytes!("../../daw-core/tests/fixtures/projects/v2-current.slate.json");
    let mut project = daw_core::load_project_bytes(bytes).unwrap().project;
    project.prepare_session().unwrap();
    let dir = std::env::temp_dir().join(format!("rusty-golden-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("ramp.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
    for i in 0..30_000 {
        writer.write_sample((i as f32 * 0.01).sin() * 0.3).unwrap();
    }
    writer.finalize().unwrap();
    // Drop the Arrangement audio clip (its file is not shipped) and give
    // the audio track a Session loop instead.
    let audio = project.tracks.iter_mut().find(|t| t.id == 6).unwrap();
    audio.clips.clear();
    audio.session_slots.insert(
        2,
        Clip {
            id: 600,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(daw_core::time::PPQ),
            kind: ClipKind::Audio(AudioClip {
                source: wav.clone(),
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 0.8,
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
        },
    );
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = project;
    studio.next_id = 1_000;
    studio.view = View::Session;
    studio.session_active.insert(2, 21);
    studio.session_active.insert(6, 600);
    let (energy, hash) = checksum(&mut studio, 96_000);
    let _ = std::fs::remove_dir_all(dir);
    // Measured on main at a358e25 with per-clip nodes.
    assert!((energy - 81.668_646).abs() < 1e-4, "{energy}");
    assert_eq!(hash, 726_271_414_180_361_771);
}

/// Slice 4: a Tonal clip on a resident Arrangement source reaches the graph
/// through the warp voice path, so its graph state key differs from the
/// plain clip. This checks wiring, not audio; engine tests cover output.
#[test]
fn tonal_arrangement_clip_reaches_the_graph_as_a_warp_voice() {
    use daw_core::{WARP_ENGINE_REV, WarpMode, WarpSettings};
    let bytes = include_bytes!("../../daw-core/tests/fixtures/projects/v2-current.slate.json");
    let base = daw_core::load_project_bytes(bytes).unwrap().project;
    let dir = std::env::temp_dir().join(format!("rusty-warp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("tone.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
    for i in 0..96_000 {
        writer.write_sample((i as f32 * 0.02).sin() * 0.3).unwrap();
    }
    writer.finalize().unwrap();

    let keys = |warp: Option<WarpSettings>, reversed: bool| {
        let mut project = base.clone();
        project.prepare_session().unwrap();
        let track = project.tracks.iter_mut().find(|t| t.id == 6).unwrap();
        track.clips.clear();
        track.clips.push(Clip {
            id: 700,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(daw_core::time::PPQ * 2),
            kind: ClipKind::Audio(AudioClip {
                source: wav.clone(),
                warped: false,
                warp,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed,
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
        });
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project;
        studio.next_id = 1_000;
        studio.view = View::Arrangement;
        let graph = studio
            .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
            .unwrap();
        graph.node_keys()
    };
    let tonal = |ratio: f64| WarpSettings {
        mode: WarpMode::Tonal,
        follow_tempo: false,
        source_bpm: None,
        stretch_ratio: Some(ratio),
        pitch_semitones: 0.0,
        fine_cents: 0.0,
        formant_preserve: false,
        map: None,
        engine_rev: WARP_ENGINE_REV,
    };

    // Node 10006 is track 6's lane node. A Tonal clip changes its key,
    // so the warp voice (or its settings) reaches the graph. The reversed
    // fallback rule is covered by `only_forward_tonal_clips_without_varispeed_stretch`.
    let plain = keys(None, false);
    let stretched = keys(Some(tonal(2.0)), false);
    assert_ne!(stretched, plain, "the Tonal clip did not reach the graph");
    let _ = std::fs::remove_dir_all(dir);
}

/// An export must fail, not render the 17th warped clip unwarped; realtime
/// keeps playing it unwarped and reports the failure through its status.
#[test]
fn offline_export_reports_a_warp_voice_it_cannot_create() {
    // The voice budget is process-wide. Other warp tests may run concurrently.
    const CHILD: &str = "RUSTY_TEST_WARP_CAP_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &own_test(
                    module_path!(),
                    "offline_export_reports_a_warp_voice_it_cannot_create",
                ),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    use daw_core::{WARP_ENGINE_REV, WarpMode, WarpSettings};
    let bytes = include_bytes!("../../daw-core/tests/fixtures/projects/v2-current.slate.json");
    let base = daw_core::load_project_bytes(bytes).unwrap().project;
    let dir = std::env::temp_dir().join(format!("rusty-warp-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("tone.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
    for i in 0..96_000 {
        writer.write_sample((i as f32 * 0.02).sin() * 0.3).unwrap();
    }
    writer.finalize().unwrap();

    let compile = |count: u64, mode: PluginGraphMode| {
        let mut project = base.clone();
        project.prepare_session().unwrap();
        let track = project.tracks.iter_mut().find(|t| t.id == 6).unwrap();
        track.clips.clear();
        for n in 0..count {
            track.clips.push(Clip {
                id: 700 + n,
                start: MusicalTime::from_ticks(daw_core::time::PPQ * 2 * n as i64),
                duration: MusicalTime::from_ticks(daw_core::time::PPQ * 2),
                kind: ClipKind::Audio(AudioClip {
                    source: wav.clone(),
                    warped: false,
                    warp: Some(WarpSettings {
                        mode: WarpMode::Tonal,
                        follow_tempo: false,
                        source_bpm: None,
                        stretch_ratio: Some(1.0),
                        pitch_semitones: 0.0,
                        fine_cents: 0.0,
                        formant_preserve: false,
                        map: None,
                        engine_rev: WARP_ENGINE_REV,
                    }),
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
            });
        }
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project;
        studio.next_id = 1_000;
        studio.view = View::Arrangement;
        studio.compiled_graph_with_plugins(mode, false)
    };

    // Sixteen voices fit; the seventeenth cannot be created.
    assert!(compile(16, PluginGraphMode::Offline).is_ok());
    let error = compile(17, PluginGraphMode::Offline)
        .err()
        .expect("the 17th warp voice must fail the export");
    assert!(error.contains("warp voice could not be created"), "{error}");
    assert!(compile(17, PluginGraphMode::Realtime).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}
