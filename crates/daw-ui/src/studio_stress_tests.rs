// SPDX-License-Identifier: GPL-3.0-or-later
// UI-thread stress: a 128-track project (the maximum) with 4,000 Arrangement
// clips and 64 automation lanes. Times the work that runs on the UI thread
// while Johnny edits: graph compile (every edit while playing), the live
// edit as a whole, save, load and one frame of each view.
//
// `cargo test -p daw-ui --release studio_stress -- --ignored --nocapture`
// prints the numbers. The non-ignored test keeps a generous bound on graph
// compile so a regression to quadratic cost fails CI.

#[cfg(test)]
mod studio_stress_tests {
    use super::*;
    use daw_core::time::PPQ;
    use std::time::{Duration, Instant};

    const TRACKS: usize = 128;
    const CLIPS: usize = 4_000;
    const AUTOMATION_LANES: usize = 64;

    fn write_loop_wav(path: &std::path::Path) {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(path, spec).unwrap();
        // Two seconds: one bar at 120 BPM.
        for i in 0..96_000 {
            let v = (i as f32 * 110.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.2;
            wav.write_sample(v).unwrap();
            wav.write_sample(v).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn bar(index: usize) -> MusicalTime {
        MusicalTime::from_ticks(index as i64 * 4 * PPQ)
    }

    /// 32 DRUM RACK, 32 SAMPLER, 32 native synth and 32 audio tracks, EQ8 +
    /// COMP on every track, the bass compressors keyed from the kicks.
    fn stress_project(wav: &std::path::Path) -> Project {
        let mut project = Project::new("Stress", Tempo::default());
        let kits = daw_engine::drum_synth::factory_kits();
        let mut next_clip = 10_000_u64;
        for index in 0..TRACKS {
            let id = index as u64 + 1;
            let role = (index % 16) / 4;
            let kind = if role == 3 { TrackKind::Audio } else { TrackKind::Midi };
            let mut track = Track::new(id, format!("Track {id}"), kind);
            track.volume = 0.5;
            track.instrument = match role {
                0 => Some(BuiltinInstrument::drum_rack(drum_rack_from_kit(
                    &kits[index % kits.len()],
                ))),
                1 => {
                    let sampler = daw_core::SamplerState {
                        sample: Some(SampleRef::Factory {
                            kit: kits[0].name.to_string(),
                            voice: "Conga".to_string(),
                        }),
                        ..Default::default()
                    };
                    Some(BuiltinInstrument::sampler(sampler))
                }
                2 => {
                    let native = daw_engine::NativeKind::ALL[index % 4];
                    Some(BuiltinInstrument::native(
                        native.bank(),
                        native.presets()[0].name,
                        native.presets()[0].values.to_vec(),
                    ))
                }
                _ => None,
            };
            let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
            if index % 16 == 8 {
                comp.sidechain = Some(daw_core::SidechainConfig::new((index - 8) as u64 + 1));
            }
            track.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Eq8), comp];
            if index % 16 == 0 {
                track.effects.push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
            }
            let clips = CLIPS / TRACKS + usize::from(index < CLIPS % TRACKS);
            for clip_index in 0..clips {
                let kind = if role == 3 {
                    ClipKind::Audio(AudioClip {
                        source: wav.to_path_buf(),
                        warped: false,
                        warp: None,
                        source_offset_frames: 0,
                        placement_offset_ns: 0,
                        gain: 1.0,
                        fade_in_ms: 2,
                        fade_out_ms: 2, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                        crossfade_in_ms: None,
                        crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
                    })
                } else {
                    ClipKind::Midi(MidiClip::new(
                        (0..8)
                            .map(|step| MidiNote { expression: None,
                                step: Default::default(),
                                pitch: 36 + ((step * 5 + index) % 16) as u8,
                                start: MusicalTime::from_ticks(step as i64 * PPQ / 2),
                                duration: MusicalTime::from_ticks(PPQ / 4),
                                velocity: 100,
                                muted: false,
                            })
                            .collect(),
                    ))
                };
                track.clips.push(Clip {
                    id: next_clip,
                    start: bar(clip_index),
                    duration: bar(1),
                    kind,
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                });
                next_clip += 1;
            }
            if index < AUTOMATION_LANES {
                let mut lane = AutomationLane::new(if index % 2 == 0 {
                    AutomationTarget::Volume
                } else {
                    AutomationTarget::Pan
                });
                lane.points = (0..64_usize)
                    .map(|i| daw_core::AutomationPoint {
                        time: MusicalTime::from_ticks(i as i64 * 2 * PPQ),
                        value: if i % 2 == 0 { 0.2 } else { 0.8 },
                        segment: Default::default(),
                    })
                    .collect();
                track.automation.push(lane);
            }
            project.tracks.push(track);
        }
        project
    }

    fn stress_studio(tag: &str) -> (Studio, std::path::PathBuf) {
        // RUSTIE_STRESS_OUT keeps the benchmark's project and WAV there, for
        // opening the stress project in the real app.
        let dir = match std::env::var_os("RUSTIE_STRESS_OUT") {
            Some(out) if tag == "bench" => std::path::PathBuf::from(out),
            _ => std::env::temp_dir().join(format!("rusty-stress-{tag}-{}", std::process::id())),
        };
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("loop.wav");
        write_loop_wav(&wav);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = stress_project(&wav);
        let clips: usize = studio.project.tracks.iter().map(|t| t.clips.len()).sum();
        assert_eq!(clips, CLIPS);
        // The factory voices decode on worker threads; compile once with
        // them in place, as a running app would.
        let _ = studio.compiled_graph_with_live(false);
        for _ in 0..1_000 {
            studio.native_samples.poll();
            if !studio.native_samples.is_loading() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (studio, dir)
    }

    fn median(mut times: Vec<Duration>) -> Duration {
        times.sort();
        times[times.len() / 2]
    }

    fn timed<T>(f: impl FnOnce() -> T) -> (T, Duration) {
        let started = Instant::now();
        let value = f();
        (value, started.elapsed())
    }

    /// Bound in debug builds; the release numbers are about 10x lower.
    #[test]
    fn compiling_the_maximum_project_stays_linear() {
        let (mut studio, dir) = stress_studio("bound");
        let mut times = Vec::new();
        for _ in 0..3 {
            let (graph, took) = timed(|| studio.compiled_graph_with_live(false));
            assert!(graph.is_ok(), "{:?}", graph.err());
            times.push(took);
        }
        let (_, schedule) = timed(|| studio.compiled_arrangement_schedule());
        let _ = std::fs::remove_dir_all(dir);
        let compile = median(times);
        assert!(
            compile < Duration::from_millis(250),
            "128-track graph compile took {compile:?}"
        );
        assert!(
            schedule < Duration::from_millis(250),
            "4,000-clip schedule compile took {schedule:?}"
        );
    }

    /// Shapes and the clip widgets of one full app frame.
    fn frame_shapes(studio: &mut Studio, view: View, detail: Detail) -> usize {
        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        studio.view = view;
        studio.detail = detail;
        let mut shapes = 0;
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
                    ..Default::default()
                },
                |ctx| eframe::App::update(studio, ctx, &mut frame),
            );
            shapes = output.shapes.len();
        }
        shapes
    }

    /// Off-screen clips and mixer strips are not laid out: a frame of the
    /// 128-track, 4,000-clip project paints about what a 16-track one does
    /// (each used to cost 29 ms and 36 ms a frame in release).
    #[test]
    fn off_screen_clips_and_strips_cost_nothing_per_frame() {
        let (mut big, dir) = stress_studio("frame");
        let (mut small, _) = stress_studio("frame");
        small.project.tracks.truncate(16);
        for track in &mut small.project.tracks {
            track.clips.truncate(4);
        }
        let _ = std::fs::remove_dir_all(dir);
        for (view, detail, name) in [
            (View::Arrangement, Detail::Clip, "Arrangement"),
            (View::Arrangement, Detail::Mixer, "Mixer"),
        ] {
            let small_shapes = frame_shapes(&mut small, view, detail);
            let big_shapes = frame_shapes(&mut big, view, detail);
            println!("{name}: {small_shapes} shapes for 16 tracks, {big_shapes} for 128");
            assert!(
                big_shapes < small_shapes * 2,
                "{name}: {big_shapes} shapes for 128 tracks vs {small_shapes} for 16"
            );
        }
    }

    #[test]
    #[ignore = "benchmark: prints UI-thread timings for the stress project"]
    fn studio_stress_benchmark() {
        let (mut studio, dir) = stress_studio("bench");
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let mut compile = Vec::new();
        let mut schedule = Vec::new();
        let mut live_edit = Vec::new();
        for _ in 0..5 {
            compile.push(timed(|| studio.compiled_graph_with_live(false).unwrap()).1);
            schedule.push(timed(|| studio.compiled_arrangement_schedule()).1);
            // What `live_rebuild` does on every edit while playing.
            live_edit.push(
                timed(|| {
                    let mut graph = studio.compiled_graph().unwrap();
                    let schedule = studio.compiled_arrangement_schedule();
                    graph.set_sequencer(studio.arrangement_sequencer(&schedule));
                    graph
                })
                .1,
            );
        }
        let (snapshot, snap) = timed(|| studio.history.snapshot(&mut studio.project));
        let (bytes, serialize) = timed(|| snapshot.to_json(true).unwrap());
        let path = dir.join("stress.rusty");
        std::fs::write(&path, &bytes).unwrap();
        let (_, load) = timed(|| studio.load_project_path(path.clone()));
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.project.tracks.len(), TRACKS);
        println!("| UI-thread work, 128 tracks, 4,000 clips, 64 lanes | Median ms |");
        println!("| --- | --- |");
        println!("| compiled_graph (no live plug-ins) | {:.1} |", ms(median(compile)));
        println!("| compiled_arrangement_schedule | {:.1} |", ms(median(schedule)));
        println!("| live edit (graph + schedule + sequencer) | {:.1} |", ms(median(live_edit)));
        println!("| save: snapshot | {:.1} |", ms(snap));
        println!("| save: serialize ({} KB, worker thread) | {:.1} |", bytes.len() / 1024, ms(serialize));
        println!("| load (read, parse, decode, install) | {:.1} |", ms(load));

        let ctx = eg_test_context();
        let mut frame = eframe::Frame::_new_kittest();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0))),
            ..Default::default()
        };
        for (name, view, detail) in [
            ("Arrangement", View::Arrangement, Detail::Clip),
            ("Session", View::Session, Detail::Clip),
            ("Mixer", View::Arrangement, Detail::Mixer),
        ] {
            studio.view = view;
            studio.detail = detail;
            let mut times = Vec::new();
            for _ in 0..12 {
                times.push(timed(|| ctx.run(input(), |ctx| eframe::App::update(&mut studio, ctx, &mut frame))).1);
            }
            let first = times.remove(0);
            println!(
                "| frame: {name} view (first / median of next 11) | {:.1} / {:.1} |",
                ms(first),
                ms(median(times))
            );
        }
        if std::env::var_os("RUSTIE_STRESS_OUT").is_none() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
