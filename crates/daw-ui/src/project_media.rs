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

use daw_core::{ClipKind, Project, drum_rack::SampleRef, preview::Sha256};
use serde_json::Value;

const MANIFEST_VERSION: u32 = 1;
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
    /// SHA-256 over size + first and last 1 MiB. Used only for discovery.
    pub(crate) quick_sha256: String,
    /// SHA-256 over every source byte. Required before relink/publication.
    pub(crate) sha256: String,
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
    pub(crate) quick_sha256: String,
    pub(crate) sha256: String,
}

#[derive(Debug)]
pub(crate) struct CollectionResult {
    pub(crate) manifest: MediaManifest,
    /// Original source path to the saved project-relative media path.
    pub(crate) rewritten_sources: HashMap<PathBuf, PathBuf>,
    pub(crate) copied_files: usize,
    pub(crate) copied_bytes: u64,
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
        if let Some(frozen) = &track.frozen {
            paths.push(frozen.path.clone());
        }
        if let Some(instrument) = &track.instrument {
            if let Some(rack) = &instrument.drum_rack {
                for pad in &rack.pads {
                    if let Some(SampleRef::File { path }) = &pad.sample {
                        paths.push(path.clone());
                    }
                }
            }
            if let Some(sample) = instrument
                .sampler
                .as_ref()
                .and_then(|state| state.sample.as_ref())
                && let SampleRef::File { path } = sample
            {
                paths.push(path.clone());
            }
            if let Some(sfz) = instrument
                .multisampler
                .as_ref()
                .and_then(|state| state.sfz.as_ref())
                && let SampleRef::File { path } = sfz
            {
                paths.push(path.clone());
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// Resolve every project-relative media path against the project directory,
/// rejecting traversal and symlink escapes before any decoder sees it.
pub(crate) fn resolve_project_references(
    project: &mut Project,
    project_file: &Path,
) -> Result<(), String> {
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
        if let Some(frozen) = &mut track.frozen {
            visit(&mut frozen.path)?;
        }
        if let Some(instrument) = &mut track.instrument {
            if let Some(rack) = &mut instrument.drum_rack {
                for pad in &mut rack.pads {
                    if let Some(SampleRef::File { path }) = &mut pad.sample {
                        visit(path)?;
                    }
                }
            }
            if let Some(SampleRef::File { path }) = instrument
                .sampler
                .as_mut()
                .and_then(|state| state.sample.as_mut())
            {
                visit(path)?;
            }
            if let Some(SampleRef::File { path }) = instrument
                .multisampler
                .as_mut()
                .and_then(|state| state.sfz.as_mut())
            {
                visit(path)?;
            }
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
                "path" | "size_bytes" | "quick_sha256" | "sha256"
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
        let quick_sha256 = fields
            .get("quick_sha256")
            .and_then(Value::as_str)
            .filter(|value| is_sha256(value))
            .ok_or_else(|| {
                format!(
                    "Invalid Rusty media manifest {}: invalid quick hash",
                    path.display()
                )
            })?;
        let sha256 = fields
            .get("sha256")
            .and_then(Value::as_str)
            .filter(|value| is_sha256(value))
            .ok_or_else(|| {
                format!(
                    "Invalid Rusty media manifest {}: invalid checksum",
                    path.display()
                )
            })?;
        assets.push(MediaAsset {
            path: PathBuf::from(path_value),
            size_bytes,
            quick_sha256: quick_sha256.to_owned(),
            sha256: sha256.to_owned(),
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
                "quick_sha256": asset.quick_sha256,
                "sha256": asset.sha256,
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

/// Refresh hashes for every available reference while keeping prior records
/// for currently missing files so a later relink can still verify them.
pub(crate) fn manifest_for_project(
    project_file: &Path,
    sources: &[PathBuf],
    previous: &MediaManifest,
) -> Result<(MediaManifest, HashMap<PathBuf, PathBuf>), String> {
    let project_file = absolute_path(project_file)?;
    let project_dir = project_file
        .parent()
        .ok_or_else(|| "Project path has no parent directory".to_owned())?;
    let mut manifest = previous.clone();
    let mut rewrites = HashMap::new();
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
            }) && !asset.path.is_absolute()
            {
                rewrites.insert(absolute, asset.path.clone());
            }
            continue;
        }
        match fingerprint(&absolute) {
            Ok(source_fingerprint) => {
                let local = relative_if_inside(project_dir, &absolute)?;
                let collected = previous
                    .assets
                    .iter()
                    .find(|asset| {
                        asset.sha256 == source_fingerprint.sha256
                            && asset.size_bytes == source_fingerprint.size_bytes
                            && !asset.path.is_absolute()
                    })
                    .filter(|asset| {
                        resolve_project_path(project_dir, &asset.path)
                            .ok()
                            .and_then(|path| fingerprint(&path).ok())
                            .is_some_and(|actual| actual.sha256 == source_fingerprint.sha256)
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
                    quick_sha256: source_fingerprint.quick_sha256,
                    sha256: source_fingerprint.sha256,
                });
            }
            Err(error) => return Err(error),
        }
    }
    manifest.assets.sort_by(|a, b| a.path.cmp(&b.path));
    manifest.assets.dedup_by(|a, b| a.path == b.path);
    Ok((manifest, rewrites))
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
    let mut quick = Sha256::new();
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
    let mut full = Sha256::new();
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
        quick_sha256: hex(&quick.finish()),
        sha256: hex(&full.finish()),
    })
}

/// Copy every referenced asset into `media/`, deduplicate by full SHA-256,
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
            && actual.quick_sha256 == entry.quick_sha256
            && actual.sha256 == entry.sha256
        {
            by_digest.insert(entry.sha256.clone(), entry.path.clone());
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
        let source_fingerprint = fingerprint(&source)?;
        let local = relative_if_inside(project_dir, &source)?;
        let target_relative = if let Some(local) = local {
            local
        } else if let Some(existing) = by_digest.get(&source_fingerprint.sha256) {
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
        by_digest.insert(source_fingerprint.sha256.clone(), target_relative.clone());
        result
            .rewritten_sources
            .insert(source.clone(), target_relative.clone());
        result.manifest.assets.push(MediaAsset {
            path: target_relative,
            size_bytes: source_fingerprint.size_bytes,
            quick_sha256: source_fingerprint.quick_sha256,
            sha256: source_fingerprint.sha256,
        });
    }

    result.manifest.assets.sort_by(|a, b| a.path.cmp(&b.path));
    result.manifest.assets.dedup_by(|a, b| a.sha256 == b.sha256);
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
                && actual.quick_sha256 == expected.quick_sha256
                && actual.sha256 == expected.sha256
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
        if !entry.file_type().is_ok_and(|kind| kind.is_file())
            || entry
                .metadata()
                .map_or(true, |metadata| metadata.len() != expected.size_bytes)
        {
            continue;
        }
        if let Ok(actual) = fingerprint(&path)
            && actual.sha256 == expected.sha256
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

fn sync_directory(path: &Path) -> Result<(), String> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| format!("Sync directory {}: {error}", path.display()))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[usize::from(byte >> 4)] as char);
        output.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    output
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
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
        assert_ne!(original.quick_sha256, first_changed.quick_sha256);
        bytes[0] ^= 1;
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, &bytes).unwrap();
        let last_changed = fingerprint(&path).unwrap();
        assert_ne!(original.quick_sha256, last_changed.quick_sha256);
        assert_ne!(original.sha256, last_changed.sha256);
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
    fn collection_deduplicates_content_and_keeps_external_sources_intact() {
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
            fingerprint(&copied).unwrap().sha256,
            result.manifest.assets[0].sha256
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
                &[source.clone()],
                &MediaManifest::default(),
                || true
            )
            .is_err()
        );
        assert_eq!(fs::read(&project_file).unwrap(), b"old project");
        let media = project.join("media");
        assert!(fs::read_dir(&media).unwrap().next().is_none());
        assert!(
            collect_into_project(
                &project_file,
                &[temp.0.join("missing.wav")],
                &MediaManifest::default(),
                || false
            )
            .is_err()
        );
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
            quick_sha256: fingerprint.quick_sha256,
            sha256: fingerprint.sha256,
        };
        assert_eq!(
            find_matches(&root, &expected, || false).unwrap(),
            vec![candidate]
        );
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
