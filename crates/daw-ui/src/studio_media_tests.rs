// SPDX-License-Identifier: GPL-3.0-or-later
#[cfg(test)]
mod media_budget_tests {
    use super::*;

    const RATE: u32 = 48_000;

    struct MediaFixture(PathBuf);

    impl MediaFixture {
        fn new(case: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("rusty-070-{case}-{}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn write(&self, name: &str, frames: u64, seed: i16) -> PathBuf {
            let path = self.0.join(name);
            let mut wav = hound::WavWriter::create(
                &path,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: RATE,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            for i in 0..frames {
                let left = (i % 8192) as i16 - 4096 + seed;
                wav.write_sample(left).unwrap();
                wav.write_sample(-left / 2).unwrap();
            }
            wav.finalize().unwrap();
            path
        }

        fn studio(&self, streaming: bool) -> Studio {
            let mut studio = Studio::with_sample_rate(RATE);
            studio.project.tracks.clear();
            studio.project.metronome_enabled = false;
            studio.media_loader = MediaLoader::new(self.0.join("media"), streaming);
            studio
        }
    }

    impl Drop for MediaFixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn settings_round_trip_and_waveforms_choose_mips() {
        let fixture = MediaFixture::new("settings");
        let source = fixture.write("clip.wav", 32768, 0);
        let mut studio = fixture.studio(true);
        studio.media_loader =
            MediaLoader::new(fixture.0.join("media"), true).with_resident_threshold(0);
        let config = fixture.0.join("config");
        studio.settings = AppSettings::load(Some(config.clone()));
        assert_eq!(studio.settings.media_budget_mb, DEFAULT_MEDIA_BUDGET_MB);
        assert!(studio.settings.media_streaming);
        studio.import_audio(source.clone());
        let media = &studio.media[&source];
        let overview = media.waveform_peaks(0, 32767, 8).unwrap();
        assert_eq!(overview.bucket_frames, 4096);
        let zoomed = media.waveform_peaks(1024, 2047, 64).unwrap();
        assert_eq!(zoomed.bucket_frames, 256);
        let cached = media.waveform_peaks(1280, 1791, 24).unwrap();
        assert!(Arc::ptr_eq(&zoomed.peaks, &cached.peaks));
        studio.settings.save("media-budget-mb", "512\n").unwrap();
        // Streaming is automatic by default; an explicit older preference
        // is still honoured rather than silently erased.
        let automatic = AppSettings::load(Some(config.clone()));
        assert!(automatic.media_streaming);
        studio.settings.save("media-streaming", "0\n").unwrap();
        let reopened = AppSettings::load(Some(config));
        assert_eq!(reopened.media_budget_bytes(), 512 * 1024 * 1024);
        assert!(!reopened.media_streaming);
    }

    /// 120 bpm.
    const FRAMES_PER_TICK: f64 = RATE as f64 / 2.0 / PPQ as f64;

    fn captured_columns(
        studio: &Studio,
        source: &Path,
        clip: &Clip,
        clip_span: std::ops::Range<f32>,
        view: std::ops::Range<f32>,
        frames_per_pixel: f64,
    ) -> Vec<(f32, f32)> {
        let ClipKind::Audio(audio) = &clip.kind else { panic!("audio clip") };
        let length_frames = (f64::from(clip_span.end - clip_span.start) * frames_per_pixel) as u64;
        arrangement_waveform_columns(
            &studio.media[source], clip, audio, &studio.project.tempo_map, RATE, FRAMES_PER_TICK,
            clip_span.clone(), view,
            WaveformViewport { visible: 0.0..0.0, clip_x: clip_span.start, frames_per_pixel, length_frames },
        )
    }

    /// Owner check 440-0: a performed Session loop is heard twice, so both
    /// cycles must be drawn, from the loop phase the take began at.
    #[test]
    fn captured_session_loop_draws_every_cycle_at_its_phase() {
        let fixture = MediaFixture::new("captured-loop-waveform");
        // One second: loud first half, silent second half.
        let source = fixture.0.join("loop.wav");
        let spec = hound::WavSpec {
            channels: 1, sample_rate: RATE, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&source, spec).unwrap();
        for i in 0..48_000 {
            wav.write_sample(if i < 24_000 { 16_384_i16 } else { 0 }).unwrap();
        }
        wav.finalize().unwrap();
        let mut studio = fixture.studio(false);
        studio.import_audio(source.clone());
        let mut clip = studio.project.tracks.iter().flat_map(|t| &t.clips).next().unwrap().clone();
        // 120 bpm: the source is two beats; the performance lasted two cycles.
        clip.duration = MusicalTime::from_ticks(4 * PPQ);
        clip.session_capture = Some(daw_core::session_capture::CapturedSessionClip {
            loop_ticks: std::num::NonZeroU64::new(2 * PPQ as u64).unwrap(),
            phase_ticks: 0, launch_age_ticks: 0, start_offset_ns: 0, end_offset_ns: 0,
            cue: daw_core::session_capture::CapturedSessionCue::Launch,
            follow_stop: false, source_clip: 1, opening_audio: None,
        });
        // 400 px for two seconds: each 100 px is half a second.
        let check = |clip: &Clip, loud: [bool; 4]| {
            let columns = captured_columns(&studio, &source, clip, 0.0..400.0, 0.0..400.0, 240.0);
            for (quarter, loud) in loud.into_iter().enumerate() {
                let middle = 100.0 * quarter as f32 + 10.0..100.0 * quarter as f32 + 90.0;
                let drawn: Vec<f32> = columns.iter().filter(|(x, _)| middle.contains(x)).map(|c| c.1).collect();
                assert!(drawn.len() >= 20, "cycle quarter {quarter} has no waveform: {}", drawn.len());
                for amplitude in drawn {
                    assert_eq!(amplitude > 0.4, loud, "quarter {quarter}: {amplitude}");
                }
            }
        };
        check(&clip, [true, false, true, false]);
        clip.session_capture.as_mut().unwrap().phase_ticks = PPQ as u64;
        // A legato take: replay reads the source from the start and wraps early.
        check(&clip, [true, true, false, true]);
        // Reversed, the shortened first cycle reads back from its own length.
        let mut reversed = clip.clone();
        reversed.start = MusicalTime::from_ticks(4 * PPQ);
        let ClipKind::Audio(audio) = &mut reversed.kind else {
            panic!("imported clip is not audio")
        };
        audio.reversed = true;
        check(&reversed, [true, false, true, false]);
        // Audio already sounding at the cue resumes at its saved position.
        let capture = clip.session_capture.as_mut().unwrap();
        capture.cue = daw_core::session_capture::CapturedSessionCue::Initial;
        capture.opening_audio = Some(daw_core::session_capture::CapturedAudioState {
            sample_rate: std::num::NonZeroU32::new(RATE).unwrap(),
            position: 24_000, frames_to_wrap: 24_000,
            loop_frames: std::num::NonZeroU64::new(48_000).unwrap(),
            voice_gain: 128, track_gate: 128, falling: false,
        });
        check(&clip, [false, true, false, true]);
    }

    /// A captured loop's cycle follows the tempo map: at half the base tempo a
    /// one-second source is heard for one second of each two-second cycle.
    #[test]
    fn captured_session_loop_follows_tempo_changes() {
        let fixture = MediaFixture::new("captured-tempo-waveform");
        let source = fixture.0.join("loop.wav");
        let spec = hound::WavSpec {
            channels: 1, sample_rate: RATE, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(&source, spec).unwrap();
        for _ in 0..48_000 {
            wav.write_sample(16_384_i16).unwrap();
        }
        wav.finalize().unwrap();
        let mut studio = fixture.studio(false);
        studio.import_audio(source.clone());
        // Base 120 bpm; the take was performed after a change to 60 bpm.
        let change = MusicalTime::from_ticks(4 * PPQ);
        studio.project.tempo_map.insert(change, daw_core::Tempo::from_bpm(60.0).unwrap()).unwrap();
        let mut clip = studio.project.tracks.iter().flat_map(|t| &t.clips).next().unwrap().clone();
        clip.start = change;
        clip.duration = MusicalTime::from_ticks(4 * PPQ);
        clip.session_capture = Some(daw_core::session_capture::CapturedSessionClip {
            loop_ticks: std::num::NonZeroU64::new(2 * PPQ as u64).unwrap(),
            phase_ticks: 0, launch_age_ticks: 0, start_offset_ns: 0, end_offset_ns: 0,
            cue: daw_core::session_capture::CapturedSessionCue::Launch,
            follow_stop: false, source_clip: 1, opening_audio: None,
        });
        // Two 2 s cycles across 400 px; the source covers the first half of each.
        let columns = captured_columns(&studio, &source, &clip, 0.0..400.0, 0.0..400.0, 240.0);
        assert!(columns.len() >= 60, "nothing was drawn");
        for (x, amplitude) in columns {
            let into_cycle = x % 200.0;
            if (5.0..95.0).contains(&into_cycle) {
                assert!(amplitude > 0.4, "missing audio at {x}: {amplitude}");
            } else if (105.0..195.0).contains(&into_cycle) {
                assert!(amplitude < 0.4, "silent part drawn at {x}: {amplitude}");
            }
        }
    }

    /// Owner check 070-0: a clip far wider than the screen must still draw a
    /// continuous waveform across the part on screen.
    #[test]
    fn long_clip_waveform_stays_dense_on_screen_and_matches_the_source() {
        let fixture = MediaFixture::new("long-waveform");
        let source = fixture.write("long.wav", 48_000 * 40, 0);
        let mut studio = fixture.studio(true);
        studio.import_audio(source.clone());
        let clip = studio.project.tracks.iter().flat_map(|t| &t.clips).next().unwrap().clone();
        // 40 s at 20 px per second of zoom-in: 96,000 px of clip, 1,000 shown.
        let columns = captured_columns(&studio, &source, &clip, -50_000.0..46_000.0, 0.0..1_000.0, 20.0);
        let shown: Vec<f32> = columns.iter().map(|c| c.0).filter(|x| (0.0..1_000.0).contains(x)).collect();
        assert!(shown.len() >= 300, "only {} columns on screen", shown.len());
        assert!(shown.windows(2).all(|pair| pair[1] - pair[0] <= 3.5), "gaps between columns");
        assert!(columns.iter().all(|c| (-4.0..1_004.0).contains(&c.0)), "columns drawn off screen");
        // Each column is at least the loudest decoded sample beneath it.
        for (x, amplitude) in columns {
            let start = (f64::from(x + 50_000.0) * 20.0) as i64;
            let decoded = (start..start + 60)
                .map(|i| ((i % 8192) - 4096).unsigned_abs() as f32 / 32768.0)
                .fold(0.0_f32, f32::max);
            assert!(
                (decoded - 0.001..=0.126).contains(&amplitude),
                "column {x} draws {amplitude} for decoded peak {decoded}"
            );
        }
    }

    #[test]
    fn mapped_clip_waveform_samples_the_saved_source_tick_map() {
        let fixture = MediaFixture::new("mapped-waveform");
        let source = fixture.write("clip.wav", 48_000, 0);
        let mut studio = fixture.studio(true);
        studio.import_audio(source.clone());
        let media = &studio.media[&source];
        let map = daw_core::WarpMap {
            sample_rate: RATE,
            anchors: vec![
                daw_core::WarpAnchor { source_frame: 0, tick: 0 },
                daw_core::WarpAnchor { source_frame: 24_000, tick: 960 },
                daw_core::WarpAnchor { source_frame: 48_000, tick: 1_920 },
            ],
        };
        let columns = mapped_clip_waveform_columns(
            media,
            &map,
            MusicalTime::ZERO,
            &studio.project.tempo_map,
            RATE,
            WaveformViewport { visible: 0.0..300.0, clip_x: 0.0, frames_per_pixel: 160.0, length_frames: 48_000 },
        );
        let (x, amplitude) = columns
            .iter()
            .copied()
            .min_by(|(a, _), (b, _)| (a - 150.0).abs().total_cmp(&(b - 150.0).abs()))
            .unwrap();
        let output_frame = (x as f64 * 160.0).round() as u64;
        let tick = studio.project.tempo_map.tick_at_frame(output_frame, RATE).unwrap();
        let output_end = ((x + 3.0) as f64 * 160.0).round() as u64;
        let end_tick = studio.project.tempo_map.tick_at_frame(output_end, RATE).unwrap();
        let source_frame = map.tick_to_source(tick, RATE).unwrap();
        let source_end = map.tick_to_source(end_tick, RATE).unwrap();
        let (first, last) = (source_frame.min(source_end), source_frame.max(source_end));
        let expected = media
            .waveform_peaks(first, last, 1)
            .unwrap()
            .amplitude(first, last);
        assert_eq!(amplitude, expected);
    }

    #[test]
    fn empty_session_view_releases_demoted_aliases_and_prior_rate_pcm() {
        let fixture = MediaFixture::new("other-view");
        let shorter = fixture.write("shorter.wav", 150_000, 10);
        let longer = fixture.write("longer.wav", 160_000, 20);
        let mut studio = fixture.studio(true);
        studio.add_audio(shorter.clone());
        studio.add_audio(longer.clone());
        let mut alternate = MediaLoader::new(fixture.0.join("media"), false);
        let alternate = Studio::prepare_audio_file(&mut alternate, &longer, 44_100).unwrap();
        studio.media_other_rate = Some((44_100, HashMap::from([(longer.clone(), alternate)])));
        studio.settings.media_budget_mb = 2;
        studio.view = View::Session;
        studio.compiled_graph().unwrap();
        assert!(studio.media_other_rate.is_none());
        assert!(matches!(
            studio.media[&shorter].asset.as_ref(),
            AudioAsset::Resident(_)
        ));
        assert!(matches!(
            studio.media[&longer].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        let alias = fixture.0.join("new-path.wav");
        fs::hard_link(&longer, &alias).unwrap();
        studio.add_audio(alias.clone());
        assert!(Arc::ptr_eq(
            &studio.media[&longer].asset,
            &studio.media[&alias].asset
        ));
        studio.view = View::Arrangement;
        studio.compiled_graph().unwrap();
        assert!(studio.media_retained_bytes().unwrap() <= studio.settings.media_budget_bytes());
    }

    #[test]
    #[ignore = "uses 512 MB of resident fixtures and validates actual demotion"]
    fn budget_512_mb_demotes_longest_and_reuses_all_aliases() {
        let fixture = MediaFixture::new("budget");
        let mut studio = fixture.studio(true);
        studio.settings.media_budget_mb = 512;
        let mut files = Vec::new();
        for i in 0..48 {
            let path = fixture.write(
                &format!("source-{i:02}.wav"),
                1_387_000 + i * 1000,
                i as i16,
            );
            studio.add_audio(path.clone());
            assert!(studio.error.is_none(), "{:?}", studio.error);
            files.push(path);
        }
        let longest = files.last().unwrap();
        let alias = fixture.0.join("before.wav");
        fs::hard_link(longest, &alias).unwrap();
        studio.decode_cached(&alias).unwrap();
        assert!(Arc::ptr_eq(
            &studio.media[longest].asset,
            &studio.media[&alias].asset
        ));
        let before = studio.media_retained_bytes().unwrap();
        assert!(before > studio.settings.media_budget_bytes());
        let mut graph = studio.compiled_graph().unwrap();
        let after = studio.media_retained_bytes().unwrap();
        assert!(after <= studio.settings.media_budget_bytes());
        assert!(matches!(
            studio.media[longest].asset.as_ref(),
            AudioAsset::Streamed(_)
        ));
        assert!(
            files[..47]
                .iter()
                .all(|path| matches!(studio.media[path].asset.as_ref(), AudioAsset::Resident(_)))
        );
        assert!(Arc::ptr_eq(
            &studio.media[longest].asset,
            &studio.media[&alias].asset
        ));
        let new_alias = fixture.0.join("after.wav");
        fs::hard_link(longest, &new_alias).unwrap();
        studio.decode_cached(&new_alias).unwrap();
        assert!(Arc::ptr_eq(
            &studio.media[longest].asset,
            &studio.media[&new_alias].asset
        ));
        assert_eq!(studio.media_retained_bytes().unwrap(), after);
        assert_ne!(graph.render_frame(0), StereoFrame::ZERO);
        let mut reopened = MediaLoader::new(fixture.0.join("media"), true);
        let cached = reopened.load(longest, RATE).unwrap();
        assert!(matches!(cached.as_ref(), AudioAsset::Resident(_)));
        assert_eq!(reopened.decoder_calls(), 0);
        eprintln!(
            "budget_bytes={} before_pcm_bytes={before} after_pcm_bytes={after} demoted=source-47.wav shared_aliases=2 short_reopen_decodes={}",
            studio.settings.media_budget_bytes(),
            reopened.decoder_calls()
        );
    }

    #[test]
    #[ignore = "imports and reopens a 60-minute WAV, then compares the full resident fallback"]
    fn sixty_minute_reference_reopens_and_matches_environment_fallback() {
        const CHILD: &str = "RUSTY_070_FALLBACK_FIXTURE";
        const FRAMES: u64 = 3600 * RATE as u64;
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let source = root.join("reference.wav");
            let mut studio = Studio::with_sample_rate(RATE);
            assert!(studio.settings.media_streaming);
            assert!(!studio.media_loader.streaming_enabled());
            studio.load_project_path(root.join("reference.rusty"));
            assert!(studio.error.is_none(), "{:?}", studio.error);
            let AudioAsset::Resident(resident) = studio.media[&source].asset.as_ref() else {
                panic!("expected resident fallback")
            };
            assert_eq!(resident.frames.len() as u64, FRAMES);
            let mut loader = MediaLoader::new(root.join("media"), true);
            let asset = loader.load(&source, RATE).unwrap();
            let AudioAsset::Streamed(asset) = asset.as_ref() else {
                panic!("expected streamed reference")
            };
            let mut reader = asset.blocking_reader().unwrap();
            let mut block = vec![StereoFrame::ZERO; 8192];
            for (index, resident) in resident.frames.chunks(block.len()).enumerate() {
                assert_eq!(
                    reader.read_at((index * 8192) as u64, &mut block).unwrap(),
                    resident.len()
                );
                assert!(
                    resident
                        .iter()
                        .zip(&block)
                        .all(|(a, b)| a.left.to_bits() == b.left.to_bits()
                            && a.right.to_bits() == b.right.to_bits()),
                    "PCM differs at block {index}"
                );
            }
            let first = studio.compiled_graph().unwrap().render_frame(0);
            let frame_bits = format!("{:08x}{:08x}", first.left.to_bits(), first.right.to_bits());
            assert_eq!(frame_bits, std::env::var("RUSTY_070_FIRST_FRAME").unwrap());
            assert!(studio.media_transport.is_none());
            assert!(!root.join("environment-cache/rusty/media").exists());
            eprintln!(
                "fallback_pcm_bytes={} identical_frames={FRAMES}",
                studio.media_retained_bytes().unwrap()
            );
            return;
        }
        let fixture = MediaFixture::new("hour");
        let source = fixture.write("reference.wav", FRAMES, 0);
        let project_path = fixture.0.join("reference.rusty");
        let mut imported = fixture.studio(true);
        imported.import_audio(source.clone());
        assert!(imported.error.is_none(), "{:?}", imported.error);
        assert_eq!(imported.media_loader.decoder_calls(), 1);
        imported.project_path = Some(project_path.clone());
        imported.save_project(false);
        imported.wait_for_save();
        assert!(imported.error.is_none(), "{:?}", imported.error);
        let before = imported.media_retained_bytes().unwrap();
        let mut graph = imported.compiled_graph().unwrap();
        let first = graph.render_frame(0);
        assert!(first.left < 0.0 && first.right > 0.0);
        let overview = imported.media[&source]
            .waveform_peaks(0, FRAMES - 1, 433)
            .unwrap();
        let zoomed = imported.media[&source]
            .waveform_peaks(FRAMES / 2, FRAMES / 2 + 2047, 128)
            .unwrap();
        assert!(overview.bucket_frames > zoomed.bucket_frames);
        assert_eq!(zoomed.bucket_frames, 256);
        assert!(zoomed.amplitude(FRAMES / 2, FRAMES / 2 + 2047) > 0.0);
        let after = imported.media_retained_bytes().unwrap();
        assert!(after < 50_000_000);
        let source_id = imported.media[&source].asset.id().content_digest;
        drop((graph, imported));
        for budget in [DEFAULT_MEDIA_BUDGET_MB, 512] {
            let mut reopened = fixture.studio(true);
            reopened.settings.media_budget_mb = budget;
            reopened.load_project_path(project_path.clone());
            assert!(reopened.error.is_none(), "{:?}", reopened.error);
            assert_eq!(reopened.media_loader.decoder_calls(), 0);
            assert_eq!(reopened.compiled_graph().unwrap().render_frame(0), first);
            assert_eq!(reopened.media[&source].frames(), FRAMES);
            eprintln!(
                "reopen_budget_mb={budget} decoder_calls=0 retained_pcm_bytes={}",
                reopened.media_retained_bytes().unwrap()
            );
        }
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--nocapture", "--exact", "studio::media_budget_tests::sixty_minute_reference_reopens_and_matches_environment_fallback"])
            .env(CHILD, &fixture.0)
            .env(
                "RUSTY_070_FIRST_FRAME",
                format!("{:08x}{:08x}", first.left.to_bits(), first.right.to_bits()),
            )
            .env("RUSTIE_STREAMING", "0")
            .env("XDG_CACHE_HOME", fixture.0.join("environment-cache"))
            .output().unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        eprint!("{}", String::from_utf8_lossy(&result.stderr));
        eprintln!(
            "source_sha256={source_id:02x?} frames={FRAMES} import_pcm_bytes={before} compiled_pcm_bytes={after} overview_bucket_frames={} zoom_bucket_frames={}",
            overview.bucket_frames, zoomed.bucket_frames
        );
    }

    #[test]
    fn streaming_notes_follow_the_active_loader_mode() {
        use std::ffi::OsStr;
        // Automatic is quiet, and the note never contradicts the loader.
        assert_eq!(streaming_note(None, true, true), StreamingNote::None);
        assert_eq!(streaming_note(None, false, false), StreamingNote::LegacyResident);
        assert_eq!(streaming_note(Some(OsStr::new("0")), false, true), StreamingNote::ForcedResident);
        // Uppercase RUSTIE_STREAMING=1 streams over an older resident save.
        assert_eq!(streaming_note(Some(OsStr::new("1")), true, false), StreamingNote::ForcedStreaming);
        assert_eq!(streaming_note(Some(OsStr::new("1")), true, true), StreamingNote::None);
    }

    #[test]
    fn settings_show_no_streaming_switch_and_explain_an_older_resident_choice() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(RATE);
        let labels = |studio: &mut Studio| {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.settings_media(ui));
            });
            output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let automatic = labels(&mut studio);
        assert!(!automatic.iter().any(|label| label.starts_with("DISK STREAMING")), "{automatic:?}");
        assert!(automatic.iter().any(|label| label.contains("audio ram")), "{automatic:?}");
        // An explicit older preference keeps its behaviour and says how to
        // return to automatic streaming without offering a switch. The note
        // follows the mode the loader actually runs.
        studio.settings.media_streaming = false;
        studio.media_loader = MediaLoader::new(std::env::temp_dir().join("rusty-settings-streaming"), false);
        let resident = labels(&mut studio);
        assert!(resident.iter().any(|label| label.contains("resident audio from an older setting")), "{resident:?}");
        assert!(resident.iter().any(|label| label.contains("RUSTIE_STREAMING=1")), "{resident:?}");
        assert!(!resident.iter().any(|label| label.starts_with("DISK STREAMING")), "{resident:?}");
    }
}
