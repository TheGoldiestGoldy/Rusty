// SPDX-License-Identifier: GPL-3.0-or-later
//! Files from other people may be damaged or made to crash Rusty. Every
//! loader must return an error or a usable value, never panic or run away.
//! The damage is seeded, so a failure prints the case that repeats it.
use daw_core::midi_file::import_midi;
use daw_core::preset::DevicePreset;
use daw_core::sfz::parse_sfz;
use daw_core::{BuiltinEffectKind, MusicalTime, load_project_bytes, project_to_json};
use serde_json::Value;
use std::path::Path;

#[path = "support/hostile.rs"]
mod hostile;
use hostile::{Rng, damage_bytes, survive};

const EFFECTS: [BuiltinEffectKind; 24] = [
    BuiltinEffectKind::Eq3,
    BuiltinEffectKind::Eq8,
    BuiltinEffectKind::VocalReverb,
    BuiltinEffectKind::GuitarReverb,
    BuiltinEffectKind::Compressor,
    BuiltinEffectKind::Delay,
    BuiltinEffectKind::Filter,
    BuiltinEffectKind::Saturator,
    BuiltinEffectKind::Limiter,
    BuiltinEffectKind::Bitcrusher,
    BuiltinEffectKind::Chorus,
    BuiltinEffectKind::Utility,
    BuiltinEffectKind::Convolution,
    BuiltinEffectKind::PlateHall,
    BuiltinEffectKind::Spectrum,
    BuiltinEffectKind::Tuner,
    BuiltinEffectKind::Gate,
    BuiltinEffectKind::Transient,
    BuiltinEffectKind::Glue,
    BuiltinEffectKind::Multiband,
    BuiltinEffectKind::DeEss,
    BuiltinEffectKind::Flanger,
    BuiltinEffectKind::Phaser,
    BuiltinEffectKind::AutoPan,
];

fn leaves<'a>(value: &'a mut Value, out: &mut Vec<&'a mut Value>) {
    let inner = match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        _ => false,
    };
    if !inner {
        out.push(value);
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| leaves(item, out)),
        Value::Object(fields) => fields.values_mut().for_each(|item| leaves(item, out)),
        _ => unreachable!("only lists and objects have inner values"),
    }
}

/// Keep the JSON valid and replace a few values, which reaches past the
/// parser into validation, migration and repair.
fn damage_json(value: &mut Value, rng: &mut Rng) {
    let extremes = [
        Value::from(0),
        Value::from(-1),
        Value::from(i64::MAX),
        Value::from(i64::MIN),
        Value::from(u64::MAX),
        Value::from(u32::MAX),
        Value::from(1e308),
        Value::from(-1e-308),
        Value::from("\u{0}../../\u{FFFF}"),
        Value::from(""),
        Value::Null,
        Value::from(true),
        Value::Array(Vec::new()),
        Value::Object(Default::default()),
    ];
    let mut found = Vec::new();
    leaves(value, &mut found);
    for _ in 0..=rng.below(3) {
        let at = rng.below(found.len());
        *found[at] = extremes[rng.below(extremes.len())].clone();
    }
}

fn projects() -> Vec<Vec<u8>> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/projects");
    let mut paths: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    assert!(paths.len() > 20);
    paths
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect()
}

/// What the app does with a project as it opens, before any audio.
fn open(bytes: &[u8]) {
    let Ok(loaded) = load_project_bytes(bytes) else {
        return;
    };
    let mut project = loaded.project;
    let _ = project.next_object_id();
    let _ = project.validate_groups();
    let _ = project.prepare_session();
    for track in &project.tracks {
        for clip in track.clips.iter().chain(track.session_slots.values()) {
            let end = clip.start.ticks().saturating_add(clip.duration.ticks());
            for tick in [clip.start.ticks(), end] {
                let _ = project
                    .tempo_map
                    .sample_frame_at(MusicalTime::from_ticks(tick), 48_000);
            }
        }
    }
    let saved = project_to_json(&project, false).expect("an open project can be saved");
    load_project_bytes(&saved).expect("a saved project can be opened again");
}

#[test]
fn damaged_project_bytes_never_panic() {
    let projects = projects();
    survive(
        "project bytes",
        |rng| {
            let mut bytes = projects[rng.below(projects.len())].clone();
            damage_bytes(&mut bytes, rng);
            bytes
        },
        open,
    );
}

#[test]
fn projects_with_impossible_values_never_panic() {
    let projects: Vec<Value> = projects()
        .iter()
        .map(|bytes| serde_json::from_slice(bytes).unwrap())
        .collect();
    survive(
        "project values",
        |rng| {
            let mut value = projects[rng.below(projects.len())].clone();
            value["pending_plugin_values"] = serde_json::json!([{
                "track": 1, "insert": 42, "bundle": "/x.clap", "class_id": "x",
                "values": [[7, 0.9]]
            }]);
            damage_json(&mut value, rng);
            serde_json::to_vec(&value).unwrap()
        },
        open,
    );
}

fn midi_file() -> Vec<u8> {
    let track: &[u8] = &[
        0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20, // tempo
        0x00, 0xFF, 0x58, 0x04, 0x07, 0x03, 0x18, 0x08, // 7/8
        0x00, 0xFF, 0x03, 0x04, b'K', b'e', b'y', b's', // name
        0x00, 0xC0, 0x05, // program
        0x00, 0xB0, 0x07, 0x64, // volume
        0x00, 0x90, 0x3C, 0x64, 0x83, 0x60, 0x3E, 0x50, // running status
        0x10, 0xE0, 0x00, 0x50, // bend
        0x83, 0x60, 0x80, 0x3C, 0x40, 0x00, 0x80, 0x3E, 0x40, // offs
        0x00, 0xF0, 0x03, 0x7E, 0x7F, 0xF7, // sysex
        0x00, 0xFF, 0x2F, 0x00, // end
    ];
    let mut bytes = b"MThd\0\0\0\x06\0\x01\0\x02\x03\xC0".to_vec();
    for _ in 0..2 {
        bytes.extend_from_slice(b"MTrk");
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(track);
    }
    bytes
}

#[test]
fn damaged_midi_files_never_panic() {
    let midi = midi_file();
    assert_eq!(import_midi(&midi).unwrap().tracks.len(), 2);
    survive(
        "midi",
        |rng| {
            let mut bytes = midi.clone();
            damage_bytes(&mut bytes, rng);
            bytes
        },
        |bytes| {
            let _ = import_midi(bytes);
        },
    );
}

#[test]
fn damaged_sfz_files_never_panic() {
    let sfz =
        b"#define $KEY 60\n#include \"part.sfz\"\n<control> default_path=samples/ set_cc7=100\n\
<global> ampeg_release=0.4 volume=-3 <group> lokey=c3 hikey=b4 seq_length=2\n\
<region> sample=a b.wav key=$KEY pitch_keycenter=60 lovel=1 hivel=127 loop_mode=loop_continuous \
loop_start=10 loop_end=2000 offset=5 end=9000 tune=-20 transpose=12 pan=-100 amplitude_oncc7=80\n\
<region> sample=*sine sw_lokey=24 sw_hikey=26 sw_last=25 polyphony=4 // note\n\
<region> #define $V 9 set_hdcc80=0.5 group_volume=6 locc80=1 pan_oncc80=100 pan_curvecc80=1 \
ampeg_release_oncc80=2 amp_veltrack_oncc80=-50 #include \"part.sfz\" sample=$V.wav\n";
    // Undamaged, it reaches the opcodes it is here to exercise.
    let whole = parse_sfz(std::str::from_utf8(sfz).unwrap(), &mut |_| {
        Some(String::new())
    })
    .unwrap();
    let last = whole.regions.last().unwrap();
    assert_eq!((last.sample.as_str(), last.volume), ("samples/9.wav", 3.0));
    assert_eq!(
        (last.pan_oncc[0].curve, last.release_oncc[0].amount),
        (1, 2.0)
    );
    survive(
        "sfz",
        |rng| {
            let mut bytes = sfz.to_vec();
            damage_bytes(&mut bytes, rng);
            bytes
        },
        |bytes| {
            let text = String::from_utf8_lossy(bytes);
            let _ = parse_sfz(&text, &mut |_| Some("pitch_keycenter=$KEY\n".into()));
            // The include names itself, so a file cannot recurse for ever.
            let _ = parse_sfz(&text, &mut |_| Some("#include \"part.sfz\"\n".into()));
        },
    );
}

#[test]
fn presets_with_impossible_values_never_panic() {
    let mut presets = Vec::new();
    for kind in EFFECTS {
        for preset in daw_core::preset::factory_effect_presets(kind) {
            let preset = daw_core::preset::factory_effect_preset(kind, preset);
            presets.push((kind, serde_json::to_value(&preset).unwrap()));
        }
    }
    survive(
        "preset",
        |rng| {
            let (kind, mut preset) = presets[rng.below(presets.len())].clone();
            damage_json(&mut preset, rng);
            serde_json::to_vec(&(kind, preset)).unwrap()
        },
        |bytes| {
            let Ok((kind, preset)) =
                serde_json::from_slice::<(BuiltinEffectKind, DevicePreset)>(bytes)
            else {
                return;
            };
            let mut effect = daw_core::BuiltinEffect::new(kind);
            let _ = daw_core::preset::apply_effect_preset(&mut effect, &preset);
        },
    );
}

#[test]
fn a_project_that_could_not_be_opened_again_is_not_written() {
    // Save and autosave write a snapshot; templates write the project.
    let save = |project: &daw_core::Project| {
        let snapshot = daw_core::ProjectSnapshot::new(project).to_json(false);
        assert_eq!(snapshot.is_ok(), project_to_json(project, false).is_ok());
        snapshot
    };
    let mut project = daw_core::Project::new("song", daw_core::Tempo::from_bpm(120.0).unwrap());
    let mut track = daw_core::Track::new(1, "Audio", daw_core::TrackKind::Audio);
    track.volume = f32::NAN;
    project.tracks.push(track);
    assert!(save(&project).unwrap_err().starts_with("Not saved"));
    project.tracks[0].volume = 0.5;
    project.metronome_volume = f32::INFINITY;
    assert!(save(&project).unwrap_err().starts_with("Not saved"));
    project.metronome_volume = f32::MAX;
    let saved = String::from_utf8(save(&project).unwrap()).unwrap();
    assert!(
        load_project_bytes(saved.as_bytes()).is_ok(),
        "the largest number is a number"
    );
    let mut huge: Value = serde_json::from_str(&saved).unwrap();
    huge["metronome_volume"] = Value::from(1e39);
    let huge = huge.to_string();
    let error = load_project_bytes(huge.as_bytes()).err().unwrap();
    assert!(error.contains("out of range"), "{error}");
}

#[test]
fn damaged_saved_plugin_state_is_refused_or_bounded() {
    use daw_core::plugin_state::{FORMAT_CLAP, MAX_PLUGIN_STATE_BYTES, PluginStateBlob};
    let raw: Vec<u8> = (0..=255).collect();
    let blob = PluginStateBlob::from_bytes(FORMAT_CLAP, "id", 48_000, &raw).unwrap();
    assert_eq!(blob.decode(FORMAT_CLAP).unwrap(), raw);
    let saved = serde_json::to_value(&blob).unwrap();
    survive(
        "plugin state",
        |rng| {
            let mut value = saved.clone();
            if rng.below(2) == 0 {
                damage_json(&mut value, rng);
                return serde_json::to_vec(&value).unwrap();
            }
            let mut bytes = serde_json::to_vec(&value).unwrap();
            damage_bytes(&mut bytes, rng);
            bytes
        },
        |bytes| {
            let Ok(blob) = serde_json::from_slice::<PluginStateBlob>(bytes) else {
                return;
            };
            if let Ok(state) = blob.decode(FORMAT_CLAP) {
                assert_eq!(state.len() * 2, blob.data_hex.len());
                assert!(state.len() <= MAX_PLUGIN_STATE_BYTES);
            }
        },
    );
}

#[test]
fn a_state_just_over_the_limit_does_not_make_the_project_unreadable() {
    use daw_core::plugin_state::{FORMAT_CLAP, MAX_PLUGIN_STATE_BYTES};

    let mut project =
        daw_core::Project::new("other work", daw_core::Tempo::from_bpm(120.0).unwrap());
    project
        .tracks
        .push(daw_core::Track::new(1, "keys", daw_core::TrackKind::Midi));
    let bytes = project_to_json(&project, false).unwrap();
    let mut document: Value = serde_json::from_slice(&bytes).unwrap();
    document["tracks"][0]["live_inserts"] = serde_json::json!([{
        "uid": 2,
        "bundle": "fixture.clap",
        "class_id": "id",
        "state": {
            "format": FORMAT_CLAP,
            "data_hex": "00".repeat(MAX_PLUGIN_STATE_BYTES + 1)
        }
    }]);
    let bytes = serde_json::to_vec(&document).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap().project;
    assert_eq!(loaded.tracks[0].name, "keys");
    let insert = &loaded.tracks[0].live_inserts[0];
    assert!(
        insert
            .state
            .as_ref()
            .is_none_or(|blob| blob.decode(FORMAT_CLAP).is_err())
    );
}

#[test]
fn tines_out_of_range_saved_controls_do_not_change_parameter_metadata() {
    let mut project = daw_core::Project::new("tines", daw_core::Tempo::from_bpm(120.0).unwrap());
    let mut track = daw_core::Track::new(1, "keys", daw_core::TrackKind::Midi);
    track.instrument = Some(daw_core::BuiltinInstrument::native(
        daw_core::TINES73_BANK,
        "unknown",
        vec![-10., 900.],
    ));
    project.tracks.push(track);
    let bytes = project_to_json(&project, false).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap();
    let instrument = loaded.project.tracks[0].instrument.as_ref().unwrap();
    for index in 0..16 {
        let info = daw_core::params::instrument_param_info(instrument, index).unwrap();
        assert!((0.0..=1.0).contains(&info.default));
    }
    assert!(daw_core::params::instrument_param_info(instrument, 16).is_none());
}

#[test]
fn ladder_truncated_and_oversized_vectors_have_only_46_usable_controls() {
    use daw_core::{BuiltinInstrument, LDR3_BANK, Project, Tempo, Track, TrackKind};
    let mut project = Project::new("ladder", Tempo::default());
    let mut track = Track::new(1, "instrument", TrackKind::Midi);
    track.instrument = Some(BuiltinInstrument::native(
        LDR3_BANK,
        "walnut bass",
        vec![0.4; 46],
    ));
    project.tracks.push(track);
    let mut json: Value =
        serde_json::from_slice(&project_to_json(&project, false).unwrap()).unwrap();
    for count in [0, 1, 24, 46, 512] {
        json["tracks"][0]["instrument"]["native_params"] = serde_json::json!(vec![44.; count]);
        let loaded = load_project_bytes(&serde_json::to_vec(&json).unwrap())
            .unwrap()
            .project;
        let instrument = loaded.tracks[0].instrument.as_ref().unwrap();
        for index in 0..46 {
            let value = daw_core::params::instrument_param_value(instrument, index).unwrap();
            assert!((0.0..=1.0).contains(&value));
        }
        assert!(daw_core::params::instrument_param_value(instrument, 46).is_none());
    }
}
