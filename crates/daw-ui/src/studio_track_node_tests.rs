// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement audio tracks compile to one engine node each (maturity 1, stage 2).

#[cfg(test)]
mod track_node_tests {
    use super::*;
    use daw_core::time::PPQ;

    fn write_constant_wav(path: &std::path::Path, value: f32, frames: usize) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(path, spec).unwrap();
        for _ in 0..frames {
            wav.write_sample(value).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn clip(id: u64, beat: i64, source: &std::path::Path) -> Clip {
        Clip {
            id,
            start: MusicalTime::from_ticks(beat * PPQ),
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip {
                source: source.to_path_buf(),
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }
    }

    #[test]
    fn hundreds_of_arrangement_clips_compile_to_one_node_per_track() {
        let dir = std::env::temp_dir().join(format!("rusty-track-nodes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("dc.wav");
        write_constant_wav(&wav, 0.25, 48_000);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = daw_core::Project::new("Many clips", daw_core::time::Tempo::default());
        let mut next = 100;
        for track_id in 1..=2_u64 {
            let mut track = Track::new(track_id, "Loops", TrackKind::Audio);
            // 150 one-beat clips per track on every other beat (300 in all,
            // where the old per-clip graph stopped at 48).
            for i in 0..150 {
                track.clips.push(clip(next, i * 2 + track_id as i64 - 1, &wav));
                next += 1;
            }
            studio.project.tracks.push(track);
        }
        studio.next_id = next;
        assert!(studio.project.prepare_session().is_ok());

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        for track_id in [1, 2] {
            assert!(graph.gain_of(Studio::track_audio_node(track_id).unwrap()).is_some());
        }
        assert!(
            graph.gain_of(Studio::clip_audio_node(100).unwrap()).is_none(),
            "clips no longer get their own nodes"
        );
        // 120 BPM at 48 kHz: one beat is 24 000 frames. Beat 0 is track 1,
        // beat 1 is track 2, beat 299 (the last clip) is track 2 again.
        for beat in [0_u64, 1, 150, 299] {
            let frame = beat * 24_000 + 1_000;
            graph.reset();
            let out = graph.render_frame(frame);
            assert!((out.left - 0.25).abs() < 1e-4, "beat {beat}: {}", out.left);
        }
        assert_eq!(graph.render_frame(300 * 24_000 + 10).left, 0.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn project_limits_follow_the_new_caps() {
        let mut project = daw_core::Project::new("Caps", daw_core::time::Tempo::default());
        let mut track = Track::new(1, "A", TrackKind::Audio);
        let path = std::path::PathBuf::from("/nonexistent.wav");
        track.clips = (0..MAX_CLIPS as u64).map(|i| clip(10 + i, 0, &path)).collect();
        project.tracks.push(track);
        assert!(project.prepare_session().is_ok(), "{MAX_CLIPS} clips load");
        let id = 10 + MAX_CLIPS as u64;
        project.tracks[0].clips.push(clip(id, 0, &path));
        assert!(project.prepare_session().is_err(), "one more is refused");
        project.tracks[0].clips.pop();
        const { assert!(MAX_TRACKS > 48) };
    }
}

// Session tracks compile to one lane node each (marathon 08).
#[cfg(test)]
mod session_lane_tests {
    use super::*;
    use daw_core::time::PPQ;

    fn midi_clip(id: u64, pitch: u8) -> Clip {
        Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(daw_core::MidiClip::new(vec![daw_core::MidiNote { expression: None,
                step: Default::default(),
                pitch,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }
    }

    #[test]
    fn sixty_four_tracks_by_a_hundred_scenes_compile_to_one_node_per_track() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Session;
        studio.project = daw_core::Project::new("Big set", daw_core::time::Tempo::default());
        studio.project.session = Some(daw_core::session::Session {
            scenes: (1..=100).collect(),
            ..Default::default()
        });
        let mut next = 1_000;
        for track_id in 1..=64_u64 {
            let mut track = Track::new(track_id, "Keys", TrackKind::Midi);
            for scene in 1..=100_u64 {
                track
                    .session_slots
                    .insert(scene, midi_clip(next, 36 + (scene % 48) as u8));
                next += 1;
            }
            studio.project.tracks.push(track);
        }
        studio.next_id = next;
        studio.project.prepare_session().unwrap();
        studio.session_active.insert(5, 1_000 + 4 * 100 + 7);
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let lanes: Vec<_> = graph.session_lanes().collect();
        assert_eq!(lanes.len(), 64, "one Session node per track, not 6,400");
        assert!(lanes.iter().all(|&(_, clips)| clips == 100));
        for track_id in 1..=64 {
            let lane = Studio::session_midi_node(track_id).unwrap();
            assert!(lanes.iter().any(|&(id, _)| id == lane));
            // The live-MIDI monitor node stays as it was.
            assert!(graph.gain_of(Studio::track_midi_node(track_id).unwrap()).is_some());
        }
        // 64 monitors + 64 lanes + master (+ metronome when compiled).
        assert!(graph.node_count() <= 64 * 2 + 2, "{}", graph.node_count());
        assert_eq!(studio.session_meters.len(), 6_400, "every slot keeps its meter");
        assert!(studio.session_meters[&(1_000 + 407)].state().0, "resumed clip plays");
    }

    #[test]
    fn session_limits_are_scenes_and_a_sanity_bound_not_48() {
        use daw_core::session::{MAX_SCENES, MAX_SESSION_SLOTS};
        let mut project = daw_core::Project::new("Caps", daw_core::time::Tempo::default());
        project.session = Some(daw_core::session::Session {
            scenes: (1..=MAX_SCENES as u64).collect(),
            ..Default::default()
        });
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        for scene in 1..=MAX_SCENES as u64 {
            track.session_slots.insert(scene, midi_clip(10_000 + scene, 60));
        }
        project.tracks.push(track);
        assert!(project.prepare_session().is_ok(), "{MAX_SCENES} scenes load");
        project.session.as_mut().unwrap().scenes.push(MAX_SCENES as u64 + 1);
        assert!(project.prepare_session().is_err(), "one scene more is refused");
        project.session.as_mut().unwrap().scenes.pop();
        const { assert!(MAX_SCENES == 1_024 && MAX_SESSION_SLOTS == 8_192) };
    }
}

// Old projects with Session content render as before (marathon 08). The
// checksums were measured on main before the lane refactor.
#[cfg(test)]
mod session_golden_tests {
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
                    fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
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
        use daw_core::{WarpMode, WarpSettings, WARP_ENGINE_REV};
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
                .args(["--exact", "studio::session_golden_tests::offline_export_reports_a_warp_voice_it_cannot_create", "--nocapture"])
                .env(CHILD, "1").output().unwrap();
            assert!(child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "{}", String::from_utf8_lossy(&child.stderr));
            return;
        }
        use daw_core::{WarpMode, WarpSettings, WARP_ENGINE_REV};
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
}
