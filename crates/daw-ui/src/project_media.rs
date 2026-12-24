// SPDX-License-Identifier: GPL-3.0-or-later
//! Portable project media identity and safe collection primitives.
//!
//! This module runs on the control thread or a worker. It never participates
//! in the audio callback.

use std::{
    collections::HashMap,
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use daw_core::{BuiltinInstrument, ClipKind, Project, drum_rack::SampleRef};
use serde_json::Value;
use xxhash_rust::xxh3::Xxh3;

const MANIFEST_VERSION: u32 = 1;
/// Quick identity is xxh3-64 over the little-endian byte size, the first
/// 1 MiB and, for longer files, the last 1 MiB. Full identity is xxh3-128
/// over every byte and is the only value accepted for relink.
const QUICK_HASH_WINDOW: u64 = 1024 * 1024;
const COPY_BUFFER_SIZE: usize = 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MediaManifest {
    version: u32,
    pub(crate) assets: Vec<MediaAsset>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MediaAsset {
    /// Project relative when collected or already inside the project; absolute
    /// for an external reference that has not been collected.
    pub(crate) path: PathBuf,
    pub(crate) size_bytes: u64,
    /// xxh3-64 over the size and the first and last 1 MiB. Used for discovery.
    pub(crate) quick_xxh3: String,
    /// xxh3-128 over every source byte. Required before relink/publication.
    pub(crate) full_xxh3_128: String,
}

impl Default for MediaManifest {
    fn default() -> Self {
        Self {
            version: MANIFEST_VERSION,
            assets: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Fingerprint {
    pub(crate) size_bytes: u64,
    pub(crate) quick_xxh3: String,
    pub(crate) full_xxh3_128: String,
}

#[derive(Debug)]
pub(crate) struct CollectionResult {
    pub(crate) manifest: MediaManifest,
    /// Original source path to the saved project-relative media path.
    pub(crate) rewritten_sources: HashMap<PathBuf, PathBuf>,
    pub(crate) copied_files: usize,
    pub(crate) copied_bytes: u64,
    /// Referenced files that exist but could not be read without changing
    /// under the reader. They keep any recorded identity and the rest of the
    /// save continues, like an already-missing file.
    pub(crate) skipped: Vec<SkippedSource>,
}

/// One media reference skipped because it could not be hashed consistently.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkippedSource {
    pub(crate) path: PathBuf,
    pub(crate) reason: String,
}

/// A referenced file that could not be opened, with the identity recorded by
/// the last save. Relinking is only allowed when the candidate matches the
/// recorded size, quick hash and full hash.
#[derive(Clone, Debug)]
pub(crate) struct MissingMedia {
    pub(crate) path: PathBuf,
    pub(crate) reason: String,
    pub(crate) expected: Option<MediaAsset>,
}

/// The manifest record for one absolute project reference, if the last save
/// recorded it.
pub(crate) fn expected_asset(
    manifest: &MediaManifest,
    project_file: &Path,
    path: &Path,
) -> Option<MediaAsset> {
    let directory = project_file.parent()?;
    let path = lexical_normalize(path).ok()?;
    manifest
        .assets
        .iter()
        .rev()
        .find(|asset| {
            let candidate = if asset.path.is_absolute() {
                asset.path.clone()
            } else {
                directory.join(&asset.path)
            };
            lexical_normalize(&candidate).is_ok_and(|candidate| candidate == path)
        })
        .cloned()
}

/// Rebase a manifest read from another project folder so its relative paths
/// can be matched against the live project's absolute references. Used when
/// Save As carries missing-media identity into a new folder.
pub(crate) fn manifest_with_absolute_paths(
    manifest: &MediaManifest,
    project_file: &Path,
) -> MediaManifest {
    let mut manifest = manifest.clone();
    let Some(directory) = project_file.parent() else {
        return manifest;
    };
    for asset in &mut manifest.assets {
        if asset.path.is_relative() {
            let joined = directory.join(&asset.path);
            asset.path = lexical_normalize(&joined).unwrap_or(joined);
        }
    }
    manifest
}

/// Replace every exact reference to `old` with `new`. Used by relink after the
/// candidate has been verified against the recorded full hash.
pub(crate) fn replace_project_reference(project: &mut Project, old: &Path, new: &Path) -> bool {
    let Ok(old) = lexical_normalize(old) else {
        return false;
    };
    let mut changed = false;
    let _ = visit_project_paths(project, &mut |path| {
        if !path.is_absolute() {
            return Ok(());
        }
        if lexical_normalize(path).is_ok_and(|candidate| candidate == old) {
            *path = new.to_path_buf();
            changed = true;
        }
        Ok(())
    });
    changed
}

/// Verify one candidate against a saved record before relink. The full digest
/// is required; a size or quick-hash match alone is not proof.
pub(crate) fn verify_candidate(path: &Path, expected: &MediaAsset) -> Result<(), String> {
    let actual = fingerprint(path)?;
    if actual.size_bytes != expected.size_bytes {
        return Err(format!(
            "{} has {} bytes; the project recorded {}",
            path.display(),
            actual.size_bytes,
            expected.size_bytes
        ));
    }
    if actual.quick_xxh3 != expected.quick_xxh3 || actual.full_xxh3_128 != expected.full_xxh3_128 {
        return Err(format!(
            "{} does not match the recorded checksum",
            path.display()
        ));
    }
    Ok(())
}

/// Absolute runtime paths or portable saved paths for custom convolution
/// responses. Factory recipes have no file ownership.
pub(crate) fn impulse_paths(project: &Project) -> impl Iterator<Item = &Path> {
    let mut paths = Vec::new();
    for track in &project.tracks {
        paths.extend(
            track
                .effects
                .iter()
                .filter_map(|effect| effect.spatial.response.path()),
        );
        for rack in &track.racks {
            rack.visit_audio_effects(&mut |effect| paths.extend(effect.spatial.response.path()));
        }
    }
    paths.extend(
        project
            .master
            .effects
            .iter()
            .filter_map(|effect| effect.spatial.response.path()),
    );
    paths.into_iter()
}

fn impulse_paths_mut(project: &mut Project) -> impl Iterator<Item = &mut PathBuf> {
    let mut paths = Vec::new();
    for track in &mut project.tracks {
        paths.extend(
            track
                .effects
                .iter_mut()
                .filter_map(|effect| effect.spatial.response.path_mut()),
        );
        for rack in &mut track.racks {
            rack.visit_audio_effects_mut(&mut |effect| {
                paths.extend(effect.spatial.response.path_mut())
            });
        }
    }
    paths.extend(
        project
            .master
            .effects
            .iter_mut()
            .filter_map(|effect| effect.spatial.response.path_mut()),
    );
    paths.into_iter()
}

/// IRs always remain inside the project, even in a Save As that leaves the
/// ordinary audio clips in their original locations.
pub(crate) fn collect_required_impulses(
    project: &mut Project,
    project_file: &Path,
    previous: &mut MediaManifest,
) -> Result<(), String> {
    let directory = project_file
        .parent()
        .ok_or("Project path has no parent directory")?;
    let mut external = Vec::new();
    for path in impulse_paths(project) {
        if path.is_absolute() && relative_if_inside(directory, path)?.is_none() {
            external.push(path.to_path_buf());
        }
    }
    external.sort();
    external.dedup();
    if external.is_empty() {
        return Ok(());
    }
    let collected = collect_into_project(project_file, &external, previous, || false)?;
    for path in impulse_paths_mut(project) {
        if let Some(relative) = collected.rewritten_sources.get(path) {
            *path = resolve_project_path(directory, relative)?;
        } else if external.binary_search(path).is_ok() {
            return Err(format!(
                "could not contain impulse response {} in the saved project",
                path.display()
            ));
        }
    }
    for asset in collected.manifest.assets {
        previous.assets.retain(|entry| entry.path != asset.path);
        previous.assets.push(asset);
    }
    Ok(())
}

pub(crate) fn ensure_portable_impulses(project: &Project) -> Result<(), String> {
    for path in impulse_paths(project) {
        if path.components().next().is_none()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(format!(
                "impulse response path must be inside the project: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

pub(crate) fn missing_impulses(
    project: &Project,
    project_file: &Path,
    manifest: &MediaManifest,
) -> Vec<MissingMedia> {
    let mut paths: Vec<_> = impulse_paths(project).collect();
    paths.sort_unstable();
    paths.dedup();
    paths
        .into_iter()
        .filter_map(|path| {
            let reason = match fs::metadata(path) {
                Ok(metadata) if metadata.is_file() => return None,
                Ok(_) => "impulse response path is not a file".to_owned(),
                Err(error) => format!("impulse response: {error}"),
            };
            Some(MissingMedia {
                path: path.to_path_buf(),
                reason,
                expected: expected_asset(manifest, project_file, path),
            })
        })
        .collect()
}

pub(crate) fn apply_impulse_rewrites(project: &mut Project, rewrites: &[(PathBuf, PathBuf)]) {
    for path in impulse_paths_mut(project) {
        if let Some((_, target)) = rewrites.iter().find(|(source, _)| source == path) {
            *path = target.clone();
        }
    }
}

pub(crate) fn stage_impulse_response(
    project_file: &Path,
    source: &Path,
) -> Result<PathBuf, String> {
    let directory = project_file
        .parent()
        .ok_or("Project path has no parent directory")?;
    let source = absolute_path(source)?;
    if relative_if_inside(directory, &source)?.is_some() {
        return Ok(source);
    }
    let previous = read_manifest(project_file)?;
    let result = collect_into_project(
        project_file,
        std::slice::from_ref(&source),
        &previous,
        || false,
    )?;
    let relative = result
        .rewritten_sources
        .get(&source)
        .ok_or_else(|| format!("could not copy impulse response {}", source.display()))?;
    resolve_project_path(directory, relative)
}

/// File-backed references that belong to a project. Factory content and
/// installed SoundFonts are intentionally left as portable catalog IDs.
pub(crate) fn referenced_paths(project: &Project) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for track in &project.tracks {
        for clip in track.clips.iter().chain(track.session_slots.values()) {
            if let ClipKind::Audio(audio) = &clip.kind {
                paths.push(audio.source.clone());
            }
        }
        for lane in &track.take_lanes {
            if let ClipKind::Audio(audio) = &lane.take.kind {
                paths.push(audio.source.clone());
            }
        }
        if let Some(frozen) = &track.frozen {
            paths.push(frozen.path.clone());
        }
        let mut collect = |device: &BuiltinInstrument| {
            paths.extend(
                native_sample_refs(device).filter_map(|sample| match sample {
                    SampleRef::File { path } => Some(path.clone()),
                    _ => None,
                }),
            );
        };
        track.instrument.iter().for_each(&mut collect);
        for rack in &track.racks {
            rack.visit_native_instruments(&mut collect);
        }
    }
    paths.extend(impulse_paths(project).map(Path::to_path_buf));
    paths.sort();
    paths.dedup();
    paths
}

fn native_sample_refs(device: &BuiltinInstrument) -> impl Iterator<Item = &SampleRef> {
    device
        .drum_rack
        .iter()
        .flat_map(|rack| rack.all_pads().flat_map(daw_core::DrumPad::samples))
        .chain(
            device
                .sampler
                .iter()
                .filter_map(|state| state.sample.as_ref()),
        )
        .chain(
            device
                .multisampler
                .iter()
                .filter_map(|state| state.sfz.as_ref()),
        )
}

fn native_sample_refs_mut(device: &mut BuiltinInstrument) -> impl Iterator<Item = &mut SampleRef> {
    device
        .drum_rack
        .iter_mut()
        .flat_map(|rack| rack.all_pads_mut().flat_map(daw_core::DrumPad::samples_mut))
        .chain(
            device
                .sampler
                .iter_mut()
                .filter_map(|state| state.sample.as_mut()),
        )
        .chain(
            device
                .multisampler
                .iter_mut()
                .filter_map(|state| state.sfz.as_mut()),
        )
}

/// Resolve every project-relative media path against the project directory,
/// rejecting traversal and symlink escapes before any decoder sees it.
pub(crate) fn resolve_project_references(
    project: &mut Project,
    project_file: &Path,
) -> Result<(), String> {
    ensure_portable_impulses(project)?;
    let project_dir = project_file
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    visit_project_paths(project, &mut |path| {
        if path.is_relative() {
            *path = resolve_project_path(project_dir, path)?;
        }
        Ok(())
    })
}

/// Resolve the relative paths of a freshly loaded project the way opening it
/// does: frozen audio first, then every other media reference.
pub(crate) fn resolve_opened_paths(
    project: &mut Project,
    project_file: &Path,
) -> Result<(), String> {
    if project.tracks.iter().any(|track| track.frozen.is_some()) {
        let directory = project_file
            .parent()
            .ok_or_else(|| "Project path has no parent directory".to_owned())?;
        for frozen in project
            .tracks
            .iter_mut()
            .filter_map(|track| track.frozen.as_mut())
        {
            if frozen.path.is_relative() {
                frozen.path =
                    crate::studio::Studio::resolve_relative_frozen_path(directory, &frozen.path);
            }
        }
    }
    resolve_project_references(project, project_file)
}

/// Rewrites paths for a saved copy without mutating the live project or its
/// undo history. Paths inside the project become portable relative paths.
pub(crate) fn rewrite_project_references(
    project: &mut Project,
    project_file: &Path,
    rewrites: &HashMap<PathBuf, PathBuf>,
) -> Result<(), String> {
    let project_dir = project_file
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    visit_project_paths(project, &mut |path| {
        let absolute = if path.is_absolute() {
            lexical_normalize(path)?
        } else {
            lexical_normalize(&project_dir.join(&*path))?
        };
        if let Some(relative) = rewrites.get(&absolute) {
            *path = relative.clone();
        } else if let Some(relative) = relative_if_inside(project_dir, &absolute)? {
            *path = relative;
        } else {
            *path = absolute;
        }
        Ok(())
    })
}

fn visit_project_paths(
    project: &mut Project,
    visit: &mut impl FnMut(&mut PathBuf) -> Result<(), String>,
) -> Result<(), String> {
    for response in impulse_paths_mut(project) {
        visit(response)?;
    }
    for track in &mut project.tracks {
        for clip in track
            .clips
            .iter_mut()
            .chain(track.session_slots.values_mut())
        {
            if let ClipKind::Audio(audio) = &mut clip.kind {
                visit(&mut audio.source)?;
            }
        }
        for lane in &mut track.take_lanes {
            if let ClipKind::Audio(audio) = &mut lane.take.kind {
                visit(&mut audio.source)?;
            }
        }
        if let Some(frozen) = &mut track.frozen {
            visit(&mut frozen.path)?;
        }
        let mut instrument = |device: &mut BuiltinInstrument| -> Result<(), String> {
            for sample in native_sample_refs_mut(device) {
                if let SampleRef::File { path } = sample {
                    visit(path)?;
                }
            }
            Ok(())
        };
        if let Some(device) = &mut track.instrument {
            instrument(device)?;
        }
        for rack in &mut track.racks {
            rack.try_visit_native_instruments_mut(&mut instrument)?;
        }
    }
    Ok(())
}

pub(crate) fn manifest_path(project_file: &Path) -> Result<PathBuf, String> {
    let project_file = absolute_path(project_file)?;
    let directory = project_file
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    Ok(directory.join("manifest.json"))
}

pub(crate) fn read_manifest(project_file: &Path) -> Result<MediaManifest, String> {
    let path = manifest_path(project_file)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MediaManifest::default());
        }
        Err(error) => return Err(format!("Read media manifest {}: {error}", path.display())),
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Invalid Rusty media manifest {}: {error}", path.display()))?;
    let object = value.as_object().ok_or_else(|| {
        format!(
            "Invalid Rusty media manifest {}: expected object",
            path.display()
        )
    })?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "version" | "assets"))
    {
        return Err(format!(
            "Unknown fields in Rusty media manifest {}",
            path.display()
        ));
    }
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            format!(
                "Invalid Rusty media manifest {}: missing version",
                path.display()
            )
        })?;
    let entries = object
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!(
                "Invalid Rusty media manifest {}: missing assets",
                path.display()
            )
        })?;
    let mut assets = Vec::with_capacity(entries.len());
    for entry in entries {
        let fields = entry.as_object().ok_or_else(|| {
            format!(
                "Invalid Rusty media manifest {}: asset is not an object",
                path.display()
            )
        })?;
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "path" | "size_bytes" | "quick_xxh3" | "full_xxh3_128"
            )
        }) {
            return Err(format!(
                "Unknown asset fields in Rusty media manifest {}",
                path.display()
            ));
        }
        let path_value = fields.get("path").and_then(Value::as_str).ok_or_else(|| {
            format!(
                "Invalid Rusty media manifest {}: asset path is missing",
                path.display()
            )
        })?;
        let size_bytes = fields
            .get("size_bytes")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                format!(
                    "Invalid Rusty media manifest {}: invalid size",
                    path.display()
                )
            })?;
        let quick_xxh3 = fields
            .get("quick_xxh3")
            .and_then(Value::as_str)
            .filter(|value| is_hex_len(value, 16))
            .ok_or_else(|| {
                format!(
                    "Invalid Rusty media manifest {}: invalid quick hash",
                    path.display()
                )
            })?;
        let full_xxh3_128 = fields
            .get("full_xxh3_128")
            .and_then(Value::as_str)
            .filter(|value| is_hex_len(value, 32))
            .ok_or_else(|| {
                format!(
                    "Invalid Rusty media manifest {}: invalid checksum",
                    path.display()
                )
            })?;
        assets.push(MediaAsset {
            path: PathBuf::from(path_value),
            size_bytes,
            quick_xxh3: quick_xxh3.to_owned(),
            full_xxh3_128: full_xxh3_128.to_owned(),
        });
    }
    let manifest = MediaManifest { version, assets };
    if manifest.version != MANIFEST_VERSION {
        return Err(format!(
            "Unsupported Rusty media manifest version {}",
            manifest.version
        ));
    }
    Ok(manifest)
}

/// Publish only a recognized Rusty manifest. A same-named unrelated file is
/// never replaced. The rename is the manifest commit point.
pub(crate) fn write_manifest_atomic(
    project_file: &Path,
    manifest: &MediaManifest,
) -> Result<(), String> {
    let path = manifest_path(project_file)?;
    if path.exists() {
        let _ = read_manifest(project_file)?;
    }
    let parent = path
        .parent()
        .ok_or_else(|| "Manifest path has no parent directory".to_owned())?;
    let assets = manifest
        .assets
        .iter()
        .map(|asset| {
            let path = asset
                .path
                .to_str()
                .ok_or_else(|| "Media manifest path is not valid UTF-8".to_owned())?;
            Ok(serde_json::json!({
                "path": path,
                "size_bytes": asset.size_bytes,
                "quick_xxh3": asset.quick_xxh3,
                "full_xxh3_128": asset.full_xxh3_128,
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "version": manifest.version,
        "assets": assets,
    }))
    .map_err(|error| format!("Serialize media manifest: {error}"))?;
    atomic_replace_owned(&path, parent, &bytes, "manifest")
}

/// Refreshed manifest, source rewrites and any sources skipped this save.
pub(crate) type ManifestRefresh = (MediaManifest, HashMap<PathBuf, PathBuf>, Vec<SkippedSource>);

/// Refresh hashes for every available reference while keeping prior records
/// for currently missing files so a later relink can still verify them.
pub(crate) fn manifest_for_project(
    project_file: &Path,
    sources: &[PathBuf],
    previous: &MediaManifest,
) -> Result<ManifestRefresh, String> {
    let project_file = absolute_path(project_file)?;
    let project_dir = project_file
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    // Build only from current references so entries dropped from the project
    // do not accumulate, while a still-missing file keeps its identity.
    let mut manifest = MediaManifest::default();
    let mut rewrites = HashMap::new();
    let mut skipped = Vec::new();
    let mut unique_sources = sources.to_vec();
    unique_sources.sort();
    unique_sources.dedup();
    for source in unique_sources {
        let absolute = if source.is_absolute() {
            lexical_normalize(&source)?
        } else {
            lexical_normalize(&project_dir.join(&source))?
        };
        if !absolute.exists() {
            if let Some(asset) = previous.assets.iter().find(|asset| {
                asset.path == absolute
                    || (!asset.path.is_absolute()
                        && resolve_project_path(project_dir, &asset.path)
                            .is_ok_and(|path| path == absolute))
            }) {
                if !asset.path.is_absolute() {
                    rewrites.insert(absolute.clone(), asset.path.clone());
                }
                manifest.assets.push(asset.clone());
            }
            continue;
        }
        let source_fingerprint = match fingerprint(&absolute) {
            Ok(fingerprint) => fingerprint,
            Err(reason) => {
                keep_previous_identity(
                    previous,
                    &project_file,
                    &absolute,
                    &mut manifest,
                    &mut rewrites,
                );
                skipped.push(SkippedSource {
                    path: absolute,
                    reason,
                });
                continue;
            }
        };
        let local = relative_if_inside(project_dir, &absolute)?;
        let collected = previous
            .assets
            .iter()
            .find(|asset| {
                asset.full_xxh3_128 == source_fingerprint.full_xxh3_128
                    && asset.size_bytes == source_fingerprint.size_bytes
                    && !asset.path.is_absolute()
            })
            .filter(|asset| {
                resolve_project_path(project_dir, &asset.path)
                    .ok()
                    .and_then(|path| fingerprint(&path).ok())
                    .is_some_and(|actual| actual.full_xxh3_128 == source_fingerprint.full_xxh3_128)
            });
        let manifest_path = local
            .or_else(|| collected.map(|asset| asset.path.clone()))
            .unwrap_or_else(|| absolute.clone());
        if !manifest_path.is_absolute() {
            rewrites.insert(absolute, manifest_path.clone());
        }
        manifest.assets.retain(|asset| asset.path != manifest_path);
        manifest.assets.push(MediaAsset {
            path: manifest_path,
            size_bytes: source_fingerprint.size_bytes,
            quick_xxh3: source_fingerprint.quick_xxh3,
            full_xxh3_128: source_fingerprint.full_xxh3_128,
        });
    }
    manifest.assets.sort_by(|a, b| a.path.cmp(&b.path));
    manifest.assets.dedup_by(|a, b| a.path == b.path);
    Ok((manifest, rewrites, skipped))
}

/// A source that cannot be hashed right now keeps the identity recorded by
/// the last save, exactly like an already-missing file. The save continues and
/// the caller reports it through the normal save-warning channel.
fn keep_previous_identity(
    previous: &MediaManifest,
    project_file: &Path,
    source: &Path,
    manifest: &mut MediaManifest,
    rewrites: &mut HashMap<PathBuf, PathBuf>,
) {
    if let Some(asset) = expected_asset(previous, project_file, source) {
        if !asset.path.is_absolute() {
            rewrites.insert(source.to_path_buf(), asset.path.clone());
        }
        manifest.assets.push(asset);
    }
}

pub(crate) fn resolve_project_path(project_dir: &Path, stored: &Path) -> Result<PathBuf, String> {
    if stored.is_absolute() {
        return Ok(stored.to_path_buf());
    }
    if stored
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!(
            "Project media path escapes its folder: {}",
            stored.display()
        ));
    }
    let root = absolute_path(project_dir)?;
    let root_real = fs::canonicalize(&root)
        .map_err(|error| format!("Resolve project folder {}: {error}", root.display()))?;
    let joined = root.join(stored);
    ensure_no_symlink_escape(&root_real, &joined)?;
    Ok(joined)
}

pub(crate) fn relative_if_inside(
    project_dir: &Path,
    source: &Path,
) -> Result<Option<PathBuf>, String> {
    let root = absolute_path(project_dir)?;
    let root_real = fs::canonicalize(&root)
        .map_err(|error| format!("Resolve project folder {}: {error}", root.display()))?;
    let source_abs = if source.is_absolute() {
        source.to_path_buf()
    } else {
        root.join(source)
    };
    match fs::canonicalize(&source_abs) {
        Ok(real) if real.starts_with(&root_real) => {
            Ok(real.strip_prefix(&root_real).ok().map(Path::to_path_buf))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let lexical = lexical_normalize(&source_abs)?;
            if lexical.starts_with(&root) {
                let relative = lexical
                    .strip_prefix(&root)
                    .map_err(|_| "Project media path is not relative to its folder".to_owned())?;
                ensure_no_symlink_escape(&root_real, &lexical)?;
                Ok(Some(relative.to_path_buf()))
            } else {
                Ok(None)
            }
        }
        Err(error) => Err(format!("Resolve media path {}: {error}", source.display())),
    }
}

pub(crate) fn fingerprint(path: &Path) -> Result<Fingerprint, String> {
    let mut file = File::open(path).map_err(|error| format!("Open {}: {error}", path.display()))?;
    let initial = file
        .metadata()
        .map_err(|error| format!("Read metadata for {}: {error}", path.display()))?;
    let named = fs::metadata(path)
        .map_err(|error| format!("Read metadata for {}: {error}", path.display()))?;
    if !same_file(&initial, &named) {
        return Err(format!("Media changed while opening {}", path.display()));
    }

    let size_bytes = initial.len();
    let window = QUICK_HASH_WINDOW.min(size_bytes);
    let mut quick = Xxh3::new();
    quick.update(&size_bytes.to_le_bytes());
    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("Seek {}: {error}", path.display()))?;
    let mut first = vec![0; usize::try_from(window).unwrap_or(0)];
    file.read_exact(&mut first)
        .map_err(|error| format!("Read {}: {error}", path.display()))?;
    quick.update(&first);
    if size_bytes > window {
        file.seek(SeekFrom::Start(size_bytes - window))
            .map_err(|error| format!("Seek {}: {error}", path.display()))?;
        let mut last = vec![0; usize::try_from(window).unwrap_or(0)];
        file.read_exact(&mut last)
            .map_err(|error| format!("Read {}: {error}", path.display()))?;
        quick.update(&last);
    }

    file.seek(SeekFrom::Start(0))
        .map_err(|error| format!("Seek {}: {error}", path.display()))?;
    let mut full = Xxh3::new();
    let mut buffer = vec![0; COPY_BUFFER_SIZE];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("Hash {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        full.update(&buffer[..read]);
    }
    let after = file
        .metadata()
        .map_err(|error| format!("Read metadata for {}: {error}", path.display()))?;
    let named_after = fs::metadata(path)
        .map_err(|error| format!("Read metadata for {}: {error}", path.display()))?;
    if !same_file(&initial, &after) || !same_file(&initial, &named_after) {
        return Err(format!("Media changed while hashing {}", path.display()));
    }
    Ok(Fingerprint {
        size_bytes,
        quick_xxh3: format!("{:016x}", quick.digest()),
        full_xxh3_128: format!("{:032x}", full.digest128()),
    })
}

/// Copy every referenced asset into `media/`, deduplicate by full xxh3-128,
/// then return the proposed manifest and source rewrites. Manifest and project
/// publication are deliberately left to the caller; the project file is saved
/// last so a failure never redirects it to an incomplete copy.
pub(crate) fn collect_into_project(
    project_file: &Path,
    sources: &[PathBuf],
    previous: &MediaManifest,
    mut cancelled: impl FnMut() -> bool,
) -> Result<CollectionResult, String> {
    let project_file = absolute_path(project_file)?;
    let project_dir = project_file
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    let project_real = fs::canonicalize(project_dir)
        .map_err(|error| format!("Resolve project folder {}: {error}", project_dir.display()))?;
    let media_dir = project_dir.join("media");
    if media_dir.exists() {
        let metadata = fs::symlink_metadata(&media_dir)
            .map_err(|error| format!("Inspect media folder: {error}"))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err("The project's media path is not a real directory".into());
        }
        let media_real = fs::canonicalize(&media_dir)
            .map_err(|error| format!("Resolve media folder: {error}"))?;
        if !media_real.starts_with(&project_real) {
            return Err("The project's media folder escapes the project folder".into());
        }
    } else {
        fs::create_dir(&media_dir)
            .map_err(|error| format!("Create media folder {}: {error}", media_dir.display()))?;
        sync_directory(project_dir)?;
    }

    let mut result = CollectionResult {
        manifest: MediaManifest::default(),
        rewritten_sources: HashMap::new(),
        copied_files: 0,
        copied_bytes: 0,
        skipped: Vec::new(),
    };
    let mut by_digest = HashMap::<String, PathBuf>::new();
    for entry in &previous.assets {
        if entry.path.is_absolute()
            || entry
                .path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            continue;
        }
        let Ok(path) = resolve_project_path(project_dir, &entry.path) else {
            continue;
        };
        let Ok(actual) = fingerprint(&path) else {
            continue;
        };
        if actual.size_bytes == entry.size_bytes
            && actual.quick_xxh3 == entry.quick_xxh3
            && actual.full_xxh3_128 == entry.full_xxh3_128
        {
            by_digest.insert(entry.full_xxh3_128.clone(), entry.path.clone());
        }
    }
    let mut unique_sources = sources.to_vec();
    unique_sources.sort();
    unique_sources.dedup();

    for source in unique_sources {
        if cancelled() {
            return Err("Media collection was cancelled".into());
        }
        let source = if source.is_absolute() {
            source
        } else {
            project_dir.join(source)
        };
        if !source.exists() {
            // A file that is already missing keeps the identity recorded by
            // the last save so a later relink can still verify a candidate.
            // Without a record, keep collecting the rest: the reference stays
            // absolute and the project remains saveable.
            if let Some(previous_asset) = expected_asset(previous, &project_file, &source) {
                if !previous_asset.path.is_absolute() {
                    result
                        .rewritten_sources
                        .insert(source.clone(), previous_asset.path.clone());
                }
                result.manifest.assets.push(previous_asset);
            }
            continue;
        }
        let source_fingerprint = match fingerprint(&source) {
            Ok(fingerprint) => fingerprint,
            Err(reason) => {
                // One busy or unreadable source must not fail the whole save.
                // Keep its recorded identity for relink and collect the rest.
                keep_previous_identity(
                    previous,
                    &project_file,
                    &source,
                    &mut result.manifest,
                    &mut result.rewritten_sources,
                );
                result.skipped.push(SkippedSource {
                    path: source,
                    reason,
                });
                continue;
            }
        };
        let local = relative_if_inside(project_dir, &source)?;
        let target_relative = if let Some(local) = local {
            local
        } else if let Some(existing) = by_digest.get(&source_fingerprint.full_xxh3_128) {
            existing.clone()
        } else if let Some(existing) = find_existing_digest(&media_dir, &source_fingerprint)? {
            existing
        } else {
            let target =
                copy_unique_verified(&source, &source_fingerprint, &media_dir, &mut cancelled)?;
            result.copied_files += 1;
            result.copied_bytes = result
                .copied_bytes
                .saturating_add(source_fingerprint.size_bytes);
            target
        };
        by_digest.insert(
            source_fingerprint.full_xxh3_128.clone(),
            target_relative.clone(),
        );
        result
            .rewritten_sources
            .insert(source.clone(), target_relative.clone());
        result.manifest.assets.push(MediaAsset {
            path: target_relative,
            size_bytes: source_fingerprint.size_bytes,
            quick_xxh3: source_fingerprint.quick_xxh3,
            full_xxh3_128: source_fingerprint.full_xxh3_128,
        });
    }

    result.manifest.assets.sort_by(|a, b| a.path.cmp(&b.path));
    result
        .manifest
        .assets
        .dedup_by(|a, b| a.full_xxh3_128 == b.full_xxh3_128);
    sync_directory(&media_dir)?;
    Ok(result)
}

/// Recursively find files whose quick and full checksums match. Symlinks are
/// not followed, and unreadable entries are skipped; callers present zero or
/// multiple verified matches as explicit choices.
pub(crate) fn find_matches(
    root: &Path,
    expected: &MediaAsset,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Vec<PathBuf>, String> {
    let mut pending = vec![root.to_path_buf()];
    let mut matches = Vec::new();
    while let Some(directory) = pending.pop() {
        if cancelled() {
            return Err("Media search was cancelled".into());
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if cancelled() {
                return Err("Media search was cancelled".into());
            }
            let path = entry.path();
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            if !kind.is_file()
                || entry
                    .metadata()
                    .map_or(true, |metadata| metadata.len() != expected.size_bytes)
            {
                continue;
            }
            if let Ok(actual) = fingerprint(&path)
                && actual.quick_xxh3 == expected.quick_xxh3
                && actual.full_xxh3_128 == expected.full_xxh3_128
            {
                matches.push(path);
            }
        }
    }
    matches.sort_by(|a, b| {
        let a_name = a.file_name();
        let b_name = b.file_name();
        let expected_name = expected.path.file_name();
        (a_name != expected_name, a).cmp(&(b_name != expected_name, b))
    });
    Ok(matches)
}

fn find_existing_digest(
    media_dir: &Path,
    expected: &Fingerprint,
) -> Result<Option<PathBuf>, String> {
    let entries = match fs::read_dir(media_dir) {
        Ok(entries) => entries,
        Err(error) => return Err(format!("Read media folder: {error}")),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // A crashed collect can leave an owned staging file behind. Its bytes
        // are not durable media, so it must never become a manifest reference.
        if entry.file_name().to_string_lossy().starts_with(".rusty-") {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file())
            || entry
                .metadata()
                .map_or(true, |metadata| metadata.len() != expected.size_bytes)
        {
            continue;
        }
        if let Ok(actual) = fingerprint(&path)
            && actual.full_xxh3_128 == expected.full_xxh3_128
        {
            let project_dir = media_dir
                .parent()
                .ok_or_else(|| "Media folder has no project parent".to_owned())?;
            return Ok(Some(
                path.strip_prefix(project_dir)
                    .map_err(|_| "Media path escaped its project".to_owned())?
                    .to_path_buf(),
            ));
        }
    }
    Ok(None)
}

/// Remove abandoned collection/manifest temporaries from the project's own
/// `media/` folder. Only owned `.rusty-*.tmp` regular files inside that one
/// directory are touched; user files, other folders and symlinks are left
/// alone. Best effort: a failed removal is retried on the next launch.
pub(crate) fn sweep_orphaned_temporaries(project_file: &Path) -> usize {
    let Some(media_dir) = project_file.parent().map(|dir| dir.join("media")) else {
        return 0;
    };
    let Ok(metadata) = fs::symlink_metadata(&media_dir) else {
        return 0;
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(&media_dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(".rusty-") || !name.ends_with(".tmp") {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() || kind.is_symlink() {
            continue;
        }
        if fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        let _ = sync_directory(&media_dir);
    }
    removed
}

fn copy_unique_verified(
    source: &Path,
    expected: &Fingerprint,
    media_dir: &Path,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<PathBuf, String> {
    let name = source
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("Media source has no file name: {}", source.display()))?;
    let (stem, extension) = split_name(name);
    for index in 0_u32.. {
        if cancelled() {
            return Err("Media collection was cancelled".into());
        }
        let filename = if index == 0 {
            name.to_os_string()
        } else if extension.is_empty() {
            format!("{} ({index})", stem.to_string_lossy()).into()
        } else {
            format!(
                "{} ({index}).{}",
                stem.to_string_lossy(),
                extension.to_string_lossy()
            )
            .into()
        };
        let destination = media_dir.join(filename);
        if destination.exists() {
            continue;
        }
        let temporary = media_dir.join(format!(
            ".rusty-collect-{}-{}.tmp",
            std::process::id(),
            TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let copied = copy_to_temporary(source, &temporary, expected, cancelled);
        if let Err(error) = copied {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        match fs::hard_link(&temporary, &destination) {
            Ok(()) => {
                fs::remove_file(&temporary)
                    .map_err(|error| format!("Remove owned media temporary: {error}"))?;
                sync_directory(media_dir)?;
                let relative = destination
                    .strip_prefix(media_dir.parent().expect("media folder has a parent"))
                    .map_err(|_| "Collected media escaped its project".to_owned())?
                    .to_path_buf();
                return Ok(relative);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temporary);
            }
            Err(error) => {
                let _ = fs::remove_file(&temporary);
                return Err(format!(
                    "Publish collected media {}: {error}",
                    destination.display()
                ));
            }
        }
    }
    unreachable!("u32 filename suffix range is finite")
}

fn copy_to_temporary(
    source: &Path,
    temporary: &Path,
    expected: &Fingerprint,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<(), String> {
    let mut input =
        File::open(source).map_err(|error| format!("Open {}: {error}", source.display()))?;
    let before = input.metadata().map_err(|error| error.to_string())?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)
        .map_err(|error| format!("Create media staging file: {error}"))?;
    let mut buffer = vec![0; COPY_BUFFER_SIZE];
    loop {
        if cancelled() {
            return Err("Media collection was cancelled".into());
        }
        let read = input
            .read(&mut buffer)
            .map_err(|error| format!("Read {}: {error}", source.display()))?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| format!("Write staged media: {error}"))?;
    }
    output
        .sync_all()
        .map_err(|error| format!("Sync staged media: {error}"))?;
    drop(output);
    let after = input.metadata().map_err(|error| error.to_string())?;
    let named_after = fs::metadata(source).map_err(|error| error.to_string())?;
    if !same_file(&before, &after) || !same_file(&before, &named_after) {
        return Err(format!("Media changed during copy: {}", source.display()));
    }
    let copied = fingerprint(temporary)?;
    if copied != *expected {
        return Err(format!(
            "Copied media failed checksum verification: {}",
            source.display()
        ));
    }
    Ok(())
}

fn atomic_replace_owned(
    path: &Path,
    parent: &Path,
    bytes: &[u8],
    label: &str,
) -> Result<(), String> {
    let temporary = parent.join(format!(
        ".rusty-{label}-{}-{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| format!("Create {label} temporary: {error}"))?;
        file.write_all(bytes)
            .map_err(|error| format!("Write {label} temporary: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("Sync {label} temporary: {error}"))?;
        drop(file);
        fs::rename(&temporary, path).map_err(|error| format!("Publish {label}: {error}"))?;
        sync_directory(parent)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn ensure_no_symlink_escape(root_real: &Path, candidate: &Path) -> Result<(), String> {
    let mut current = candidate.to_path_buf();
    loop {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let real = fs::canonicalize(&current).map_err(|error| {
                    format!("Resolve project symlink {}: {error}", current.display())
                })?;
                if !real.starts_with(root_real) {
                    return Err(format!(
                        "Project media symlink escapes its folder: {}",
                        current.display()
                    ));
                }
                return Ok(());
            }
            Ok(_) => {
                let real = fs::canonicalize(&current).map_err(|error| {
                    format!("Resolve project path {}: {error}", current.display())
                })?;
                if !real.starts_with(root_real) {
                    return Err(format!(
                        "Project media path escapes its folder: {}",
                        current.display()
                    ));
                }
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                current = current
                    .parent()
                    .ok_or_else(|| "Project media path has no existing parent".to_owned())?
                    .to_path_buf();
            }
            Err(error) => {
                return Err(format!(
                    "Inspect project path {}: {error}",
                    current.display()
                ));
            }
        }
    }
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("Get current folder: {error}"))?
            .join(path)
    };
    lexical_normalize(&absolute)
}

fn lexical_normalize(path: &Path) -> Result<PathBuf, String> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(format!("Path escapes its root: {}", path.display()));
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (
        a.dev(),
        a.ino(),
        a.len(),
        a.mtime(),
        a.mtime_nsec(),
        a.ctime(),
        a.ctime_nsec(),
    ) == (
        b.dev(),
        b.ino(),
        b.len(),
        b.mtime(),
        b.mtime_nsec(),
        b.ctime(),
        b.ctime_nsec(),
    )
}

pub(crate) fn sync_directory(path: &Path) -> Result<(), String> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| format!("Sync directory {}: {error}", path.display()))
}

fn is_hex_len(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn split_name(name: &std::ffi::OsStr) -> (&std::ffi::OsStr, &std::ffi::OsStr) {
    let path = Path::new(name);
    match (path.file_stem(), path.extension()) {
        (Some(stem), Some(extension)) => (stem, extension),
        _ => (name, std::ffi::OsStr::new("")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rusty-project-media-{}-{}",
                std::process::id(),
                TEST_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fingerprint_detects_changes_at_both_ends_and_verifies_full_bytes() {
        let temp = TempDir::new();
        let path = temp.0.join("tone.wav");
        let mut bytes = vec![0x31; (QUICK_HASH_WINDOW * 2 + 17) as usize];
        fs::write(&path, &bytes).unwrap();
        let original = fingerprint(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(&path, &bytes).unwrap();
        let first_changed = fingerprint(&path).unwrap();
        assert_ne!(original.quick_xxh3, first_changed.quick_xxh3);
        bytes[0] ^= 1;
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, &bytes).unwrap();
        let last_changed = fingerprint(&path).unwrap();
        assert_ne!(original.quick_xxh3, last_changed.quick_xxh3);
        assert_ne!(original.full_xxh3_128, last_changed.full_xxh3_128);
    }

    #[test]
    fn project_relative_paths_reject_parent_and_symlink_escape() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        fs::write(temp.0.join("outside.wav"), b"outside").unwrap();
        assert!(resolve_project_path(&project, Path::new("../outside.wav")).is_err());
        std::os::unix::fs::symlink(temp.0.join("outside.wav"), project.join("escape.wav")).unwrap();
        assert!(resolve_project_path(&project, Path::new("escape.wav")).is_err());
    }

    #[test]
    fn nested_rack_impulse_is_contained_and_snapshots_follow_relocation() {
        use daw_core::device_rack::{DeviceRack, RackChain, RackDevice, RackKind};

        let temp = TempDir::new();
        let directory = temp.0.join("Song");
        fs::create_dir(&directory).unwrap();
        let project_file = directory.join("Song.rusty");
        let original = temp.0.join("impulse.wav");
        fs::write(&original, b"impulse asset").unwrap();

        let mut project = Project::new("Rack impulse", daw_core::Tempo::default());
        let mut track = daw_core::Track::new(1, "Track", daw_core::TrackKind::Audio);
        let mut effect = daw_core::BuiltinEffect::new(daw_core::BuiltinEffectKind::Convolution);
        effect.uid = 6;
        effect.spatial.response = daw_core::spatial_fx::ImpulseResponse::Wav(original.clone());
        let rack = |uid, chain_uid, device| {
            let mut chain = RackChain::new(chain_uid);
            chain.devices.push(device);
            DeviceRack {
                uid,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![chain],
                macros: Default::default(),
            }
        };
        let nested = rack(4, 5, RackDevice::Builtin(Box::new(effect)));
        track
            .racks
            .push(rack(2, 3, RackDevice::Rack(Box::new(nested))));
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![daw_core::TrackEffectRef::Rack(2)],
            ..Default::default()
        });
        project.tracks.push(track);

        let mut snapshot = daw_core::ProjectSnapshot::new(&project);
        let mut manifest = MediaManifest::default();
        collect_required_impulses(&mut project, &project_file, &mut manifest).unwrap();
        let collected = impulse_paths(&project).next().unwrap().to_path_buf();
        let relative = collected.strip_prefix(&directory).unwrap().to_path_buf();
        assert_eq!(fs::read(&collected).unwrap(), b"impulse asset");
        assert_eq!(manifest.assets[0].path, relative);
        let rewrites = [(original, collected)];
        daw_core::ProjectSnapshot::relocate_impulses(std::iter::once(&mut snapshot), &rewrites);
        assert_eq!(snapshot.to_project(), project);

        rewrite_project_references(&mut project, &project_file, &HashMap::new()).unwrap();
        ensure_portable_impulses(&project).unwrap();
        let saved = daw_core::project_to_json(&project, false).unwrap();
        let loaded = daw_core::load_project_bytes(&saved).unwrap().project;
        assert_eq!(
            impulse_paths(&loaded).collect::<Vec<_>>(),
            vec![relative.as_path()]
        );
    }

    #[test]
    fn nested_rack_sampler_file_is_collected_reopened_and_relinked() {
        use daw_core::device_rack::{DeviceRack, RackChain, RackInstrument, RackKind};

        let temp = TempDir::new();
        let directory = temp.0.join("Song");
        fs::create_dir(&directory).unwrap();
        let project_file = directory.join("Song.rusty");
        let source = temp.0.join("sample.wav");
        fs::write(&source, b"sample asset").unwrap();
        let sample = daw_core::sampler::SamplerState {
            sample: Some(SampleRef::File {
                path: source.clone(),
            }),
            ..Default::default()
        };
        let new_rack = |uid, chain_uid, instrument| {
            let mut chain = RackChain::new(chain_uid);
            chain.instrument = Some(instrument);
            DeviceRack {
                uid,
                kind: RackKind::Instrument,
                selector: 0,
                chains: vec![chain],
                macros: Default::default(),
            }
        };
        let child = new_rack(
            4,
            5,
            RackInstrument::Native(Box::new(BuiltinInstrument::sampler(sample))),
        );
        let root = new_rack(2, 3, RackInstrument::Rack(Box::new(child)));
        let mut track = daw_core::Track::new(1, "Sampler", daw_core::TrackKind::Midi);
        track.racks.push(root);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            instrument_rack: Some(2),
            ..Default::default()
        });
        let mut project = Project::new("Nested sampler", daw_core::Tempo::default());
        project.tracks.push(track);
        assert_eq!(referenced_paths(&project), std::slice::from_ref(&source));
        let collected = collect_into_project(
            &project_file,
            std::slice::from_ref(&source),
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        rewrite_project_references(&mut project, &project_file, &collected.rewritten_sources)
            .unwrap();
        let relative = &collected.rewritten_sources[&source];
        assert_eq!(referenced_paths(&project), std::slice::from_ref(relative));
        let saved = daw_core::project_to_json(&project, false).unwrap();
        let moved = temp.0.join("Moved Song");
        fs::rename(&directory, &moved).unwrap();
        let mut opened = daw_core::load_project_bytes(&saved).unwrap().project;
        resolve_project_references(&mut opened, &moved.join("Song.rusty")).unwrap();
        let collected_file = moved.join(relative);
        assert_eq!(
            referenced_paths(&opened),
            std::slice::from_ref(&collected_file)
        );
        assert_eq!(fs::read(&collected_file).unwrap(), b"sample asset");
        assert!(replace_project_reference(
            &mut opened,
            &collected_file,
            &source
        ));
        assert_eq!(referenced_paths(&opened), std::slice::from_ref(&source));
    }

    #[test]
    fn take_lane_sources_are_collected_and_rewritten_like_clips() {
        let temp = TempDir::new();
        let project_dir = temp.0.join("Song");
        fs::create_dir(&project_dir).unwrap();
        let project_file = project_dir.join("Song.rusty");
        let take_path = temp.0.join("take.wav");
        fs::write(&take_path, b"loop take").unwrap();
        let mut project = Project::new("Takes", daw_core::Tempo::default());
        let mut track = daw_core::Track::new(1, "Guitar", daw_core::TrackKind::Audio);
        track.take_lanes.push(daw_core::TakeLane {
            id: 10,
            take: daw_core::Clip {
                id: 11,
                start: daw_core::MusicalTime::ZERO,
                duration: daw_core::MusicalTime::from_ticks(daw_core::PPQ),
                kind: ClipKind::Audio(daw_core::AudioClip::new(take_path.clone())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            },
            partial: false,
        });
        project.tracks.push(track);
        assert_eq!(referenced_paths(&project), vec![take_path.clone()]);

        let mut rewrites = HashMap::new();
        rewrites.insert(take_path, PathBuf::from("media/take.wav"));
        rewrite_project_references(&mut project, &project_file, &rewrites).unwrap();
        let ClipKind::Audio(audio) = &project.tracks[0].take_lanes[0].take.kind else {
            unreachable!()
        };
        assert_eq!(audio.source, PathBuf::from("media/take.wav"));
        assert_eq!(
            referenced_paths(&project),
            vec![PathBuf::from("media/take.wav")]
        );
    }

    #[test]
    fn collect_preserves_source_and_deduplicates_verified_bytes() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"old project").unwrap();
        let source_a = temp.0.join("one.wav");
        let source_b = temp.0.join("renamed.wav");
        fs::write(&source_a, b"same source bytes").unwrap();
        fs::write(&source_b, b"same source bytes").unwrap();
        let original = fs::read(&source_a).unwrap();
        let result = collect_into_project(
            &project_file,
            &[source_a.clone(), source_b.clone(), source_a.clone()],
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(result.copied_files, 1);
        assert_eq!(result.rewritten_sources.len(), 2);
        assert_eq!(
            result.rewritten_sources[&source_a],
            result.rewritten_sources[&source_b]
        );
        assert_eq!(fs::read(&source_a).unwrap(), original);
        let copied = project.join(&result.rewritten_sources[&source_a]);
        assert_eq!(
            fingerprint(&copied).unwrap().full_xxh3_128,
            result.manifest.assets[0].full_xxh3_128
        );
        assert_eq!(fs::read(&project_file).unwrap(), b"old project");
    }

    #[test]
    fn failed_or_cancelled_collection_removes_only_its_temporary_files() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"old project").unwrap();
        let source = temp.0.join("source.wav");
        fs::write(&source, vec![7; COPY_BUFFER_SIZE * 3]).unwrap();
        assert!(
            collect_into_project(
                &project_file,
                std::slice::from_ref(&source),
                &MediaManifest::default(),
                || true
            )
            .is_err()
        );
        assert_eq!(fs::read(&project_file).unwrap(), b"old project");
        let media = project.join("media");
        assert!(fs::read_dir(&media).unwrap().next().is_none());
        // An unrecorded missing file is skipped, not a reason to fail a save.
        let skipped = collect_into_project(
            &project_file,
            &[temp.0.join("missing.wav")],
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(skipped.copied_files, 0);
        assert!(skipped.manifest.assets.is_empty());
        assert!(fs::read_dir(&media).unwrap().next().is_none());
    }

    #[test]
    fn recursive_search_requires_both_quick_and_full_checksum_match() {
        let temp = TempDir::new();
        let root = temp.0.join("search");
        fs::create_dir_all(root.join("nested")).unwrap();
        let original = temp.0.join("original.wav");
        fs::write(&original, b"verified audio").unwrap();
        let fingerprint = fingerprint(&original).unwrap();
        let candidate = root.join("nested/renamed.wav");
        fs::write(&candidate, b"verified audio").unwrap();
        let wrong = root.join("wrong.wav");
        fs::write(&wrong, b"different bytes").unwrap();
        let expected = MediaAsset {
            path: PathBuf::from("media/original.wav"),
            size_bytes: fingerprint.size_bytes,
            quick_xxh3: fingerprint.quick_xxh3,
            full_xxh3_128: fingerprint.full_xxh3_128,
        };
        assert_eq!(
            find_matches(&root, &expected, || false).unwrap(),
            vec![candidate]
        );
    }

    #[test]
    fn collect_reopen_resolves_all_media_kinds_after_moving_the_project() {
        let temp = TempDir::new();
        let project_dir = temp.0.join("Song");
        fs::create_dir(&project_dir).unwrap();
        let project_file = project_dir.join("Song.rusty");
        let external = temp.0.join("Samples");
        fs::create_dir(&external).unwrap();
        let files = [
            (external.join("take.wav"), b"audio take".as_slice()),
            (external.join("freeze.wav"), b"frozen render".as_slice()),
            (external.join("kick.wav"), b"kick".as_slice()),
            (external.join("texture.wav"), b"texture".as_slice()),
            (external.join("piano.sfz"), b"<sfz>".as_slice()),
        ];
        for (path, bytes) in &files {
            fs::write(path, bytes).unwrap();
        }

        let mut project = Project::new("Song", daw_core::time::Tempo::from_bpm(120.0).unwrap());
        let mut track = daw_core::model::Track::new(1, "Audio", daw_core::model::TrackKind::Audio);
        track.clips.push(daw_core::model::Clip {
            id: 2,
            start: daw_core::time::MusicalTime::ZERO,
            duration: daw_core::time::MusicalTime::from_ticks(daw_core::time::PPQ),
            kind: ClipKind::Audio(daw_core::model::AudioClip::new(files[0].0.clone())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        track.frozen = Some(daw_core::model::FrozenRender {
            path: files[1].0.clone(),
            frames: 480,
        });
        let mut rack = daw_core::drum_rack::DrumRackState::default();
        rack.pads[0].sample = Some(SampleRef::File {
            path: files[2].0.clone(),
        });
        let sampler = daw_core::sampler::SamplerState {
            sample: Some(SampleRef::File {
                path: files[3].0.clone(),
            }),
            ..Default::default()
        };
        let multi = daw_core::multisampler::MultiSamplerState {
            sfz: Some(SampleRef::File {
                path: files[4].0.clone(),
            }),
            ..Default::default()
        };
        track.instrument = Some(daw_core::instruments::BuiltinInstrument {
            drum_rack: Some(rack),
            sampler: Some(sampler),
            multisampler: Some(multi),
            ..daw_core::instruments::BuiltinInstrument::new(
                daw_core::drum_rack::DRUM_RACK_BANK,
                "Kit",
            )
        });
        project.tracks.push(track);
        let mut keys = daw_core::model::Track::new(3, "Keys", daw_core::model::TrackKind::Midi);
        keys.instrument = Some(daw_core::instruments::BuiltinInstrument::new(
            "Piano.sf2",
            "Grand",
        ));
        keys.live_inserts.push(daw_core::model::ClapLiveInsert {
            uid: 9,
            bundle: PathBuf::from("/plugins/Test.clap"),
            class_id: "test.class".into(),
            enabled: true,
            state: Some(
                daw_core::plugin_state::PluginStateBlob::from_bytes(
                    "clap",
                    "test.class",
                    48_000,
                    b"opaque state",
                )
                .unwrap(),
            ),
            last_touched: None,
            sidechain: None,
        });
        project.tracks.push(keys);
        fs::write(&project_file, serde_json::to_vec(&project).unwrap()).unwrap();

        let referenced = referenced_paths(&project);
        assert_eq!(referenced.len(), 5);
        let collected = collect_into_project(
            &project_file,
            &referenced,
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(collected.manifest.assets.len(), 5);
        rewrite_project_references(&mut project, &project_file, &collected.rewritten_sources)
            .unwrap();
        fs::write(&project_file, serde_json::to_vec(&project).unwrap()).unwrap();

        // Cold reopen after the whole project folder moves.
        let moved = temp.0.join("Moved Song");
        fs::rename(&project_dir, &moved).unwrap();
        let moved_file = moved.join("Song.rusty");
        let mut reopened: Project =
            serde_json::from_slice(&fs::read(&moved_file).unwrap()).unwrap();
        resolve_project_references(&mut reopened, &moved_file).unwrap();
        let resolved = referenced_paths(&reopened);
        assert_eq!(resolved.len(), 5);
        let root = fs::canonicalize(&moved).unwrap();
        for (_, original) in &files {
            let matching = resolved
                .iter()
                .find(|path| fs::read(path).is_ok_and(|bytes| bytes == *original))
                .unwrap_or_else(|| panic!("no resolved copy for {original:?}"));
            assert!(
                matching.starts_with(&root),
                "{} escaped {}",
                matching.display(),
                root.display()
            );
        }
        // Plugin state and SoundFont references stay untouched and portable.
        let keys = reopened
            .tracks
            .iter()
            .find(|track| track.name == "Keys")
            .unwrap();
        assert_eq!(keys.instrument.as_ref().unwrap().bank, "Piano.sf2");
        assert_eq!(
            keys.live_inserts[0]
                .state
                .as_ref()
                .unwrap()
                .decode("clap")
                .unwrap(),
            b"opaque state"
        );
    }

    #[test]
    fn relink_rejects_mismatched_hash_and_path_escape() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        fs::create_dir(project.join("media")).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let original = project.join("media/take.wav");
        fs::write(&original, b"the recorded take").unwrap();
        let fingerprint = fingerprint(&original).unwrap();
        let expected = MediaAsset {
            path: PathBuf::from("media/take.wav"),
            size_bytes: fingerprint.size_bytes,
            quick_xxh3: fingerprint.quick_xxh3,
            full_xxh3_128: fingerprint.full_xxh3_128,
        };
        assert!(verify_candidate(&original, &expected).is_ok());
        let same_size_but_changed = temp.0.join("renamed.wav");
        fs::write(&same_size_but_changed, b"the recorded fake").unwrap();
        assert!(verify_candidate(&same_size_but_changed, &expected).is_err());
        assert!(resolve_project_path(&project, Path::new("../outside.wav")).is_err());
    }

    #[test]
    fn collect_skips_an_unrecorded_missing_source_and_keeps_saving() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let missing = temp.0.join("gone.wav");
        let present = temp.0.join("present.wav");
        fs::write(&present, b"present audio").unwrap();
        let result = collect_into_project(
            &project_file,
            &[missing.clone(), present.clone()],
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(result.copied_files, 1);
        assert_eq!(result.manifest.assets.len(), 1);
        assert_eq!(
            result.manifest.assets[0].path,
            PathBuf::from("media/present.wav")
        );
        assert!(!result.rewritten_sources.contains_key(&missing));
        assert!(result.rewritten_sources.contains_key(&present));
    }

    #[test]
    fn orphaned_collect_temporaries_are_never_adopted_and_are_swept() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let source = temp.0.join("take.wav");
        fs::write(&source, b"durable take").unwrap();
        let media = project.join("media");
        fs::create_dir(&media).unwrap();
        let orphan = media.join(".rusty-collect-999-0.tmp");
        fs::write(&orphan, b"durable take").unwrap();
        fs::write(media.join("notes.txt"), b"user file").unwrap();

        let result = collect_into_project(
            &project_file,
            std::slice::from_ref(&source),
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(result.copied_files, 1, "the orphan is not a durable asset");
        assert_eq!(
            result.rewritten_sources[&source],
            PathBuf::from("media/take.wav")
        );
        assert_eq!(result.manifest.assets.len(), 1);
        assert_eq!(
            result.manifest.assets[0].path,
            PathBuf::from("media/take.wav"),
            "an owned staging file never becomes a manifest reference"
        );

        assert_eq!(sweep_orphaned_temporaries(&project_file), 1);
        assert!(!orphan.exists());
        assert_eq!(fs::read(media.join("take.wav")).unwrap(), b"durable take");
        assert_eq!(
            fs::read(media.join("notes.txt")).unwrap(),
            b"user file",
            "the sweep only removes owned temporaries"
        );
    }

    #[test]
    fn unreadable_source_is_skipped_and_reported_while_the_save_completes() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        // A directory at the reference path exists but cannot be hashed as a
        // media file: the same error path as a file changing under the reader.
        let unreadable = temp.0.join("busy.wav");
        fs::create_dir(&unreadable).unwrap();
        let other = temp.0.join("other.wav");
        fs::write(&other, b"other audio").unwrap();

        let result = collect_into_project(
            &project_file,
            &[unreadable.clone(), other.clone()],
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(result.copied_files, 1);
        assert_eq!(result.skipped.len(), 1);
        assert_eq!(result.skipped[0].path, unreadable);
        assert!(!result.skipped[0].reason.is_empty());
        assert_eq!(result.manifest.assets.len(), 1);
        assert_eq!(
            result.manifest.assets[0].path,
            PathBuf::from("media/other.wav")
        );
        assert!(!result.rewritten_sources.contains_key(&unreadable));
        assert!(
            result.rewritten_sources.contains_key(&other),
            "the rest of the save still collects"
        );
        assert_eq!(
            fs::read(project.join("media/other.wav")).unwrap(),
            b"other audio"
        );

        // The no-collect Save path skips and reports the same source.
        let (manifest, rewrites, skipped) =
            manifest_for_project(&project_file, &[unreadable], &MediaManifest::default()).unwrap();
        assert!(manifest.assets.is_empty());
        assert!(rewrites.is_empty());
        assert_eq!(skipped.len(), 1);
    }

    #[test]
    fn collection_never_overwrites_an_unrelated_destination_file() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir_all(project.join("media")).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        fs::write(project.join("media/take.wav"), b"unrelated file").unwrap();
        let source = temp.0.join("take.wav");
        fs::write(&source, b"new take").unwrap();
        let result = collect_into_project(
            &project_file,
            std::slice::from_ref(&source),
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        assert_eq!(
            fs::read(project.join("media/take.wav")).unwrap(),
            b"unrelated file"
        );
        let collected = project.join(&result.rewritten_sources[&source]);
        assert_ne!(collected, project.join("media/take.wav"));
        assert_eq!(fs::read(collected).unwrap(), b"new take");
    }

    #[test]
    fn invalid_existing_manifest_is_never_overwritten() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let manifest = project.join("manifest.json");
        fs::write(&manifest, b"not a rust manifest").unwrap();
        assert!(write_manifest_atomic(&project_file, &MediaManifest::default()).is_err());
        assert_eq!(fs::read(&manifest).unwrap(), b"not a rust manifest");
        assert_eq!(fs::read(&project_file).unwrap(), b"project");
    }

    #[test]
    fn manifest_round_trips_quick_and_full_checksums() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let source = temp.0.join("take.wav");
        fs::write(&source, b"manifest identity").unwrap();
        let collected =
            collect_into_project(&project_file, &[source], &MediaManifest::default(), || {
                false
            })
            .unwrap();
        write_manifest_atomic(&project_file, &collected.manifest).unwrap();
        let loaded = read_manifest(&project_file).unwrap();
        assert_eq!(loaded, collected.manifest);
        let json: Value =
            serde_json::from_slice(&fs::read(manifest_path(&project_file).unwrap()).unwrap())
                .unwrap();
        let asset = &json["assets"][0];
        assert_eq!(asset["quick_xxh3"].as_str().unwrap().len(), 16);
        assert_eq!(asset["full_xxh3_128"].as_str().unwrap().len(), 32);
        assert!(asset.get("path").is_some());
        assert!(asset.get("size_bytes").is_some());
    }

    #[test]
    fn recollecting_keeps_identity_for_a_file_that_is_still_missing() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let source = temp.0.join("take.wav");
        fs::write(&source, b"identity kept").unwrap();
        let first = collect_into_project(
            &project_file,
            std::slice::from_ref(&source),
            &MediaManifest::default(),
            || false,
        )
        .unwrap();
        let collected_path = project.join(&first.manifest.assets[0].path);
        fs::remove_file(&collected_path).unwrap();
        let second = collect_into_project(
            &project_file,
            &[first.manifest.assets[0].path.clone()],
            &first.manifest,
            || false,
        )
        .unwrap();
        assert_eq!(second.manifest, first.manifest);
        assert_eq!(second.copied_files, 0);
        assert_eq!(second.rewritten_sources.len(), 1);
    }

    #[test]
    fn manifest_update_preserves_valid_existing_manifest_and_round_trips() {
        let temp = TempDir::new();
        let project = temp.0.join("Song");
        fs::create_dir(&project).unwrap();
        let project_file = project.join("Song.rusty");
        fs::write(&project_file, b"project").unwrap();
        let original = MediaManifest::default();
        write_manifest_atomic(&project_file, &original).unwrap();
        let loaded = read_manifest(&project_file).unwrap();
        assert_eq!(loaded, original);
        assert_eq!(fs::read(&project_file).unwrap(), b"project");
    }
}
