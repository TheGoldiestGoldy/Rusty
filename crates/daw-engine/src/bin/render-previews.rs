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
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use daw_core::content::{ContentLibrary, content_root};
use daw_core::preview::{PREVIEW_DIR, PreviewItem, PreviewManifest};
use daw_engine::preview_render::{
    ExcludedPreview, PreviewCandidate, accepted_scope_candidates_report, content_candidates_report,
    encode_ogg, fixture_candidates, native_candidates, render_candidate, verify_preview_audio,
    write_preview_file,
};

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
        check(&args, &candidates, &excluded, exact_allowed.as_ref());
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
/// reported as errors rather than followed.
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

/// Exact-package manifest validation shared by `--check` and exact render
/// preflight/post-render verification. It rejects mismatched/aliased paths,
/// shared physical files, symlinks/non-regular members and external redirects.
fn check_exact_manifest_files(
    root: &Path,
    manifest: &PreviewManifest,
    allowed: Option<&BTreeSet<String>>,
    require_all_files: bool,
    verify_audio: bool,
    skip_audio_ids: &BTreeSet<String>,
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
        let expected = owned_generated_path(item).ok_or_else(|| {
            format!(
                "manifest item {} has no valid generated preview path metadata",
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

fn render(
    args: &Args,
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
    let manifest_existed =
        std::fs::symlink_metadata(daw_core::preview::manifest_path(&args.root)).is_ok();
    let old_manifest_paths: BTreeSet<String> = manifest
        .items
        .iter()
        .map(|item| normalized_preview_relative(&item.path).unwrap_or_else(|| item.path.clone()))
        .collect();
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
    let mut created_outside_old_manifest: Vec<PathBuf> = Vec::new();
    let mut previous_paths: BTreeMap<String, Vec<PreviewItem>> = BTreeMap::new();
    for item in excluded {
        if let Some(old) = items.remove(&item.id) {
            queue_previous(&mut previous_paths, old);
        }
    }
    for candidate in candidates {
        let fingerprint = candidate.fingerprint();
        let relative = candidate.preview_path(&fingerprint);
        let path = args.root.join(&relative);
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
            && path.is_file()
            && std::fs::metadata(&path).map(|meta| meta.len()).ok() == Some(existing.bytes)
        {
            counts.skipped += 1;
            continue;
        }
        match render_one(candidate, &fingerprint, &relative, &path) {
            Ok(item) => {
                counts.wrote_bytes += item.bytes;
                if let Some(old) = items.get(&candidate.item.id)
                    && old.path != item.path
                {
                    queue_previous(&mut previous_paths, old.clone());
                }
                let normalized =
                    normalized_preview_relative(&relative).unwrap_or_else(|| relative.clone());
                if !old_manifest_paths.contains(&normalized)
                    && !created_outside_old_manifest
                        .iter()
                        .any(|seen| seen == &path)
                {
                    created_outside_old_manifest.push(path.clone());
                }
                items.insert(item.id.clone(), item);
                counts.rendered += 1;
                println!("RENDERED {} -> {relative}", candidate.item.id);
            }
            Err(error) => {
                counts.failed += 1;
                failed_ids.push(candidate.item.id.clone());
                eprintln!("FAILED {}: {error}", candidate.item.id);
                // If the input changed, an old file no longer represents this
                // sound. Drop its entry; a previously valid unchanged entry
                // stays because the fingerprint still matches.
                if let Some(old) = items.get(&candidate.item.id)
                    && (old.silent || old.fingerprint != fingerprint)
                {
                    queue_previous(&mut previous_paths, old.clone());
                    items.remove(&candidate.item.id);
                }
            }
        }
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
    let mut cleanup_entries: Vec<(String, CleanupIntent)> = Vec::new();
    for (relative, old_items) in &previous_paths {
        match plan_previous_preview(
            &args.root,
            relative,
            old_items,
            &retained_normalized,
            &retained_canonical,
        ) {
            Ok(CleanupIntent::Remove(target)) => {
                cleanup_entries.push((relative.clone(), CleanupIntent::Remove(target)));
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
    let mut package_failed = false;
    let mut prospective = manifest.clone();
    prospective.items = items.values().cloned().collect();
    if let Some(allowed) = exact_allowed
        && counts.cleanup_failed == 0
    {
        if let Err(error) = check_exact_manifest_files(
            &args.root,
            &prospective,
            Some(allowed),
            true,
            false,
            &BTreeSet::new(),
        ) {
            eprintln!("FAILED --set accepted resulting package is inconsistent: {error}");
            package_failed = true;
        } else {
            let mut expected_physical: BTreeSet<String> = prospective
                .items
                .iter()
                .filter_map(|item| normalized_preview_relative(&item.path))
                .collect();
            for (relative, intent) in &cleanup_entries {
                if matches!(intent, CleanupIntent::Remove(_))
                    && let Some(normalized) = normalized_preview_relative(relative)
                {
                    expected_physical.insert(normalized);
                }
            }
            match preview_ogg_files(&args.root) {
                Ok(files) => {
                    for path in files {
                        if !expected_physical.contains(&path) {
                            eprintln!(
                                "FAILED --set accepted found unexpected preview file {path} \
                                 (not referenced by the resulting manifest); \
                                 use a clean destination or resolve it manually"
                            );
                            package_failed = true;
                            break;
                        }
                    }
                }
                Err(error) => {
                    eprintln!("FAILED checking preview inventory: {error}");
                    package_failed = true;
                }
            }
        }
    }
    if counts.cleanup_failed > 0 || package_failed {
        cleanup_written_files(&created_outside_old_manifest);
        print_render_summary(&args.root, &counts, &failed_ids);
        std::process::exit(1);
    }
    let remove_targets: Vec<PathBuf> = cleanup_entries
        .iter()
        .filter_map(|(_, intent)| match intent {
            CleanupIntent::Remove(target) => Some(target.clone()),
            _ => None,
        })
        .collect();
    let staged = match stage_cleanup_files(&args.root, &remove_targets) {
        Ok(staged) => staged,
        Err(error) => {
            counts.cleanup_failed += 1;
            eprintln!("FAILED cleanup staging: {error}");
            cleanup_written_files(&created_outside_old_manifest);
            print_render_summary(&args.root, &counts, &failed_ids);
            std::process::exit(1);
        }
    };
    let should_save = manifest_existed || !prospective.items.is_empty();
    match publish_manifest_transaction(&args.root, &prospective, staged, |manifest, root| {
        if should_save {
            manifest.save(root)
        } else {
            Ok(())
        }
    }) {
        Ok(()) => {}
        Err(PublishError::Save {
            error,
            restore_errors,
        }) => {
            cleanup_written_files(&created_outside_old_manifest);
            if restore_errors.is_empty() {
                eprintln!("FAILED writing manifest: {error}");
            } else {
                eprintln!(
                    "FAILED writing manifest: {error}; restore failed: {}",
                    restore_errors.join("; ")
                );
            }
            std::process::exit(1);
        }
        Err(PublishError::Finalize(errors)) => {
            eprintln!(
                "FAILED final preview cleanup after manifest publication: {}",
                errors.join("; ")
            );
            print_render_summary(&args.root, &counts, &failed_ids);
            std::process::exit(1);
        }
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

fn plan_previous_preview(
    root: &Path,
    relative: &str,
    old_items: &[PreviewItem],
    retained_normalized: &BTreeSet<String>,
    retained_canonical: &BTreeSet<PathBuf>,
) -> Result<CleanupIntent, String> {
    let Some(normalized) = normalized_preview_relative(relative) else {
        return Ok(CleanupIntent::Protected("not a generated preview Ogg path"));
    };
    if old_items.is_empty()
        || !old_items
            .iter()
            .all(|item| owned_generated_path(item).as_deref() == Some(normalized.as_str()))
    {
        return Ok(CleanupIntent::Protected(
            "path does not match generated preview metadata",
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

#[derive(Debug)]
struct StagedRemoval {
    original: PathBuf,
    staged: PathBuf,
}

#[derive(Debug)]
struct StagedCleanup {
    staging_dir: PathBuf,
    files: Vec<StagedRemoval>,
}

fn create_staging_dir(root: &Path) -> Result<PathBuf, String> {
    let previews = root.join(PREVIEW_DIR);
    for sequence in 0..1024_u32 {
        let candidate = previews.join(format!(
            ".rusty-preview-cleanup-{}-{sequence}",
            std::process::id()
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("create {}: {error}", candidate.display()));
            }
        }
    }
    Err("could not allocate a preview cleanup staging directory".into())
}

fn restore_staged_removals(cleanup: StagedCleanup) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for removal in cleanup.files.into_iter().rev() {
        if let Err(error) = std::fs::rename(&removal.staged, &removal.original) {
            errors.push(format!("restore {}: {error}", removal.original.display()));
        }
    }
    if cleanup.staging_dir.as_os_str().is_empty() {
        return if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        };
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    if let Err(error) = std::fs::remove_dir(&cleanup.staging_dir)
        && error.kind() != ErrorKind::NotFound
    {
        errors.push(format!("remove {}: {error}", cleanup.staging_dir.display()));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn finalize_staged_removals(cleanup: StagedCleanup) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for removal in cleanup.files {
        if let Err(error) = std::fs::remove_file(&removal.staged)
            && error.kind() != ErrorKind::NotFound
        {
            errors.push(format!("remove {}: {error}", removal.staged.display()));
        }
    }
    if !cleanup.staging_dir.as_os_str().is_empty()
        && errors.is_empty()
        && let Err(error) = std::fs::remove_dir(&cleanup.staging_dir)
        && error.kind() != ErrorKind::NotFound
    {
        errors.push(format!("remove {}: {error}", cleanup.staging_dir.display()));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Stage every cleanup target by atomic rename into a fresh private directory
/// inside the same previews filesystem. On a partial failure, every already
/// staged file is restored before returning an error.
fn stage_cleanup_files(root: &Path, targets: &[PathBuf]) -> Result<StagedCleanup, String> {
    if targets.is_empty() {
        return Ok(StagedCleanup {
            staging_dir: PathBuf::new(),
            files: Vec::new(),
        });
    }
    let staging_dir = create_staging_dir(root)?;
    let mut files = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let staged = staging_dir.join(format!("item-{index}"));
        match std::fs::rename(target, &staged) {
            Ok(()) => files.push(StagedRemoval {
                original: target.clone(),
                staged,
            }),
            Err(error) => {
                let restore_errors = restore_staged_removals(StagedCleanup { staging_dir, files });
                let mut message = format!("stage {}: {error}", target.display());
                if let Err(restore_errors) = restore_errors {
                    message.push_str(&format!("; restore failed: {}", restore_errors.join("; ")));
                }
                return Err(message);
            }
        }
    }
    Ok(StagedCleanup { staging_dir, files })
}

#[derive(Debug)]
enum PublishError {
    Save {
        error: String,
        restore_errors: Vec<String>,
    },
    Finalize(Vec<String>),
}

/// Publish the replacement manifest, rolling staged old files back if the
/// atomic save fails, or deleting them only after publication succeeds.
fn publish_manifest_transaction<F>(
    root: &Path,
    manifest: &PreviewManifest,
    staged: StagedCleanup,
    save: F,
) -> Result<(), PublishError>
where
    F: FnOnce(&PreviewManifest, &Path) -> Result<(), String>,
{
    match save(manifest, root) {
        Ok(()) => finalize_staged_removals(staged).map_err(PublishError::Finalize),
        Err(error) => {
            let restore_errors = restore_staged_removals(staged).err().unwrap_or_default();
            Err(PublishError::Save {
                error,
                restore_errors,
            })
        }
    }
}

fn cleanup_written_files(paths: &[PathBuf]) {
    for path in paths {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => eprintln!("FAILED rollback {}: {error}", path.display()),
        }
    }
}

fn render_one(
    candidate: &PreviewCandidate,
    fingerprint: &str,
    relative: &str,
    path: &Path,
) -> Result<PreviewItem, String> {
    let rendered = render_candidate(candidate, 48_000)?;
    let bytes = encode_ogg(&rendered.pcm, 48_000)?;
    write_preview_file(path, &bytes)?;
    let mut item = candidate.item.clone();
    item.path = relative.to_string();
    item.duration_s = rendered.duration_s;
    item.peak_dbfs = rendered.peak_dbfs;
    item.silent = false;
    item.fingerprint = fingerprint.to_string();
    item.pcm_sha256 = rendered.pcm_sha256;
    item.bytes = bytes.len() as u64;
    Ok(item)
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

    #[test]
    fn failed_manifest_publication_restores_staged_cleanup_files() {
        let root = transaction_root("save-fail");
        let manifest_path = root.join(PREVIEW_DIR).join("manifest.json");
        std::fs::write(&manifest_path, b"old manifest").unwrap();
        let first = root.join(PREVIEW_DIR).join("ganjo/first.ogg");
        let second = root.join(PREVIEW_DIR).join("ganjo/second.ogg");
        std::fs::write(&first, b"first published bytes").unwrap();
        std::fs::write(&second, b"second published bytes").unwrap();
        let staged = stage_cleanup_files(&root, &[first.clone(), second.clone()]).unwrap();
        assert!(!first.exists() && !second.exists());
        let manifest = PreviewManifest::default();
        let result = publish_manifest_transaction(&root, &manifest, staged, |_m, _r| {
            Err("injected manifest replacement failure".into())
        });
        assert!(
            matches!(result, Err(PublishError::Save { .. })),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&first).unwrap(), b"first published bytes");
        assert_eq!(std::fs::read(&second).unwrap(), b"second published bytes");
        assert_eq!(std::fs::read(&manifest_path).unwrap(), b"old manifest");
        assert!(
            std::fs::read_dir(root.join(PREVIEW_DIR))
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().contains("cleanup")),
            "staging directory must be removed after rollback"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn successful_manifest_publication_removes_staged_files_only_after_save() {
        let root = transaction_root("save-ok");
        let manifest_path = root.join(PREVIEW_DIR).join("manifest.json");
        std::fs::write(&manifest_path, b"old manifest").unwrap();
        let old = root.join(PREVIEW_DIR).join("ganjo/old.ogg");
        std::fs::write(&old, b"old published bytes").unwrap();
        let staged = stage_cleanup_files(&root, std::slice::from_ref(&old)).unwrap();
        assert!(!old.exists());
        let manifest = PreviewManifest::default();
        let result = publish_manifest_transaction(&root, &manifest, staged, |_m, root| {
            std::fs::write(
                root.join(PREVIEW_DIR).join("manifest.json"),
                b"new manifest",
            )
            .map_err(|error| error.to_string())
        });
        assert!(result.is_ok(), "{result:?}");
        assert!(!old.exists(), "staged old file removed after publication");
        assert_eq!(std::fs::read(&manifest_path).unwrap(), b"new manifest");
        assert!(
            std::fs::read_dir(root.join(PREVIEW_DIR))
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().contains("cleanup"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
