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
use std::ffi::CString;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::fd::FromRawFd as _;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use daw_core::content::{ContentLibrary, content_root};
use daw_core::preview::{
    CODEC_ID, PHRASE_VERSION, PREVIEW_DIR, PreviewItem, PreviewManifest, RENDERER_VERSION,
    instrument_id, kit_id, sha256_hex,
};
use daw_engine::preview_render::{
    ExcludedPreview, PreviewCandidate, accepted_scope_candidates_report, content_candidates_report,
    encode_ogg, fixture_candidates, native_candidates, render_candidate, verify_preview_audio,
};
use serde::{Deserialize, Serialize};

#[path = "render_previews/files.rs"]
mod files;
#[path = "render_previews/recovery.rs"]
mod recovery;
#[cfg(test)]
#[path = "render_previews/tests.rs"]
mod tests;
#[path = "render_previews/transaction.rs"]
mod transaction;

use files::*;
use recovery::*;
use transaction::*;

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

enum ReadRootLock {
    Missing,
    Busy,
    Held(DirFd),
}

fn open_read_root_lock(root: &Path) -> Result<ReadRootLock, String> {
    let metadata = match std::fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(ReadRootLock::Missing),
        Err(error) => return Err(format!("inspect content root {}: {error}", root.display())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!(
            "content root {} is not a real directory",
            root.display()
        ));
    }
    let dir = DirFd::open_path(root)?;
    if dir.try_lock_shared()? {
        Ok(ReadRootLock::Held(dir))
    } else {
        Ok(ReadRootLock::Busy)
    }
}

fn scan_preview_transaction_dirs(root: &DirFd, messages: &mut Vec<String>) -> Result<(), String> {
    let Some(previews) = root.open_dir_optional(PREVIEW_DIR)? else {
        return Ok(());
    };
    let mut stack = vec![(previews, String::from(PREVIEW_DIR))];
    while let Some((dir, prefix)) = stack.pop() {
        for name in dir.entries()? {
            let relative = format!("{prefix}/{name}");
            let Some(stat) = dir.stat(&name)? else {
                continue;
            };
            if is_transaction_artifact_name(&name) {
                messages.push(format!(
                    "unexpected preview transaction entry {relative} (not repaired in read-only mode)"
                ));
            } else if stat.is_dir
                && !stat.is_symlink
                && let Some(child) = dir.open_dir_optional(&name)?
            {
                stack.push((child, relative));
            }
        }
    }
    Ok(())
}

fn pending_transaction_messages(root: &DirFd) -> Result<Vec<String>, String> {
    let mut messages = Vec::new();
    for name in root.entries()? {
        if name == PREVIEW_TXN_JOURNAL {
            messages.push(format!(
                "preview transaction journal {name} is pending (run a render to recover)"
            ));
        } else if is_transaction_artifact_name(&name) {
            messages.push(format!(
                "unexpected preview transaction entry {name} (not repaired in read-only mode)"
            ));
        }
    }
    scan_preview_transaction_dirs(root, &mut messages)?;
    Ok(messages)
}

fn print_pending_readonly(root: &Path) -> bool {
    match open_read_root_lock(root) {
        Ok(ReadRootLock::Missing) => false,
        Ok(ReadRootLock::Busy) => {
            eprintln!(
                "PENDING preview writer is active on {} (no recovery performed)",
                root.display()
            );
            true
        }
        Ok(ReadRootLock::Held(dir)) => match pending_transaction_messages(&dir) {
            Ok(messages) => {
                if messages.is_empty() {
                    false
                } else {
                    for message in &messages {
                        eprintln!("PENDING {message}");
                    }
                    true
                }
            }
            Err(error) => {
                eprintln!("PENDING preview transaction state could not be inspected: {error}");
                true
            }
        },
        Err(error) => {
            eprintln!("PENDING preview transaction state could not be inspected: {error}");
            true
        }
    }
}

fn ensure_and_lock_writer(root: &Path) -> Result<DirFd, String> {
    match std::fs::symlink_metadata(root) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(format!(
                    "content root {} is not a real directory",
                    root.display()
                ));
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            std::fs::create_dir_all(root)
                .map_err(|error| format!("create content root {}: {error}", root.display()))?;
        }
        Err(error) => return Err(format!("inspect content root {}: {error}", root.display())),
    }
    let dir = DirFd::open_path(root)?;
    dir.lock_exclusive()?;
    Ok(dir)
}

fn main() {
    let args = parse_args();
    let library = ContentLibrary::load(&args.root);
    if args.selection != Selection::Native && !library.errors.is_empty() {
        print_pending_readonly(&args.root);
        for (path, error) in &library.errors {
            eprintln!("Invalid content pack {}: {error}", path.display());
        }
        std::process::exit(1);
    }
    if library.packs.is_empty() && args.selection != Selection::Native {
        print_pending_readonly(&args.root);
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
        print_pending_readonly(&args.root);
        eprintln!(
            "Refusing a full catalog render without --pack or --limit. \
             Add --yes only after checking the storage estimate."
        );
        std::process::exit(2);
    }
    if args.check {
        let guard = match open_read_root_lock(&args.root) {
            Ok(ReadRootLock::Missing) => None,
            Ok(ReadRootLock::Busy) => {
                eprintln!(
                    "BUSY preview writer is active on {}; check performed no recovery",
                    args.root.display()
                );
                std::process::exit(1);
            }
            Ok(ReadRootLock::Held(dir)) => {
                let messages = match pending_transaction_messages(&dir) {
                    Ok(messages) => messages,
                    Err(error) => {
                        eprintln!("FAILED inspecting preview transactions: {error}");
                        std::process::exit(1);
                    }
                };
                if !messages.is_empty() {
                    for message in messages {
                        println!("PENDING {message}");
                    }
                    std::process::exit(1);
                }
                Some(dir)
            }
            Err(error) => {
                eprintln!("FAILED inspecting content root: {error}");
                std::process::exit(1);
            }
        };
        check(
            &args,
            &library,
            &candidates,
            &excluded,
            exact_allowed.as_ref(),
        );
        drop(guard);
        if !missing.is_empty() {
            std::process::exit(1);
        }
        return;
    }
    if args.dry_run {
        print_pending_readonly(&args.root);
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
        print_pending_readonly(&args.root);
        eprintln!("No candidates selected.");
        std::process::exit(if missing.is_empty() { 0 } else { 1 });
    }
    // Refused renders perform no recovery and create no directories/files.
    if let Err(error) = validate_preview_destination(&args.root, &candidates) {
        print_pending_readonly(&args.root);
        eprintln!("FAILED unsafe preview destination: {error}");
        std::process::exit(1);
    }
    if let Some(allowed) = exact_allowed.as_ref() {
        match load_exact_manifest_raw(&args.root) {
            Ok(Some(manifest)) => {
                if let Some(unexpected) = manifest
                    .items
                    .iter()
                    .find(|item| !allowed.contains(&item.id))
                {
                    print_pending_readonly(&args.root);
                    eprintln!(
                        "FAILED --set accepted requires an exact package destination: \
                         unexpected manifest item {} (use a clean destination or remove unrelated previews)",
                        unexpected.id
                    );
                    std::process::exit(1);
                }
                if let Err(error) = check_exact_manifest_files(
                    &args.root,
                    &manifest,
                    Some(allowed),
                    false,
                    false,
                    &BTreeSet::new(),
                    &library,
                ) {
                    print_pending_readonly(&args.root);
                    eprintln!("FAILED --set accepted destination manifest is invalid: {error}");
                    std::process::exit(1);
                }
            }
            Ok(None) => {}
            Err(error) => {
                print_pending_readonly(&args.root);
                eprintln!("FAILED reading preview manifest: {error}");
                std::process::exit(1);
            }
        }
    }
    let root_fd = match ensure_and_lock_writer(&args.root) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("FAILED preparing preview writer lock: {error}");
            std::process::exit(1);
        }
    };
    let recovery_plan = match preflight_recovery_locked(&root_fd, &library) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("FAILED recovering preview transaction (evidence preserved): {error}");
            std::process::exit(1);
        }
    };
    if let Some(plan) = recovery_plan {
        if let Err(error) = validate_render_projection_before_recovery(
            &args,
            &library,
            &candidates,
            exact_allowed.as_ref(),
            &plan,
        ) {
            eprintln!(
                "PENDING transaction preserved; FAILED refusing preview operation before recovery: {error}"
            );
            std::process::exit(1);
        }
        if let Err(error) = execute_recovery_locked(&root_fd, plan) {
            eprintln!("FAILED recovering preview transaction (evidence preserved): {error}");
            std::process::exit(1);
        }
    }
    render(
        &args,
        &library,
        &root_fd,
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
    preview_ogg_files_ignoring(root, &BTreeSet::new())
}

fn preview_ogg_files_ignoring(
    root: &Path,
    ignored_transaction_entries: &BTreeSet<String>,
) -> Result<BTreeSet<String>, String> {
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
            if is_transaction_artifact_name(&name) {
                if ignored_transaction_entries.contains(&relative) {
                    continue;
                }
                return Err(format!(
                    "unexpected preview transaction entry {relative} in package inventory"
                ));
            }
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
    let root_meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("content root {}: {error}", root.display())),
    };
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
    if manifest.codec != daw_core::preview::CODEC_ID {
        return Err(format!(
            "manifest codec {:?} is not {}",
            manifest.codec,
            daw_core::preview::CODEC_ID
        ));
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
            verify_preview_audio(&path, item.bytes, item.duration_s).map_err(|error| {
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
            verify_preview_audio(&path, item.bytes, item.duration_s)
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

struct PreparedInstall {
    relative: String,
    record: PreviewItem,
    bytes: Vec<u8>,
}

fn read_bounded_bytes(file: &mut std::fs::File, label: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take((MAX_TXN_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read {label}: {error}"))?;
    if bytes.len() > MAX_TXN_PREVIEW_BYTES {
        return Err(format!("{label} exceeds preview size limit"));
    }
    Ok(bytes)
}

fn write_owned_file(dir: &DirFd, name: &str, bytes: &[u8]) -> Result<(), String> {
    let mut guard = OwnedTempFile::create(dir, name)?;
    guard
        .file
        .write_all(bytes)
        .map_err(|error| format!("write {name:?}: {error}"))?;
    guard.sync_all()?;
    guard.keep();
    Ok(())
}

fn unique_transaction_id(root: &DirFd) -> Result<String, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    for sequence in 0..1024_u32 {
        let id = format!("{}-{nanos}-{sequence}", std::process::id());
        if root
            .stat(&format!("{PREVIEW_TXN_DIR_PREFIX}{id}"))?
            .is_some()
        {
            continue;
        }
        if let Some(previews) = root.open_dir_optional(PREVIEW_DIR)?
            && previews
                .stat(&format!(".rusty-preview-manifest-{id}.tmp"))?
                .is_some()
        {
            continue;
        }
        return Ok(id);
    }
    Err("could not allocate a unique preview transaction identifier".into())
}

fn write_backup_file(
    root: &DirFd,
    txn_dir: &DirFd,
    target: &PreviewTxnTarget,
    backup_name: &str,
) -> Result<(), String> {
    let backup_relative = target
        .backup_relative
        .as_ref()
        .ok_or_else(|| format!("missing backup path for {}", target.relative))?;
    let old = target
        .old
        .as_ref()
        .ok_or_else(|| format!("missing previous state for {}", target.relative))?;
    let Some((parent, file)) = open_preview_parent(root, &target.relative)? else {
        return Err(format!(
            "existing preview {} disappeared before backup",
            target.relative
        ));
    };
    let mut source = parent.open_file(&file)?;
    let bytes = read_bounded_bytes(&mut source, &target.relative)?;
    if bytes.len() as u64 != old.len || sha256_hex(&bytes) != old.sha256 {
        return Err(format!(
            "existing preview {} changed before backup (preserved)",
            target.relative
        ));
    }
    write_owned_file(txn_dir, backup_name, &bytes)
        .map_err(|error| format!("preserve existing preview {backup_relative}: {error}"))
}

fn install_staged_target(
    root: &DirFd,
    txn_dir: &DirFd,
    target: &PreviewTxnTarget,
    staged_name: &str,
    index: usize,
    transaction_id: &str,
) -> Result<(), String> {
    let current = preview_file_state(root, &target.relative)?;
    match (&target.old, &current) {
        (Some(old), Some(current)) if state_matches_old(old, current) => {}
        (None, None) => {}
        _ => {
            return Err(format!(
                "target {} changed before installation (preserved)",
                target.relative
            ));
        }
    }
    let Some((parent, file)) = open_preview_parent(root, &target.relative)? else {
        return Err(format!(
            "target directory is missing for {}",
            target.relative
        ));
    };
    let mut staged = txn_dir.open_file(staged_name)?;
    let temp = install_temp_name(transaction_id, index);
    let mut guard = OwnedTempFile::create(&parent, &temp)?;
    copy_between(&mut staged, &mut guard.file, &target.relative)?;
    let copy = file_state_from_parent(&parent, &temp, &temp)?.ok_or("installation copy missing")?;
    if copy.len != target.new_len || copy.sha256 != target.new_sha256 {
        return Err("installation copy changed".into());
    }
    record_event(
        root,
        transaction_id,
        WriterEvent::Install(index, (guard.dev, guard.ino)),
    )?;
    guard.rename_to(&parent, &file)?;
    parent.sync()?;
    Ok(())
}

fn abort_transaction(root: &DirFd, library: &ContentLibrary, message: String) -> ! {
    eprintln!("{message}");
    match recover_preview_transaction_locked(root, library) {
        Ok(true) => eprintln!("preview transaction recovery completed"),
        Ok(false) => eprintln!("FAILED rollback: transaction journal disappeared unexpectedly"),
        Err(error) => eprintln!("FAILED rollback (evidence preserved): {error}"),
    }
    std::process::exit(1);
}

#[cfg(test)]
thread_local! {
    static FAILURE: std::cell::Cell<Option<(&'static str,usize)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn inject_failure(operation: &'static str, n: usize) {
    FAILURE.set(Some((operation, n)));
}

#[cfg(test)]
fn test_failpoint(operation: &str) -> Result<(), String> {
    if let Some((name, n)) = FAILURE.get()
        && name == operation
    {
        if n == 1 {
            FAILURE.set(None);
            return Err(format!("injected {operation}"));
        }
        FAILURE.set(Some((name, n - 1)));
    }
    Ok(())
}

#[cfg(all(feature = "test-gates", not(test)))]
fn test_failpoint(operation: &str) -> Result<(), String> {
    use std::sync::OnceLock;
    static SPEC: OnceLock<String> = OnceLock::new();
    let spec =
        SPEC.get_or_init(|| std::env::var("RUSTY_PREVIEW_TEST_FAILPOINT").unwrap_or_default());
    for entry in spec.split(',') {
        let (name, n) = entry.split_once('@').unwrap_or((entry, "1"));
        if name != operation {
            continue;
        }
        static COUNTS: OnceLock<std::sync::Mutex<BTreeMap<String, usize>>> = OnceLock::new();
        let mut counts = COUNTS.get_or_init(Default::default).lock().unwrap();
        let count = counts.entry(name.into()).or_default();
        *count += 1;
        if n.parse::<usize>() == Ok(*count) {
            return Err(format!(
                "injected preview failpoint {operation} occurrence {count}"
            ));
        }
    }
    Ok(())
}

#[cfg(not(any(feature = "test-gates", test)))]
fn test_failpoint(_operation: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(feature = "test-gates")]
fn test_gate(stage: &str) {
    let Some(directory) = std::env::var_os("RUSTY_PREVIEW_TEST_GATE") else {
        return;
    };
    if let Ok(wanted) = std::env::var("RUSTY_PREVIEW_TEST_GATE_STAGE")
        && wanted != stage
    {
        return;
    }
    let directory = PathBuf::from(directory);
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let ready = directory.join(format!("{stage}.ready"));
    let release = directory.join(format!("{stage}.release"));
    if std::fs::write(&ready, b"ready").is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !release.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(not(feature = "test-gates"))]
fn test_gate(_stage: &str) {}

enum TransactionFailure {
    Rollback(String),
    PublicationUncertain(String),
}

impl From<String> for TransactionFailure {
    fn from(value: String) -> Self {
        Self::Rollback(value)
    }
}

impl From<&str> for TransactionFailure {
    fn from(value: &str) -> Self {
        Self::Rollback(value.to_string())
    }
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

fn render(
    args: &Args,
    library: &ContentLibrary,
    root_fd: &DirFd,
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
    let old_manifest_state = match manifest_file_state(root_fd) {
        Ok(state) => state,
        Err(error) => {
            eprintln!("FAILED inspecting preview manifest: {error}");
            std::process::exit(1);
        }
    };
    let manifest_existed = old_manifest_state.is_some();
    let old_manifest_bytes = match &old_manifest_state {
        Some(state) => {
            let bytes = match read_manifest_bytes_raw(root_fd) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    eprintln!(
                        "FAILED reading previous preview manifest bytes: manifest disappeared"
                    );
                    std::process::exit(1);
                }
                Err(error) => {
                    eprintln!("FAILED reading previous preview manifest bytes: {error}");
                    std::process::exit(1);
                }
            };
            if bytes.len() as u64 != state.len || sha256_hex(&bytes) != state.sha256 {
                eprintln!("FAILED reading previous preview manifest bytes: manifest changed");
                std::process::exit(1);
            }
            Some(bytes)
        }
        None => None,
    };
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
    let all_previous_items = manifest.items.clone();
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
            let audio_valid = exact_allowed.is_none()
                || verify_preview_audio(&target, existing.bytes, existing.duration_s).is_ok();
            if audio_valid {
                counts.skipped += 1;
                continue;
            }
        }
        match render_item_bytes(candidate, &fingerprint, &relative) {
            Ok((item, bytes)) => {
                if target.parent().is_none() {
                    eprintln!(
                        "FAILED {}: output {} has no parent",
                        candidate.item.id,
                        target.display()
                    );
                    counts.failed += 1;
                    failed_ids.push(candidate.item.id.clone());
                    continue;
                }
                if let Some(old) = items.get(&candidate.item.id)
                    && old.path != item.path
                {
                    queue_previous(&mut previous_paths, old.clone());
                }
                counts.wrote_bytes += item.bytes;
                items.insert(item.id.clone(), item.clone());
                counts.rendered += 1;
                prepared.push(PreparedInstall {
                    relative,
                    record: item,
                    bytes,
                });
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
        print_render_summary(&args.root, &counts, &failed_ids);
        std::process::exit(1);
    }
    let prospective_items: Vec<PreviewItem> = items.values().cloned().collect();
    let mut prospective = manifest.clone();
    prospective.format = 1;
    prospective.renderer = RENDERER_VERSION.into();
    prospective.phrase = PHRASE_VERSION.into();
    prospective.codec = CODEC_ID.into();
    prospective.items = prospective_items;
    let should_save = manifest_existed || !prospective.items.is_empty();
    let manifest_json = if should_save {
        match prospective.serialized() {
            Ok(json) => Some(json),
            Err(error) => {
                eprintln!("FAILED serialising manifest: {error}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let new_manifest_digest = manifest_json
        .as_ref()
        .map(|json| sha256_hex(json.as_bytes()));
    let transaction_id = match unique_transaction_id(root_fd) {
        Ok(id) => id,
        Err(error) => {
            eprintln!("FAILED preparing preview transaction: {error}");
            std::process::exit(1);
        }
    };
    let txn_dir_name = format!("{PREVIEW_TXN_DIR_PREFIX}{transaction_id}");
    let transaction_nonce = random_transaction_nonce();
    let journal_result = (|| -> Result<PreviewTxnJournal, String> {
        let mut targets = Vec::new();
        let mut artifacts = Vec::new();
        if let Some(old) = &old_manifest_state {
            artifacts.push(PreviewTxnArtifact {
                relative: old_manifest_artifact_relative(&txn_dir_name),
                len: old.len,
                sha256: old.sha256.clone(),
            });
        }
        for (index, prepared_item) in prepared.iter().enumerate() {
            let old_state = preview_file_state(root_fd, &prepared_item.relative)?;
            let previous_record = all_previous_items
                .iter()
                .find(|item| {
                    item.id == prepared_item.record.id && item.path == prepared_item.relative
                })
                .cloned();
            if old_state.is_some() && previous_record.is_none() {
                return Err(format!(
                    "existing target {} has no previous manifest record",
                    prepared_item.relative
                ));
            }
            let new_len = prepared_item.bytes.len() as u64;
            let new_sha256 = sha256_hex(&prepared_item.bytes);
            let staged_relative = format!("{txn_dir_name}/new-{index}.ogg");
            artifacts.push(PreviewTxnArtifact {
                relative: staged_relative.clone(),
                len: new_len,
                sha256: new_sha256.clone(),
            });
            let backup_relative = if let Some(old) = &old_state {
                let backup_relative = format!("{txn_dir_name}/backup-{index}.ogg");
                artifacts.push(PreviewTxnArtifact {
                    relative: backup_relative.clone(),
                    len: old.len,
                    sha256: old.sha256.clone(),
                });
                Some(backup_relative)
            } else {
                None
            };
            targets.push(PreviewTxnTarget {
                relative: prepared_item.relative.clone(),
                record: prepared_item.record.clone(),
                previous_record,
                old: old_state,
                new_len,
                new_sha256,
                staged_relative,
                backup_relative,
            });
        }
        let mut pending_removals = Vec::new();
        for (relative, old_items, intent) in &cleanup_entries {
            if matches!(intent, CleanupIntent::Remove(_)) {
                let state = preview_file_state(root_fd, relative)?.ok_or_else(|| {
                    format!("cleanup target {relative} disappeared before journal creation")
                })?;
                pending_removals.push(PreviewTxnPendingRemoval {
                    relative: relative.clone(),
                    records: old_items.clone(),
                    state,
                });
            }
        }
        let mut created_dirs = BTreeSet::new();
        for prepared_item in &prepared {
            created_dirs.extend(plan_missing_preview_dirs(root_fd, &prepared_item.relative)?);
        }
        if should_save {
            created_dirs.extend(plan_missing_preview_dirs(
                root_fd,
                "previews/.manifest.ogg",
            )?);
        }
        let mut created_dirs: Vec<String> = created_dirs.into_iter().collect();
        created_dirs.sort_by(|left, right| {
            left.split('/')
                .count()
                .cmp(&right.split('/').count())
                .then_with(|| left.cmp(right))
        });
        let manifest_temp = if should_save {
            let digest = new_manifest_digest
                .clone()
                .ok_or("missing manifest digest")?;
            let json = manifest_json.as_ref().ok_or("missing manifest bytes")?;
            Some(PreviewTxnArtifact {
                relative: format!("{PREVIEW_DIR}/.rusty-preview-manifest-{transaction_id}.tmp"),
                len: json.len() as u64,
                sha256: digest,
            })
        } else {
            None
        };
        if !should_save && (!targets.is_empty() || !pending_removals.is_empty()) {
            return Err("cannot publish a transaction with no manifest change".into());
        }
        let journal = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: transaction_id.clone(),
            nonce: transaction_nonce,
            phase: PreviewTxnPhase::Prepared,
            staging_dir_relative: txn_dir_name.clone(),
            manifest: PreviewTxnManifest {
                old: old_manifest_state.clone(),
                new_digest: new_manifest_digest.clone(),
                temp: manifest_temp,
            },
            targets,
            artifacts,
            created_dirs,
            pending_removals,
        };
        validate_journal_structure(&journal, library)?;
        Ok(journal)
    })();
    let journal = match journal_result {
        Ok(journal) => journal,
        Err(error) => {
            eprintln!("FAILED preparing preview transaction: {error}");
            std::process::exit(1);
        }
    };
    if !should_save && journal.targets.is_empty() && journal.pending_removals.is_empty() {
        print_render_summary(&args.root, &counts, &failed_ids);
        if counts.failed > 0 || !missing.is_empty() {
            std::process::exit(1);
        }
        return;
    }
    test_gate("before-journal");
    if let Err(error) = acquire_transaction_journal(root_fd, &journal) {
        eprintln!("FAILED writing preview transaction journal: {error}");
        std::process::exit(1);
    }
    let transaction_result = (|| -> Result<(), TransactionFailure> {
        for directory in &journal.created_dirs {
            ensure_relative_dir(root_fd, directory)?;
        }
        if root_fd.stat(&journal.staging_dir_relative)?.is_some() {
            return Err("staging directory appeared (preserved)".into());
        }
        root_fd.mkdir(&journal.staging_dir_relative)?;
        root_fd.sync()?;
        let txn_dir = root_fd.open_dir(&journal.staging_dir_relative)?;
        let meta = txn_dir.file.metadata().map_err(|e| e.to_string())?;
        record_event(
            root_fd,
            &journal.transaction_id,
            WriterEvent::Staging((meta.dev(), meta.ino())),
        )?;
        for (index, prepared_item) in prepared.iter().enumerate() {
            let target = &journal.targets[index];
            let staged_name =
                artifact_member_name(&target.staged_relative, &journal.staging_dir_relative)?;
            write_owned_file(&txn_dir, &staged_name, &prepared_item.bytes)?;
            let state = file_state_from_parent(&txn_dir, &staged_name, &target.staged_relative)?
                .ok_or_else(|| format!("staged artifact {} missing", target.staged_relative))?;
            if state.len != target.new_len || state.sha256 != target.new_sha256 {
                return Err(format!(
                    "staged artifact {} failed verification",
                    target.staged_relative
                )
                .into());
            }
            if target.old.is_some() {
                let backup_name = artifact_member_name(
                    target
                        .backup_relative
                        .as_ref()
                        .ok_or("missing backup path")?,
                    &journal.staging_dir_relative,
                )?;
                write_backup_file(root_fd, &txn_dir, target, &backup_name)?;
            }
        }
        if let (Some(old), Some(bytes)) = (&journal.manifest.old, &old_manifest_bytes) {
            let relative = old_manifest_artifact_relative(&journal.staging_dir_relative);
            let name = artifact_member_name(&relative, &journal.staging_dir_relative)?;
            write_owned_file(&txn_dir, &name, bytes)?;
            let state = file_state_from_parent(&txn_dir, &name, &relative)?
                .ok_or_else(|| "previous manifest snapshot missing".to_string())?;
            if state.len != old.len || state.sha256 != old.sha256 {
                return Err("previous manifest snapshot failed verification".into());
            }
        }
        if should_save {
            let temp = journal
                .manifest
                .temp
                .as_ref()
                .ok_or("missing manifest temporary")?;
            let json = manifest_json.as_ref().ok_or("missing manifest bytes")?;
            let previews = root_fd
                .open_dir(PREVIEW_DIR)
                .map_err(|error| format!("FAILED writing manifest: {error}"))?;
            let temp_name = artifact_member_name(&temp.relative, PREVIEW_DIR)?;
            let mut guard = OwnedTempFile::create(&previews, &temp_name)
                .map_err(|e| format!("FAILED writing manifest: {e}"))?;
            guard
                .file
                .write_all(json.as_bytes())
                .map_err(|e| e.to_string())?;
            guard.sync_all()?;
            record_event(
                root_fd,
                &journal.transaction_id,
                WriterEvent::Manifest((guard.dev, guard.ino)),
            )?;
            guard.keep();
            previews
                .sync()
                .map_err(|error| format!("FAILED writing manifest: {error}"))?;
        }
        // Stage membership is durable before installation begins.
        test_failpoint("staging-sync")?;
        txn_dir.sync()?;
        update_transaction_journal_phase(root_fd, &journal, PreviewTxnPhase::Installing)?;
        for (index, target) in journal.targets.iter().enumerate() {
            let staged_name =
                artifact_member_name(&target.staged_relative, &journal.staging_dir_relative)?;
            test_failpoint("install-target")?;
            install_staged_target(
                root_fd,
                &txn_dir,
                target,
                &staged_name,
                index,
                &journal.transaction_id,
            )?;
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
                    if let Some(normalized) = normalized_preview_relative(&removal.relative) {
                        expected_physical.insert(normalized);
                    }
                }
                let mut ignored_transaction_entries = BTreeSet::new();
                if let Some(temp) = &journal.manifest.temp {
                    ignored_transaction_entries.insert(temp.relative.clone());
                }
                match preview_ogg_files_ignoring(&args.root, &ignored_transaction_entries) {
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
                return Err(format!("FAILED --set accepted {error}").into());
            }
        }
        test_failpoint("before-publication")?;
        update_transaction_journal_phase(root_fd, &journal, PreviewTxnPhase::PublicationUncertain)?;
        test_gate("before-manifest");
        if !should_save {
            return Err("cannot publish a transaction without a manifest".into());
        }
        let previews = root_fd
            .open_dir(PREVIEW_DIR)
            .map_err(|error| format!("FAILED writing manifest: {error}"))?;
        let temp = journal
            .manifest
            .temp
            .as_ref()
            .ok_or("missing manifest temporary")?;
        let temp_name = artifact_member_name(&temp.relative, PREVIEW_DIR)?;
        let temp_state = file_state_from_parent(&previews, &temp_name, &temp.relative)
            .map_err(|error| format!("FAILED writing manifest: {error}"))?
            .ok_or_else(|| "FAILED writing manifest: temporary disappeared".to_string())?;
        if temp_state.len != temp.len || temp_state.sha256 != temp.sha256 {
            return Err("FAILED writing manifest: temporary changed".into());
        }
        let mut prepared_journal = journal.clone();
        let proof = verify_transaction_trust(root_fd, &mut prepared_journal)?;
        check_manifest_temp(&previews, &temp_name, temp, &proof)?;
        test_failpoint("manifest-rename")?;
        previews
            .rename(&temp_name, "manifest.json")
            .map_err(|error| {
                TransactionFailure::Rollback(format!("FAILED writing manifest: {error}"))
            })?;
        if let Err(error) = test_failpoint("manifest-sync") {
            return Err(TransactionFailure::PublicationUncertain(format!(
                "FAILED synchronising published manifest: {error}"
            )));
        }
        previews.sync().map_err(|error| {
            TransactionFailure::PublicationUncertain(format!(
                "FAILED synchronising published manifest: {error}"
            ))
        })?;
        Ok(())
    })();
    match transaction_result {
        Ok(()) => {}
        Err(TransactionFailure::Rollback(error)) => abort_transaction(
            root_fd,
            library,
            format!("FAILED preview transaction: {error}"),
        ),
        Err(TransactionFailure::PublicationUncertain(error)) => {
            eprintln!(
                "FAILED preview publication durability uncertain (evidence preserved): {error}"
            );
            print_render_summary(&args.root, &counts, &failed_ids);
            std::process::exit(1);
        }
    }
    if let Err(error) =
        update_transaction_journal_phase(root_fd, &journal, PreviewTxnPhase::DurablyCommitted)
    {
        eprintln!("FAILED finalizing preview publication (evidence preserved): {error}");
        print_render_summary(&args.root, &counts, &failed_ids);
        std::process::exit(1);
    }
    match recover_preview_transaction_locked(root_fd, library) {
        Ok(true) => {}
        Ok(false) => {
            eprintln!("FAILED post-publication preview cleanup: transaction journal disappeared");
            print_render_summary(&args.root, &counts, &failed_ids);
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("FAILED post-publication preview cleanup (evidence preserved): {error}");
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
