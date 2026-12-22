// SPDX-License-Identifier: GPL-3.0-or-later
//! Render deterministic Ogg Vorbis previews for factory sounds.
//!
//!     cargo run -p daw-engine --bin render-previews -- --set fixtures
//!     cargo run -p daw-engine --bin render-previews -- --set native
//!     cargo run -p daw-engine --bin render-previews -- --set factory --pack ganjo
//!     cargo run -p daw-engine --bin render-previews -- --set accepted --yes
//!     cargo run -p daw-engine --bin render-previews -- --set fixtures --check
//!
//! Output goes to `<content root>/previews/` with `manifest.json`. Nothing
//! is committed to Git; the installer or content packaging step can ship it.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use daw_core::content::{ContentLibrary, content_root};
use daw_core::preview::{
    PREVIEW_DIR, PreviewItem, PreviewManifest, instrument_id, kit_id, sha256_hex,
};
use daw_engine::preview_render::{
    ExcludedPreview, PreviewCandidate, accepted_scope_candidates_report, content_candidates_report,
    encode_ogg, fixture_candidates, native_candidates, render_candidate, verify_preview_audio,
    write_preview_file,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selection {
    Fixtures,
    Native,
    Factory,
    Accepted,
    All,
}

struct Args {
    root: PathBuf,
    selection: Selection,
    pack: Option<String>,
    limit: Option<usize>,
    force: bool,
    dry_run: bool,
    check: bool,
    yes: bool,
}

fn main() {
    let args = parse_args();
    let library = ContentLibrary::load(&args.root);
    if !args.dry_run
        && let Err(error) = recover_preview_transaction(&args.root, &library)
    {
        eprintln!("FAILED recovering preview transaction: {error}");
        std::process::exit(1);
    }
    if args.selection != Selection::Native && !library.errors.is_empty() {
        for (path, error) in &library.errors {
            eprintln!("Invalid content pack {}: {error}", path.display());
        }
        std::process::exit(1);
    }
    if library.packs.is_empty() && args.selection != Selection::Native {
        eprintln!(
            "No factory packs in {}; install content first (tools/content/rusty_content.py).",
            args.root.display()
        );
        std::process::exit(2);
    }
    let (mut candidates, missing, mut excluded) = select_candidates(&args, &library);
    // The exact-package contract for --set accepted is globally accepted
    // instruments/kits plus only the stale exclusions selected for this
    // operation (after --pack navigation). Out-of-navigation exclusions must
    // be refused/flagged rather than silently retained as package members.
    let globally_accepted: BTreeSet<String> = candidates
        .iter()
        .map(|candidate| candidate.item.id.clone())
        .collect();
    if let Some(pack) = &args.pack {
        candidates.retain(|candidate| candidate.item.pack == *pack);
        excluded.retain(|item| item.pack == *pack);
    }
    let exact_allowed: Option<BTreeSet<String>> =
        (args.selection == Selection::Accepted).then(|| {
            globally_accepted
                .into_iter()
                .chain(excluded.iter().map(|item| item.id.clone()))
                .collect()
        });
    candidates.sort_by(|a, b| a.item.id.cmp(&b.item.id));
    if let Some(limit) = args.limit {
        candidates.truncate(limit);
    }
    for item in &excluded {
        eprintln!("EXCLUDED {} ({})", item.id, item.reason);
    }
    if !excluded.is_empty() {
        eprintln!(
            "{} unaccepted or uncatalogued instrument(s) excluded; no audio generated for them",
            excluded.len()
        );
    }
    for id in &missing {
        eprintln!("MISSING fixture {id}");
    }
    if !args.check
        && !args.dry_run
        && matches!(
            args.selection,
            Selection::Factory | Selection::Accepted | Selection::All
        )
        && !args.yes
        && args.pack.is_none()
        && args.limit.is_none()
    {
        eprintln!(
            "Refusing a full catalog render without --pack or --limit. \
             Add --yes only after checking the storage estimate."
        );
        std::process::exit(2);
    }
    if args.check {
        check(
            &args,
            &library,
            &candidates,
            &excluded,
            exact_allowed.as_ref(),
        );
        if !missing.is_empty() {
            std::process::exit(1);
        }
        return;
    }
    if args.dry_run {
        for candidate in &candidates {
            println!("{} {}", candidate.item.id, candidate.item.role.label());
        }
        println!("{} candidate(s); nothing written", candidates.len());
        if !missing.is_empty() {
            std::process::exit(1);
        }
        return;
    }
    if candidates.is_empty() && excluded.is_empty() {
        eprintln!("No candidates selected.");
        std::process::exit(if missing.is_empty() { 0 } else { 1 });
    }
    render(
        &args,
        &library,
        &candidates,
        &excluded,
        &missing,
        exact_allowed.as_ref(),
    );
}

fn parse_args() -> Args {
    let mut root = content_root().unwrap_or_else(|| PathBuf::from("."));
    let mut selection = Selection::Fixtures;
    let mut pack = None;
    let mut limit = None;
    let mut force = false;
    let mut dry_run = false;
    let mut check = false;
    let mut yes = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => {
                if let Some(path) = args.next() {
                    root = PathBuf::from(path);
                } else {
                    usage("--root needs a path");
                }
            }
            "--set" => {
                let Some(value) = args.next() else {
                    usage("--set needs a value")
                };
                selection = match value.as_str() {
                    "fixtures" => Selection::Fixtures,
                    "native" => Selection::Native,
                    "factory" => Selection::Factory,
                    "accepted" => Selection::Accepted,
                    "all" => Selection::All,
                    other => usage(&format!("unknown set {other}")),
                };
            }
            "--pack" => pack = args.next(),
            "--limit" => {
                let Some(value) = args.next() else {
                    usage("--limit needs a number")
                };
                limit = Some(
                    value
                        .parse()
                        .unwrap_or_else(|_| usage("--limit must be a number")),
                );
            }
            "--force" => force = true,
            "--dry-run" => dry_run = true,
            "--check" => check = true,
            "--yes" => yes = true,
            "--help" | "-h" => {
                usage("");
            }
            other => usage(&format!("unknown argument {other}")),
        }
    }
    Args {
        root,
        selection,
        pack,
        limit,
        force,
        dry_run,
        check,
        yes,
    }
}

fn usage(message: &str) -> ! {
    if !message.is_empty() {
        eprintln!("{message}");
    }
    eprintln!(
        "usage: render-previews [--root DIR] [--set fixtures|native|factory|accepted|all] \
         [--pack ID] [--limit N] [--force] [--dry-run] [--check] [--yes]"
    );
    std::process::exit(2);
}

fn select_candidates(
    args: &Args,
    library: &ContentLibrary,
) -> (Vec<PreviewCandidate>, Vec<String>, Vec<ExcludedPreview>) {
    match args.selection {
        Selection::Fixtures => {
            let (candidates, missing) = fixture_candidates(library);
            (candidates, missing, Vec::new())
        }
        Selection::Native => (native_candidates(), Vec::new(), Vec::new()),
        Selection::Factory => {
            let (candidates, excluded) = content_candidates_report(library);
            (candidates, Vec::new(), excluded)
        }
        Selection::Accepted => {
            let (candidates, excluded) = accepted_scope_candidates_report(library);
            (candidates, Vec::new(), excluded)
        }
        Selection::All => {
            let (mut candidates, excluded) = content_candidates_report(library);
            candidates.extend(native_candidates());
            (candidates, Vec::new(), excluded)
        }
    }
}

fn existing_manifest(root: &Path) -> Result<PreviewManifest, String> {
    let path = daw_core::preview::manifest_path(root);
    match PreviewManifest::load(root) {
        Ok(manifest) => Ok(manifest),
        Err(error) => match std::fs::symlink_metadata(&path) {
            Ok(_) => Err(error),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(PreviewManifest::default()),
            Err(err) => Err(format!("{error}; manifest metadata: {err}")),
        },
    }
}

/// Exact accepted operations must validate the unsanitized manifest: a
/// malformed/duplicate record must never be silently dropped before exact
/// inventory and cleanup checks.
fn load_exact_manifest_raw(root: &Path) -> Result<Option<PreviewManifest>, String> {
    let path = daw_core::preview::manifest_path(root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Read {}: {error}", path.display())),
    };
    let manifest: PreviewManifest = serde_json::from_str(&text)
        .map_err(|error| format!("Parse {}: {error}", path.display()))?;
    let mut seen = BTreeSet::new();
    for (index, item) in manifest.items.iter().enumerate() {
        if item.id.is_empty() {
            return Err(format!(
                "malformed manifest item #{}: missing id",
                index + 1
            ));
        }
        if !daw_core::preview::safe_relative(&item.path) {
            return Err(format!(
                "malformed manifest item #{} ({}): unsafe path {:?}",
                index + 1,
                item.id,
                item.path
            ));
        }
        if item.fingerprint.len() < 8 {
            return Err(format!(
                "malformed manifest item #{} ({}): fingerprint too short",
                index + 1,
                item.id
            ));
        }
        if !seen.insert(item.id.clone()) {
            return Err(format!(
                "malformed manifest item #{} ({}): duplicate id",
                index + 1,
                item.id
            ));
        }
    }
    Ok(Some(manifest))
}

fn queue_previous(previous: &mut BTreeMap<String, Vec<PreviewItem>>, item: PreviewItem) {
    previous.entry(item.path.clone()).or_default().push(item);
}

fn manifest_for_check(
    root: &Path,
    exact_allowed: Option<&BTreeSet<String>>,
) -> Result<PreviewManifest, String> {
    if exact_allowed.is_some() {
        Ok(load_exact_manifest_raw(root)?.unwrap_or_default())
    } else {
        existing_manifest(root)
    }
}

/// Inventory regular/symlinked `.ogg` files under `previews/` for exact
/// physical-integrity checks. Symlinked directories or unexpected entries are
/// reported as errors rather than followed; private transaction directories
/// are ignored (recovery removes or commits them before rendering/checking).
fn preview_ogg_files(root: &Path) -> Result<BTreeSet<String>, String> {
    let previews = root.join(PREVIEW_DIR);
    let mut out = BTreeSet::new();
    match std::fs::symlink_metadata(&previews) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!(
                    "{} is not a real preview directory",
                    previews.display()
                ));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(format!("preview directory metadata: {error}")),
    }
    let mut stack = vec![(previews, String::from(PREVIEW_DIR))];
    while let Some((dir, prefix)) = stack.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|error| format!("read {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("read dir entry: {error}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}/{name}");
            let meta = std::fs::symlink_metadata(entry.path())
                .map_err(|error| format!("inspect {relative}: {error}"))?;
            if meta.file_type().is_symlink() {
                if name.to_ascii_lowercase().ends_with(".ogg") {
                    out.insert(relative);
                } else {
                    return Err(format!("unexpected symlink in previews: {relative}"));
                }
            } else if meta.is_dir() {
                if name.starts_with(PREVIEW_TXN_DIR_PREFIX) {
                    continue;
                }
                stack.push((entry.path(), relative));
            } else if meta.is_file() && name.to_ascii_lowercase().ends_with(".ogg") {
                out.insert(relative);
            }
        }
    }
    Ok(out)
}

fn check_physical_inventory(
    root: &Path,
    manifest: &PreviewManifest,
) -> Result<Vec<String>, String> {
    let physical = preview_ogg_files(root)?;
    let mut referenced = BTreeSet::new();
    for item in &manifest.items {
        if let Some(normalized) = normalized_preview_relative(&item.path) {
            referenced.insert(normalized);
        } else {
            referenced.insert(item.path.clone());
        }
    }
    Ok(physical
        .into_iter()
        .filter(|path| !referenced.contains(path))
        .collect())
}

/// Validate the actual output destination and every existing parent/temp
/// component before any renderer mutation. External files stay byte-identical
/// when a symlinked preview directory or pack subdirectory is refused.
fn validate_preview_destination(
    root: &Path,
    candidates: &[PreviewCandidate],
) -> Result<(), String> {
    if std::fs::symlink_metadata(root).is_err() {
        std::fs::create_dir_all(root)
            .map_err(|error| format!("create content root {}: {error}", root.display()))?;
    }
    let root_meta = std::fs::symlink_metadata(root)
        .map_err(|error| format!("content root {}: {error}", root.display()))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(format!(
            "content root {} is not a real directory",
            root.display()
        ));
    }
    let root_canonical = root
        .canonicalize()
        .map_err(|error| format!("content root: {error}"))?;
    let previews = root.join(PREVIEW_DIR);
    match std::fs::symlink_metadata(&previews) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!(
                    "{} is not a real preview directory",
                    previews.display()
                ));
            }
            let canonical = previews
                .canonicalize()
                .map_err(|error| format!("preview directory: {error}"))?;
            if !canonical.starts_with(&root_canonical) {
                return Err(format!(
                    "preview directory {} escapes the content root",
                    previews.display()
                ));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("preview directory metadata: {error}")),
    }
    let manifest_path = daw_core::preview::manifest_path(root);
    match std::fs::symlink_metadata(&manifest_path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(format!("{} is not a regular file", manifest_path.display()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("inspect {}: {error}", manifest_path.display())),
    }
    // The legacy fixed temporary path is never reused (manifests now save
    // through a fresh exclusively created temp file). Refuse any existing
    // regular/symlink entry there rather than leaving ambiguous stale state.
    let legacy_manifest_temp = manifest_path.with_extension("json.tmp");
    match std::fs::symlink_metadata(&legacy_manifest_temp) {
        Ok(_) => {
            return Err(format!(
                "{} is an existing temporary file; remove it manually",
                legacy_manifest_temp.display()
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "inspect {}: {error}",
                legacy_manifest_temp.display()
            ));
        }
    }
    for candidate in candidates {
        let fingerprint = candidate.fingerprint();
        let relative = candidate.preview_path(&fingerprint);
        let Some(normalized) = normalized_preview_relative(&relative) else {
            return Err(format!(
                "unsafe generated output path {relative} for {}",
                candidate.item.id
            ));
        };
        if normalized != relative {
            return Err(format!(
                "non-normal generated output path {relative} for {}",
                candidate.item.id
            ));
        }
        let components: Vec<_> = Path::new(&normalized).components().collect();
        let mut current = root.to_path_buf();
        for (index, component) in components.iter().enumerate() {
            let Component::Normal(part) = component else {
                return Err(format!("unsafe output component in {normalized}"));
            };
            current.push(part);
            let is_file_target = index + 1 == components.len();
            match std::fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if is_file_target {
                        if meta.file_type().is_symlink() || !meta.is_file() {
                            return Err(format!(
                                "output target {} is not a regular file",
                                current.display()
                            ));
                        }
                    } else if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(format!(
                            "output directory {} is not a real directory",
                            current.display()
                        ));
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => break,
                Err(error) => {
                    return Err(format!("inspect output {}: {error}", current.display()));
                }
            }
        }
    }
    Ok(())
}

fn previews_canonical(root: &Path) -> Result<Option<PathBuf>, String> {
    let previews = root.join(PREVIEW_DIR);
    match std::fs::symlink_metadata(&previews) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!(
                    "{} is not a real preview directory",
                    previews.display()
                ));
            }
            let root_canonical = root
                .canonicalize()
                .map_err(|error| format!("content root: {error}"))?;
            let canonical = previews
                .canonicalize()
                .map_err(|error| format!("preview directory: {error}"))?;
            if !canonical.starts_with(&root_canonical) {
                return Err(format!(
                    "preview directory {} escapes the content root",
                    previews.display()
                ));
            }
            Ok(Some(canonical))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("preview directory metadata: {error}")),
    }
}

/// Validate every path component of a preview member and, when present,
/// require a regular non-symlink file resolving inside the real previews
/// directory. Returns the physical `(device, inode)` identity for uniqueness.
fn validate_contained_preview_member(
    root: &Path,
    previews_canonical: &Path,
    relative: &str,
    require_file: bool,
) -> Result<Option<(u64, u64)>, String> {
    let Some(normalized) = normalized_preview_relative(relative) else {
        return Err(format!("unsafe preview member path {relative:?}"));
    };
    if normalized != relative {
        return Err(format!("non-normal preview member path {relative:?}"));
    }
    let components: Vec<_> = Path::new(relative).components().collect();
    let mut current = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(part) = component else {
            return Err(format!("unsafe preview member path {relative:?}"));
        };
        current.push(part);
        let is_file_target = index + 1 == components.len();
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_file_target {
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(format!(
                            "preview member {} is not a regular file",
                            current.display()
                        ));
                    }
                    let canonical = current.canonicalize().map_err(|error| {
                        format!("preview member {}: {error}", current.display())
                    })?;
                    if !canonical.starts_with(previews_canonical) {
                        return Err(format!(
                            "preview member {} resolves outside the preview directory",
                            current.display()
                        ));
                    }
                    return Ok(Some((meta.dev(), meta.ino())));
                } else if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(format!(
                        "preview directory {} is not a real directory",
                        current.display()
                    ));
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if require_file {
                    return Err(format!("missing preview file {}", current.display()));
                }
                return Ok(None);
            }
            Err(error) => {
                return Err(format!(
                    "inspect preview member {}: {error}",
                    current.display()
                ));
            }
        }
    }
    Err(format!(
        "preview member path has no file component: {relative}"
    ))
}

/// Exact-package validation: paths must match independently known record
/// identity and generated path metadata, be unique, regular, contained, and
/// (for `--check` / retained members) decode as valid audio.
fn check_exact_manifest_files(
    root: &Path,
    manifest: &PreviewManifest,
    allowed: Option<&BTreeSet<String>>,
    require_all_files: bool,
    verify_audio: bool,
    skip_audio_ids: &BTreeSet<String>,
    library: &ContentLibrary,
) -> Result<(), String> {
    let selected: Vec<&PreviewItem> = manifest
        .items
        .iter()
        .filter(|item| allowed.is_none_or(|allowed| allowed.contains(&item.id)))
        .collect();
    if selected.is_empty() {
        return Ok(());
    }
    let previews_canonical = previews_canonical(root)?.ok_or_else(|| {
        format!(
            "missing preview directory {}",
            root.join(PREVIEW_DIR).display()
        )
    })?;
    let mut seen_paths = BTreeMap::<String, String>::new();
    let mut seen_physical = BTreeMap::<(u64, u64), String>::new();
    for item in selected {
        let expected = validated_generated_path(item, library).ok_or_else(|| {
            format!(
                "manifest item {} does not match an installed pack/kind/source identity",
                item.id
            )
        })?;
        let normalized = normalized_preview_relative(&item.path).ok_or_else(|| {
            format!(
                "manifest item {} has unsafe preview path {:?}",
                item.id, item.path
            )
        })?;
        if item.path != expected || normalized != expected {
            return Err(format!(
                "manifest item {} path {} does not match expected generated preview {}",
                item.id, item.path, expected
            ));
        }
        if let Some(previous) = seen_paths.insert(expected.clone(), item.id.clone()) {
            return Err(format!(
                "manifest items {} and {} reference the same preview path {}",
                previous, item.id, expected
            ));
        }
        let physical = validate_contained_preview_member(
            root,
            &previews_canonical,
            &item.path,
            require_all_files,
        )
        .map_err(|error| format!("manifest item {}: {error}", item.id))?;
        let Some(key) = physical else {
            continue;
        };
        if let Some(previous) = seen_physical.insert(key, item.id.clone()) {
            return Err(format!(
                "manifest items {} and {} share one physical preview file",
                previous, item.id
            ));
        }
        if item.silent {
            return Err(format!("manifest item {} is marked silent", item.id));
        }
        if verify_audio && !skip_audio_ids.contains(&item.id) {
            let path = root.join(&item.path);
            verify_preview_audio(&path).map_err(|error| {
                format!(
                    "manifest item {} preview audio is invalid: {error}",
                    item.id
                )
            })?;
        }
    }
    Ok(())
}

fn check(
    args: &Args,
    library: &ContentLibrary,
    candidates: &[PreviewCandidate],
    excluded: &[ExcludedPreview],
    exact_allowed: Option<&BTreeSet<String>>,
) {
    let manifest = match manifest_for_check(&args.root, exact_allowed) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("FAILED reading preview manifest: {error}");
            std::process::exit(1);
        }
    };
    let mut ok = 0;
    let mut stale = 0;
    let mut missing_files = 0;
    let mut invalid_audio = 0;
    let mut unexpected = 0;
    let previews = if exact_allowed.is_some() {
        match previews_canonical(&args.root) {
            Ok(paths) => paths,
            Err(error) => {
                eprintln!("FAILED exact preview package: {error}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let candidate_ids: BTreeSet<String> = candidates
        .iter()
        .map(|candidate| candidate.item.id.clone())
        .collect();
    for candidate in candidates {
        let fingerprint = candidate.fingerprint();
        let Some(item) = manifest.item(&candidate.item.id) else {
            println!("STALE {} (not in manifest)", candidate.item.id);
            stale += 1;
            continue;
        };
        if item.fingerprint != fingerprint {
            println!("STALE {} (inputs changed)", candidate.item.id);
            stale += 1;
            continue;
        }
        if exact_allowed.is_some() {
            let expected = candidate.preview_path(&fingerprint);
            let normalized_expected = normalized_preview_relative(&expected);
            if item.path != expected
                || normalized_preview_relative(&item.path) != normalized_expected
            {
                println!(
                    "STALE {} (path does not match generated preview)",
                    candidate.item.id
                );
                stale += 1;
                continue;
            }
        }
        let Some(path) = manifest.item_path(&args.root, item) else {
            println!("STALE {} (unsafe manifest path)", candidate.item.id);
            stale += 1;
            continue;
        };
        if !path.is_file() {
            println!("MISSING {} ({})", candidate.item.id, path.display());
            missing_files += 1;
            continue;
        }
        if let Some(previews) = &previews
            && let Err(error) =
                validate_contained_preview_member(&args.root, previews, &item.path, true)
        {
            println!("INVALID {} ({error})", candidate.item.id);
            invalid_audio += 1;
            continue;
        }
        let audio = if item.silent {
            Err("manifest marks preview silent".into())
        } else {
            verify_preview_audio(&path)
        };
        if let Err(error) = audio {
            println!("INVALID {} ({error})", candidate.item.id);
            invalid_audio += 1;
            continue;
        }
        ok += 1;
    }
    for item in excluded {
        if manifest.item(&item.id).is_some() {
            println!("STALE {} (excluded: {})", item.id, item.reason);
            stale += 1;
        }
    }
    if let Some(allowed) = exact_allowed {
        for item in &manifest.items {
            if !allowed.contains(&item.id) {
                println!("UNEXPECTED {} (outside --set accepted package)", item.id);
                unexpected += 1;
            }
        }
        if let Err(error) = check_exact_manifest_files(
            &args.root,
            &manifest,
            Some(allowed),
            true,
            true,
            &candidate_ids,
            library,
        ) {
            println!("INVALID PACKAGE ({error})");
            unexpected += 1;
        }
        match check_physical_inventory(&args.root, &manifest) {
            Ok(extra) => {
                for path in extra {
                    println!("UNEXPECTED FILE {path} (not referenced by manifest)");
                    unexpected += 1;
                }
            }
            Err(error) => {
                eprintln!("FAILED checking preview inventory: {error}");
                std::process::exit(1);
            }
        }
    }
    println!(
        "checked {}: {ok} ok, {stale} stale, {missing_files} missing file(s), {invalid_audio} invalid audio, {unexpected} unexpected; {} excluded instrument(s)",
        candidates.len(),
        excluded.len()
    );
    if stale > 0 || missing_files > 0 || invalid_audio > 0 || unexpected > 0 {
        std::process::exit(1);
    }
}

struct RenderCounts {
    rendered: usize,
    skipped: usize,
    failed: usize,
    cleanup_failed: usize,
    excluded: usize,
    missing: usize,
    wrote_bytes: u64,
}

fn print_render_summary(root: &Path, counts: &RenderCounts, failed_ids: &[String]) {
    let storage = folder_size(&root.join(PREVIEW_DIR));
    println!(
        "rendered {}, skipped {}, failed {}, cleanup failed {}, excluded {}, missing fixtures {}, wrote {} this run, previews folder {:.1} MB",
        counts.rendered,
        counts.skipped,
        counts.failed,
        counts.cleanup_failed,
        counts.excluded,
        counts.missing,
        format_bytes(counts.wrote_bytes),
        storage as f64 / 1.0e6
    );
    if !failed_ids.is_empty() {
        println!("failed ids: {}", failed_ids.join(", "));
    }
}

const PREVIEW_TXN_JOURNAL: &str = ".rusty-preview-transaction.json";
const PREVIEW_TXN_DIR_PREFIX: &str = ".rusty-preview-txn-";

#[derive(Debug, Serialize, Deserialize)]
struct PreviewTxnTarget {
    relative: String,
    backup_relative: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PreviewTxnJournal {
    version: u32,
    new_manifest_digest: Option<String>,
    staging_dir_relative: Option<String>,
    targets: Vec<PreviewTxnTarget>,
    pending_removals: Vec<PreviewItem>,
}

struct PreparedInstall {
    relative: String,
    target: PathBuf,
    staged: PathBuf,
    existed: bool,
}

fn journal_file(root: &Path) -> PathBuf {
    root.join(PREVIEW_TXN_JOURNAL)
}

fn validated_preview_relative(relative: &str) -> Option<PathBuf> {
    if !daw_core::preview::safe_relative(relative) {
        return None;
    }
    let mut path = PathBuf::new();
    let mut components = Path::new(relative).components();
    let Component::Normal(first) = components.next()? else {
        return None;
    };
    if first.to_str()? != PREVIEW_DIR {
        return None;
    }
    path.push(first);
    let mut count = 1;
    for component in components {
        let Component::Normal(part) = component else {
            return None;
        };
        path.push(part);
        count += 1;
    }
    (count >= 2).then_some(path)
}

fn validated_staging_relative(relative: &str) -> Option<PathBuf> {
    let path = validated_preview_relative(relative)?;
    let last = path.file_name()?.to_str()?;
    last.starts_with(PREVIEW_TXN_DIR_PREFIX).then_some(path)
}

fn validated_backup_relative(relative: &str) -> Option<PathBuf> {
    let path = validated_preview_relative(relative)?;
    let has_txn_dir = path.components().skip(1).any(|component| {
        matches!(component, Component::Normal(part) if part.to_string_lossy().starts_with(PREVIEW_TXN_DIR_PREFIX))
    });
    has_txn_dir.then_some(path)
}

fn write_transaction_journal(root: &Path, journal: &PreviewTxnJournal) -> Result<(), String> {
    let path = journal_file(root);
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(format!(
            "transaction journal {} already exists",
            path.display()
        ));
    }
    let json = serde_json::to_string_pretty(journal)
        .map_err(|error| format!("Serialise preview transaction: {error}"))?;
    let mut temporary = None;
    for sequence in 0..1024_u32 {
        let candidate = root.join(format!(
            "{PREVIEW_TXN_JOURNAL}.tmp-{}-{sequence}",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(json.as_bytes())
                    .map_err(|error| format!("Write {}: {error}", candidate.display()))?;
                file.sync_all()
                    .map_err(|error| format!("Sync {}: {error}", candidate.display()))?;
                temporary = Some(candidate);
                break;
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("Create {}: {error}", candidate.display()));
            }
        }
    }
    let temporary = temporary.ok_or_else(|| {
        format!(
            "could not create a temporary transaction journal in {}",
            root.display()
        )
    })?;
    match std::fs::rename(&temporary, &path) {
        Ok(()) => {
            if let Ok(directory) = std::fs::File::open(root) {
                let _ = directory.sync_all();
            }
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(format!("Replace {}: {error}", path.display()))
        }
    }
}

fn remove_staging_directory(root: &Path, journal: &PreviewTxnJournal) -> Result<(), String> {
    let Some(relative) = &journal.staging_dir_relative else {
        return Ok(());
    };
    let relative_path = validated_staging_relative(relative)
        .ok_or_else(|| format!("unsafe journal staging directory {relative:?}"))?;
    let path = root.join(&relative_path);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!(
                    "transaction staging {} is not a real directory",
                    path.display()
                ));
            }
            let previews = previews_canonical(root)?.ok_or_else(|| {
                format!(
                    "missing preview directory {}",
                    root.join(PREVIEW_DIR).display()
                )
            })?;
            let canonical = path
                .canonicalize()
                .map_err(|error| format!("staging directory {}: {error}", path.display()))?;
            if !canonical.starts_with(&previews) {
                return Err(format!(
                    "transaction staging {} escapes previews",
                    path.display()
                ));
            }
            std::fs::remove_dir_all(&path)
                .map_err(|error| format!("Remove {}: {error}", path.display()))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Inspect {}: {error}", path.display())),
    }
}

fn remove_transaction_artifacts(root: &Path, journal: &PreviewTxnJournal) -> Result<(), String> {
    remove_staging_directory(root, journal)?;
    let path = journal_file(root);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Remove {}: {error}", path.display())),
    }
}

fn rollback_transaction_targets(root: &Path, journal: &PreviewTxnJournal) -> Result<(), String> {
    for target in journal.targets.iter().rev() {
        let Some(relative) = normalized_preview_relative(&target.relative) else {
            return Err(format!("unsafe journal target {:?}", target.relative));
        };
        let destination = root.join(&relative);
        if let Some(backup_relative) = &target.backup_relative {
            let Some(backup_rel) = validated_backup_relative(backup_relative) else {
                return Err(format!("unsafe journal backup {:?}", backup_relative));
            };
            let backup = root.join(backup_rel);
            match std::fs::symlink_metadata(&backup) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                    return Err(format!(
                        "journal backup {} is not a regular file",
                        backup.display()
                    ));
                }
                Ok(_) => {
                    if let Ok(meta) = std::fs::symlink_metadata(&destination)
                        && meta.is_dir()
                        && !meta.file_type().is_symlink()
                    {
                        return Err(format!(
                            "cannot restore {} over a directory",
                            destination.display()
                        ));
                    }
                    std::fs::rename(&backup, &destination).map_err(|error| {
                        format!(
                            "Restore {} from {}: {error}",
                            destination.display(),
                            backup.display()
                        )
                    })?;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    if std::fs::symlink_metadata(&destination).is_ok() {
                        return Err(format!(
                            "journal backup {} is missing; cannot restore {}",
                            backup.display(),
                            destination.display()
                        ));
                    }
                }
                Err(error) => {
                    return Err(format!("Inspect {}: {error}", backup.display()));
                }
            }
        } else {
            match std::fs::symlink_metadata(&destination) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                    return Err(format!(
                        "rollback target {} is not a regular file",
                        destination.display()
                    ));
                }
                Ok(_) => {
                    std::fs::remove_file(&destination)
                        .map_err(|error| format!("Remove {}: {error}", destination.display()))?;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(format!("Inspect {}: {error}", destination.display())),
            }
        }
    }
    Ok(())
}

fn cleanup_orphan_transaction_dirs(root: &Path) -> Result<(), String> {
    let previews = root.join(PREVIEW_DIR);
    match std::fs::symlink_metadata(&previews) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {}
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("preview directory metadata: {error}")),
    }
    let mut stack = vec![previews];
    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)
            .map_err(|error| format!("read {}: {error}", directory.display()))?
        {
            let entry = entry.map_err(|error| format!("read dir entry: {error}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(entry.path())
                .map_err(|error| format!("inspect {}: {error}", entry.path().display()))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            if name.starts_with(PREVIEW_TXN_DIR_PREFIX) {
                std::fs::remove_dir_all(entry.path())
                    .map_err(|error| format!("Remove {}: {error}", entry.path().display()))?;
            } else {
                stack.push(entry.path());
            }
        }
    }
    Ok(())
}

fn finalize_committed_transaction(
    root: &Path,
    journal: &PreviewTxnJournal,
    library: &ContentLibrary,
) -> Result<(), String> {
    if !journal.pending_removals.is_empty() {
        let previews = previews_canonical(root)?.ok_or_else(|| {
            format!(
                "missing preview directory {}",
                root.join(PREVIEW_DIR).display()
            )
        })?;
        for item in &journal.pending_removals {
            let expected = validated_generated_path(item, library).ok_or_else(|| {
                format!(
                    "refusing cleanup of inconsistent preview record {}",
                    item.id
                )
            })?;
            let normalized = normalized_preview_relative(&item.path).ok_or_else(|| {
                format!("refusing cleanup of unsafe preview path {:?}", item.path)
            })?;
            if expected != normalized {
                return Err(format!(
                    "refusing cleanup of {}: path {} does not match generated preview {}",
                    item.id, item.path, expected
                ));
            }
            let target = root.join(&normalized);
            match std::fs::symlink_metadata(&target) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(format!(
                            "refusing cleanup of non-regular preview {}",
                            target.display()
                        ));
                    }
                    validate_contained_preview_member(root, &previews, &normalized, true)
                        .map_err(|error| format!("refusing cleanup of {}: {error}", item.id))?;
                    if let Err(error) = std::fs::remove_file(&target)
                        && error.kind() != ErrorKind::NotFound
                    {
                        return Err(format!("Remove {}: {error}", target.display()));
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(format!("Inspect {}: {error}", target.display())),
            }
        }
    }
    remove_staging_directory(root, journal)?;
    let path = journal_file(root);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Remove {}: {error}", path.display())),
    }
}

/// Recover a transaction left by an interrupted renderer, or clean orphan
/// staging directories when no journal was written. Returns true if a journal
/// was recovered.
fn recover_preview_transaction(root: &Path, library: &ContentLibrary) -> Result<bool, String> {
    let path = journal_file(root);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            cleanup_orphan_transaction_dirs(root)?;
            return Ok(false);
        }
        Err(error) => return Err(format!("Inspect {}: {error}", path.display())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!(
            "transaction journal {} is not a regular file",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("Read {}: {error}", path.display()))?;
    let journal: PreviewTxnJournal = serde_json::from_str(&text)
        .map_err(|error| format!("Parse {}: {error}", path.display()))?;
    if journal.version != 1 {
        return Err(format!(
            "unsupported preview transaction version {}",
            journal.version
        ));
    }
    let manifest_path = daw_core::preview::manifest_path(root);
    let actual_digest = match std::fs::read(&manifest_path) {
        Ok(bytes) => Some(sha256_hex(&bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(format!("Read {}: {error}", manifest_path.display())),
    };
    let committed = match (&journal.new_manifest_digest, &actual_digest) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, None) => true,
        _ => false,
    };
    if committed {
        finalize_committed_transaction(root, &journal, library)?;
    } else {
        rollback_transaction_targets(root, &journal)?;
        remove_transaction_artifacts(root, &journal)?;
    }
    cleanup_orphan_transaction_dirs(root)?;
    Ok(true)
}

/// The exact path a record's generated preview would occupy, verified from
/// its own kind/pack/name/fingerprint. Cleanup refuses anything else.
fn owned_generated_path(item: &PreviewItem) -> Option<String> {
    if item.fingerprint.len() != 64
        || !item
            .fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let expected =
        daw_core::preview::preview_rel_path(&item.kind, &item.pack, &item.name, &item.fingerprint);
    let normalized = normalized_preview_relative(&expected)?;
    (normalized == expected).then_some(normalized)
}

/// Independently bind a manifest record to an installed pack/kind/source (or
/// a built-in native preset/kit) before allowing destructive cleanup or
/// ownership claims.
fn validated_generated_path(item: &PreviewItem, library: &ContentLibrary) -> Option<String> {
    let generated = owned_generated_path(item)?;
    if item.pack.is_empty() {
        let native_match = native_candidates().into_iter().any(|candidate| {
            candidate.item.id == item.id
                && candidate.item.kind == item.kind
                && candidate.item.name == item.name
                && candidate.item.source == item.source
                && candidate.item.pack.is_empty()
        });
        return native_match.then_some(generated);
    }
    let pack = library
        .packs
        .iter()
        .find(|pack| pack.manifest.id == item.pack)?;
    match item.kind.as_str() {
        "instrument" => {
            let instrument = pack
                .manifest
                .instruments
                .iter()
                .find(|instrument| instrument.sfz == item.source)?;
            let expected_name = format!("{} · {}", pack.manifest.name, instrument.name);
            (instrument_id(&pack.manifest.id, &instrument.sfz) == item.id
                && item.name == expected_name)
                .then_some(generated)
        }
        "kit" => {
            let kit = pack
                .manifest
                .kits
                .iter()
                .find(|kit| kit.name == item.source)?;
            let expected_name = format!("{} · {}", pack.manifest.name, kit.name);
            (kit_id(&pack.manifest.id, &kit.name) == item.id && item.name == expected_name)
                .then_some(generated)
        }
        "one-shot" | "loop" => {
            let asset = pack.assets.iter().find(|asset| asset.id == item.id)?;
            (asset.path == item.source && asset.name == item.name && asset.kind == item.kind)
                .then_some(generated)
        }
        _ => None,
    }
}

fn plan_previous_preview(
    root: &Path,
    library: &ContentLibrary,
    relative: &str,
    old_items: &[PreviewItem],
    retained_normalized: &BTreeSet<String>,
    retained_canonical: &BTreeSet<PathBuf>,
) -> Result<CleanupIntent, String> {
    let Some(normalized) = normalized_preview_relative(relative) else {
        return Ok(CleanupIntent::Protected("not a generated preview Ogg path"));
    };
    if old_items.is_empty()
        || !old_items.iter().all(|item| {
            validated_generated_path(item, library).as_deref() == Some(normalized.as_str())
        })
    {
        return Ok(CleanupIntent::Protected(
            "path does not match independently validated record identity",
        ));
    }
    if retained_normalized.contains(&normalized) {
        return Ok(CleanupIntent::Protected("still referenced by the manifest"));
    }
    let root_canonical = root
        .canonicalize()
        .map_err(|error| format!("content root: {error}"))?;
    let preview_dir = root.join(PREVIEW_DIR);
    let preview_meta = std::fs::symlink_metadata(&preview_dir)
        .map_err(|error| format!("preview directory metadata: {error}"))?;
    if preview_meta.file_type().is_symlink() || !preview_meta.is_dir() {
        return Err(format!(
            "{} is not a real preview directory",
            preview_dir.display()
        ));
    }
    let preview_canonical = preview_dir
        .canonicalize()
        .map_err(|error| format!("preview directory: {error}"))?;
    if !preview_canonical.starts_with(&root_canonical) {
        return Err(format!(
            "preview directory {} escapes the content root",
            preview_dir.display()
        ));
    }
    let target = root.join(Path::new(&normalized));
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(CleanupIntent::Absent);
        }
        Err(error) => return Err(format!("metadata: {error}")),
    };
    if meta.file_type().is_symlink() {
        return Ok(CleanupIntent::Protected("refusing to delete a symlink"));
    }
    if !meta.is_file() {
        return Err("target is not a regular file".into());
    }
    let canonical_target = target
        .canonicalize()
        .map_err(|error| format!("target path: {error}"))?;
    if !canonical_target.starts_with(&preview_canonical) {
        return Err(format!(
            "target resolves outside the previews directory: {}",
            target.display()
        ));
    }
    if retained_canonical.contains(&canonical_target) {
        return Ok(CleanupIntent::Protected(
            "still referenced by retained preview",
        ));
    }
    Ok(CleanupIntent::Remove(target))
}

fn ensure_staging_dir(staging_dir: &mut Option<PathBuf>, parent: &Path) -> Result<PathBuf, String> {
    if let Some(dir) = staging_dir {
        return Ok(dir.clone());
    }
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Create {}: {error}", parent.display()))?;
    for sequence in 0..1024_u32 {
        let candidate = parent.join(format!(
            "{PREVIEW_TXN_DIR_PREFIX}{}-{sequence}",
            std::process::id()
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                *staging_dir = Some(candidate.clone());
                return Ok(candidate);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("Create {}: {error}", candidate.display()));
            }
        }
    }
    Err(format!(
        "could not allocate a preview transaction directory in {}",
        parent.display()
    ))
}

fn render_item_bytes(
    candidate: &PreviewCandidate,
    fingerprint: &str,
    relative: &str,
) -> Result<(PreviewItem, Vec<u8>), String> {
    let rendered = render_candidate(candidate, 48_000)?;
    let bytes = encode_ogg(&rendered.pcm, 48_000)?;
    let mut item = candidate.item.clone();
    item.path = relative.to_string();
    item.duration_s = rendered.duration_s;
    item.peak_dbfs = rendered.peak_dbfs;
    item.silent = false;
    item.fingerprint = fingerprint.to_string();
    item.pcm_sha256 = rendered.pcm_sha256;
    item.bytes = bytes.len() as u64;
    Ok((item, bytes))
}

fn relative_string(root: &Path, path: &Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside the content root", path.display()))?;
    Ok(relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/"))
}

fn render(
    args: &Args,
    library: &ContentLibrary,
    candidates: &[PreviewCandidate],
    excluded: &[ExcludedPreview],
    missing: &[String],
    exact_allowed: Option<&BTreeSet<String>>,
) {
    let mut manifest = match manifest_for_check(&args.root, exact_allowed) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("FAILED reading preview manifest: {error}");
            std::process::exit(1);
        }
    };
    if let Some(allowed) = exact_allowed
        && let Some(unexpected) = manifest
            .items
            .iter()
            .find(|item| !allowed.contains(&item.id))
    {
        eprintln!(
            "FAILED --set accepted requires an exact package destination: \
             unexpected manifest item {} (use a clean destination or remove unrelated previews)",
            unexpected.id
        );
        std::process::exit(1);
    }
    if let Err(error) = validate_preview_destination(&args.root, candidates) {
        eprintln!("FAILED unsafe preview destination: {error}");
        std::process::exit(1);
    }
    if let Some(allowed) = exact_allowed {
        if let Err(error) = check_exact_manifest_files(
            &args.root,
            &manifest,
            Some(allowed),
            false,
            false,
            &BTreeSet::new(),
            library,
        ) {
            eprintln!("FAILED --set accepted destination manifest is invalid: {error}");
            std::process::exit(1);
        }
        let mut expected: BTreeSet<String> = manifest
            .items
            .iter()
            .map(|item| {
                normalized_preview_relative(&item.path).unwrap_or_else(|| item.path.clone())
            })
            .collect();
        for candidate in candidates {
            let fingerprint = candidate.fingerprint();
            let relative = candidate.preview_path(&fingerprint);
            expected.insert(normalized_preview_relative(&relative).unwrap_or(relative));
        }
        match preview_ogg_files(&args.root) {
            Ok(files) => {
                for path in files {
                    if !expected.contains(&path) {
                        eprintln!(
                            "FAILED --set accepted found unexpected preview file {path} \
                             (not referenced by the manifest or selected candidates); \
                             use a clean destination or resolve it manually"
                        );
                        std::process::exit(1);
                    }
                }
            }
            Err(error) => {
                eprintln!("FAILED checking preview inventory: {error}");
                std::process::exit(1);
            }
        }
    }
    // Every pre-existing selected destination must belong to this candidate's
    // manifest record; never overwrite an orphan or another record's file.
    for candidate in candidates {
        let fingerprint = candidate.fingerprint();
        let relative = candidate.preview_path(&fingerprint);
        if !daw_core::preview::safe_relative(&relative) {
            continue;
        }
        let target = args.root.join(&relative);
        match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    eprintln!(
                        "FAILED {}: destination {} is not a regular file; refusing to overwrite it",
                        candidate.item.id,
                        target.display()
                    );
                    std::process::exit(1);
                }
                let owned = manifest.items.iter().any(|item| {
                    item.id == candidate.item.id
                        && item.path == relative
                        && validated_generated_path(item, library).as_deref()
                            == Some(relative.as_str())
                });
                if !owned {
                    eprintln!(
                        "FAILED {}: existing destination {} is not owned by this manifest record; refusing to overwrite it",
                        candidate.item.id,
                        target.display()
                    );
                    std::process::exit(1);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!(
                    "FAILED {}: inspect destination {}: {error}",
                    candidate.item.id,
                    target.display()
                );
                std::process::exit(1);
            }
        }
    }
    let manifest_existed =
        std::fs::symlink_metadata(daw_core::preview::manifest_path(&args.root)).is_ok();
    let mut items: BTreeMap<String, PreviewItem> = manifest
        .items
        .drain(..)
        .map(|item| (item.id.clone(), item))
        .collect();
    let mut counts = RenderCounts {
        rendered: 0,
        skipped: 0,
        failed: 0,
        cleanup_failed: 0,
        excluded: excluded.len(),
        missing: missing.len(),
        wrote_bytes: 0,
    };
    let mut failed_ids = Vec::new();
    let mut previous_paths: BTreeMap<String, Vec<PreviewItem>> = BTreeMap::new();
    let mut staging_dir: Option<PathBuf> = None;
    let mut prepared: Vec<PreparedInstall> = Vec::new();
    for item in excluded {
        if let Some(old) = items.remove(&item.id) {
            queue_previous(&mut previous_paths, old);
        }
    }
    for candidate in candidates {
        let fingerprint = candidate.fingerprint();
        let relative = candidate.preview_path(&fingerprint);
        let target = args.root.join(&relative);
        if !daw_core::preview::safe_relative(&relative) {
            eprintln!(
                "FAILED {}: unsafe output path {relative}",
                candidate.item.id
            );
            counts.failed += 1;
            failed_ids.push(candidate.item.id.clone());
            continue;
        }
        if !args.force
            && let Some(existing) = items.get(&candidate.item.id)
            && !existing.silent
            && existing.fingerprint == fingerprint
            && existing.path == relative
            && target.is_file()
            && std::fs::metadata(&target).map(|meta| meta.len()).ok() == Some(existing.bytes)
        {
            let audio_valid = exact_allowed.is_none() || verify_preview_audio(&target).is_ok();
            if audio_valid {
                counts.skipped += 1;
                continue;
            }
        }
        match render_item_bytes(candidate, &fingerprint, &relative) {
            Ok((item, bytes)) => {
                let Some(parent) = target.parent() else {
                    eprintln!(
                        "FAILED {}: output {} has no parent",
                        candidate.item.id,
                        target.display()
                    );
                    counts.failed += 1;
                    failed_ids.push(candidate.item.id.clone());
                    continue;
                };
                let directory = match ensure_staging_dir(&mut staging_dir, parent) {
                    Ok(directory) => directory,
                    Err(error) => {
                        eprintln!("FAILED staging preview output: {error}");
                        print_render_summary(&args.root, &counts, &failed_ids);
                        std::process::exit(1);
                    }
                };
                let staged = directory.join(format!("new-{}.ogg", prepared.len()));
                if let Err(error) = write_preview_file(&staged, &bytes) {
                    eprintln!("FAILED {}: {error}", candidate.item.id);
                    counts.failed += 1;
                    failed_ids.push(candidate.item.id.clone());
                    if let Some(old) = items.get(&candidate.item.id)
                        && (old.silent || old.fingerprint != fingerprint)
                    {
                        queue_previous(&mut previous_paths, old.clone());
                        items.remove(&candidate.item.id);
                    }
                    continue;
                }
                if let Some(old) = items.get(&candidate.item.id)
                    && old.path != item.path
                {
                    queue_previous(&mut previous_paths, old.clone());
                }
                let existed = target.exists();
                prepared.push(PreparedInstall {
                    relative: relative.clone(),
                    target,
                    staged,
                    existed,
                });
                counts.wrote_bytes += item.bytes;
                items.insert(item.id.clone(), item);
                counts.rendered += 1;
                println!("RENDERED {} -> {relative}", candidate.item.id);
            }
            Err(error) => {
                counts.failed += 1;
                failed_ids.push(candidate.item.id.clone());
                eprintln!("FAILED {}: {error}", candidate.item.id);
                if let Some(old) = items.get(&candidate.item.id)
                    && (old.silent || old.fingerprint != fingerprint)
                {
                    queue_previous(&mut previous_paths, old.clone());
                    items.remove(&candidate.item.id);
                }
            }
        }
    }
    if exact_allowed.is_some() && (counts.failed > 0 || !missing.is_empty()) {
        if let Some(directory) = staging_dir.take() {
            let _ = std::fs::remove_dir_all(directory);
        }
        print_render_summary(&args.root, &counts, &failed_ids);
        std::process::exit(1);
    }
    let mut retained_normalized = BTreeSet::new();
    let mut retained_canonical = BTreeSet::new();
    for item in items.values() {
        if let Some(normalized) = normalized_preview_relative(&item.path) {
            retained_normalized.insert(normalized);
        }
        if daw_core::preview::safe_relative(&item.path)
            && let Ok(canonical) = args.root.join(&item.path).canonicalize()
        {
            retained_canonical.insert(canonical);
        }
    }
    let mut cleanup_entries: Vec<(String, Vec<PreviewItem>, CleanupIntent)> = Vec::new();
    for (relative, old_items) in &previous_paths {
        match plan_previous_preview(
            &args.root,
            library,
            relative,
            old_items,
            &retained_normalized,
            &retained_canonical,
        ) {
            Ok(CleanupIntent::Remove(target)) => {
                cleanup_entries.push((
                    relative.clone(),
                    old_items.clone(),
                    CleanupIntent::Remove(target),
                ));
            }
            Ok(CleanupIntent::Protected(reason)) => {
                let protected_path = normalized_preview_relative(relative);
                let still_exists = protected_path
                    .as_ref()
                    .is_some_and(|_| std::fs::symlink_metadata(args.root.join(relative)).is_ok());
                let unreferenced_ogg = protected_path
                    .as_ref()
                    .is_some_and(|normalized| !retained_normalized.contains(normalized));
                if exact_allowed.is_some() && still_exists && unreferenced_ogg {
                    counts.cleanup_failed += 1;
                    eprintln!(
                        "FAILED cleanup {relative}: protected preview file would remain outside the exact package ({reason})"
                    );
                } else {
                    println!("SKIPPED cleanup {relative} ({reason})");
                }
            }
            Ok(CleanupIntent::Absent) => {}
            Err(error) => {
                counts.cleanup_failed += 1;
                eprintln!("FAILED cleanup {relative}: {error}");
            }
        }
    }
    if counts.cleanup_failed > 0 {
        if let Some(directory) = staging_dir.take() {
            let _ = std::fs::remove_dir_all(directory);
        }
        print_render_summary(&args.root, &counts, &failed_ids);
        std::process::exit(1);
    }
    let prospective_items: Vec<PreviewItem> = items.values().cloned().collect();
    let mut prospective = manifest.clone();
    prospective.items = prospective_items;
    let should_save = manifest_existed || !prospective.items.is_empty();
    let new_manifest_digest = if should_save {
        match prospective.serialized() {
            Ok(json) => Some(sha256_hex(json.as_bytes())),
            Err(error) => {
                eprintln!("FAILED serialising manifest: {error}");
                if let Some(directory) = staging_dir.take() {
                    let _ = std::fs::remove_dir_all(directory);
                }
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let pending_removals: Vec<PreviewItem> = cleanup_entries
        .iter()
        .flat_map(|(_, old_items, intent)| {
            matches!(intent, CleanupIntent::Remove(_))
                .then(|| old_items.clone())
                .into_iter()
                .flatten()
        })
        .collect();
    let mut journal = PreviewTxnJournal {
        version: 1,
        new_manifest_digest,
        staging_dir_relative: staging_dir
            .as_ref()
            .and_then(|directory| relative_string(&args.root, directory).ok()),
        targets: Vec::new(),
        pending_removals,
    };
    for (index, prepared) in prepared.iter().enumerate() {
        if let Some(parent) = prepared.target.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!(
                "FAILED creating output directory {}: {error}",
                parent.display()
            );
            if let Some(directory) = staging_dir.take() {
                let _ = std::fs::remove_dir_all(directory);
            }
            std::process::exit(1);
        }
        let backup_relative = if prepared.existed {
            let Some(directory) = staging_dir.as_ref() else {
                eprintln!("FAILED preparing backup without a staging directory");
                std::process::exit(1);
            };
            let backup = directory.join(format!("backup-{index}"));
            if let Err(error) = std::fs::hard_link(&prepared.target, &backup)
                .or_else(|_| std::fs::copy(&prepared.target, &backup).map(|_| ()))
            {
                eprintln!(
                    "FAILED preserving existing preview {}: {error}",
                    prepared.target.display()
                );
                if let Some(directory) = staging_dir.take() {
                    let _ = std::fs::remove_dir_all(directory);
                }
                std::process::exit(1);
            }
            match relative_string(&args.root, &backup) {
                Ok(relative) => Some(relative),
                Err(error) => {
                    eprintln!("FAILED preparing backup: {error}");
                    if let Some(directory) = staging_dir.take() {
                        let _ = std::fs::remove_dir_all(directory);
                    }
                    std::process::exit(1);
                }
            }
        } else {
            None
        };
        journal.targets.push(PreviewTxnTarget {
            relative: prepared.relative.clone(),
            backup_relative,
        });
    }
    let fail_before_install = |root: &Path, journal: &PreviewTxnJournal, message: String| -> ! {
        let rollback = rollback_transaction_targets(root, journal);
        let removed = remove_transaction_artifacts(root, journal);
        eprintln!("{message}");
        if let Err(error) = rollback {
            eprintln!("FAILED rollback: {error}");
        }
        if let Err(error) = removed {
            eprintln!("FAILED cleaning transaction artifacts: {error}");
        }
        std::process::exit(1);
    };
    if let Err(error) = write_transaction_journal(&args.root, &journal) {
        fail_before_install(
            &args.root,
            &journal,
            format!("FAILED writing preview transaction journal: {error}"),
        );
    }
    for prepared in &prepared {
        if let Err(error) = std::fs::rename(&prepared.staged, &prepared.target) {
            fail_before_install(
                &args.root,
                &journal,
                format!("FAILED installing {}: {error}", prepared.target.display()),
            );
        }
    }
    if let Some(allowed) = exact_allowed {
        let mut validation_error = None;
        if let Err(error) = check_exact_manifest_files(
            &args.root,
            &prospective,
            Some(allowed),
            true,
            true,
            &BTreeSet::new(),
            library,
        ) {
            validation_error = Some(format!("resulting package is inconsistent: {error}"));
        } else {
            let mut expected_physical: BTreeSet<String> = prospective
                .items
                .iter()
                .filter_map(|item| normalized_preview_relative(&item.path))
                .collect();
            for removal in &journal.pending_removals {
                if let Some(normalized) = normalized_preview_relative(&removal.path) {
                    expected_physical.insert(normalized);
                }
            }
            match preview_ogg_files(&args.root) {
                Ok(files) => {
                    for path in files {
                        if !expected_physical.contains(&path) {
                            validation_error = Some(format!(
                                "found unexpected preview file {path} (not referenced by the resulting manifest)"
                            ));
                            break;
                        }
                    }
                }
                Err(error) => {
                    validation_error = Some(format!("checking preview inventory: {error}"));
                }
            }
        }
        if let Some(error) = validation_error {
            fail_before_install(
                &args.root,
                &journal,
                format!("FAILED --set accepted {error}"),
            );
        }
    }
    if should_save && let Err(error) = prospective.save(&args.root) {
        fail_before_install(
            &args.root,
            &journal,
            format!("FAILED writing manifest: {error}"),
        );
    }
    if let Err(error) = finalize_committed_transaction(&args.root, &journal, library) {
        eprintln!("FAILED post-publication preview cleanup: {error}");
        print_render_summary(&args.root, &counts, &failed_ids);
        std::process::exit(1);
    }
    print_render_summary(&args.root, &counts, &failed_ids);
    if counts.failed > 0 || !missing.is_empty() {
        std::process::exit(1);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CleanupIntent {
    Remove(PathBuf),
    Absent,
    Protected(&'static str),
}

/// Normalize a manifest path only when it is a plain `.ogg` path below the
/// real `previews/` directory component. Anything else (reserved manifest,
/// sibling prefix, `..`, absolute or non-Ogg paths) is protected from deletion.
fn normalized_preview_relative(relative: &str) -> Option<String> {
    if !daw_core::preview::safe_relative(relative) {
        return None;
    }
    let mut parts = Vec::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    if parts.first().map(String::as_str) != Some(PREVIEW_DIR) || parts.len() < 2 {
        return None;
    }
    let file = parts.last()?;
    if Path::new(file)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_none_or(|extension| !extension.eq_ignore_ascii_case("ogg"))
    {
        return None;
    }
    Some(parts.join("/"))
}

fn folder_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let Ok(meta) = entry.metadata() else { return 0 };
            if meta.is_dir() {
                folder_size(&entry.path())
            } else {
                meta.len()
            }
        })
        .sum()
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1.0e6)
    } else {
        format!("{:.0} KB", bytes as f64 / 1.0e3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn transaction_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rusty-preview-transaction-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join(PREVIEW_DIR).join("ganjo")).unwrap();
        root
    }

    fn empty_library(root: &Path) -> ContentLibrary {
        ContentLibrary {
            root: root.to_path_buf(),
            packs: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn ganjo_library(root: &Path) -> ContentLibrary {
        ContentLibrary {
            root: root.to_path_buf(),
            packs: vec![daw_core::content::InstalledPack {
                dir: root.join("ganjo"),
                manifest: daw_core::content::PackManifest {
                    id: "ganjo".into(),
                    name: "Ganjo".into(),
                    instruments: vec![daw_core::content::InstrumentDef {
                        name: "ganjo".into(),
                        sfz: "ganjo.sfz".into(),
                        family: "Guitar".into(),
                        preview_role: String::new(),
                    }],
                    ..Default::default()
                },
                assets: Vec::new(),
            }],
            errors: Vec::new(),
        }
    }

    fn fixture_item(fingerprint: &str) -> PreviewItem {
        PreviewItem {
            id: instrument_id("ganjo", "ganjo.sfz"),
            name: "Ganjo · ganjo".into(),
            kind: "instrument".into(),
            pack: "ganjo".into(),
            source: "ganjo.sfz".into(),
            fingerprint: fingerprint.into(),
            path: daw_core::preview::preview_rel_path(
                "instrument",
                "ganjo",
                "Ganjo · ganjo",
                fingerprint,
            ),
            ..Default::default()
        }
    }

    #[test]
    fn rollback_restores_same_path_backup_and_removes_new_target() {
        let root = transaction_root("rollback");
        let manifest_path = root.join(PREVIEW_DIR).join("manifest.json");
        std::fs::write(&manifest_path, b"old manifest").unwrap();
        let old = root.join(PREVIEW_DIR).join("ganjo/old.ogg");
        let new = root.join(PREVIEW_DIR).join("ganjo/new.ogg");
        let staging = root.join(PREVIEW_DIR).join("ganjo/.rusty-preview-txn-test");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(&old, b"new replacement bytes").unwrap();
        std::fs::write(&new, b"new target bytes").unwrap();
        let backup = staging.join("backup-0");
        std::fs::write(&backup, b"previous published bytes").unwrap();
        let root_rel = |path: &Path| relative_string(&root, path).unwrap();
        let journal = PreviewTxnJournal {
            version: 1,
            new_manifest_digest: Some("expected-new".into()),
            staging_dir_relative: Some(root_rel(&staging)),
            targets: vec![
                PreviewTxnTarget {
                    relative: root_rel(&old),
                    backup_relative: Some(root_rel(&backup)),
                },
                PreviewTxnTarget {
                    relative: root_rel(&new),
                    backup_relative: None,
                },
            ],
            pending_removals: Vec::new(),
        };
        rollback_transaction_targets(&root, &journal).unwrap();
        remove_transaction_artifacts(&root, &journal).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"previous published bytes");
        assert!(!new.exists());
        assert!(!staging.exists());
        assert_eq!(std::fs::read(&manifest_path).unwrap(), b"old manifest");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_uncommitted_restores_previous_package_after_interruption() {
        let root = transaction_root("recover-uncommitted");
        let library = empty_library(&root);
        let manifest_path = root.join(PREVIEW_DIR).join("manifest.json");
        std::fs::write(&manifest_path, b"old manifest").unwrap();
        let old = root.join(PREVIEW_DIR).join("ganjo/old.ogg");
        let new = root.join(PREVIEW_DIR).join("ganjo/new.ogg");
        let staging = root
            .join(PREVIEW_DIR)
            .join("ganjo/.rusty-preview-txn-crash");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(&old, b"new bytes before crash").unwrap();
        std::fs::write(&new, b"orphan new file").unwrap();
        let backup = staging.join("backup-0");
        std::fs::write(&backup, b"old published bytes").unwrap();
        let root_rel = |path: &Path| relative_string(&root, path).unwrap();
        let journal = PreviewTxnJournal {
            version: 1,
            new_manifest_digest: Some(sha256_hex(b"new manifest that was never written")),
            staging_dir_relative: Some(root_rel(&staging)),
            targets: vec![
                PreviewTxnTarget {
                    relative: root_rel(&old),
                    backup_relative: Some(root_rel(&backup)),
                },
                PreviewTxnTarget {
                    relative: root_rel(&new),
                    backup_relative: None,
                },
            ],
            pending_removals: Vec::new(),
        };
        write_transaction_journal(&root, &journal).unwrap();
        let orphan_dir = root
            .join(PREVIEW_DIR)
            .join("ganjo/.rusty-preview-txn-stale");
        std::fs::create_dir_all(&orphan_dir).unwrap();
        assert!(recover_preview_transaction(&root, &library).unwrap());
        assert_eq!(std::fs::read(&old).unwrap(), b"old published bytes");
        assert!(!new.exists());
        assert!(!staging.exists());
        assert!(!orphan_dir.exists());
        assert!(!journal_file(&root).exists());
        assert_eq!(std::fs::read(&manifest_path).unwrap(), b"old manifest");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn committed_recovery_removes_validated_old_previews_and_retries_after_failure() {
        let root = transaction_root("recover-committed");
        let library = ganjo_library(&root);
        let fingerprint = sha256_hex(b"fixture fingerprint");
        let item = fixture_item(&fingerprint);
        let old = root.join(&item.path);
        std::fs::write(&old, b"old preview").unwrap();
        let manifest = PreviewManifest::default();
        let manifest_path = root.join(PREVIEW_DIR).join("manifest.json");
        std::fs::write(&manifest_path, manifest.serialized().unwrap()).unwrap();
        let journal = PreviewTxnJournal {
            version: 1,
            new_manifest_digest: Some(sha256_hex(
                std::fs::read(&manifest_path).unwrap().as_slice(),
            )),
            staging_dir_relative: None,
            targets: Vec::new(),
            pending_removals: vec![item.clone()],
        };
        write_transaction_journal(&root, &journal).unwrap();
        let parent = old.parent().unwrap().to_path_buf();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let failed = recover_preview_transaction(&root, &library);
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            failed.is_err(),
            "cleanup failure must keep journal for retry"
        );
        assert!(old.is_file());
        assert!(journal_file(&root).exists());
        assert!(recover_preview_transaction(&root, &library).unwrap());
        assert!(!old.exists());
        assert!(!journal_file(&root).exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
