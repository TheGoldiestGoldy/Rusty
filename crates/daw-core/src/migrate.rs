// SPDX-License-Identifier: GPL-3.0-or-later
//! Project file schema versions and the migration chain (maturity 5).
//!
//! Every saved `.slate.json` carries a top-level `schema_version`. Files
//! written before versioning have none and are version 0. Loading parses the
//! JSON, runs one migration function per version step up to
//! [`CURRENT_SCHEMA_VERSION`], then deserializes into [`Project`]. Saving
//! always writes the current version.
//!
//! Rule (see `docs/PROJECT_FORMAT.md`): every persisted model shape change
//! bumps the version, adds a `vN_to_vN+1` step below and keeps fixtures under
//! `crates/daw-core/tests/fixtures/projects/`.

use crate::model::Project;
use serde::Deserialize;
use serde_json::Value;

/// The schema version this build writes.
pub const CURRENT_SCHEMA_VERSION: u32 = 21;

const VERSION_KEY: &str = "schema_version";

/// A project read from disk, with what the loader learned about the file.
#[derive(Debug)]
pub struct LoadedProject {
    pub project: Project,
    /// The version found in the file (0 when it had none).
    pub file_version: u32,
    /// Set when the file comes from a newer Rusty. The project opens for
    /// viewing, but saving over that file would drop data this build does
    /// not understand, so the caller must not overwrite it.
    pub read_only: Option<String>,
    /// Non-fatal repairs made while opening, such as dropping a saved
    /// SAMPLER zone that could never play. The project is usable; the caller
    /// should show these so the dropped layer is not a silent loss.
    pub warnings: Vec<String>,
}

/// The version recorded in a parsed project document.
pub fn schema_version_of(value: &Value) -> Result<u32, String> {
    match value.get(VERSION_KEY) {
        None => Ok(0),
        Some(version) => version
            .as_u64()
            .and_then(|version| u32::try_from(version).ok())
            .ok_or_else(|| format!("Invalid {VERSION_KEY}: {version}")),
    }
}

/// The version a project file carries, read without building the project (0
/// when it has none).
pub fn file_schema_version(bytes: &[u8]) -> Result<u32, String> {
    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        schema_version: Option<u32>,
    }
    serde_json::from_slice::<Header>(bytes)
        .map(|header| header.schema_version.unwrap_or(0))
        .map_err(|error| format!("Invalid project JSON: {error}"))
}

/// Bring a project document from `from` up to the current version.
pub fn migrate(mut value: Value, from: u32) -> Result<Value, String> {
    if from > CURRENT_SCHEMA_VERSION {
        return Err(format!(
            "Project schema {from} is newer than this Rusty ({CURRENT_SCHEMA_VERSION})"
        ));
    }
    for version in from..CURRENT_SCHEMA_VERSION {
        value = match version {
            0 => v0_to_v1(value)?,
            1 => v1_to_v2(value)?,
            2 => v2_to_v3(value)?,
            3 => v3_to_v4(value)?,
            4 => v4_to_v5(value)?,
            5 => v5_to_v6(value),
            6 => v6_to_v7(value),
            7 => v7_to_v8(value),
            8 => v8_to_v9(value),
            9 => v9_to_v10(value),
            10 => v10_to_v11(value),
            11 => v11_to_v12(value),
            12 => v12_to_v13(value),
            13 => v13_to_v14(value),
            14 => v14_to_v15(value),
            15 => v15_to_v16(value),
            16 => v16_to_v17(value),
            17 => v17_to_v18(value),
            18 => v18_to_v19(value),
            19 => v19_to_v20(value),
            20 => v20_to_v21(value),
            _ => unreachable!("missing migration step from {version}"),
        };
    }
    if let Some(object) = value.as_object_mut() {
        object.insert(VERSION_KEY.into(), Value::from(CURRENT_SCHEMA_VERSION));
    }
    Ok(value)
}

/// Version 17 adds an optional piecewise warp map to audio warp settings.
fn v16_to_v17(value: Value) -> Value {
    value
}

/// Version 18 adds the `Beats` warp mode. Older clips never name it, and the
/// legacy `warped` flag is not converted, so the migration is an identity.
fn v17_to_v18(value: Value) -> Value {
    value
}

/// Version 21 records the source recipe on new inserts. Older effects have
/// no reliable source label, even if their settings happen to match a recipe.
fn v20_to_v21(value: Value) -> Value {
    value
}

/// Version 20 adds optional per-note expression. Older notes load empty.
fn v19_to_v20(value: Value) -> Value {
    value
}

/// Version 19 adds optional Drum Rack banks, layers, mixer outputs and STEP performance.
fn v18_to_v19(value: Value) -> Value {
    value
}

/// Version 13 adds native spatial processors and analyzer settings. Older
/// effects omit this settings group and retain their existing signal path.
fn v12_to_v13(value: Value) -> Value {
    value
}

/// Version 14 adds optional rack definitions and device-chain positions.
fn v13_to_v14(value: Value) -> Value {
    value
}

/// Version 10 adds optional audio take lanes and the comp segment's take
/// identity. Serde defaults load older tracks with no takes and plain clips.
fn v9_to_v10(value: Value) -> Value {
    value
}

/// Version 16 adds the optional per-clip warp block. Older clips have none
/// and keep the varispeed path, so the migration is an identity.
fn v15_to_v16(value: Value) -> Value {
    value
}

/// Version 15 adds optional capture fields. Older projects have no recorded
/// Session performances or mixer events.
fn v14_to_v15(value: Value) -> Value {
    value
}

/// Older clips have no envelopes. The higher schema keeps readers that
/// would drop envelopes on save in read-only mode.
fn v11_to_v12(value: Value) -> Value {
    value
}

/// Version 11 adds optional active A/B sides. The serde default leaves
/// every device on side A, and devices that were never compared keep no
/// entry at all.
fn v10_to_v11(value: Value) -> Value {
    value
}

/// Version 9 adds optional ordered track MIDI effects. The serde default
/// leaves tracks from older projects with an empty MIDI effect chain.
fn v8_to_v9(value: Value) -> Value {
    value
}

/// Version 8 adds optional outgoing segment data. Version 7 points omit
/// it, so their outgoing segment retains the linear serde default.
fn v7_to_v8(value: Value) -> Value {
    value
}

/// Version 7 adds explicit mixed device chains. Older files keep implicit
/// native-first effect ordering and the first MIDI plug-in as instrument.
fn v6_to_v7(value: Value) -> Value {
    value
}

/// Version 6 adds optional count-in and punch settings. Their serde defaults
/// keep recording without pre-roll when older projects omit the fields.
fn v5_to_v6(value: Value) -> Value {
    value
}

/// Version 5 gives native instruments identities alongside their owner's
/// effects. Use the same deterministic repair as the current-file loader
/// and write back only IDs, retaining the rest of the original JSON.
fn v4_to_v5(mut value: Value) -> Result<Value, String> {
    let mut project =
        Project::deserialize(&value).map_err(|error| format!("Invalid project: {error}"))?;
    if !project.ensure_effect_uids() {
        return Ok(value);
    }
    if let Some(tracks) = value.get_mut("tracks").and_then(Value::as_array_mut) {
        for (stored, track) in tracks.iter_mut().zip(project.tracks) {
            if let Some(instrument) = track.instrument
                && instrument.native_device().is_some()
            {
                stored["instrument"]["uid"] = Value::from(instrument.uid);
            }
            write_effect_uids(stored, &track.effects);
        }
    }
    if let Some(master) = value.get_mut("master") {
        write_effect_uids(master, &project.master.effects);
    }
    Ok(value)
}

fn write_effect_uids(owner: &mut Value, effects: &[crate::BuiltinEffect]) {
    if let Some(stored) = owner.get_mut("effects").and_then(Value::as_array_mut) {
        for (stored, effect) in stored.iter_mut().zip(effects) {
            stored["uid"] = Value::from(effect.uid);
        }
    }
}

/// Version 0 is every file saved before 30 Nov 2026. Its fields were only
/// ever added with serde defaults, so the shape carries over unchanged. Two
/// fix-ups that used to happen implicitly are made explicit here:
/// - a blank `record_input` / `record_input_id` (written by early mic builds)
///   means "Auto", not a device literally named "";
/// - a missing project `name` falls back to "Untitled".
fn v0_to_v1(mut value: Value) -> Result<Value, String> {
    let object = value
        .as_object_mut()
        .ok_or("A project file must be a JSON object")?;
    if !object.contains_key("name") {
        object.insert("name".into(), Value::from("Untitled"));
    }
    if let Some(tracks) = object.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks.iter_mut().filter_map(Value::as_object_mut) {
            for key in ["record_input", "record_input_id"] {
                if track
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.trim().is_empty())
                {
                    track.remove(key);
                }
            }
        }
    }
    Ok(value)
}

/// Version 2 (maturity 3): a track holds a list of plug-in inserts. The old
/// single `live_clap` object becomes a one-item `live_inserts` list, state
/// blob and all.
fn v1_to_v2(mut value: Value) -> Result<Value, String> {
    let object = value
        .as_object_mut()
        .ok_or("A project file must be a JSON object")?;
    if let Some(tracks) = object.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(insert) = track.remove("live_clap")
                && insert.is_object()
                && !track.contains_key("live_inserts")
            {
                track.insert("live_inserts".into(), Value::Array(vec![insert]));
            }
        }
    }
    Ok(value)
}

/// Version 3 (launch 06): projects gain shared return sends and an explicit
/// master channel. Existing tracks have no sends; the master starts at unity
/// with an empty native effect chain.
fn v2_to_v3(mut value: Value) -> Result<Value, String> {
    let object = value
        .as_object_mut()
        .ok_or("A project file must be a JSON object")?;
    object.entry("master").or_insert_with(|| {
        serde_json::json!({
            "volume": 1.0,
            "effects": []
        })
    });
    Ok(value)
}

/// Version 4 (launch 02B): automation lanes can drive plug-in parameters,
/// addressed by a stable per-insert `uid`. Every insert without one gets
/// `legacy_insert_uid(track, index)`. This covers every track kind that can
/// hold plug-ins, Return and Group tracks included; returns, sends and the
/// master channel from version 3 are left as they are.
fn v3_to_v4(mut value: Value) -> Result<Value, String> {
    let object = value
        .as_object_mut()
        .ok_or("A project file must be a JSON object")?;
    if let Some(tracks) = object.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks.iter_mut().filter_map(Value::as_object_mut) {
            let id = track.get("id").and_then(Value::as_u64).unwrap_or(0);
            if let Some(inserts) = track.get_mut("live_inserts").and_then(Value::as_array_mut) {
                for (index, insert) in inserts.iter_mut().enumerate() {
                    if let Some(insert) = insert.as_object_mut()
                        && insert.get("uid").and_then(Value::as_u64).unwrap_or(0) == 0
                    {
                        insert.insert(
                            "uid".into(),
                            Value::from(crate::model::legacy_insert_uid(id, index)),
                        );
                    }
                }
            }
        }
    }
    Ok(value)
}

/// Parse, migrate and deserialize a project file.
pub fn load_project_bytes(bytes: &[u8]) -> Result<LoadedProject, String> {
    refuse_huge_numbers(bytes)?;
    // Fast path: a current file deserializes straight into `Project`
    // without building a JSON tree. Anything else (older, newer, or a file
    // the current model cannot read directly) takes the migration path.
    if let Ok(mut project) = serde_json::from_slice::<Project>(bytes)
        && project.schema_version == CURRENT_SCHEMA_VERSION
    {
        project.tracks.iter().try_for_each(|track| {
            track.validate_warp_maps()?;
            track.validate_note_expression()
        })?;
        project.validate_racks().map_err(rack_error)?;
        let warnings = sampler_warnings(&mut project);
        repair_project_device_uids(&mut project);
        return Ok(LoadedProject {
            project,
            file_version: CURRENT_SCHEMA_VERSION,
            read_only: None,
            warnings,
        });
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|error| format!("Invalid project JSON: {error}"))?;
    let file_version = schema_version_of(&value)?;
    if file_version > CURRENT_SCHEMA_VERSION {
        // Best effort view of a newer file: known fields load, the rest is
        // ignored, and the caller keeps the original file untouched.
        let mut project: Project = serde_json::from_value(value)
            .map_err(|error| format!("Project from a newer Rusty cannot be read: {error}"))?;
        project.tracks.iter().try_for_each(|track| {
            track.validate_warp_maps()?;
            track.validate_note_expression()
        })?;
        project.validate_racks().map_err(rack_error)?;
        let warnings = sampler_warnings(&mut project);
        repair_project_device_uids(&mut project);
        return Ok(LoadedProject {
            project,
            file_version,
            read_only: Some(format!(
                "This project was saved by a newer Rusty (format {file_version}; this one reads up to {CURRENT_SCHEMA_VERSION}). It is open read-only. Use Save As and choose a different path to make a copy with only the fields this Rusty understands."
            )),
            warnings,
        });
    }
    let value = migrate(value, file_version)?;
    let mut project: Project =
        serde_json::from_value(value).map_err(|error| format!("Invalid project: {error}"))?;
    project.tracks.iter().try_for_each(|track| {
        track.validate_warp_maps()?;
        track.validate_note_expression()
    })?;
    project.validate_racks().map_err(rack_error)?;
    let warnings = sampler_warnings(&mut project);
    repair_project_device_uids(&mut project);
    Ok(LoadedProject {
        project,
        file_version,
        read_only: None,
        warnings,
    })
}

fn repair_project_device_uids(project: &mut Project) {
    project.ensure_effect_uids();
    if project
        .tracks
        .iter()
        .any(|track| track.device_chain.is_some())
    {
        project.ensure_insert_uids();
    }
    project.prune_ab_sides();
}

/// Serialize a project with the current schema version. `pretty` is for
/// the main save (readable diffs); autosaves use compact JSON.
/// A project whose racks are inconsistent is refused whole. Dropping a rack
/// would silently destroy its macros and branches on the next save, and the
/// graph compiler assumes validated racks.
fn rack_error(reason: &str) -> String {
    format!(
        "This project has a damaged device rack ({reason}), so it was not opened. The file is unchanged."
    )
}

/// Repair saved SAMPLER state while opening and return the single warning to
/// show, if anything had to be dropped. The project stays openable; saving
/// still refuses invalid state, so a dead mapping never becomes permanent.
fn sampler_warnings(project: &mut Project) -> Vec<String> {
    let dropped = project.repair_samplers();
    if dropped.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "This project had SAMPLER zones or slices that could never play ({}). They were dropped so the project still opens; the file on disk is unchanged, and saving writes the repaired project.",
            dropped.join("; ")
        )]
    }
}

/// A number above the `f32` range reads as infinity. It would then be saved
/// as `null`, and that file could not be opened again.
fn refuse_huge_numbers(bytes: &[u8]) -> Result<(), String> {
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += 1 + usize::from(bytes[at] == b'\\');
                }
                at += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = at;
                while at < bytes.len()
                    && matches!(bytes[at], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                {
                    at += 1;
                }
                let number = &bytes[start..at];
                // Ordinary numbers are too short to be huge without an exponent.
                if (number.len() > 38 || number.contains(&b'e') || number.contains(&b'E'))
                    && std::str::from_utf8(number)
                        .ok()
                        .and_then(|number| number.parse::<f32>().ok())
                        .is_some_and(f32::is_infinite)
                {
                    return Err("Invalid project: a number is out of range".into());
                }
            }
            _ => at += 1,
        }
    }
    Ok(())
}

pub fn project_to_json(project: &Project, pretty: bool) -> Result<Vec<u8>, String> {
    project.tracks.iter().try_for_each(|track| {
        track.validate_warp_maps()?;
        track.validate_note_expression()
    })?;
    project.validate_racks().map_err(str::to_owned)?;
    project.validate_samplers()?;
    let value = serde_json::to_value(project).map_err(|error| error.to_string())?;
    versioned_json(value, pretty)
}

/// Write an already-serialized project document with the current version
/// first. Used by background saves that assemble the document off the UI
/// thread from shared track snapshots.
pub fn versioned_json(value: Value, pretty: bool) -> Result<Vec<u8>, String> {
    let value = versioned_value(value)?;
    let bytes = if pretty {
        serde_json::to_vec_pretty(&value)
    } else {
        serde_json::to_vec(&value)
    }
    .map_err(|error| error.to_string())?;
    check_readable(&bytes)?;
    Ok(bytes)
}

/// A value that is not a number is written as `null`, which most fields
/// cannot read. Find that out while the last good file is still on disk.
pub(crate) fn check_readable(bytes: &[u8]) -> Result<(), String> {
    let refuse = |error| format!("Not saved, because the file could not be opened again: {error}");
    refuse_huge_numbers(bytes).map_err(refuse)?;
    serde_json::from_slice::<Project>(bytes)
        .map(drop)
        .map_err(|error| refuse(error.to_string()))
}

/// Stamp a serialized project object with the current schema version.
pub fn versioned_value(value: Value) -> Result<Value, String> {
    let Value::Object(mut fields) = value else {
        return Err("A project must serialize to a JSON object".into());
    };
    fields.insert(VERSION_KEY.into(), Value::from(CURRENT_SCHEMA_VERSION));
    Ok(Value::Object(fields))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Track, TrackKind};
    use crate::time::Tempo;

    fn project() -> Project {
        let mut project = Project::new("Song", Tempo::from_bpm(97.0).unwrap());
        project.tracks.push(Track::new(1, "Vox", TrackKind::Audio));
        project
    }

    #[test]
    fn saves_carry_the_current_version_and_reload_identically() {
        let bytes = project_to_json(&project(), true).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(schema_version_of(&value).unwrap(), CURRENT_SCHEMA_VERSION);
        let loaded = load_project_bytes(&bytes).unwrap();
        assert_eq!(loaded.project, project());
        assert_eq!(loaded.file_version, CURRENT_SCHEMA_VERSION);
        assert!(loaded.read_only.is_none());
    }

    #[test]
    fn save_and_open_share_the_number_range_check() {
        use crate::model::{AudioClip, Clip, ClipKind, WarpMode, WarpSettings};
        use crate::time::MusicalTime;

        let mut project = project();
        let mut audio = AudioClip::new("source.wav".into());
        audio.warp = Some(WarpSettings {
            mode: WarpMode::Tonal,
            follow_tempo: false,
            source_bpm: None,
            stretch_ratio: Some(1.5),
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            formant_preserve: false,
            map: None,
            engine_rev: 1,
        });
        project.tracks[0].clips.push(Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(960),
            kind: ClipKind::Audio(audio),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        });
        for pretty in [false, true] {
            let good = project_to_json(&project, pretty).unwrap();
            assert!(load_project_bytes(&good).is_ok());

            let mut value: Value = serde_json::from_slice(&good).unwrap();
            value["tracks"][0]["clips"][0]["kind"]["Audio"]["warp"]["stretch_ratio"] =
                Value::from(1e39_f64);
            let bad = serde_json::to_vec(&value).unwrap();
            assert!(serde_json::from_slice::<Project>(&bad).is_ok());
            let read_error = load_project_bytes(&bad).unwrap_err();
            assert!(read_error.contains("out of range"));
            let error = versioned_json(value, pretty).unwrap_err();
            assert!(error.contains("Not saved"));
            assert!(error.contains("out of range"));
        }
    }

    #[test]
    fn unversioned_files_are_version_0_and_migrate() {
        let mut value = serde_json::to_value(project()).unwrap();
        value.as_object_mut().unwrap().remove(VERSION_KEY);
        let loaded = load_project_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(loaded.file_version, 0);
        assert_eq!(loaded.project, project());
    }

    #[test]
    fn blank_saved_inputs_mean_auto_after_migration() {
        let mut value = serde_json::to_value(project()).unwrap();
        value.as_object_mut().unwrap().remove(VERSION_KEY);
        value["tracks"][0]["record_input"] = Value::from(" ");
        value["tracks"][0]["record_input_id"] = Value::from("");
        let loaded = load_project_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(loaded.project.tracks[0].record_input.is_none());
        assert!(loaded.project.tracks[0].record_input_id.is_none());
    }

    #[test]
    fn version_two_projects_gain_an_empty_unity_master() {
        let mut value = serde_json::to_value(project()).unwrap();
        value[VERSION_KEY] = Value::from(2);
        value.as_object_mut().unwrap().remove("master");
        let loaded = load_project_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(loaded.file_version, 2);
        assert_eq!(loaded.project.master, Default::default());
        assert!(loaded.project.tracks[0].sends.is_empty());
    }

    #[test]
    fn version_three_returns_keep_sends_and_their_plugins_get_uids() {
        let mut value = serde_json::to_value(project()).unwrap();
        value[VERSION_KEY] = Value::from(3);
        let insert = serde_json::json!({
            "bundle": "/usr/lib/clap/Room.clap",
            "class_id": "room",
            "enabled": true
        });
        value["tracks"][0]["sends"] = serde_json::json!([{ "return_id": 9, "level": 0.5 }]);
        let mut ret = serde_json::to_value(Track::new(9, "A Return", TrackKind::Return)).unwrap();
        ret["live_inserts"] = serde_json::json!([insert.clone(), insert]);
        value["tracks"].as_array_mut().unwrap().push(ret);
        let loaded = load_project_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(loaded.file_version, 3);
        let project = loaded.project;
        assert_eq!(project.tracks[0].sends.len(), 1);
        assert_eq!(project.tracks[0].sends[0].return_id, 9);
        let ret = &project.tracks[1];
        assert_eq!(ret.kind, TrackKind::Return);
        let uids: Vec<_> = ret.live_inserts.iter().map(|insert| insert.uid).collect();
        assert_eq!(
            uids,
            vec![
                crate::model::legacy_insert_uid(9, 0),
                crate::model::legacy_insert_uid(9, 1)
            ]
        );
        assert_ne!(uids[0], uids[1]);
    }

    #[test]
    fn a_newer_file_opens_read_only_and_keeps_its_unknown_data_out_of_the_model() {
        let mut value = serde_json::to_value(project()).unwrap();
        value[VERSION_KEY] = Value::from(CURRENT_SCHEMA_VERSION + 1);
        value["future_field"] = Value::from("kept on disk");
        let loaded = load_project_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(loaded.read_only.is_some());
        assert_eq!(loaded.file_version, CURRENT_SCHEMA_VERSION + 1);
        assert_eq!(loaded.project.tracks.len(), 1);
        assert!(migrate(value, CURRENT_SCHEMA_VERSION + 1).is_err());
    }

    #[test]
    fn invalid_versions_are_rejected() {
        let mut value = serde_json::to_value(project()).unwrap();
        value[VERSION_KEY] = Value::from("one");
        assert!(load_project_bytes(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn a_files_version_is_read_without_loading_the_project() {
        let bytes = project_to_json(&project(), false).unwrap();
        assert_eq!(file_schema_version(&bytes), Ok(CURRENT_SCHEMA_VERSION));
        assert_eq!(file_schema_version(b"{\"name\":\"old\"}"), Ok(0));
        assert!(file_schema_version(b"{\"schema_version\":\"one\"}").is_err());
        assert!(file_schema_version(b"{").is_err());
    }
}
