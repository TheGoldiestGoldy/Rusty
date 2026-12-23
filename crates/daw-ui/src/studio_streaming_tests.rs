// SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(test)]
mod arrangement_streaming_tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    const RATE: u32 = 48_000;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(frames: u64) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let root = std::env::var_os("RUSTY_STREAMING_TEST_DIR")
                .map_or_else(std::env::temp_dir, PathBuf::from);
            let dir = root.join(format!(
                "rusty-arrangement-stream-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            let fixture = Self(dir);
            fixture.write_wav("reference.wav", frames, 0);
            fixture
        }

        fn write_wav(&self, name: &str, frames: u64, phase_offset: usize) -> PathBuf {
            let wav = self.0.join(name);
            let mut writer = hound::WavWriter::create(
                &wav,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: RATE,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            let wave: Vec<_> = (0..4096)
                .map(|index| {
                    let phase = std::f32::consts::TAU * index as f32 / 4096.0;
                    ((phase.sin() * 8000.0) as i16, (phase.cos() * 7000.0) as i16)
                })
                .collect();
            for index in 0..frames {
                let (left, right) = wave[(index as usize + phase_offset) % wave.len()];
                writer.write_sample(left).unwrap();
                writer.write_sample(right).unwrap();
            }
            writer.finalize().unwrap();
            wav
        }

        fn studio(&self, streaming: bool, view: View) -> Studio {
            self.import_with(
                MediaLoader::new(self.0.join("cache"), streaming).with_resident_threshold(0),
                view,
            )
        }

        fn import_with(&self, loader: MediaLoader, view: View) -> Studio {
            let mut studio = Studio::with_sample_rate(RATE);
            studio.project.tracks.clear();
            studio.media_loader = loader;
            studio.view = view;
            studio.import_audio(self.0.join("reference.wav"));
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert_eq!(studio.project.tracks.len(), 1);
            studio
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn arrangement_import_compiles_trim_offset_reverse_pitch_and_loop_pcm() {
        let fixture = Fixture::new(12_000);
        let mut streamed = fixture.studio(true, View::Arrangement);
        let mut resident = fixture.studio(false, View::Arrangement);
        let path = fixture.0.join("reference.wav");
        assert!(matches!(streamed.media[&path].asset.as_ref(), AudioAsset::Streamed(_)));
        assert!(matches!(resident.media[&path].asset.as_ref(), AudioAsset::Resident(_)));
        let tick = MusicalTime::from_ticks;
        for (reversed, semitones, offset) in [
            (false, 0.0, 0),
            (false, 0.0, 320),
            (true, 0.0, 320),
            (false, 7.0, 320),
            (true, 7.0, 320),
        ] {
            for studio in [&mut streamed, &mut resident] {
                let clip = &mut studio.project.tracks[0].clips[0];
                clip.start = tick(8);
                clip.duration = tick(112);
                let ClipKind::Audio(audio) = &mut clip.kind else {
                    unreachable!();
                };
                audio.reversed = reversed;
                audio.pitch_semitones = semitones;
                audio.source_offset_frames = offset;
                audio.fade_in_ms = 2;
                studio.project.arrangement_loop = Some(ArrangementLoop {
                    start: tick(40),
                    end: tick(80),
                    enabled: true,
                });
            }

            let loop_start = streamed.tick_to_frame(40);
            let loop_end = streamed.tick_to_frame(80);
            let mut a = streamed.compiled_graph().unwrap();
            let mut b = resident.compiled_graph().unwrap();
            for graph in [&mut a, &mut b] {
                graph.set_loop_seam(Some((loop_start, loop_end)), 240);
            }
            for position in (0..loop_end).chain(loop_start..loop_end) {
                let actual = a.render_frame(position);
                let expected = b.render_frame(position);
                assert_eq!(
                    (actual.left.to_bits(), actual.right.to_bits()),
                    (expected.left.to_bits(), expected.right.to_bits()),
                    "reverse={reversed}, semitones={semitones}, offset={offset}, frame={position}"
                );
            }
        }
    }

    #[test]
    fn blocking_arrangement_export_matches_resident_through_edits_and_loop_seams() {
        let fixture = Fixture::new(54_000);
        let source = fixture.0.join("reference.wav");
        let mut streamed = fixture.studio(true, View::Arrangement);
        let mut resident = fixture.studio(false, View::Arrangement);
        let tick = MusicalTime::from_ticks;
        for (reversed, pitch) in [
            (false, 0.0),
            (false, -12.0),
            (true, 0.0),
            (true, -12.0),
            (true, 7.0),
        ] {
            for studio in [&mut streamed, &mut resident] {
                studio.playhead_frame = 21_523;
                studio.project.arrangement_loop = Some(ArrangementLoop {
                    start: tick(480),
                    end: tick(960),
                    enabled: true,
                });
                let track = &mut studio.project.tracks[0];
                let clip = &mut track.clips[0];
                clip.start = tick(17);
                clip.duration = tick(2_900);
                let ClipKind::Audio(audio) = &mut clip.kind else {
                    panic!("expected the imported clip");
                };
                audio.source_offset_frames = 8_191;
                audio.reversed = reversed;
                audio.pitch_semitones = pitch;
                audio.fade_in_ms = 9;
                audio.fade_out_ms = 11;
                let mut filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
                filter.beat.cutoff_hz = 1_500.0;
                track.effects = vec![filter];
            }
            for (studio, name) in [(&mut streamed, "disk"), (&mut resident, "ram")] {
                let compiled = studio.compiled_plugin_export_graph().unwrap();
                let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
                render_mix_to_wav_compensated(
                    compiled.graph,
                    &schedule,
                    80_000,
                    compiled.latency_frames,
                    &fixture.0.join(format!("{name}.wav")),
                    RATE,
                    compiled.runtimes,
                )
                .unwrap();
            }
            assert_eq!(
                fs::read(fixture.0.join("disk.wav")).unwrap(),
                fs::read(fixture.0.join("ram.wav")).unwrap(),
                "export differed with reverse={reversed}, pitch={pitch}"
            );
            assert!(streamed.media[&source].resident_pcm.borrow().is_none());

            // The mixdown deliberately ignores the transport's loop toggle.
            // Exercise the common offline renderer with an explicit loop too.
            let setup = [streamed.arrangement_loop_command()];
            let capture = |studio: &mut Studio| {
                let graph = studio
                    .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
                    .unwrap();
                let mut output = Vec::new();
                daw_engine::render_offline_checked(graph, 100_000, &setup, |samples| {
                    output.extend(samples.iter().map(|sample| sample.to_bits()));
                    Ok::<(), ()>(())
                })
                .unwrap();
                output
            };
            assert!(
                capture(&mut streamed) == capture(&mut resident),
                "loop seam PCM differed"
            );
        }
    }

    /// Brief 240 slice 6: a warped clip (ratio, follow-tempo or saved map) on
    /// a streamed source exports the same bytes as the same clip held
    /// resident, without a resident copy, and realtime streamed playback
    /// matches that export from frame zero.
    #[test]
    fn streamed_warped_clip_exports_and_plays_like_resident() {
        let fixture = Fixture::new(260_000);
        let source = fixture.0.join("reference.wav");
        let mut streamed = fixture.studio(true, View::Arrangement);
        let mut resident = fixture.studio(false, View::Arrangement);
        assert!(matches!(streamed.media[&source].asset.as_ref(), AudioAsset::Streamed(_)));
        assert!(matches!(resident.media[&source].asset.as_ref(), AudioAsset::Resident(_)));
        let base = daw_core::WarpSettings {
            mode: daw_core::WarpMode::Tonal,
            follow_tempo: false,
            source_bpm: None,
            stretch_ratio: Some(1.25),
            pitch_semitones: 2.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: None,
            engine_rev: daw_core::WARP_ENGINE_REV,
        };
        let follow = daw_core::WarpSettings {
            follow_tempo: true,
            source_bpm: Some(100.0),
            stretch_ratio: None,
            pitch_semitones: 0.0,
            ..base.clone()
        };
        let mapped = daw_core::WarpSettings {
            stretch_ratio: Some(1.0),
            map: Some(daw_core::WarpMap {
                sample_rate: RATE,
                anchors: vec![
                    daw_core::WarpAnchor { source_frame: 0, tick: 0 },
                    daw_core::WarpAnchor { source_frame: 64_000, tick: 2_880 },
                    daw_core::WarpAnchor { source_frame: 128_000, tick: 3_840 },
                    daw_core::WarpAnchor { source_frame: 256_000, tick: 7_680 },
                ],
            }),
            ..base.clone()
        };
        let frames: u64 = 192_000;
        for (name, warp) in [("ratio", base), ("follow", follow), ("map", mapped)] {
            for studio in [&mut streamed, &mut resident] {
                studio.project.metronome_enabled = false;
                let clip = &mut studio.project.tracks[0].clips[0];
                clip.start = MusicalTime::ZERO;
                clip.duration = MusicalTime::from_ticks(PPQ * 8);
                let ClipKind::Audio(audio) = &mut clip.kind else {
                    panic!("expected the imported clip");
                };
                audio.warp = Some(warp.clone());
                assert!(!warp_unavailable(&studio.media, audio), "{name}");
            }
            let mut exports = Vec::new();
            for (studio, kind) in [(&mut streamed, "disk"), (&mut resident, "ram")] {
                let compiled = studio.compiled_plugin_export_graph().unwrap();
                let schedule = studio.compiled_arrangement_schedule();
                let path = fixture.0.join(format!("{name}-{kind}.wav"));
                render_mix_to_wav_compensated(
                    compiled.graph,
                    &schedule,
                    frames,
                    compiled.latency_frames,
                    &path,
                    RATE,
                    compiled.runtimes,
                )
                .unwrap();
                exports.push(fs::read(path).unwrap());
            }
            assert_eq!(exports[0], exports[1], "{name}: streamed export differs from resident");
            assert!(streamed.media[&source].resident_pcm.borrow().is_none(), "{name}");
            // The warp actually ran: the unwarped export differs.
            let ClipKind::Audio(audio) = &mut streamed.project.tracks[0].clips[0].kind else {
                unreachable!()
            };
            let saved = audio.warp.take();
            let compiled = streamed.compiled_plugin_export_graph().unwrap();
            let schedule = streamed.compiled_arrangement_schedule();
            let plain = fixture.0.join(format!("{name}-plain.wav"));
            render_mix_to_wav_compensated(
                compiled.graph,
                &schedule,
                frames,
                compiled.latency_frames,
                &plain,
                RATE,
                compiled.runtimes,
            )
            .unwrap();
            assert_ne!(fs::read(plain).unwrap(), exports[0], "{name}: export was not warped");
            let ClipKind::Audio(audio) = &mut streamed.project.tracks[0].clips[0].kind else {
                unreachable!()
            };
            audio.warp = saved;
        }

        // Realtime streamed playback of the mapped clip equals its export.
        let exported = hound::WavReader::open(fixture.0.join("map-disk.wav"))
            .unwrap()
            .into_samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(exported.iter().any(|s| s.abs() > 1e-3), "the warped clip is silent");
        let schedule = streamed.compiled_arrangement_schedule();
        daw_engine::graph::test_clear_warp_voice_registry();
        let mut graph = streamed.compiled_graph().unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 }).unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 441 * 2];
        while played.len() < exported.len() {
            assert!(
                daw_engine::graph::test_wait_warp_voices_ahead(
                    512,
                    std::time::Duration::from_secs(5)
                ),
                "warp worker did not stay ahead of realtime playback"
            );
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
            std::thread::sleep(Duration::from_micros(9_188));
        }
        played.truncate(exported.len());
        let first = exported.iter().zip(&played).position(|(a, b)| a != b);
        assert_eq!(first, None, "streamed warped playback and export differ");
    }

    #[test]
    fn frozen_arrangement_uses_streaming_for_playback_and_unclamped_export() {
        let frames = 16_000;
        let fixture = Fixture::new(frames);
        let mut streamed = fixture.studio(true, View::Arrangement);
        let mut resident = fixture.studio(false, View::Arrangement);
        let path = fixture.0.join("reference.wav");
        for studio in [&mut streamed, &mut resident] {
            let track = &mut studio.project.tracks[0];
            track.clips.clear();
            track.frozen = Some(daw_core::FrozenRender { path: path.clone(), frames });
        }
        let mut playback = streamed.compiled_graph().unwrap();
        let mut reference = resident.compiled_graph().unwrap();
        for frame in 0..1024 {
            assert_eq!(playback.render_frame(frame), reference.render_frame(frame));
        }

        let graph = streamed.compiled_plugin_export_graph().unwrap();
        assert!(graph.graph.offline_media_scratch_bytes() > 0);
        let schedule = streamed.compiled_arrangement_schedule();
        let mut expected = Vec::new();
        stream_export(
            resident.compiled_plugin_export_graph().unwrap(), &schedule, 0, frames, true,
            |chunk| { expected.extend_from_slice(chunk); Ok(()) },
        ).unwrap();
        let mut actual = Vec::new();
        stream_export(graph, &schedule, 0, frames, true, |chunk| {
            actual.extend_from_slice(chunk);
            Ok(())
        }).unwrap();
        assert_eq!(actual, expected);
        assert!(actual.iter().any(|sample| sample.abs() > 0.01));
        assert!(streamed.media[&path].resident_pcm.borrow().is_none());
    }

    #[test]
    fn blocking_media_is_rejected_by_realtime_and_reports_export_read_failure() {
        let fixture = Fixture::new(16_000);
        let mut studio = fixture.studio(true, View::Arrangement);
        let compile = |studio: &mut Studio| {
            studio
                .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
                .unwrap()
        };
        let graph = compile(&mut studio);
        assert!(matches!(
            AudioDriver::start(graph, &DriverConfig::default()),
            Err(daw_engine::driver::DriverError::InvalidConfig(_))
        ));
        let mut builder = GraphBuilder::new(RATE);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let (mut control, _engine) = daw_engine::create_engine(builder.build().unwrap());
        assert!(control.replace_graph(compile(&mut studio)).is_err());
        assert!(control.replace_graph_live(compile(&mut studio), 1).is_err());

        let clip = &studio.project.tracks[0].clips[0];
        let ClipKind::Audio(audio) = &clip.kind else {
            panic!("expected audio clip")
        };
        let AudioAsset::Streamed(asset) = studio.media[&audio.source].asset.as_ref() else {
            panic!("expected streamed asset");
        };
        let placement = studio.arrangement_audio_placement(clip, audio).unwrap();
        let offline =
            daw_engine::OfflineLaneClip::new(placement, asset, audio.source.clone()).unwrap();
        let source = Source::prepared_clip_lane(vec![daw_engine::LaneClipSource::Offline(
            Box::new(offline),
        )]);
        let voice = daw_engine::session::SessionVoice::new(clip).with_audio(source);
        let clock =
            daw_engine::session::SessionClock::new(&studio.project.tempo_map, RATE).unwrap();
        let mut node = NodeSpec::audio(1, Source::Silence);
        node.session = Some(daw_engine::session::SessionLane::new(
            Arc::new(clock),
            0,
            vec![voice],
            None,
        ));
        let mut builder = GraphBuilder::new(RATE);
        builder
            .add_node(NodeSpec::master(MASTER_ID))
            .add_node(node)
            .route(1, MASTER_ID, 1.0);
        assert!(matches!(
            builder.build(),
            Err(daw_engine::GraphError::BlockingSessionMedia(1))
        ));

        let graph = compile(&mut studio);
        let cache = fs::read_dir(fixture.0.join("cache"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "f32"))
            .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(cache)
            .unwrap()
            .set_len(0)
            .unwrap();
        let mut chunks = 0;
        let result = daw_engine::render_offline_checked(graph, 1_024, &[], |_| {
            chunks += 1;
            Ok::<(), ()>(())
        });
        let Err(daw_engine::OfflineRenderError::Media(error)) = result else {
            panic!("expected a checked source read failure");
        };
        assert!(error.to_string().contains("reference.wav"));
        assert_eq!(chunks, 0);
    }

    #[test]
    fn streamed_session_compiles_without_resident_pcm_and_keeps_state_identity() {
        let fixture = Fixture::new(12_000);
        let mut studio = fixture.studio(true, View::Session);
        let path = fixture.0.join("reference.wav");
        let first = studio.compiled_graph().unwrap();
        let second = studio.compiled_graph().unwrap();
        assert_eq!(first.node_keys(), second.node_keys());
        assert!(first.node_keys().iter().any(|&(node, _)| {
            node == Studio::track_audio_node(studio.project.tracks[0].id).unwrap()
        }));
        let prepared = &studio.media[&path];
        assert!(prepared.resident_pcm.borrow().is_none());
        assert!(studio.media_transport.is_some());

        // The same cache works for the normal offline Arrangement compiler.
        let mut studio = fixture.studio(true, View::Arrangement);
        let mut offline = studio
            .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
            .unwrap();
        assert_ne!(offline.render_frame(0), StereoFrame::ZERO);
        assert!(studio.media_transport.is_none());
    }

    #[test]
    fn long_session_slots_match_resident_across_launch_swap_stop_and_relaunch() {
        use daw_engine::session::{SessionLaunch, TrackLaunch};

        let fixture = Fixture::new(31 * u64::from(RATE));
        let path = fixture.0.join("reference.wav");
        let mut streamed = fixture.import_with(MediaLoader::new(fixture.0.join("cache"), true), View::Session);
        let mut resident = fixture.import_with(MediaLoader::new(PathBuf::new(), false), View::Session);
        for studio in [&mut streamed, &mut resident] {
            studio.project.metronome_enabled = false;
            let scene = studio.project.session.as_ref().unwrap().scenes[1];
            let track = studio.project.tracks[0].id;
            studio.import_audio_cell(track, Some(scene), path.clone());
            let second = studio.project.tracks[0].session_slots.get_mut(&scene).unwrap();
            second.duration = MusicalTime::from_ticks(8 * PPQ);
            let ClipKind::Audio(audio) = &mut second.kind else { panic!("expected audio slot") };
            audio.source_offset_frames = 190_003;
            audio.reversed = true;
            audio.pitch_semitones = 7.0;
        }
        let mut slot_ids = streamed.project.tracks[0].session_slots.values().map(|clip| clip.id);
        let first = slot_ids.next().unwrap();
        let second = slot_ids.next().unwrap();
        assert!(matches!(streamed.media[&path].asset.as_ref(), AudioAsset::Streamed(_)));
        let (mut streamed_control, mut streamed_engine) = daw_engine::create_engine(streamed.compiled_graph().unwrap());
        let (mut resident_control, mut resident_engine) = daw_engine::create_engine(resident.compiled_graph().unwrap());
        assert!(streamed.media[&path].resident_pcm.borrow().is_none());
        for control in [&mut streamed_control, &mut resident_control] {
            control.immediate(EngineCommand::Play).unwrap();
        }
        let launch = |target, controls: [&mut daw_engine::Controller; 2]| {
            for control in controls {
                let mut launch = SessionLaunch::new(1);
                launch.tracks[0] = target;
                control.launch_session(launch).unwrap();
            }
        };
        let mut compare = |blocks, is_silent| {
            let mut a = [0.0_f32; 512];
            let mut b = a;
            for block in 0..blocks {
                streamed_engine.process_interleaved(&mut a, 2);
                resident_engine.process_interleaved(&mut b, 2);
                assert!(a.iter().zip(b).all(|(got, expected)| (got - expected).abs() <= 2e-7),
                    "resident and streamed Session PCM diverged at block {block}");
                if blocks > 32 { std::thread::sleep(Duration::from_millis(1)); }
            }
            assert_eq!(a.iter().all(|sample| *sample == 0.0), is_silent);
        };
        launch(TrackLaunch::Clip(first), [&mut streamed_control, &mut resident_control]);
        // Continue beyond the prepared two-second head into the real reader ring.
        compare(400, false);
        assert!(streamed_control.replace_graph_live(streamed.compiled_graph().unwrap(), 1).is_ok());
        compare(8, false);
        assert_eq!(streamed_control.collect_retired(), 1);
        launch(TrackLaunch::Clip(second), [&mut streamed_control, &mut resident_control]);
        compare(8, false);
        launch(TrackLaunch::Stop, [&mut streamed_control, &mut resident_control]);
        compare(8, true);
        launch(TrackLaunch::Clip(first), [&mut streamed_control, &mut resident_control]);
        compare(8, false);
    }

    const LOAD_TRACKS: usize = 32;
    const LOAD_FRAMES: u64 = 60 * RATE as u64;

    fn streamed_load_fixture() -> (Fixture, Studio) {
        let fixture = Fixture::new(LOAD_FRAMES);
        let mut studio = fixture.import_with(
            MediaLoader::new(fixture.0.join("cache"), true),
            View::Arrangement,
        );
        studio.project.metronome_enabled = false;
        for track in 1..LOAD_TRACKS {
            let path = fixture.write_wav(&format!("track-{track:02}.wav"), LOAD_FRAMES, track * 9);
            studio.selected_track = None;
            studio.import_audio(path);
            assert!(studio.error.is_none(), "{:?}", studio.error);
        }
        let assets = studio
            .media
            .values()
            .map(|media| {
                assert!(matches!(media.asset.as_ref(), AudioAsset::Streamed(_)));
                assert_eq!(media.asset.frame_count(), LOAD_FRAMES);
                media.asset.id()
            })
            .collect::<HashSet<_>>();
        assert_eq!(assets.len(), LOAD_TRACKS);
        assert_eq!(studio.project.tracks.len(), LOAD_TRACKS);
        for track in &mut studio.project.tracks {
            track.volume = 1.0 / LOAD_TRACKS as f32;
        }
        (fixture, studio)
    }

    #[test]
    #[ignore = "wall-clock paced 32-track test with 60 seconds of unique disk PCM per track"]
    fn paced_32_streamed_arrangement_tracks_for_sixty_seconds() {
        const BLOCK: usize = 256;
        let (_fixture, mut studio) = streamed_load_fixture();
        let (mut control, mut engine) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        let workers = daw_engine::parallel::default_workers();
        engine.set_render_pool(daw_engine::parallel::RenderPool::start(workers, false));
        let telemetry = Arc::clone(control.telemetry());
        let mut output = [0.0; BLOCK * 2];
        let mut deadline_gaps = daw_engine::XrunDetector::default();
        let mut missed_paced_buffers = 0;
        let mut over_budget = 0;
        let mut max_render_us = 0;
        let mut peak_step = 0.0_f32;
        let mut previous: Option<[f32; 2]> = None;
        let mut first_audio = None;
        let block_period = Duration::from_secs_f64(BLOCK as f64 / f64::from(RATE));
        let began = Instant::now();
        control.immediate(EngineCommand::Play).unwrap();
        for position in (0..LOAD_FRAMES).step_by(BLOCK) {
            let due = began + Duration::from_secs_f64(position as f64 / f64::from(RATE));
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            let callback = Instant::now();
            let now_ns = daw_engine::health::monotonic_ns();
            missed_paced_buffers += deadline_gaps.on_callback(now_ns, BLOCK as u32, RATE);
            engine.process_interleaved_at(&mut output, 2, now_ns);
            let render = callback.elapsed();
            max_render_us = max_render_us.max(render.as_micros());
            over_budget += usize::from(render > block_period);
            for frame in output.chunks_exact(2) {
                assert!(frame[0].is_finite() && frame[1].is_finite());
                if let Some(prev) = previous {
                    peak_step = peak_step
                        .max((frame[0] - prev[0]).abs())
                        .max((frame[1] - prev[1]).abs());
                }
                previous = Some([frame[0], frame[1]]);
            }
            if first_audio.is_none() && output.iter().any(|sample| sample.abs() > 0.0001) {
                first_audio = Some(began.elapsed());
            }
        }
        let elapsed = began.elapsed();
        assert!(elapsed > Duration::from_millis(59_900));
        let disk_before_seek = telemetry.stream_underruns.load(Ordering::Relaxed);
        let started = Instant::now();
        let seek_frame = 32 * u64::from(RATE) + 211;
        control.seek_arrangement(seek_frame, 2).unwrap();
        let mut seek_buffers = Vec::with_capacity(100);
        let mut seek_step = 0.0_f32;
        for callback in 0..100 {
            let due = started + block_period * callback;
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            engine.process_interleaved(&mut output, 2);
            seek_buffers.push((started.elapsed(), output));
            for frame in output.chunks_exact(2) {
                let prev = previous.unwrap();
                seek_step = seek_step
                    .max((frame[0] - prev[0]).abs())
                    .max((frame[1] - prev[1]).abs());
                previous = Some([frame[0], frame[1]]);
            }
        }
        let disk_after_seek = telemetry.stream_underruns.load(Ordering::Relaxed);
        // Compare after the paced run, so the checked reference cannot warm
        // the disk ahead of the live seek or take time from its callbacks.
        let mut offline = studio
            .compiled_graph_with_plugins(PluginGraphMode::Offline, false)
            .unwrap();
        let mut reference = [StereoFrame::ZERO; BLOCK];
        let matching_seek_us =
            seek_buffers
                .iter()
                .enumerate()
                .find_map(|(block, (elapsed, samples))| {
                    for (chunk, frames) in reference.chunks_mut(daw_engine::MAX_BLOCK).enumerate() {
                        let offset = block * BLOCK + chunk * daw_engine::MAX_BLOCK;
                        offline.render_block(seek_frame + offset as u64, frames);
                    }
                    samples
                        .chunks_exact(2)
                        .zip(reference)
                        .all(|(actual, expected)| {
                            actual[0].to_bits() == expected.left.to_bits()
                                && actual[1].to_bits() == expected.right.to_bits()
                        })
                        .then_some(elapsed.as_micros())
                });
        eprintln!(
            "tracks={LOAD_TRACKS} frames_per_track={LOAD_FRAMES} block={BLOCK} render_workers={} wall_ms={:.3} disk_underruns={disk_before_seek} device_xruns=not_attached paced_callback_gaps={missed_paced_buffers} render_blocks_over_budget={over_budget} max_render_us={max_render_us} steady_peak_step={peak_step:.8} play_first_pcm_us={} seek_matching_pcm_us={matching_seek_us:?} seek_peak_step={seek_step:.8} seek_disk_underruns={}",
            engine.render_workers(),
            elapsed.as_secs_f64() * 1_000.0,
            first_audio.unwrap().as_micros(),
            disk_after_seek.saturating_sub(disk_before_seek),
        );
        assert_eq!(
            disk_before_seek, 0,
            "streaming must keep up at wall-clock speed"
        );
        assert!(seek_step <= 0.01, "seek peak step {seek_step}");
        assert!(matching_seek_us.is_some(), "seek did not recover exact PCM");
    }

    #[test]
    #[ignore = "requires a private PulseAudio server with a sink named and described rustyqa"]
    fn private_pulse_32_streamed_tracks_separates_driver_xruns() {
        let server = std::env::var("PULSE_SERVER").expect("set the private PulseAudio socket");
        assert!(
            server.starts_with("unix:/"),
            "expected a private Unix socket"
        );
        let (_fixture, mut studio) = streamed_load_fixture();
        let mut driver = AudioDriver::start(
            studio.compiled_graph().unwrap(),
            &DriverConfig {
                backend_preference: Backend::PulseAudio,
                device_name_contains: Some("rustyqa".into()),
                device_id: None,
                sample_rate: RATE,
                buffer_frames: 256,
                promote_realtime: false,
                #[cfg(feature = "native-pipewire")]
                pipewire: Default::default(),
            },
        )
        .unwrap();
        assert_eq!(driver.info().backend, "PulseAudio");
        let telemetry = Arc::clone(driver.telemetry());
        // Establish the null driver's callback baseline while the engine is idle.
        let before_idle = telemetry.health.xruns.load(Ordering::Relaxed);
        let before_idle_callbacks = telemetry.callbacks.load(Ordering::Acquire);
        std::thread::sleep(Duration::from_secs(5));
        let xruns = telemetry.health.xruns.load(Ordering::Relaxed);
        let idle_xruns = xruns.saturating_sub(before_idle);
        let idle_callbacks = telemetry
            .callbacks
            .load(Ordering::Acquire)
            .saturating_sub(before_idle_callbacks);
        assert!(idle_callbacks > 0);
        let began = Instant::now();
        driver.controller().immediate(EngineCommand::Play).unwrap();
        let mut first_audio = None;
        while telemetry.project_frame.load(Ordering::Acquire) < LOAD_FRAMES
            && began.elapsed() < Duration::from_secs(75)
        {
            if first_audio.is_none() && telemetry.output_peak_bits.load(Ordering::Relaxed) != 0 {
                first_audio = Some(began.elapsed());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let disk_underruns = telemetry.stream_underruns.load(Ordering::Relaxed);
        let driver_xruns = telemetry
            .health
            .xruns
            .load(Ordering::Relaxed)
            .saturating_sub(xruns);
        let rendered = telemetry.project_frame.load(Ordering::Acquire);
        eprintln!(
            "backend={} device={} tracks={LOAD_TRACKS} rendered_frames={rendered} wall_ms={:.3} requested_buffer={:?} render_workers={} disk_underruns={disk_underruns} driver_xruns={driver_xruns} stream_errors={} idle_callbacks_5s={idle_callbacks} idle_xruns_5s={idle_xruns} play_first_pcm_us={:?} predicted_delay_us={}",
            driver.info().backend,
            driver.info().device,
            began.elapsed().as_secs_f64() * 1_000.0,
            driver.info().requested_fixed_buffer_frames,
            driver.info().render_workers,
            telemetry.health.stream_errors.load(Ordering::Relaxed),
            first_audio.map(|time| time.as_micros()),
            telemetry
                .predicted_playback_delay_us
                .load(Ordering::Relaxed),
        );
        assert!(rendered >= LOAD_FRAMES && first_audio.is_some());
        assert_eq!(disk_underruns, 0);
        assert!(!telemetry.health.panicked.load(Ordering::Relaxed));
        assert!(!telemetry.health.device_lost.load(Ordering::Relaxed));
    }

    #[test]
    #[ignore = "20-minute fixture with paced full-pass PCM comparison"]
    fn twenty_minute_arrangement_import_full_pcm_parity_and_mid_file_seek() {
        let frames = 20 * 60 * u64::from(RATE);
        let fixture = Fixture::new(frames);
        let mut streamed = fixture.import_with(
            MediaLoader::new(fixture.0.join("cache"), true),
            View::Arrangement,
        );
        let path = fixture.0.join("reference.wav");
        let asset = Arc::clone(&streamed.media[&path].asset);
        assert!(matches!(asset.as_ref(), AudioAsset::Streamed(_)));
        assert_eq!(asset.frame_count(), frames);
        let mut a = streamed.compiled_graph().unwrap();
        let reader = &streamed.media_transport.as_ref().unwrap().1;
        let retained = asset.retained_pcm_bytes().unwrap();
        let ring = reader.ring_storage_bytes();
        let candidate = streamed.media_loader.largest_candidate_pcm();
        eprintln!(
            "source={:02x?} frames={frames} retained_pcm_bytes={retained} ring_bytes={ring} classification_peak_pcm_bytes={candidate}",
            asset.id().content_digest,
        );
        assert!(retained + ring < 50_000_000);
        assert!(candidate < 50_000_000);

        let offline = streamed.compiled_graph_with_plugins(PluginGraphMode::Offline, false).unwrap();
        let offline_pcm = offline.offline_media_scratch_bytes();
        assert!(offline_pcm > 0 && offline_pcm < 50_000_000);
        assert!(streamed.media[&path].resident_pcm.borrow().is_none());
        eprintln!("offline_reader_and_pcm_window_bytes={offline_pcm}");
        drop(offline);

        let mut resident = fixture.studio(false, View::Arrangement);
        let mut b = resident.compiled_graph().unwrap();
        let mut streamed_pcm = [StereoFrame::ZERO; daw_engine::MAX_BLOCK];
        let mut resident_pcm = streamed_pcm;
        let start = Instant::now();
        for position in (0..frames).step_by(streamed_pcm.len()) {
            // Let the real producer refill across the whole file, at up to
            // 16x realtime. Pacing also prevents host speed from deciding
            // if the renderer outruns a deliberately bounded read-ahead ring.
            let elapsed = Duration::from_secs_f64(position as f64 / (f64::from(RATE) * 16.0));
            if let Some(wait) = elapsed.checked_sub(start.elapsed()) {
                std::thread::sleep(wait);
            }
            let len = (frames - position).min(streamed_pcm.len() as u64) as usize;
            a.render_block(position, &mut streamed_pcm[..len]);
            b.render_block(position, &mut resident_pcm[..len]);
            for (index, (got, expected)) in streamed_pcm[..len]
                .iter()
                .zip(&resident_pcm[..len])
                .enumerate()
            {
                assert_eq!(
                    (got.left.to_bits(), got.right.to_bits()),
                    (expected.left.to_bits(), expected.right.to_bits()),
                    "PCM mismatch at frame {}",
                    position + index as u64
                );
            }
        }
        let mut previous = streamed_pcm[(frames as usize - 1) % streamed_pcm.len()];
        let mut peak_step = 0.0_f32;
        let middle = frames / 2 + 321;
        let mut confirmed = None;
        for block in 0..200 {
            let position = middle + block * streamed_pcm.len() as u64;
            a.render_block(position, &mut streamed_pcm);
            b.render_block(position, &mut resident_pcm);
            for frame in streamed_pcm {
                peak_step = peak_step.max((frame.left - previous.left).abs())
                    .max((frame.right - previous.right).abs());
                previous = frame;
            }
            if streamed_pcm == resident_pcm {
                confirmed = Some(position - middle);
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        eprintln!("full_pass_frames={frames} seek_peak_step={peak_step:.8} seek_matching_block_offset={confirmed:?}");
        assert!(peak_step <= 0.01, "seek peak step {peak_step}");
        assert!(confirmed.is_some(), "disk seek did not recover matching PCM");
    }
}
