// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved-project compatibility (maturity 5). Every fixture under
//! `tests/fixtures/projects/` must open, save and reopen identically, and the
//! current model must serialize exactly the keys recorded for the current
//! schema version. Renaming or removing a field fails here until a
//! migration step and a new fixture are added (see docs/PROJECT_FORMAT.md).
use daw_core::drum_rack::{DrumRackState, SampleRef};
use daw_core::groove::{ClipGroove, GrooveTemplate};
use daw_core::plugin_state::PluginStateBlob;
use daw_core::sampler::SamplerState;
use daw_core::{
    ArrangementLoop, AudioClip, AutomationLane, AutomationSegment, AutomationTarget, BuiltinEffect,
    BuiltinEffectKind, BuiltinInstrument, CURRENT_SCHEMA_VERSION, ClapLiveInsert, Clip,
    ClipEnvelope, ClipKind, ControllerLane, ControllerPoint, ControllerTarget, CrossfadeCurve,
    MidiClip, MidiEffect, MidiEffectKind, MidiNote, MusicalTime, PitchClass, Project,
    ProjectSnapshot, RecordInputChannels, ScaleDefinition, ScaleMode, SidechainConfig, Tempo,
    TimeSignature, TimelineColor, Track, TrackKind, TrackSend, UtilityParams, UtilityPhase,
    WarpAnchor, WarpMap, WarpMode, WarpSettings, load_project_bytes, project_to_json,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/projects")
}

fn ticks(t: i64) -> MusicalTime {
    MusicalTime::from_ticks(t)
}

/// A project that uses every saved field, so its JSON lists every key.
fn full_project() -> Project {
    let mut project = Project::new("Fixture Song", Tempo::from_bpm(97.0).unwrap());
    project
        .tempo_map
        .insert(ticks(960 * 16), Tempo::from_bpm(120.0).unwrap())
        .unwrap();
    assert!(project.tempo_map.set_ramp(MusicalTime::ZERO, true));
    project
        .meter_changes
        .push((4, TimeSignature::new(7, 8).unwrap()));
    project.global_scale = Some(ScaleDefinition::new(
        PitchClass::new(9).unwrap(),
        ScaleMode::NaturalMinor,
    ));
    project.metronome_enabled = true;
    project.metronome_volume = 0.6;
    project.count_in_bars = 2;
    project.punch_range = Some(ArrangementLoop {
        start: ticks(960),
        end: ticks(1920),
        enabled: true,
    });
    project.session = Some(Default::default());
    project.arrangement_loop = Some(ArrangementLoop {
        start: ticks(0),
        end: ticks(960 * 8),
        enabled: true,
    });
    project.groove.swing_percent = 60.0;

    let mut group = Track::new(1, "Drums bus", TrackKind::Group);
    group.color = Some(TimelineColor::Mint);
    group
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    let mut utility = BuiltinEffect::new(BuiltinEffectKind::Utility);
    utility.utility = UtilityParams {
        gain_db: -6.0,
        pan: 0.25,
        width: 0.5,
        mono: false,
        bass_mono_hz: 120.0,
        phase: UtilityPhase::InvertLeft,
        swap: true,
        dc_filter: true,
    };
    group.effects.push(utility);
    group.sends.push(TrackSend::post_fader(7, 0.25));

    let mut drums = Track::new(2, "Drums", TrackKind::Midi);
    drums.group_id = Some(1);
    drums.muted = true;
    let mut rack = DrumRackState {
        kit: Some("Boom".into()),
        ..Default::default()
    };
    rack.pads[0].sample = Some(SampleRef::Factory {
        kit: "Boom".into(),
        voice: "Kick".into(),
    });
    rack.pads[1].sample = Some(SampleRef::File {
        path: PathBuf::from("samples/snare.wav"),
    });
    let bank = daw_core::drum_rack::DrumBank::D;
    let layer = rack.pad_mut(bank, 0).unwrap();
    layer.fade_in_ms = 5;
    layer.fade_out_ms = 12;
    layer.reversed = true;
    layer.layers = Some(Box::new(daw_core::drum_rack::DrumLayers {
        mode: daw_core::drum_rack::DrumLayerMode::VelocitySplit,
        slots: [
            Some(daw_core::drum_rack::DrumLayer {
                sample: SampleRef::File {
                    path: "samples/layer.wav".into(),
                },
                gain: 0.75,
                tune_st: 1.0,
                start_frame: 48,
                min_velocity: 1,
                max_velocity: 127,
            }),
            None,
            None,
            None,
        ],
    }));
    rack.set_output_track(bank, 0, Some(1));
    rack.pads[2].choke = Some(1);
    rack.pads[2].muted = true;
    drums.instrument = Some(BuiltinInstrument {
        uid: 701,
        drum_rack: Some(rack),
        ..BuiltinInstrument::new(daw_core::DRUM_RACK_BANK, "Boom")
    });
    let mut notes = MidiClip::new(vec![MidiNote {
        expression: Some(daw_core::model::NoteExpression {
            channel: Some(2),
            pitch: vec![daw_core::model::NoteExpressionPoint {
                tick: 0,
                value: 8192,
            }],
            pressure: vec![daw_core::model::NoteExpressionPoint {
                tick: 10,
                value: 75,
            }],
            timbre: vec![daw_core::model::NoteExpressionPoint {
                tick: 20,
                value: 64,
            }],
        }),
        step: daw_core::StepPerformance {
            probability: 70,
            offset_ticks: -25,
            ..Default::default()
        },
        pitch: 36,
        start: ticks(0),
        duration: ticks(240),
        velocity: 110,
        muted: false,
    }]);
    let mut bend = ControllerLane::new(ControllerTarget::PitchBend);
    bend.start_at_first = true;
    bend.points.push(ControllerPoint {
        time: ticks(0),
        value: 0.5,
        step: true,
        discontinuity: false,
    });
    notes.controllers.push(bend);
    let mut channel_lane = ControllerLane::new(ControllerTarget::Cc(1));
    channel_lane.midi_channel = Some(2);
    channel_lane.start_at_first = true;
    notes.controllers.push(channel_lane);
    drums.clips.push(Clip {
        id: 20,
        start: ticks(0),
        duration: ticks(960 * 4),
        kind: ClipKind::Midi(notes.clone()),
        scale_override: Some(ScaleDefinition::new(
            PitchClass::new(0).unwrap(),
            ScaleMode::Major,
        )),
        groove: Some(ClipGroove::new(GrooveTemplate::Swing16, 70.0, 7)),
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    });
    let mut local_pan = AutomationLane::new(AutomationTarget::Pan);
    local_pan.set_point(ticks(0), -0.5);
    local_pan.set_point(ticks(960), 0.5);
    let mut local_volume = AutomationLane::new(AutomationTarget::Volume);
    local_volume.set_point(ticks(0), 0.7);
    drums.session_slots.insert(
        1,
        Clip {
            id: 21,
            start: ticks(0),
            duration: ticks(960 * 4),
            kind: ClipKind::Midi(notes),
            scale_override: None,
            envelopes: vec![
                ClipEnvelope {
                    lane: local_pan,
                    loop_ticks: std::num::NonZeroU64::new(1920),
                },
                ClipEnvelope {
                    lane: local_volume,
                    loop_ticks: None,
                },
            ],
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        },
    );
    drums.pitch_bend_range = 12;
    drums.armed = true;

    let mut keys = Track::new(3, "Keys", TrackKind::Midi);
    keys.instrument = Some(BuiltinInstrument {
        uid: 703,
        sampler: Some(SamplerState {
            sample: Some(SampleRef::File {
                path: PathBuf::from("samples/pad.wav"),
            }),
            ..serde_json::from_str("{}").unwrap()
        }),
        ..BuiltinInstrument::new(daw_core::SAMPLER_BANK, "Pad")
    });
    let mut lnf = Track::new(4, "Piano", TrackKind::Midi);
    lnf.instrument = Some(BuiltinInstrument::lnf1([0.5; 20]));
    lnf.instrument.as_mut().unwrap().uid = 704;
    let mut synth = Track::new(5, "Synth", TrackKind::Midi);
    synth.instrument = Some(BuiltinInstrument {
        uid: 702,
        native_params: Some(vec![0.25; 8]),
        ..BuiltinInstrument::new(daw_core::SYN1_BANK, "Init")
    });
    synth.live_inserts.push(ClapLiveInsert {
        uid: 7001,
        bundle: PathBuf::from("/usr/lib/clap/Surge XT.clap"),
        class_id: "org.surge-synth-team.surge-xt".into(),
        enabled: false,
        state: Some(
            PluginStateBlob::from_bytes("clap", "org.surge-synth-team.surge-xt", 48_000, b"state")
                .unwrap(),
        ),
        last_touched: Some(42),
        sidechain: None,
    });
    synth.device_chain = Some(daw_core::TrackDeviceChain {
        instrument: Some(7001),
        instrument_rack: None,
        effects: Vec::new(),
    });
    let mut cutoff = AutomationLane::new(AutomationTarget::PluginParam {
        insert_uid: 7001,
        param_id: 42,
    });
    cutoff.set_point(ticks(0), 0.2);
    cutoff.set_point(ticks(960 * 4), 0.9);
    synth.automation.push(cutoff);
    for (target, value) in [
        (
            AutomationTarget::DeviceParam {
                device_uid: 702,
                param: 0,
            },
            0.6,
        ),
        (AutomationTarget::Send { return_id: 7 }, 0.3),
    ] {
        let mut lane = AutomationLane::new(target);
        lane.set_point(ticks(0), value);
        synth.automation.push(lane);
    }
    synth.sends.push(TrackSend::post_fader(7, 0.3));

    let mut vocal = Track::new(6, "Vocal", TrackKind::Audio);
    vocal.solo = true;
    vocal.volume = 0.8;
    vocal.pan = -0.25;
    vocal.record_input = Some("AIR 192|6".into());
    vocal.record_input_id = Some("alsa_input.usb-AIR".into());
    vocal.record_input_channels = RecordInputChannels::Mono2;
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.mastering_recipe = Some(daw_core::MasteringRecipe::EvenLevel);
    comp.sidechain = Some(SidechainConfig {
        source_track: 2,
        hpf_hz: 80.0,
        listen: true,
        key_gain_db: 3.0,
    });
    vocal.effects.push(comp);
    vocal
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
    let mut automation = AutomationLane::new(AutomationTarget::Volume);
    automation.set_point(ticks(0), 0.5);
    automation.set_point(ticks(960), 1.0);
    automation.set_point(ticks(1920), 0.75);
    automation.points[0].segment = AutomationSegment::Hold;
    automation.points[1].segment = AutomationSegment::Curve {
        bend: 0.5.try_into().unwrap(),
    };
    vocal.automation.push(automation);
    vocal
        .automation
        .push(AutomationLane::new(AutomationTarget::Pan));
    vocal.clips.push(Clip {
        id: 60,
        start: ticks(960),
        duration: ticks(960 * 2),
        kind: ClipKind::Audio(AudioClip {
            source: PathBuf::from("Recordings/take-1.wav"),
            warped: false,
            warp: Some(WarpSettings {
                mode: WarpMode::Tonal,
                follow_tempo: false,
                source_bpm: Some(120.0),
                stretch_ratio: Some(1.25),
                pitch_semitones: 2.0,
                fine_cents: 15.0,
                formant_preserve: true,
                map: None,
                engine_rev: 1,
            }),
            source_offset_frames: 4410,
            placement_offset_ns: 0,
            gain: 0.9,
            fade_in_ms: 10,
            fade_out_ms: 25,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,

            crossfade_in_ms: None,

            crossfade_curve: CrossfadeCurve::EqualPower,
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    // Schema 18: a Beats clip following the project tempo.
    vocal.clips.push(Clip {
        id: 61,
        start: ticks(960 * 4),
        duration: ticks(960 * 4),
        kind: ClipKind::Audio(AudioClip {
            source: PathBuf::from("Loops/drums-90.wav"),
            warped: false,
            warp: Some(WarpSettings {
                mode: WarpMode::Beats,
                follow_tempo: true,
                source_bpm: Some(90.0),
                stretch_ratio: None,
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                formant_preserve: false,
                map: None,
                engine_rev: 1,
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
            crossfade_curve: CrossfadeCurve::EqualPower,
        }),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    let mut return_track = Track::new(7, "A Return", TrackKind::Return);
    let mut reverb = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
    reverb.wet = 1.0;
    return_track.effects.push(reverb);
    // Returns take plug-ins too, and their parameters automate the same way.
    return_track.live_inserts.push(ClapLiveInsert {
        uid: 7101,
        bundle: PathBuf::from("/usr/lib/clap/Dragonfly Room Reverb.clap"),
        class_id: "michaelwillis.dragonfly-room-reverb".into(),
        enabled: true,
        state: None,
        last_touched: Some(3),
        // Brief 280: an external insert can persist its own key source.
        sidechain: Some(daw_core::SidechainConfig::new(1)),
    });
    let mut decay = AutomationLane::new(AutomationTarget::PluginParam {
        insert_uid: 7101,
        param_id: 3,
    });
    decay.set_point(ticks(0), 0.4);
    return_track.automation.push(decay);
    vocal.sends.push(TrackSend::post_fader(7, 0.5));
    project.master.volume = 0.9;
    project
        .master
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Limiter));
    project.master.effects[0].mastering_recipe = Some(daw_core::MasteringRecipe::CleanFinish);
    // Schema 10: three loop passes over bars 1-2 and an A/B/C comp of them.
    let mut guitar = Track::new(8, "Loop guitar", TrackKind::Audio);
    let bar = 960 * 4;
    let take_clip = |id: u64, take: u64, start: i64, end: i64| Clip {
        id,
        start: ticks(start),
        duration: ticks(end - start),
        kind: ClipKind::Audio(AudioClip {
            source_offset_frames: 0,
            ..AudioClip::new(PathBuf::from(format!("Recordings/loop-pass-{take}.wav")))
        }),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    };
    for pass in 1..=3_u64 {
        guitar.take_lanes.push(daw_core::TakeLane {
            id: 8000 + pass,
            take: take_clip(8010 + pass, pass, 0, 2 * bar),
            partial: pass == 3,
        });
    }
    guitar.take_lanes_collapsed = true;
    for (id, take, start, end) in [
        (8021, 1, 0, bar / 2),
        (8022, 2, bar / 2, bar),
        (8023, 3, bar, 2 * bar),
    ] {
        let mut clip = take_clip(id, take, start, end);
        clip.take_id = Some(8000 + take);
        if let ClipKind::Audio(audio) = &mut clip.kind {
            audio.source_offset_frames = 0;
            audio.crossfade_in_ms = (start > 0).then_some(5);
        }
        guitar.clips.push(clip);
    }
    project.tracks = vec![group, drums, keys, lnf, synth, vocal, return_track, guitar];
    // Effect ids are random per session; the fixture needs fixed ones.
    for (n, effect) in project
        .tracks
        .iter_mut()
        .flat_map(|track| &mut track.effects)
        .chain(&mut project.master.effects)
        .enumerate()
    {
        effect.uid = 101 + n as u64;
    }
    let mut convolution = BuiltinEffect::new(BuiltinEffectKind::Convolution);
    convolution.uid = 7008;
    convolution.spatial.response =
        daw_core::spatial_fx::ImpulseResponse::Wav("media/impulse.wav".into());
    convolution.spatial.width = 0.6;
    project.tracks[0].effects.push(convolution.clone());
    convolution.uid = 7009;
    project.master.effects.push(convolution);
    // Keep legacy fixture effect IDs when adding the mixed-order example.
    let keys = project.track_mut(3).unwrap();
    let mut filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
    filter.uid = 7003;
    keys.effects.push(filter);
    keys.live_inserts.push(ClapLiveInsert {
        uid: 7002,
        bundle: PathBuf::from("/usr/lib/clap/Example Effect.clap"),
        class_id: "org.rusty.fixture.effect".into(),
        enabled: false,
        state: None,
        last_touched: None,
        sidechain: None,
    });
    keys.device_chain = Some(daw_core::TrackDeviceChain {
        instrument: None,
        instrument_rack: None,
        effects: vec![
            daw_core::TrackEffectRef::Plugin(7002),
            daw_core::TrackEffectRef::Builtin(7003),
        ],
    });
    let mut pitch = MidiEffect::new(MidiEffectKind::Pitch);
    pitch.uid = 7004;
    pitch.params[0] = 7.0;
    let mut random = MidiEffect::new(MidiEffectKind::Random);
    random.uid = 7005;
    random.enabled = false;
    keys.midi_effects.extend([pitch, random]);
    let mut lane = AutomationLane::new(AutomationTarget::DeviceParam {
        device_uid: 7004,
        param: 0,
    });
    lane.set_point(ticks(0), 0.5);
    lane.set_point(ticks(480), 0.75);
    lane.points[0].segment = AutomationSegment::Curve {
        bend: 0.5.try_into().unwrap(),
    };
    keys.automation.push(lane);
    for target in [
        AutomationTarget::MasterVolume,
        AutomationTarget::MasterDevice {
            device_uid: project.master.effects[0].uid,
            param: daw_core::params::effect_params(BuiltinEffectKind::Limiter)[0].0,
        },
    ] {
        let mut lane = AutomationLane::new(target);
        lane.set_point(ticks(0), 0.7);
        project.master.automation.push(lane);
    }
    // Schema 11: only the active comparison side is persisted.
    project.set_ab_side(5, daw_core::INSTRUMENT_DEVICE, daw_core::AbSide::B);
    let mut rack_track = Track::new(199, "Rack fixture", TrackKind::Midi);
    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Filter);
    effect.uid = 7120;
    rack_track.device_chain = Some(
        serde_json::from_value(serde_json::json!({
            "instrument_rack": 7100,
            "effects": [{"rack": 7130}]
        }))
        .unwrap(),
    );
    rack_track.racks.push(
        serde_json::from_value(serde_json::json!({
            "uid": 7100, "kind": "instrument", "selector": 16,
            "chains": [{
                "uid": 7101, "name": "Keys", "selector_zone": [8, 24],
                "key_zone": [24, 84], "velocity_zone": [1, 120],
                "instrument": "sine",
                "devices": [{"rack":{
                    "uid": 7110, "kind": "audio",
                    "chains": [{"uid": 7111, "name": "Filter", "devices": [{"builtin": effect}]}],
                    "macros": vec![serde_json::json!({"value": 0.0}); 8]
                }}]
            }],
            "macros": [
                {"value": 0.5, "mappings": [{"target": {"native": {"uid": 7120, "param": daw_core::params::EffectParam::Cutoff as u16}},
                                               "min": 0.8, "max": 0.2}]},
                {"value": 0.0}, {"value": 0.0}, {"value": 0.0}, {"value": 0.0},
                {"value": 0.0}, {"value": 0.0}, {"value": 0.0}
            ]
        }))
        .unwrap(),
    );
    rack_track.racks.push(
        serde_json::from_value(serde_json::json!({
            "uid": 7130, "kind": "audio",
            "chains": [{"uid": 7131, "name": "Dry"}],
            "macros": vec![serde_json::json!({"value": 0.0}); 8]
        }))
        .unwrap(),
    );
    project.tracks.push(rack_track);
    use daw_core::session_capture::{
        CapturedMixerAction, CapturedMixerChannel, CapturedSessionClip, CapturedSessionCue,
        CapturedSessionMix, CapturedSessionMixerEvent,
    };
    let clip = project.track_mut(2).unwrap().clips.first_mut().unwrap();
    clip.session_capture = Some(CapturedSessionClip {
        loop_ticks: std::num::NonZeroU64::new(1920).unwrap(),
        phase_ticks: 240,
        launch_age_ticks: 240,
        start_offset_ns: 1500,
        end_offset_ns: -800,
        cue: CapturedSessionCue::Initial,
        follow_stop: true,
        opening_audio: Some(daw_core::session_capture::CapturedAudioState {
            sample_rate: 48_000.try_into().unwrap(),
            position: 100,
            frames_to_wrap: 23_900,
            loop_frames: 24_000.try_into().unwrap(),
            voice_gain: 32,
            track_gate: 128,
            falling: false,
        }),
        source_clip: 10001,
    });
    let clip = clip.id;
    let event = |action| CapturedSessionMixerEvent {
        tick: ticks(0),
        offset_ns: -200,
        channel: CapturedMixerChannel::SessionMidi(2),
        action,
    };
    project.session_mixes = vec![CapturedSessionMix {
        clips: vec![clip],
        events: vec![
            event(CapturedMixerAction::Volume {
                gain: 0.6,
                ramp_ns: 220_000,
            }),
            event(CapturedMixerAction::Pan(-0.2)),
            event(CapturedMixerAction::Audible(true)),
            event(CapturedMixerAction::Route {
                return_id: Some(7),
                gain: 0.4,
                instant: false,
            }),
            event(CapturedMixerAction::RouteAudible {
                return_id: 7,
                audible: false,
            }),
        ],
    }];

    project
}

#[test]
fn v4_migration_is_deterministic_and_preserves_legacy_lanes_and_payloads() {
    let bytes = std::fs::read(fixtures().join("v4-current.slate.json")).unwrap();
    let open = || load_project_bytes(&bytes).unwrap();
    let loaded = open();
    assert_eq!(loaded.file_version, 4);
    assert_eq!(loaded.project, open().project);
    let before: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let migrated = daw_core::migrate::migrate(before.clone(), 4).unwrap();
    let mut without_ids = migrated.clone();
    without_ids["schema_version"] = 4.into();
    for track in without_ids["tracks"].as_array_mut().unwrap() {
        if let Some(instrument) = track
            .get_mut("instrument")
            .and_then(|value| value.as_object_mut())
        {
            instrument.remove("uid");
        }
    }
    assert_eq!(without_ids, before);
    assert!(loaded.project.master.automation.is_empty());
}

#[test]
fn saves_tempo_ramps_and_meter_changes_from_a_v4_project() {
    let source = std::fs::read(fixtures().join("v4-current.slate.json")).unwrap();
    let mut document: serde_json::Value = serde_json::from_slice(&source).unwrap();
    // These are the saved fields written by brief 11's schema 4 build.
    let ramp_starts = serde_json::json!([0]);
    let meter_changes = serde_json::json!([[4, { "numerator": 7, "denominator": 8 }]]);
    document["tempo_map"]["ramp_starts"] = ramp_starts.clone();
    document["meter_changes"] = meter_changes.clone();

    let loaded = load_project_bytes(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(loaded.file_version, 4);
    assert!(loaded.read_only.is_none());
    let snapshot = ProjectSnapshot::new(&loaded.project);
    for bytes in [
        project_to_json(&loaded.project, true).unwrap(),
        snapshot.to_json(true).unwrap(),
        snapshot.to_json(false).unwrap(),
    ] {
        let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(saved["tempo_map"]["ramp_starts"], ramp_starts);
        assert_eq!(saved["meter_changes"], meter_changes);
        let reopened = load_project_bytes(&bytes).unwrap();
        assert_eq!(reopened.file_version, CURRENT_SCHEMA_VERSION);
        assert!(reopened.read_only.is_none());
        assert_eq!(reopened.project, loaded.project);
    }
}

#[test]
fn duplicate_native_ids_are_retired_without_adopting_orphan_lanes() {
    let mut project = full_project();
    let synth = &mut project.tracks[4];
    let uid = synth.instrument.as_ref().unwrap().uid;
    for uid in [uid, 0] {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        effect.uid = uid;
        synth.effects.push(effect);
    }
    synth
        .automation
        .push(AutomationLane::new(AutomationTarget::DeviceParam {
            device_uid: 1,
            param: 0,
        }));
    let bytes = project_to_json(&project, false).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap().project;
    let repaired = &loaded.tracks[4];
    let ids = [
        repaired.instrument.as_ref().unwrap().uid,
        repaired.effects[0].uid,
        repaired.effects[1].uid,
    ];
    assert_eq!(ids.into_iter().collect::<BTreeSet<_>>().len(), ids.len());
    assert!(ids.iter().all(|id| ![0, 1, uid].contains(id)));
    assert_eq!(repaired.automation, project.tracks[4].automation);
    assert_eq!(loaded, load_project_bytes(&bytes).unwrap().project);
    assert_eq!(
        loaded,
        load_project_bytes(&project_to_json(&loaded, false).unwrap())
            .unwrap()
            .project
    );
}

#[test]
fn native_lanes_resolve_only_on_their_owner_and_survive_reordering() {
    use daw_core::params::automation_device_param_info as resolve;

    let mut project = full_project();
    let target = project.tracks[4].automation[1].target;
    assert!(resolve(&project, Some(5), target).is_some());
    assert!(resolve(&project, Some(4), target).is_none());
    assert!(resolve(&project, None, target).is_none());
    let master_target = project.master.automation[1].target;
    assert!(resolve(&project, None, master_target).is_some());
    assert!(resolve(&project, Some(5), master_target).is_none());

    let synth = &mut project.tracks[4];
    let effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
    let effect_target = AutomationTarget::DeviceParam {
        device_uid: effect.uid,
        param: 0,
    };
    synth
        .effects
        .extend([effect, BuiltinEffect::new(BuiltinEffectKind::Eq8)]);
    let original = resolve(&project, Some(5), effect_target).unwrap();
    project.tracks[4].effects.swap(0, 1);
    assert_eq!(resolve(&project, Some(5), effect_target), Some(original));
    project.tracks[4].effects.remove(1);
    assert!(resolve(&project, Some(5), effect_target).is_none());

    let old = project.tracks[4]
        .instrument
        .replace(BuiltinInstrument::new(daw_core::SYN1_BANK, "Init"));
    assert!(resolve(&project, Some(5), target).is_none());
    project.tracks[4].instrument = old;
    assert!(resolve(&project, Some(5), target).is_some());
}

/// Every key path in a JSON document, array indices collapsed to `[]`.
fn key_paths(value: &serde_json::Value, prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let path = format!("{prefix}.{key}");
                out.insert(path.clone());
                key_paths(child, &path, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                key_paths(item, &format!("{prefix}[]"), out);
            }
        }
        _ => {}
    }
}

fn current_keys() -> BTreeSet<String> {
    let value: serde_json::Value =
        serde_json::from_slice(&project_to_json(&full_project(), false).unwrap()).unwrap();
    let mut keys = BTreeSet::new();
    key_paths(&value, "", &mut keys);
    keys
}

#[test]
fn every_fixture_opens_saves_and_reopens_identically() {
    let mut seen = 0;
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let path = entry.unwrap().path();
        if !path.to_string_lossy().ends_with(".slate.json") {
            continue;
        }
        seen += 1;
        let loaded = load_project_bytes(&std::fs::read(&path).unwrap())
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert!(loaded.read_only.is_none(), "{}", path.display());
        let saved = project_to_json(&loaded.project, true).unwrap();
        let reopened = load_project_bytes(&saved).unwrap();
        assert_eq!(reopened.file_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(
            reopened.project,
            loaded.project,
            "{} changed on save",
            path.display()
        );
        assert!(!loaded.project.tracks.is_empty(), "{}", path.display());
    }
    assert!(seen >= 5, "expected the historical fixtures, found {seen}");
}

#[test]
fn note_expression_migrates_empty_and_survives_round_trip() {
    fn expressions(project: &Project) -> Vec<Option<daw_core::model::NoteExpression>> {
        project
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .filter_map(|clip| match &clip.kind {
                ClipKind::Midi(midi) => Some(&midi.notes),
                ClipKind::Audio(_) => None,
            })
            .flat_map(|notes| notes.iter().map(|note| note.expression.clone()))
            .collect()
    }
    let old =
        load_project_bytes(&std::fs::read(fixtures().join("v19-current.slate.json")).unwrap())
            .unwrap();
    assert_eq!(old.file_version, 19);
    assert_eq!(old.project.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(old.read_only.is_none());
    let old_notes = expressions(&old.project);
    assert!(!old_notes.is_empty());
    assert!(old_notes.iter().all(Option::is_none));
    let current =
        load_project_bytes(&std::fs::read(fixtures().join("v20-current.slate.json")).unwrap())
            .unwrap();
    assert_eq!(current.file_version, 20);
    assert_eq!(current.project.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(current.project.master.effects[0].mastering_recipe.is_none());
    assert!(current.read_only.is_none());
    let before = expressions(&current.project);
    assert!(
        before
            .iter()
            .any(|value| value.as_ref().is_some_and(|e| e.channel == Some(2)
                && e.pitch.len() == 1
                && e.pressure.len() == 1
                && e.timbre.len() == 1))
    );
    let reopened = load_project_bytes(&project_to_json(&current.project, false).unwrap()).unwrap();
    assert_eq!(expressions(&reopened.project), before);
}

fn first_expression_note(project: &mut Project) -> &mut MidiNote {
    project
        .tracks
        .iter_mut()
        .flat_map(|track| track.all_clips_mut())
        .find_map(|clip| match &mut clip.kind {
            ClipKind::Midi(midi) => midi.notes.iter_mut().find(|note| note.expression.is_some()),
            ClipKind::Audio(_) => None,
        })
        .expect("fixture has a note with expression")
}

fn midi_take_lane_clip(id: u64, expression: daw_core::model::NoteExpression) -> Clip {
    Clip {
        id,
        start: ticks(0),
        duration: ticks(240),
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            expression: Some(expression),
            step: Default::default(),
            pitch: 60,
            start: ticks(0),
            duration: ticks(240),
            velocity: 100,
            muted: false,
        }])),
        scale_override: None,
        groove: None,
        color: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
    }
}

#[test]
fn malformed_note_expression_is_rejected_on_load_and_save() {
    use daw_core::model::{MAX_NOTE_EXPRESSION_POINTS, NoteExpressionPoint as Point};
    for case in 0..9 {
        let mut project = full_project();
        if case == 8 {
            let note = first_expression_note(&mut project);
            note.duration = ticks(MAX_NOTE_EXPRESSION_POINTS as i64 + 1);
            note.expression = Some(daw_core::model::NoteExpression {
                channel: Some(2),
                pitch: (0..=MAX_NOTE_EXPRESSION_POINTS as i64)
                    .map(|tick| Point { tick, value: 0 })
                    .collect(),
                ..Default::default()
            });
        } else {
            let note = first_expression_note(&mut project);
            let expression = note.expression.as_mut().unwrap();
            match case {
                0 => expression.channel = Some(16),
                1 => expression.pitch[0].value = 16_384,
                2 => expression.pressure[0].value = 128,
                3 => expression.timbre[0].value = 128,
                4 => expression.pressure[0].tick = -1,
                5 => expression.pressure.push(expression.pressure[0].clone()),
                6 => {
                    expression.pitch =
                        vec![Point { tick: 10, value: 1 }, Point { tick: 5, value: 0 }]
                }
                _ => expression.timbre[0].tick = 241,
            }
        }
        let raw = serde_json::to_vec(&project).unwrap();
        assert!(load_project_bytes(&raw).is_err(), "case {case}");
        assert!(project_to_json(&project, false).is_err(), "case {case}");
    }
}

#[test]
fn malformed_controller_lane_channels_are_rejected_in_every_clip_scope() {
    let base = full_project();
    let track_id = 2;
    for location in ["arrangement", "session", "take"] {
        let mut project = base.clone();
        let drums = project.track_mut(track_id).unwrap();
        let target_clip = match location {
            "arrangement" => drums.clips.first_mut().unwrap(),
            "session" => drums.session_slots.get_mut(&1).unwrap(),
            _ => {
                let take = drums.clips[0].clone();
                drums.take_lanes.push(daw_core::TakeLane {
                    id: 99_003,
                    take,
                    partial: false,
                });
                &mut drums.take_lanes.last_mut().unwrap().take
            }
        };
        let ClipKind::Midi(midi) = &mut target_clip.kind else {
            panic!("fixture target is MIDI");
        };
        midi.controllers[0].midi_channel = Some(16);
        midi.controllers[0].start_at_first = true;
        let raw = serde_json::to_vec(&project).unwrap();
        assert!(
            load_project_bytes(&raw).is_err(),
            "{location} invalid lane channel loaded"
        );
        assert!(
            project_to_json(&project, false).is_err(),
            "{location} invalid lane channel saved"
        );
        assert!(
            ProjectSnapshot::new(&project).to_json(false).is_err(),
            "{location} snapshot accepted invalid lane channel"
        );
    }
}

#[test]
fn malformed_take_lane_note_expression_is_rejected_on_load_and_save() {
    let mut project = full_project();
    project.tracks[0].take_lanes.push(daw_core::TakeLane {
        id: 99_001,
        take: midi_take_lane_clip(
            99_002,
            daw_core::model::NoteExpression {
                channel: Some(2),
                pressure: vec![daw_core::model::NoteExpressionPoint {
                    tick: 241,
                    value: 10,
                }],
                ..Default::default()
            },
        ),
        partial: false,
    });
    let raw = serde_json::to_vec(&project).unwrap();
    assert!(load_project_bytes(&raw).is_err());
    assert!(project_to_json(&project, false).is_err());
}

#[test]
fn note_expression_endpoint_and_max_points_are_accepted() {
    use daw_core::model::{MAX_NOTE_EXPRESSION_POINTS, NoteExpressionPoint as Point};
    let mut project = full_project();
    let note = first_expression_note(&mut project);
    note.duration = ticks(MAX_NOTE_EXPRESSION_POINTS as i64);
    let end = note.duration.ticks();
    note.expression = Some(daw_core::model::NoteExpression {
        channel: Some(2),
        pitch: vec![
            Point { tick: 0, value: 0 },
            Point {
                tick: end,
                value: 16_383,
            },
        ],
        pressure: (0..MAX_NOTE_EXPRESSION_POINTS as i64)
            .map(|tick| Point { tick, value: 127 })
            .collect(),
        timbre: vec![Point {
            tick: end,
            value: 127,
        }],
    });
    let saved = project_to_json(&project, false).unwrap();
    let reopened = load_project_bytes(&saved).unwrap();
    assert_eq!(reopened.file_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(reopened.project, project);
}

#[test]
fn malformed_session_slot_note_expression_is_rejected_on_load_and_save() {
    let mut project = full_project();
    let slot = project
        .tracks
        .iter_mut()
        .filter_map(|track| track.session_slots.get_mut(&1))
        .find(|clip| matches!(clip.kind, ClipKind::Midi(_)))
        .expect("fixture has a session MIDI clip");
    let ClipKind::Midi(midi) = &mut slot.kind else {
        unreachable!()
    };
    midi.notes[0].expression.as_mut().unwrap().channel = Some(16);
    let raw = serde_json::to_vec(&project).unwrap();
    assert!(load_project_bytes(&raw).is_err());
    assert!(project_to_json(&project, false).is_err());
}

#[test]
fn the_current_fixture_is_exactly_what_this_build_writes() {
    let path = fixtures().join(format!("v{CURRENT_SCHEMA_VERSION}-current.slate.json"));
    let on_disk = load_project_bytes(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(on_disk.project, full_project());
    assert_eq!(
        on_disk.project.ab_side(5, daw_core::INSTRUMENT_DEVICE),
        daw_core::AbSide::B,
        "the current fixture records the active A/B side"
    );
}

#[test]
fn schema_9_projects_load_with_every_side_on_a() {
    let loaded =
        load_project_bytes(&std::fs::read(fixtures().join("v9-current.slate.json")).unwrap())
            .unwrap();
    assert_eq!(loaded.file_version, 9);
    assert!(loaded.project.ab_sides.is_empty());
    assert_eq!(
        loaded.project.ab_side(5, daw_core::INSTRUMENT_DEVICE),
        daw_core::AbSide::A
    );
    let saved = project_to_json(&loaded.project, false).unwrap();
    assert!(
        !String::from_utf8_lossy(&saved).contains("ab_sides"),
        "an untouched project writes no ab_sides key"
    );
}

#[test]
fn schema_11_projects_load_without_materializing_empty_clip_envelopes() {
    let old = std::fs::read(fixtures().join("v11-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&old).unwrap();
    assert_eq!(loaded.file_version, 11);
    assert_eq!(loaded.project.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(
        loaded
            .project
            .tracks
            .iter()
            .flat_map(|track| track.session_slots.values())
            .all(|clip| clip.envelopes.is_empty())
    );
    let saved = project_to_json(&loaded.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("\"envelopes\""));
    let reopened = load_project_bytes(&saved).unwrap();
    assert_eq!(reopened.project, loaded.project);
}

#[test]
fn schema_12_envelopes_survive_spatial_migration() {
    let old = std::fs::read(fixtures().join("v12-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&old).unwrap();
    assert_eq!(loaded.file_version, 12);
    assert_eq!(loaded.project.schema_version, CURRENT_SCHEMA_VERSION);
    let drums = loaded
        .project
        .tracks
        .iter()
        .find(|track| track.id == 2)
        .unwrap();
    let envelopes = &drums.session_slots[&1].envelopes;
    assert_eq!(envelopes.len(), 2);
    assert_eq!(envelopes[0].lane.target, AutomationTarget::Pan);
    assert_eq!(
        envelopes[0].loop_ticks.map(std::num::NonZeroU64::get),
        Some(1920)
    );
    assert_eq!(envelopes[1].lane.target, AutomationTarget::Volume);
    assert_eq!(envelopes[1].loop_ticks, None);
    let saved = project_to_json(&loaded.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("\"spatial\""));
}

#[test]
fn schema_13_spatial_settings_survive_rack_migration() {
    let bytes = std::fs::read(fixtures().join("v13-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap();
    assert_eq!(loaded.file_version, 13);
    assert_eq!(loaded.project.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(
        loaded
            .project
            .tracks
            .iter()
            .all(|track| track.racks.is_empty())
    );
    let convolution = loaded.project.tracks[0]
        .effects
        .iter()
        .find(|effect| effect.uid == 7008)
        .unwrap();
    assert_eq!(
        convolution.spatial.response.path(),
        Some(Path::new("media/impulse.wav"))
    );
    assert_eq!(convolution.spatial.width, 0.6);
    let saved = project_to_json(&loaded.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("\"racks\""));
    assert_eq!(load_project_bytes(&saved).unwrap().project, loaded.project);
}

#[test]
fn schema_13_reopens_without_captured_performance_fields() {
    let old = std::fs::read(fixtures().join("v13-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&old).unwrap();
    assert_eq!(loaded.file_version, 13);
    assert!(loaded.project.session_mixes.is_empty());
    assert!(
        loaded
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .all(|clip| clip.session_capture.is_none())
    );
    let saved = project_to_json(&loaded.project, false).unwrap();
    let text = std::str::from_utf8(&saved).unwrap();
    assert!(!text.contains("\"session_capture\""));
    assert!(!text.contains("\"session_mixes\""));
    assert_eq!(load_project_bytes(&saved).unwrap().project, loaded.project);
}

/// Version 16 adds the optional clip warp block. A version 15 file has none:
/// it loads with every clip on the varispeed path and saves without a
/// `warp` key.
#[test]
fn schema_15_clips_load_without_warp_and_save_without_the_block() {
    let old = std::fs::read(fixtures().join("v15-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&old).unwrap();
    assert_eq!(loaded.file_version, 15);
    assert_eq!(loaded.project.schema_version, CURRENT_SCHEMA_VERSION);
    let saved = project_to_json(&loaded.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("\"warp\""));
    assert_eq!(load_project_bytes(&saved).unwrap().project, loaded.project);
}

#[test]
fn schema_14_racks_reopen_without_captured_performance_fields() {
    let old = std::fs::read(fixtures().join("v14-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&old).unwrap();
    assert_eq!(loaded.file_version, 14);
    assert_eq!(loaded.project.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(
        loaded
            .project
            .tracks
            .iter()
            .any(|track| !track.racks.is_empty())
    );
    assert!(loaded.project.session_mixes.is_empty());
    let saved = project_to_json(&loaded.project, false).unwrap();
    let text = std::str::from_utf8(&saved).unwrap();
    assert!(!text.contains("\"session_capture\"") && !text.contains("\"session_mixes\""));
    assert_eq!(load_project_bytes(&saved).unwrap().project, loaded.project);
}

#[test]
fn renaming_or_removing_a_saved_field_needs_a_migration() {
    let recorded = std::fs::read_to_string(
        fixtures().join(format!("schema-v{CURRENT_SCHEMA_VERSION}-keys.txt")),
    )
    .unwrap();
    let recorded: BTreeSet<String> = recorded.lines().map(str::to_owned).collect();
    let current = current_keys();
    let missing: Vec<_> = recorded.difference(&current).collect();
    let added: Vec<_> = current.difference(&recorded).collect();
    assert!(
        missing.is_empty(),
        "Saved fields disappeared or were renamed: {missing:?}. Bump CURRENT_SCHEMA_VERSION, add a migration step in migrate.rs and a fixture, then regenerate the key list."
    );
    assert!(
        added.is_empty(),
        "New saved fields: {added:?}. With a serde default they need no migration: add them to the key list (run the ignored `regenerate_current_fixture` test)."
    );
}

#[test]
fn warp_map_survives_project_save_and_reopen_while_legacy_clips_stay_map_free() {
    let mut project = Project::new("Mapped loop", Tempo::default());
    let mut audio = AudioClip::new(PathBuf::from("loop.wav"));
    audio.warp = Some(WarpSettings {
        mode: WarpMode::Tonal,
        follow_tempo: false,
        source_bpm: None,
        stretch_ratio: Some(1.0),
        pitch_semitones: 0.0,
        fine_cents: 0.0,
        formant_preserve: false,
        map: Some(WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                WarpAnchor {
                    source_frame: 0,
                    tick: 0,
                },
                WarpAnchor {
                    source_frame: 96_000,
                    tick: 3_840,
                },
            ],
        }),
        engine_rev: daw_core::WARP_ENGINE_REV,
    });
    let mut track = Track::new(1, "loop", TrackKind::Audio);
    track.clips.push(Clip {
        id: 2,
        start: ticks(1_920),
        duration: ticks(3_840),
        kind: ClipKind::Audio(audio),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    });
    project.tracks.push(track);

    let saved = project_to_json(&project, true).unwrap();
    let reopened = load_project_bytes(&saved).unwrap().project;
    assert_eq!(reopened, project);
    let ClipKind::Audio(audio) = &reopened.tracks[0].clips[0].kind else {
        panic!("expected audio")
    };
    assert_eq!(
        audio.warp.as_ref().unwrap().map.as_ref().unwrap().anchors[1].tick,
        3_840
    );
    let mut invalid = reopened.clone();
    let ClipKind::Audio(ref mut audio) = invalid.tracks[0].clips[0].kind else {
        unreachable!()
    };
    audio.warp.as_mut().unwrap().map.as_mut().unwrap().anchors[1].tick = 0;
    assert!(project_to_json(&invalid, true).is_err());
    assert!(load_project_bytes(&serde_json::to_vec(&invalid).unwrap()).is_err());
}

#[test]
fn schema_17_projects_load_without_beats_and_schema_18_saves_beats() {
    let v17 =
        load_project_bytes(&std::fs::read(fixtures().join("v17-current.slate.json")).unwrap())
            .unwrap();
    assert_eq!(v17.project.schema_version, CURRENT_SCHEMA_VERSION);
    let modes = |project: &Project| {
        project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter_map(|clip| match &clip.kind {
                ClipKind::Audio(audio) => audio.warp.as_ref().map(|warp| warp.mode),
                ClipKind::Midi(_) => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(!modes(&v17.project).contains(&WarpMode::Beats));
    let v18 =
        load_project_bytes(&std::fs::read(fixtures().join("v18-current.slate.json")).unwrap())
            .unwrap();
    assert!(modes(&v18.project).contains(&WarpMode::Beats));
    let saved = project_to_json(&v18.project, false).unwrap();
    assert!(std::str::from_utf8(&saved).unwrap().contains("\"Beats\""));
    assert_eq!(load_project_bytes(&saved).unwrap().project, v18.project);
}

#[test]
fn old_shapes_keep_their_meaning() {
    let open = |name: &str| {
        load_project_bytes(&std::fs::read(fixtures().join(name)).unwrap())
            .unwrap()
            .project
    };
    let pre_group = open("v0-pre-group.slate.json");
    assert!(
        pre_group
            .tracks
            .iter()
            .all(|t| t.group_id.is_none() && !t.muted && !t.solo)
    );
    assert_eq!(pre_group.master, Default::default());
    assert!(pre_group.tracks.iter().all(|track| track.sends.is_empty()));
    let pre_channels = open("v0-pre-input-channels.slate.json");
    let vocal = pre_channels
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Audio)
        .unwrap();
    assert_eq!(vocal.record_input_channels, RecordInputChannels::default());
    let pre_state = open("v0-pre-plugin-state.slate.json");
    assert!(
        pre_state
            .tracks
            .iter()
            .filter_map(|t| t.live_clap())
            .all(|i| i.state.is_none())
    );
    // Schema 1 stored one `live_clap` object; it becomes a one-item list
    // with the same state blob.
    let v1 = open("v1-current.slate.json");
    let synth = v1.tracks.iter().find(|t| t.name == "Synth").unwrap();
    assert_eq!(synth.live_inserts.len(), 1);
    assert_eq!(
        synth.live_inserts[0].class_id,
        "org.surge-synth-team.surge-xt"
    );
    assert!(synth.live_inserts[0].state.is_some());
    // Schema 2 inserts had no uid; migration gives each a fixed one.
    let v2 = open("v2-current.slate.json");
    let synth = v2.tracks.iter().find(|t| t.name == "Synth").unwrap();
    assert_eq!(
        synth.live_inserts[0].uid,
        daw_core::model::legacy_insert_uid(synth.id, 0)
    );
    assert_eq!(
        open("v2-current.slate.json").tracks,
        v2.tracks,
        "migration is deterministic"
    );
    // Schema 3 (launch 06) had returns, sends and a master channel but no
    // insert uids: migration to 4 keeps the mix and gives every insert,
    // including any on a return, a fixed uid.
    let v3 = open("v3-current.slate.json");
    let synth = v3.tracks.iter().find(|t| t.name == "Synth").unwrap();
    assert_eq!(
        synth.live_inserts[0].uid,
        daw_core::model::legacy_insert_uid(synth.id, 0)
    );
    let ret = v3
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Return)
        .unwrap();
    assert_eq!(ret.name, "A Return");
    let vocal = v3.tracks.iter().find(|t| t.name == "Vocal").unwrap();
    assert_eq!(vocal.sends, vec![TrackSend::post_fader(ret.id, 0.5)]);
    assert!(!v3.master.effects.is_empty());
    assert!((v3.master.volume - 0.9).abs() < 1e-6);
    let wave1 = open("v0-wave1.slate.json");
    assert!(
        wave1
            .tracks
            .iter()
            .any(|t| t.instrument.as_ref().is_some_and(|i| i.drum_rack.is_some()))
    );
    let early = open("v0-blank-input-no-name.slate.json");
    assert_eq!(early.name, "Untitled");
    assert!(
        early.tracks.iter().all(|t| t.record_input.is_none()),
        "blank input means automatic"
    );
}

#[test]
fn version_six_automation_keeps_linear_segments_on_migration() {
    let bytes = std::fs::read(fixtures().join("v6-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap();
    assert_eq!(loaded.file_version, 6);
    assert!(loaded.read_only.is_none());
    let lane = loaded
        .project
        .tracks
        .iter()
        .flat_map(|track| &track.automation)
        .find(|lane| lane.target == AutomationTarget::Volume && lane.points.len() > 1)
        .unwrap();
    let (left, right) = (lane.points[0], lane.points[1]);
    assert_eq!(left.segment, AutomationSegment::Linear);
    let midpoint = ticks((left.time.ticks() + right.time.ticks()) / 2);
    assert_eq!(
        lane.value_at(midpoint),
        Some(left.value + (right.value - left.value) * 0.5)
    );
    let saved = project_to_json(&loaded.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("\"segment\""));
}

#[test]
fn effect_order_survives_v7_migration_and_defaults_to_linear() {
    use daw_core::TrackEffectSlot;
    let bytes = std::fs::read(fixtures().join("v7-current.slate.json")).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap();
    assert_eq!(loaded.file_version, 7);
    assert!(loaded.read_only.is_none());
    let keys = loaded
        .project
        .tracks
        .iter()
        .find(|track| track.name == "Keys")
        .unwrap();
    assert_eq!(
        keys.effect_slots(),
        [TrackEffectSlot::Plugin(0), TrackEffectSlot::Builtin(0)]
    );
    assert!(
        loaded
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.automation)
            .chain(&loaded.project.master.automation)
            .flat_map(|lane| &lane.points)
            .all(|point| point.segment == AutomationSegment::Linear)
    );
    let saved = project_to_json(&loaded.project, false).unwrap();
    let reopened = load_project_bytes(&saved).unwrap();
    assert_eq!(reopened.file_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(reopened.project, loaded.project);
}

#[test]
fn version_eight_hold_and_curve_round_trip_and_evaluate() {
    let path = fixtures().join("v8-current.slate.json");
    let bytes = std::fs::read(path).unwrap();
    let project = load_project_bytes(&bytes).unwrap().project;
    let lane = project
        .tracks
        .iter()
        .flat_map(|track| &track.automation)
        .find(|lane| lane.target == AutomationTarget::Volume && lane.points.len() == 3)
        .unwrap();
    let (first, middle, last) = (lane.points[0], lane.points[1], lane.points[2]);
    assert_eq!(first.segment, AutomationSegment::Hold);
    assert_eq!(
        lane.value_at(ticks(middle.time.ticks() - 1)),
        Some(first.value)
    );
    assert_eq!(lane.value_at(middle.time), Some(middle.value));
    let midpoint = ticks((middle.time.ticks() + last.time.ticks()) / 2);
    assert_eq!(
        lane.value_at(midpoint),
        Some(middle.value + (last.value - middle.value) * 0.625)
    );
    assert_eq!(lane.value_at(last.time), Some(last.value));
    let zero = AutomationSegment::Curve {
        bend: 0.0.try_into().unwrap(),
    };
    for progress in [0.0, 0.25, 0.75, 1.0] {
        assert_eq!(
            zero.interpolate(1.0, 0.1, progress).to_bits(),
            AutomationSegment::Linear
                .interpolate(1.0, 0.1, progress)
                .to_bits()
        );
    }
    assert!(daw_core::AutomationBend::try_from(f32::NAN).is_err());
    let invalid = String::from_utf8(bytes)
        .unwrap()
        .replace("\"bend\": 0.5", "\"bend\": 1.5");
    assert!(load_project_bytes(invalid.as_bytes()).is_err());
}

#[test]
fn version_nine_midi_effects_preserve_order_parameters_and_ids() {
    let v8 = std::fs::read(fixtures().join("v8-current.slate.json")).unwrap();
    let v8 = load_project_bytes(&v8).unwrap();
    assert_eq!(v8.file_version, 8);
    assert!(
        v8.project
            .tracks
            .iter()
            .all(|track| track.midi_effects.is_empty())
    );
    let value = project_to_json(&v8.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&value).contains("midi_effects"));

    let v9 = std::fs::read(fixtures().join("v9-current.slate.json")).unwrap();
    let v9 = load_project_bytes(&v9).unwrap();
    assert_eq!(v9.file_version, 9);
    let keys = v9
        .project
        .tracks
        .iter()
        .find(|track| track.id == 3)
        .unwrap();
    assert_eq!(keys.midi_effects.len(), 2);
    assert_eq!(
        (keys.midi_effects[0].uid, keys.midi_effects[0].kind),
        (7004, MidiEffectKind::Pitch)
    );
    assert_eq!(keys.midi_effects[0].param_values()[0], 7.0);
    assert_eq!(
        (keys.midi_effects[1].uid, keys.midi_effects[1].kind),
        (7005, MidiEffectKind::Random)
    );
    assert!(!keys.midi_effects[1].enabled);
    let saved = project_to_json(&v9.project, false).unwrap();
    assert_eq!(load_project_bytes(&saved).unwrap().project, v9.project);
}

#[test]
fn drum_pad_outputs_keep_track_identity_after_project_id_offset() {
    use daw_core::drum_rack::DrumBank;
    let mut project = full_project();
    project.offset_object_ids(10_000).unwrap();
    let drums = project
        .tracks
        .iter()
        .find(|track| track.id == 10_002)
        .unwrap();
    let rack = drums
        .instrument
        .as_ref()
        .unwrap()
        .drum_rack
        .as_ref()
        .unwrap();
    assert_eq!(rack.output_track(DrumBank::D, 0), Some(10_001));
    let bytes = project_to_json(&project, false).unwrap();
    assert_eq!(load_project_bytes(&bytes).unwrap().project, project);
    let old = std::fs::read(fixtures().join("v15-current.slate.json")).unwrap();
    let migrated = load_project_bytes(&old).unwrap();
    let saved = project_to_json(&migrated.project, false).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("pad_outputs"));
}

/// Writes the current fixture and key list. Run after an intentional,
/// migration-backed model change:
/// `cargo test -p daw-core --test project_fixtures -- --ignored regenerate`
#[test]
#[ignore]
fn regenerate_current_fixture() {
    std::fs::write(
        fixtures().join(format!("v{CURRENT_SCHEMA_VERSION}-current.slate.json")),
        project_to_json(&full_project(), true).unwrap(),
    )
    .unwrap();
    let keys = current_keys().into_iter().collect::<Vec<_>>().join("\n");
    std::fs::write(
        fixtures().join(format!("schema-v{CURRENT_SCHEMA_VERSION}-keys.txt")),
        keys + "\n",
    )
    .unwrap();
}

/// Launch 270: track colour and UTILITY settings are additive and survive a
/// save/load round trip at the current schema version.
#[test]
fn utility_and_track_colour_are_additive_and_round_trip() {
    let mut project = Project::new("Additive colour", Tempo::default());
    project
        .tracks
        .push(Track::new(1, "Audio", TrackKind::Audio));
    let plain = String::from_utf8(project_to_json(&project, false).unwrap()).unwrap();
    assert!(!plain.contains("\"color\""), "track colour must be omitted");
    assert!(
        !plain.contains("\"utility\""),
        "UTILITY block must be omitted"
    );

    let mut effect = BuiltinEffect::new(BuiltinEffectKind::Utility);
    effect.utility = UtilityParams {
        gain_db: -3.0,
        width: 0.5,
        bass_mono_hz: 120.0,
        phase: UtilityPhase::InvertRight,
        ..Default::default()
    };
    let track = &mut project.tracks[0];
    track.color = Some(TimelineColor::Rose);
    track.effects.push(effect);
    let saved = project_to_json(&project, true).unwrap();
    let loaded = load_project_bytes(&saved).unwrap();
    assert_eq!(loaded.project, project);
    assert!(loaded.read_only.is_none());
}

/// Launch 09: reverse, repitch and pad regions are additive. A project that
/// uses them round-trips at the current schema version, and one that does
/// not writes none of the new keys (so existing fixtures stay byte-stable).
#[test]
fn clip_tool_fields_are_additive_and_round_trip_without_a_schema_bump() {
    let mut project = full_project();
    let audio = project
        .tracks
        .iter_mut()
        .flat_map(|track| track.clips.iter_mut())
        .find_map(|clip| match &mut clip.kind {
            ClipKind::Audio(audio) => Some(audio),
            ClipKind::Midi(_) => None,
        })
        .expect("the fixture has an audio clip");
    let plain = serde_json::to_value(&*audio).unwrap();
    for key in ["reversed", "pitch_semitones", "fine_cents"] {
        assert!(
            plain.get(key).is_none(),
            "{key} must be omitted at its default"
        );
    }
    audio.reversed = true;
    audio.pitch_semitones = -5.0;
    audio.fine_cents = 20.0;
    let pad = &mut project
        .tracks
        .iter_mut()
        .find_map(|track| track.instrument.as_mut()?.drum_rack.as_mut())
        .expect("the fixture has a drum rack")
        .pads[3];
    assert!(serde_json::to_value(&*pad).unwrap().get("region").is_none());
    pad.region = Some(daw_core::PadRegion {
        start_frame: 4800,
        end_frame: 9600,
        rate: 48_000,
    });
    let saved = project_to_json(&project, true).unwrap();
    let loaded = load_project_bytes(&saved).unwrap();
    assert_eq!(loaded.file_version, CURRENT_SCHEMA_VERSION);
    assert!(loaded.read_only.is_none());
    assert_eq!(loaded.project, project);
}

/// Launch 13: the frozen render is additive. A live project writes none of
/// the new keys (existing fixtures stay byte-stable), a frozen track round-
/// trips through save and load, and pre-13 projects without the key load
/// with `frozen == None`.
#[test]
fn frozen_render_is_additive_and_round_trips_without_a_schema_bump() {
    let plain = String::from_utf8(project_to_json(&full_project(), false).unwrap()).unwrap();
    assert!(
        !plain.contains("\"frozen\""),
        "frozen must be omitted at its default"
    );

    let mut project = full_project();
    let track = project
        .tracks
        .iter_mut()
        .find(|track| track.kind == TrackKind::Midi)
        .expect("the fixture has a MIDI track");
    track.frozen = Some(daw_core::FrozenRender {
        path: PathBuf::from("media/Drums frozen.wav"),
        frames: 48_000,
    });
    let saved = project_to_json(&project, true).unwrap();
    let loaded = load_project_bytes(&saved).unwrap();
    assert_eq!(loaded.file_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(loaded.project, project);
    // A pre-13 project without the key loads with `frozen == None`.
    let json = String::from_utf8(saved).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let tracks = value
        .as_object_mut()
        .expect("project JSON is an object")
        .get_mut("tracks")
        .expect("project has tracks")
        .as_array_mut()
        .expect("tracks is an array");
    for track in tracks {
        if let Some(object) = track.as_object_mut() {
            object.remove("frozen");
        }
    }
    let raw = serde_json::to_vec(&value).unwrap();
    let old = load_project_bytes(&raw).unwrap();
    assert_eq!(old.file_version, CURRENT_SCHEMA_VERSION);
    assert!(
        old.project
            .tracks
            .iter()
            .all(|track| track.frozen.is_none())
    );
}

#[test]
fn recording_timing_defaults_off_for_v5_and_round_trips_in_v6() {
    let old = std::fs::read(fixtures().join("v5-current.slate.json")).unwrap();
    let old = load_project_bytes(&old).unwrap();
    assert_eq!(old.project.count_in_bars, 0);
    assert!(old.project.punch_range.is_none());
    let mut current = old.project;
    current.count_in_bars = 4;
    current.punch_range = Some(ArrangementLoop {
        start: ticks(960),
        end: ticks(1920),
        enabled: true,
    });
    let snapshot = ProjectSnapshot::new(&current).to_json(false).unwrap();
    let reopened = load_project_bytes(&snapshot).unwrap();
    assert_eq!(reopened.project.count_in_bars, 4);
    assert_eq!(reopened.project.punch_range, current.punch_range);
}

#[test]
fn mixed_device_chain_keeps_legacy_sound_order_and_native_instrument_role() {
    use daw_core::{TrackEffectRef, TrackEffectSlot};
    let v6 = std::fs::read(fixtures().join("v6-current.slate.json")).unwrap();
    let old = load_project_bytes(&v6).unwrap();
    assert_eq!(old.file_version, 6);
    assert!(
        old.project
            .tracks
            .iter()
            .all(|track| track.device_chain.is_none())
    );
    let synth = old
        .project
        .tracks
        .iter()
        .find(|track| track.name == "Synth")
        .unwrap();
    assert_eq!(synth.live_instrument_index(), Some(0));
    let bytes = ProjectSnapshot::new(&full_project())
        .to_json(false)
        .unwrap();
    let loaded = load_project_bytes(&bytes).unwrap();
    let keys = loaded
        .project
        .tracks
        .iter()
        .find(|track| track.name == "Keys")
        .unwrap();
    assert!(keys.instrument.is_some());
    assert!(
        keys.live_clap().is_none(),
        "a native MIDI track's slot zero effect must never become an instrument"
    );
    assert_eq!(
        keys.effect_slots(),
        [TrackEffectSlot::Plugin(0), TrackEffectSlot::Builtin(0)]
    );
    let mut copy = keys.clone();
    loaded.project.rekey_copied_devices(&mut copy);
    assert_ne!(copy.effects[0].uid, keys.effects[0].uid);
    assert_eq!(
        copy.device_chain.unwrap().effects,
        [
            TrackEffectRef::Plugin(7002),
            TrackEffectRef::Builtin(copy.effects[0].uid)
        ]
    );
}

#[test]
fn removing_or_repairing_the_instrument_keeps_effects_out_of_the_instrument_slot() {
    use daw_core::{TrackEffectRef, TrackEffectSlot};
    let mut project = full_project();
    let synth = project.track_mut(5).unwrap();
    let mut effect = synth.live_inserts[0].clone();
    effect.uid = 7008;
    synth.live_inserts.push(effect);
    synth.device_chain = None;
    synth.remove_live_insert(0);
    assert_eq!(synth.live_instrument_index(), None);
    assert_eq!(synth.effect_slots(), [TrackEffectSlot::Plugin(0)]);
    let order = synth.device_chain.as_mut().unwrap();
    order.instrument = Some(9999);
    order
        .effects
        .extend([TrackEffectRef::Plugin(9999), TrackEffectRef::Plugin(7008)]);
    assert_eq!(synth.live_instrument_index(), None);
    assert_eq!(synth.effect_slots(), [TrackEffectSlot::Plugin(0)]);
    synth.device_chain.as_mut().unwrap().instrument = Some(7008);
    synth.device_chain.as_mut().unwrap().effects.clear();
    synth.live_inserts.push(synth.live_inserts[0].clone());
    project.ensure_insert_uids();
    let synth = project.track_mut(5).unwrap();
    assert_eq!(synth.live_instrument_index(), None);
    assert_eq!(
        synth.effect_slots(),
        [TrackEffectSlot::Plugin(0), TrackEffectSlot::Plugin(1)]
    );
}

/// Brief 210: schema 9 projects open with no take lanes and write none of
/// the new keys; schema 10 keeps three passes, their comp and every ID.
#[test]
fn version_ten_take_lanes_and_comp_round_trip_and_v9_stays_plain() {
    let v9 = load_project_bytes(&std::fs::read(fixtures().join("v9-current.slate.json")).unwrap())
        .unwrap();
    assert_eq!(v9.file_version, 9);
    assert!(
        v9.project
            .tracks
            .iter()
            .all(|track| track.take_lanes.is_empty()
                && !track.take_lanes_collapsed
                && track.all_clips().all(|clip| clip.take_id.is_none()))
    );
    let plain = String::from_utf8(project_to_json(&v9.project, false).unwrap()).unwrap();
    assert!(!plain.contains("take_lanes") && !plain.contains("take_id"));

    let v10 =
        load_project_bytes(&std::fs::read(fixtures().join("v10-current.slate.json")).unwrap())
            .unwrap();
    assert_eq!(v10.file_version, 10);
    let guitar = v10
        .project
        .tracks
        .iter()
        .find(|track| track.id == 8)
        .unwrap();
    assert_eq!(
        guitar
            .take_lanes
            .iter()
            .map(|lane| lane.id)
            .collect::<Vec<_>>(),
        [8001, 8002, 8003]
    );
    assert_eq!(
        guitar
            .take_lanes
            .iter()
            .map(|lane| lane.partial)
            .collect::<Vec<_>>(),
        [false, false, true]
    );
    assert_eq!(
        guitar
            .clips
            .iter()
            .map(|clip| clip.take_id)
            .collect::<Vec<_>>(),
        [Some(8001), Some(8002), Some(8003)]
    );
    assert!(guitar.take_lanes_collapsed);
    assert!(v10.project.next_object_id().unwrap() > 8023);
    let saved = project_to_json(&v10.project, true).unwrap();
    assert_eq!(load_project_bytes(&saved).unwrap().project, v10.project);

    // A take identity may not collide with any other project ID.
    let mut clash = v10.project.clone();
    clash.track_mut(8).unwrap().take_lanes[0].id = 20;
    let json = project_to_json(&clash, false).unwrap();
    assert!(
        load_project_bytes(&json)
            .and_then(|mut loaded| loaded.project.prepare_session().map_err(str::to_owned))
            .is_err()
    );
}
