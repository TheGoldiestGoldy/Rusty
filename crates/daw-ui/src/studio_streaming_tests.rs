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
            let dir = std::env::temp_dir().join(format!(
                "rusty-arrangement-stream-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            let wav = dir.join("reference.wav");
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
                let (left, right) = wave[index as usize % wave.len()];
                writer.write_sample(left).unwrap();
                writer.write_sample(right).unwrap();
            }
            writer.finalize().unwrap();
            Self(dir)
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
