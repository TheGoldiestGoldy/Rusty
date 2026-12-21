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
    let manifest_temp = manifest_path.with_extension("json.tmp");
    for path in [&manifest_path, &manifest_temp] {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(format!("{} is not a regular file", path.display()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("inspect {}: {error}", path.display())),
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
    if exact_allowed.is_some() {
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
    let mut items: BTreeMap<String, PreviewItem> = manifest
        .items
        .drain(..)
        .map(|item| (item.id.clone(), item))
        .collect();
    let mut rendered = 0_usize;
    let mut skipped = 0_usize;
    let mut failed = 0_usize;
    let mut failed_ids = Vec::new();
    let mut written_bytes = 0_u64;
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
            failed += 1;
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
            skipped += 1;
            continue;
        }
        match render_one(candidate, &fingerprint, &relative, &path) {
            Ok(item) => {
                written_bytes += item.bytes;
                if let Some(old) = items.get(&candidate.item.id)
                    && old.path != item.path
                {
                    queue_previous(&mut previous_paths, old.clone());
                }
                items.insert(item.id.clone(), item);
                rendered += 1;
                println!("RENDERED {} -> {relative}", candidate.item.id);
            }
            Err(error) => {
                failed += 1;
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
    let mut cleanup_failed = 0_usize;
    for (relative, old_items) in &previous_paths {
        match remove_previous_preview(
            &args.root,
            relative,
            old_items,
            &retained_normalized,
            &retained_canonical,
        ) {
            Ok(CleanupOutcome::Removed | CleanupOutcome::Absent) => {}
            Ok(CleanupOutcome::Protected(reason)) => {
                println!("SKIPPED cleanup {relative} ({reason})");
            }
            Err(error) => {
                cleanup_failed += 1;
                eprintln!("FAILED cleanup {relative}: {error}");
            }
        }
    }
    if cleanup_failed > 0 {
        // Keep the previous manifest intact so a failed cleanup remains
        // recorded and retryable. Candidate files already written are
        // deterministic and will be reused/overwritten by the retry.
        let storage = folder_size(&args.root.join(PREVIEW_DIR));
        println!(
            "rendered {rendered}, skipped {skipped}, failed {failed}, cleanup failed {cleanup_failed}, excluded {}, missing fixtures {}, wrote {} this run, previews folder {:.1} MB",
            excluded.len(),
            missing.len(),
            format_bytes(written_bytes),
            storage as f64 / 1.0e6
        );
        if !failed_ids.is_empty() {
            println!("failed ids: {}", failed_ids.join(", "));
        }
        std::process::exit(1);
    }
    manifest.items = items.into_values().collect();
    if (manifest_existed || !manifest.items.is_empty())
        && let Err(error) = manifest.save(&args.root)
    {
        eprintln!("FAILED writing manifest: {error}");
        std::process::exit(1);
    }
    let storage = folder_size(&args.root.join(PREVIEW_DIR));
    println!(
        "rendered {rendered}, skipped {skipped}, failed {failed}, cleanup failed {cleanup_failed}, excluded {}, missing fixtures {}, wrote {} this run, previews folder {:.1} MB",
        excluded.len(),
        missing.len(),
        format_bytes(written_bytes),
        storage as f64 / 1.0e6
    );
    if !failed_ids.is_empty() {
        println!("failed ids: {}", failed_ids.join(", "));
    }
    if failed > 0 || !missing.is_empty() {
        std::process::exit(1);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CleanupOutcome {
    Removed,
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

fn remove_previous_preview(
    root: &Path,
    relative: &str,
    old_items: &[PreviewItem],
    retained_normalized: &BTreeSet<String>,
    retained_canonical: &BTreeSet<PathBuf>,
) -> Result<CleanupOutcome, String> {
    let Some(normalized) = normalized_preview_relative(relative) else {
        return Ok(CleanupOutcome::Protected(
            "not a generated preview Ogg path",
        ));
    };
    if old_items.is_empty()
        || !old_items
            .iter()
            .all(|item| owned_generated_path(item).as_deref() == Some(normalized.as_str()))
    {
        return Ok(CleanupOutcome::Protected(
            "path does not match generated preview metadata",
        ));
    }
    if retained_normalized.contains(&normalized) {
        return Ok(CleanupOutcome::Protected(
            "still referenced by the manifest",
        ));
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
            return Ok(CleanupOutcome::Absent);
        }
        Err(error) => return Err(format!("metadata: {error}")),
    };
    if meta.file_type().is_symlink() {
        return Ok(CleanupOutcome::Protected("refusing to delete a symlink"));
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
        return Ok(CleanupOutcome::Protected(
            "still referenced by retained preview",
        ));
    }
    std::fs::remove_file(&target).map_err(|error| format!("remove failed: {error}"))?;
    Ok(CleanupOutcome::Removed)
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
