// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn comp_keyed_by(source: u64) -> BuiltinEffect {
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.sidechain = Some(daw_core::SidechainConfig::new(source));
    comp
}

#[test]
fn loops_self_keys_and_missing_sources_are_dropped() {
    let mut project = daw_core::Project::new("keys", daw_core::time::Tempo::default());
    let mut group = Track::new(10, "Bus", TrackKind::Group);
    let kick = Track::new(1, "Kick", TrackKind::Audio);
    let mut bass = Track::new(2, "Bass", TrackKind::Audio);
    bass.group_id = Some(10);
    bass.effects.push(comp_keyed_by(1));
    let mut pad = Track::new(3, "Pad", TrackKind::Midi);
    pad.effects.push(comp_keyed_by(99)); // missing
    pad.effects.push(comp_keyed_by(3)); // self
    // The bus keyed from its own child is fine: bass renders first anyway.
    group.effects.push(comp_keyed_by(2));
    project.tracks.extend([kick, bass, pad, group]);
    assert!(!sidechain_would_cycle(&project, &[], 1, 2));
    assert!(
        sidechain_would_cycle(&project, &[], 10, 2),
        "child keyed from its own bus"
    );
    assert!(
        !sidechain_would_cycle(&project, &[], 2, 10),
        "bus keyed from its child"
    );
    assert!(sidechain_would_cycle(&project, &[(1, 2)], 2, 1));
    assert_eq!(
        resolved_sidechains(&project),
        vec![(2, 0, 1), (10, 0, 2)],
        "missing source and self-key fall back to self"
    );
    // A key pair that loops (only reachable by editing the file, the KEY
    // selector disables it) resolves in track order: the earlier track's
    // key stands and the later one self-keys. Never a graph error.
    project.tracks[0].effects.push(comp_keyed_by(2));
    assert_eq!(resolved_sidechains(&project), vec![(1, 0, 2), (10, 0, 2)]);
    assert!(
        sidechain_choices(&project, 2, 0)
            .iter()
            .any(|c| c.track_id == 1 && c.loops)
    );
    assert!(
        sidechain_choices(&project, 2, 0)
            .iter()
            .all(|c| c.track_id != 2)
    );
}

fn keyed_insert(source: u64) -> daw_core::ClapLiveInsert {
    daw_core::ClapLiveInsert {
        uid: 7,
        bundle: std::path::PathBuf::from("key-fixture.clap"),
        class_id: "key".into(),
        enabled: true,
        state: None,
        last_touched: None,
        sidechain: Some(daw_core::SidechainConfig::new(source)),
    }
}

#[test]
fn external_insert_key_routes_compile_and_feedback_is_rejected() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let mut project = daw_core::Project::new("plug-in keys", daw_core::time::Tempo::default());
    // The source track has its own external insert, so a post-effects key
    // must tap its insert bus, not the pre-plug-in monitor node.
    let mut source = Track::new(10, "Source", TrackKind::Audio);
    source.live_inserts.push(keyed_insert(2));
    let mut target = Track::new(2, "Target", TrackKind::Audio);
    target.live_inserts.push(keyed_insert(10));
    project.tracks.extend([source, target]);
    studio.project = project;

    assert_eq!(
        resolved_sidechains(&studio.project),
        vec![(10, daw_engine::effects::BUILTIN_KEY_SLOTS, 2)]
    );
    let graph = studio.compiled_graph_with_live(false).unwrap();
    assert!(graph.has_sidechain(
        Studio::live_audio_bus_node(2).unwrap(),
        Studio::live_audio_bus_node(10).unwrap()
    ));

    // Both inserts key each other: the choice is disabled as a feedback
    // loop, and the later key is dropped rather than closing a cycle.
    assert!(
        sidechain_choices(&studio.project, 10, daw_engine::effects::BUILTIN_KEY_SLOTS)
            .iter()
            .find(|choice| choice.track_id == 2)
            .is_some_and(|choice| choice.loops)
    );

    // Removing the source is the dry/reload case: the graph still builds,
    // but no key route remains.
    studio.project.tracks.remove(0);
    assert!(resolved_sidechains(&studio.project).is_empty());
    let dry = studio.compiled_graph_with_live(false).unwrap();
    assert!(!dry.has_sidechain(
        Studio::live_audio_bus_node(2).unwrap(),
        Studio::live_audio_bus_node(10).unwrap()
    ));
}

#[test]
fn changing_an_external_key_swaps_the_route_but_adopts_the_worker() {
    super::plugin_param_tests::with_fixture(|bundle| {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let mut project = daw_core::Project::new("keyed swap", daw_core::time::Tempo::default());
        let mut first = keyed_insert(10);
        first.bundle = bundle;
        first.class_id = "org.rusty.test.dc-param".into();
        let mut target = Track::new(2, "Target", TrackKind::Audio);
        target.live_inserts.push(first);
        project.tracks.extend([
            Track::new(10, "Bus A", TrackKind::Group),
            Track::new(20, "Bus B", TrackKind::Group),
            target,
        ]);
        studio.project = project;

        let before = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
            .unwrap();
        let bus = Studio::live_audio_bus_node(2).unwrap();
        assert!(before.has_sidechain(Studio::group_node(10).unwrap(), bus));
        let pid = studio
            .live_plugin_runtimes
            .values()
            .next()
            .expect("a running worker")
            .pid
            .load(std::sync::atomic::Ordering::Relaxed);
        assert_ne!(pid, 0);

        studio.project.tracks[2].live_inserts[0].sidechain =
            Some(daw_core::SidechainConfig::new(20));
        let after = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        assert!(!after.has_sidechain(Studio::group_node(10).unwrap(), bus));
        assert!(after.has_sidechain(Studio::group_node(20).unwrap(), bus));
        assert_eq!(
            studio
                .live_plugin_runtimes
                .values()
                .next()
                .unwrap()
                .pid
                .load(std::sync::atomic::Ordering::Relaxed),
            pid,
            "the second port stays negotiated across the graph swap"
        );

        // Reload from the saved project: a fresh worker must get the key
        // route back from the persisted field, not from live state.
        let saved = serde_json::to_string(&studio.project).unwrap();
        studio.project = serde_json::from_str(&saved).unwrap();
        studio.live_plugin_runtimes.clear();
        let reloaded = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
            .unwrap();
        assert!(reloaded.has_sidechain(Studio::group_node(20).unwrap(), bus));
        assert_ne!(
            studio
                .live_plugin_runtimes
                .values()
                .next()
                .unwrap()
                .pid
                .load(std::sync::atomic::Ordering::Relaxed),
            pid,
            "reload spawned a fresh worker"
        );
    });
}

fn write_sine_wav(path: &std::path::Path, freq: f32, amp: f32, frames: usize) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..frames {
        let x = (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * amp;
        wav.write_sample(x).unwrap();
    }
    wav.finalize().unwrap();
}

fn audio_track(id: u64, clip_id: u64, name: &str, source: std::path::PathBuf) -> Track {
    let mut track = Track::new(id, name, TrackKind::Audio);
    track.clips.push(Clip {
        id: clip_id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ * 4),
        kind: ClipKind::Audio(AudioClip {
            source,
            warped: false,
            warp: None,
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
    track
}

#[test]
fn dynamics_gate_uses_filtered_external_key_and_falls_back_to_self() {
    let dir = std::env::temp_dir().join(format!("rusty-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    write_sine_wav(&dir.join("kick.wav"), 50., 0.9, 96000);
    write_sine_wav(&dir.join("pad.wav"), 110., 0.05, 96000);
    let mut studio = Studio::with_sample_rate(48000);
    studio.view = View::Arrangement;
    studio.project = Project::new("Gate", Tempo::default());
    let mut kick = audio_track(1, 11, "Kick", dir.join("kick.wav"));
    kick.muted = true;
    let mut pad = audio_track(2, 21, "Pad", dir.join("pad.wav"));
    let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
    gate.threshold_db = -12.;
    gate.sidechain = Some(daw_core::SidechainConfig::new(1));
    pad.effects.push(gate);
    studio.project.tracks.extend([kick, pad]);
    let energy = |studio: &mut Studio| {
        let mut g = studio.compiled_graph_with_live(false).unwrap();
        (0..24000)
            .map(|i| g.render_frame(i).left)
            .skip(12000)
            .map(|v| v * v)
            .sum::<f32>()
    };
    let open = energy(&mut studio);
    assert!(open > 1.);
    studio.project.tracks[1].effects[0]
        .sidechain
        .as_mut()
        .unwrap()
        .hpf_hz = 500.;
    assert!(energy(&mut studio) < open * 0.01);
    studio.project.tracks.remove(0);
    assert_eq!(energy(&mut studio), 0.);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ghost_kick_ducks_the_bass_in_the_compiled_and_exported_graph() {
    let dir = std::env::temp_dir().join(format!("rusty-sidechain-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let kick_wav = dir.join("kick.wav");
    let bass_wav = dir.join("bass.wav");
    write_sine_wav(&kick_wav, 50.0, 0.9, 96_000);
    write_sine_wav(&bass_wav, 110.0, 0.05, 96_000);

    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    studio.project = daw_core::Project::new("Ducking", daw_core::time::Tempo::default());
    let mut kick = audio_track(1, 11, "Kick", kick_wav);
    kick.muted = true; // ghost kick: keys pre-fader, never heard
    let mut bass = audio_track(2, 21, "Bass", bass_wav);
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.threshold_db = -30.0;
    comp.ratio = 10.0;
    comp.attack_ms = 2.0;
    bass.effects.push(comp);
    let mut synth = Track::new(3, "Pad", TrackKind::Midi);
    synth.effects.push(comp_keyed_by(1));
    studio.project.tracks.extend([kick, bass, synth]);
    studio.next_id = 100;

    let bass_energy = |studio: &mut Studio| {
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        (0..48_000_u64)
            .map(|frame| graph.render_frame(frame).left)
            .skip(24_000)
            .map(|x| x * x)
            .sum::<f32>()
    };
    let self_keyed = bass_energy(&mut studio);
    studio.project.tracks[1].effects[0].sidechain = Some(daw_core::SidechainConfig::new(1));
    let graph = studio.compiled_graph_with_live(false).unwrap();
    let kick_node = Studio::track_audio_node(1).unwrap();
    assert!(graph.has_sidechain(kick_node, Studio::track_audio_node(2).unwrap()));
    assert!(graph.has_sidechain(kick_node, Studio::track_midi_node(3).unwrap()));
    let ducked = bass_energy(&mut studio);
    let reduction_db = 10.0 * (self_keyed / ducked).log10();
    assert!(reduction_db > 15.0, "bass ducked by {reduction_db} dB");

    // Offline export renders the same keyed graph.
    let path = dir.join("mix.wav");
    let peak = render_mix_to_wav(
        studio.compiled_graph_with_live(false).unwrap(),
        &ArrangementSchedule::default(),
        48_000,
        &path,
        48_000,
    )
    .unwrap();
    assert!(peak > 0.0 && peak < 0.05 * 0.5, "exported bass peak {peak}");

    // Deleting the key track falls back to self-key without a graph error.
    studio.project.tracks.remove(0);
    assert!((bass_energy(&mut studio) - self_keyed).abs() <= self_keyed * 1e-6);
    let _ = std::fs::remove_dir_all(dir);
}
