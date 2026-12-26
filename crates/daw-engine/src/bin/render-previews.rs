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

const PREVIEW_TXN_JOURNAL: &str = ".rusty-preview-transaction.json";
const PREVIEW_TXN_DIR_PREFIX: &str = ".rusty-preview-txn-";
const PREVIEW_TXN_VERSION: u32 = 3;
const MAX_TXN_JOURNAL_BYTES: usize = 4 * 1024 * 1024;
const MAX_TXN_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
const PREVIEW_OLD_MANIFEST_ARTIFACT: &str = "old-manifest.json";
const PREVIEW_TRUST_VERSION: u32 = 1;
const MAX_TRUST_RECORD_BYTES: u64 = MAX_TXN_JOURNAL_BYTES as u64;

fn is_journal_temp_name(name: &str) -> bool {
    name.starts_with(&format!("{PREVIEW_TXN_JOURNAL}.tmp-"))
        || name.starts_with(&format!("{PREVIEW_TXN_JOURNAL}.phase-"))
        || name.starts_with(&format!("{PREVIEW_TXN_JOURNAL}.commit-"))
}

fn is_install_temp_name(name: &str) -> bool {
    name.starts_with(".rusty-preview-install-") && name.ends_with(".tmp")
}

fn is_restore_temp_name(name: &str) -> bool {
    name.starts_with(".rusty-preview-restore-") && name.ends_with(".tmp")
}

fn is_transaction_artifact_name(name: &str) -> bool {
    name == PREVIEW_TXN_JOURNAL
        || name.starts_with(PREVIEW_TXN_DIR_PREFIX)
        || is_journal_temp_name(name)
        || (name.starts_with(".rusty-preview-manifest-") && name.ends_with(".tmp"))
        || is_install_temp_name(name)
        || is_restore_temp_name(name)
}

fn old_manifest_artifact_relative(staging_dir: &str) -> String {
    format!("{staging_dir}/{PREVIEW_OLD_MANIFEST_ARTIFACT}")
}

fn install_temp_name(transaction_id: &str, index: usize) -> String {
    format!(".rusty-preview-install-{transaction_id}-{index}.tmp")
}

fn restore_temp_name(transaction_id: &str, index: usize) -> String {
    format!(".rusty-preview-restore-{transaction_id}-{index}.tmp")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EntryStat {
    is_file: bool,
    is_dir: bool,
    is_symlink: bool,
    dev: u64,
    ino: u64,
    len: u64,
}

/// Small Linux descriptor-relative directory helper. Recovery and
/// installation only mutate files through a directory descriptor opened with
/// O_NOFOLLOW, so a symlink swapped into a parent or leaf path cannot redirect
/// a read, rename, unlink or recursive removal outside the content tree.
struct DirFd {
    file: std::fs::File,
}

impl DirFd {
    fn open_path(path: &Path) -> Result<Self, String> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|error| format!("open directory {}: {error}", path.display()))?;
        Ok(Self { file })
    }

    fn raw_fd(&self) -> i32 {
        use std::os::fd::AsRawFd as _;
        self.file.as_raw_fd()
    }

    fn check_component(name: &str) -> Result<CString, String> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(format!("invalid transaction path component {name:?}"));
        }
        CString::new(name).map_err(|_| format!("invalid transaction path component {name:?}"))
    }

    fn open_dir_optional(&self, name: &str) -> Result<Option<Self>, String> {
        let c_name = Self::check_component(name)?;
        // SAFETY: self.file is an open directory owned by this DirFd, so its descriptor
        // is valid for the call. c_name is NUL-terminated and lives past it.
        let fd = unsafe {
            libc::openat(
                self.raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 {
            return Ok(Some(Self {
                // SAFETY: openat returned a new descriptor (fd >= 0) that nothing else owns,
                // so this File becomes its only owner.
                file: unsafe { std::fs::File::from_raw_fd(fd) },
            }));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(format!(
                "open directory {name:?} without following links: {error}"
            ))
        }
    }

    fn open_dir(&self, name: &str) -> Result<Self, String> {
        self.open_dir_optional(name)?
            .ok_or_else(|| format!("missing directory {name:?}"))
    }

    fn open_file(&self, name: &str) -> Result<std::fs::File, String> {
        let c_name = Self::check_component(name)?;
        // SAFETY: same invariant as open_dir_optional: a valid directory descriptor
        // and a NUL-terminated name that outlives the call.
        let fd = unsafe {
            libc::openat(
                self.raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(format!(
                "open regular file {name:?} without following links: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: fd >= 0 was checked above, so openat returned a new descriptor
        // that this File now owns alone.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    fn create_file(&self, name: &str, mode: libc::mode_t) -> Result<std::fs::File, String> {
        let c_name = Self::check_component(name)?;
        // SAFETY: valid directory descriptor from self.file and a NUL-terminated name.
        // O_EXCL with O_NOFOLLOW makes the create fail rather than follow a link.
        let fd = unsafe {
            libc::openat(
                self.raw_fd(),
                c_name.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                mode,
            )
        };
        if fd < 0 {
            return Err(format!(
                "create private file {name:?}: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: fd >= 0 was checked above, so this File is the sole owner.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    fn stat(&self, name: &str) -> Result<Option<EntryStat>, String> {
        use std::mem::MaybeUninit;
        let c_name = Self::check_component(name)?;
        let mut stat = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: valid directory descriptor and NUL-terminated name. stat is only read
        // after the call returns 0, which means the kernel wrote it.
        let result = unsafe {
            libc::fstatat(
                self.raw_fd(),
                c_name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(format!("inspect {name:?}: {error}"));
        }
        // SAFETY: result == 0 returned above, so fstatat has initialized the struct.
        let stat = unsafe { stat.assume_init() };
        let kind = stat.st_mode & libc::S_IFMT;
        Ok(Some(EntryStat {
            is_file: kind == libc::S_IFREG,
            is_dir: kind == libc::S_IFDIR,
            is_symlink: kind == libc::S_IFLNK,
            dev: stat.st_dev,
            ino: stat.st_ino,
            len: u64::try_from(stat.st_size).unwrap_or(0),
        }))
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let c_from = Self::check_component(from)?;
        let c_to = Self::check_component(to)?;
        let result =
            // SAFETY: both calls use this DirFd's valid descriptor and NUL-terminated names
            // that stay alive for the call.
            unsafe { libc::renameat(self.raw_fd(), c_from.as_ptr(), self.raw_fd(), c_to.as_ptr()) };
        if result == 0 {
            Ok(())
        } else {
            Err(format!(
                "rename {from:?} to {to:?}: {}",
                std::io::Error::last_os_error()
            ))
        }
    }

    fn hard_link(&self, from: &str, to: &str) -> Result<(), String> {
        let c_from = Self::check_component(from)?;
        let c_to = Self::check_component(to)?;
        // SAFETY: both calls use this DirFd's valid descriptor and NUL-terminated names
        // that stay alive for the call. Flags 0 means no symlink following.
        let result = unsafe {
            libc::linkat(
                self.raw_fd(),
                c_from.as_ptr(),
                self.raw_fd(),
                c_to.as_ptr(),
                0,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(format!(
                "link {from:?} to {to:?}: {}",
                std::io::Error::last_os_error()
            ))
        }
    }

    fn unlink(&self, name: &str) -> Result<(), String> {
        let c_name = Self::check_component(name)?;
        // SAFETY: valid directory descriptor and NUL-terminated name. Flags 0 removes files only.
        let result = unsafe { libc::unlinkat(self.raw_fd(), c_name.as_ptr(), 0) };
        if result == 0 {
            Ok(())
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::NotFound {
                Ok(())
            } else {
                Err(format!("remove {name:?}: {error}"))
            }
        }
    }

    fn remove_dir(&self, name: &str) -> Result<(), String> {
        let c_name = Self::check_component(name)?;
        // SAFETY: valid directory descriptor and NUL-terminated name. The kernel refuses
        // AT_REMOVEDIR unless the directory is empty, so it cannot remove a tree.
        let result = unsafe { libc::unlinkat(self.raw_fd(), c_name.as_ptr(), libc::AT_REMOVEDIR) };
        if result == 0 {
            Ok(())
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::NotFound {
                Ok(())
            } else {
                Err(format!("remove directory {name:?}: {error}"))
            }
        }
    }

    fn mkdir(&self, name: &str) -> Result<(), String> {
        let c_name = Self::check_component(name)?;
        // SAFETY: valid directory descriptor and NUL-terminated name. EEXIST is handled below.
        let result = unsafe { libc::mkdirat(self.raw_fd(), c_name.as_ptr(), 0o755) };
        if result == 0 {
            Ok(())
        } else {
            let error = std::io::Error::last_os_error();
            Err(format!("create directory {name:?}: {error}"))
        }
    }

    fn sync(&self) -> Result<(), String> {
        self.file
            .sync_all()
            .map_err(|error| format!("sync directory: {error}"))
    }

    fn entries(&self) -> Result<Vec<String>, String> {
        let path = PathBuf::from(format!("/proc/self/fd/{}", self.raw_fd()));
        let mut names = Vec::new();
        for entry in std::fs::read_dir(path).map_err(|error| format!("list directory: {error}"))? {
            let entry = entry.map_err(|error| format!("list directory entry: {error}"))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    fn path(&self) -> Result<PathBuf, String> {
        let link = format!("/proc/self/fd/{}", self.raw_fd());
        let path = std::fs::read_link(&link)
            .map_err(|error| format!("resolve content root descriptor: {error}"))?;
        if path.to_string_lossy().ends_with(" (deleted)") {
            return Err("content root directory was deleted".into());
        }
        Ok(std::fs::canonicalize(&path).unwrap_or(path))
    }

    fn lock_exclusive(&self) -> Result<(), String> {
        #[cfg(feature = "test-gates")]
        if let Some(marker) = std::env::var_os("RUSTY_PREVIEW_TEST_LOCK_MARKER") {
            loop {
                let result = unsafe { libc::flock(self.raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
                if result == 0 {
                    return Ok(());
                }
                let error = std::io::Error::last_os_error();
                if error.kind() == ErrorKind::Interrupted {
                    continue;
                }
                if error.kind() == ErrorKind::WouldBlock {
                    let _ = std::fs::write(&marker, b"contended\n");
                    break;
                }
                return Err(format!("lock content root for writing: {error}"));
            }
        }
        loop {
            // SAFETY: self.file keeps the descriptor open for the lock call. EINTR is retried below.
            let result = unsafe { libc::flock(self.raw_fd(), libc::LOCK_EX) };
            if result == 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("lock content root for writing: {error}"));
        }
    }

    fn try_lock_shared(&self) -> Result<bool, String> {
        loop {
            // SAFETY: self.file keeps the descriptor open for the lock call. EINTR is retried below.
            let result = unsafe { libc::flock(self.raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
            if result == 0 {
                return Ok(true);
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            if error.kind() == ErrorKind::WouldBlock {
                return Ok(false);
            }
            return Err(format!("lock content root for reading: {error}"));
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PreviewTxnFileState {
    dev: u64,
    ino: u64,
    len: u64,
    sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PreviewTxnManifest {
    old: Option<PreviewTxnFileState>,
    new_digest: Option<String>,
    temp: Option<PreviewTxnArtifact>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PreviewTxnArtifact {
    relative: String,
    len: u64,
    sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct PreviewTxnTarget {
    relative: String,
    record: PreviewItem,
    previous_record: Option<PreviewItem>,
    old: Option<PreviewTxnFileState>,
    new_len: u64,
    new_sha256: String,
    staged_relative: String,
    backup_relative: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct PreviewTxnPendingRemoval {
    relative: String,
    records: Vec<PreviewItem>,
    state: PreviewTxnFileState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PreviewTxnPhase {
    Prepared,
    Installing,
    PublicationUncertain,
    DurablyCommitted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct PreviewTxnJournal {
    version: u32,
    transaction_id: String,
    nonce: String,
    phase: PreviewTxnPhase,
    staging_dir_relative: String,
    manifest: PreviewTxnManifest,
    targets: Vec<PreviewTxnTarget>,
    artifacts: Vec<PreviewTxnArtifact>,
    created_dirs: Vec<String>,
    pending_removals: Vec<PreviewTxnPendingRemoval>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PreviewTrustRecord {
    version: u32,
    transaction_id: String,
    journal_sha256: String,
    nonce: String,
    old_manifest_sha256: Option<String>,
    new_manifest_digest: Option<String>,
    staging_dir_relative: String,
}

struct ValidatedJournal {
    dir_name: String,
    artifacts: BTreeMap<String, PreviewTxnArtifact>,
    manifest_temp_name: Option<String>,
}

struct ArtifactInspection {
    dir: Option<DirFd>,
    present: BTreeSet<String>,
}

fn sha256_is_valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_transaction_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn transaction_identity_sha256(journal: &PreviewTxnJournal) -> Result<String, String> {
    Ok(sha256_hex(
        serialized_transaction_journal(journal)?.as_bytes(),
    ))
}

fn serialized_transaction_journal(journal: &PreviewTxnJournal) -> Result<String, String> {
    let json = serde_json::to_string_pretty(journal)
        .map_err(|error| format!("Serialise preview transaction: {error}"))?;
    if json.len() > MAX_TXN_JOURNAL_BYTES {
        return Err(format!(
            "preview transaction journal exceeds {MAX_TXN_JOURNAL_BYTES} byte limit before acquisition"
        ));
    }
    Ok(json)
}

// The package never supplies a trust directory. Refuse missing, shared or
// redirected writer state; in particular never bootstrap trust inside a pack.
fn trust_directory(root: &DirFd, create: bool) -> Result<Option<DirFd>, String> {
    use std::os::unix::fs::DirBuilderExt as _;
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .ok_or("no user cache directory for transaction ownership records")?;
    let root_path = root.path()?;
    if !base.is_absolute() || base.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("transaction cache must be an absolute path without '..'".into());
    }
    let meta = root.file.metadata().map_err(|e| e.to_string())?;
    let key = sha256_hex(format!("{:?}:{}:{}", root_path, meta.dev(), meta.ino()).as_bytes());
    let cache = base.join("rusty/preview-transactions").join(key);
    let mut path = PathBuf::new();
    for part in cache.components() {
        path.push(part);
        if path.starts_with(&root_path) {
            return Err("transaction ownership records must be outside the content root".into());
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(format!("create writer cache: {error}")),
                }
                DirFd::open_path(path.parent().ok_or("missing cache parent")?)?.sync()?;
                std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?
            }
            Err(error) => return Err(format!("inspect writer cache: {error}")),
        };
        let user = unsafe { libc::geteuid() };
        if !meta.is_dir()
            || (meta.uid() != user && meta.uid() != 0)
            || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
            || (path == cache && (meta.uid() != user || meta.mode() & 0o077 != 0))
        {
            return Err(format!(
                "unsafe transaction cache component {}",
                path.display()
            ));
        }
    }
    DirFd::open_path(&cache).map(Some)
}

fn random_transaction_nonce() -> String {
    use std::io::Read as _;
    let mut bytes = [0_u8; 16];
    if let Ok(mut source) = std::fs::File::open("/dev/urandom")
        && source.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    sha256_hex(format!("{}-{nanos}", std::process::id()).as_bytes())[..32].to_string()
}

// Keep the package journal immutable. Only the independent writer log can
// advance its phase or attest to an inode before a destination-local rename.
// Each line is synced before the corresponding destructive step. An unreadable
// or torn log is a refusal, never permission to infer ownership from a name.
type FileId = (u64, u64);

#[derive(Debug, Serialize, Deserialize)]
enum WriterEvent {
    Staging(FileId),
    Manifest(FileId),
    Install(usize, FileId),
    Phase(PreviewTxnPhase),
}

#[derive(Default)]
struct WriterEvidence {
    staging: Option<FileId>,
    manifest: Option<FileId>,
    installed: BTreeMap<usize, FileId>,
}

fn write_transaction_trust_record(root: &DirFd, journal: &PreviewTxnJournal) -> Result<(), String> {
    let dir = trust_directory(root, true)?.ok_or("missing writer cache")?;
    let name = format!("{}.jsonl", journal.transaction_id);
    let record = PreviewTrustRecord {
        version: PREVIEW_TRUST_VERSION,
        transaction_id: journal.transaction_id.clone(),
        journal_sha256: transaction_identity_sha256(journal)?,
        nonce: journal.nonce.clone(),
        old_manifest_sha256: journal.manifest.old.as_ref().map(|old| old.sha256.clone()),
        new_manifest_digest: journal.manifest.new_digest.clone(),
        staging_dir_relative: journal.staging_dir_relative.clone(),
    };
    let mut guard = OwnedTempFile::create_with_mode(&dir, &name, 0o600)?;
    let text = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    writeln!(guard.file, "{text}").map_err(|e| e.to_string())?;
    guard.sync_all()?;
    dir.sync()?;
    guard.keep();
    Ok(())
}

fn writer_log(root: &DirFd, id: &str, append: bool) -> Result<std::fs::File, String> {
    let missing = "transaction journal lacks a trusted writer ownership record (preserved)";
    let dir = trust_directory(root, false)?.ok_or(missing)?;
    let name = format!("{id}.jsonl");
    let stat = dir.stat(&name)?.ok_or(missing)?;
    if !stat.is_file || stat.is_symlink {
        return Err(missing.into());
    }
    let c_name = DirFd::check_component(&name)?;
    let access = if append {
        libc::O_WRONLY | libc::O_APPEND
    } else {
        libc::O_RDONLY
    };
    let fd = unsafe {
        libc::openat(
            dir.raw_fd(),
            c_name.as_ptr(),
            access | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(format!(
            "open transaction ownership record: {}",
            std::io::Error::last_os_error()
        ));
    }
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.len() > MAX_TRUST_RECORD_BYTES
    {
        return Err("unsafe transaction ownership record (preserved)".into());
    }
    Ok(file)
}

fn record_event(root: &DirFd, id: &str, event: WriterEvent) -> Result<(), String> {
    let mut file = writer_log(root, id, true)?;
    let line = serde_json::to_string(&event).map_err(|e| e.to_string())? + "\n";
    if file.metadata().map_err(|e| e.to_string())?.len() + line.len() as u64
        > MAX_TRUST_RECORD_BYTES
    {
        return Err("transaction ownership record exceeds limit".into());
    }
    file.write_all(line.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("persist transaction ownership: {e}"))
}

fn remove_transaction_trust_record(root: &DirFd, id: &str) -> Result<(), String> {
    if let Some(dir) = trust_directory(root, false)? {
        dir.unlink(&format!("{id}.jsonl"))?;
        dir.sync()?;
    }
    Ok(())
}

fn preview_parent_parts(relative: &str) -> Result<(Vec<String>, String), String> {
    let Some(normalized) = normalized_preview_relative(relative) else {
        return Err(format!("unsafe preview member path {relative:?}"));
    };
    if normalized != relative {
        return Err(format!("non-normal preview member path {relative:?}"));
    }
    let parts: Vec<String> = Path::new(relative)
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_string_lossy().into_owned(),
            _ => unreachable!("normalized preview path has only normal components"),
        })
        .collect();
    let file = parts
        .last()
        .cloned()
        .ok_or_else(|| format!("preview path has no file component: {relative}"))?;
    Ok((parts[..parts.len() - 1].to_vec(), file))
}

fn open_dir_chain(root: &DirFd, parts: &[String]) -> Result<Option<DirFd>, String> {
    let mut current: Option<DirFd> = None;
    for part in parts {
        let next = match &current {
            Some(dir) => dir.open_dir_optional(part)?,
            None => root.open_dir_optional(part)?,
        };
        match next {
            Some(dir) => current = Some(dir),
            None => return Ok(None),
        }
    }
    Ok(current)
}

fn open_preview_parent(root: &DirFd, relative: &str) -> Result<Option<(DirFd, String)>, String> {
    let (dirs, file) = preview_parent_parts(relative)?;
    let Some(dir) = open_dir_chain(root, &dirs)? else {
        return Ok(None);
    };
    Ok(Some((dir, file)))
}

fn plan_missing_preview_dirs(root: &DirFd, relative: &str) -> Result<Vec<String>, String> {
    let (dirs, _file) = preview_parent_parts(relative)?;
    let mut current: Option<DirFd> = None;
    for (index, part) in dirs.iter().enumerate() {
        let next = match &current {
            Some(dir) => dir.open_dir_optional(part)?,
            None => root.open_dir_optional(part)?,
        };
        match next {
            Some(dir) => current = Some(dir),
            None => {
                let mut missing = Vec::new();
                for offset in index..dirs.len() {
                    missing.push(dirs[..=offset].join("/"));
                }
                return Ok(missing);
            }
        }
    }
    Ok(Vec::new())
}

fn ensure_relative_dir(root: &DirFd, relative: &str) -> Result<DirFd, String> {
    if relative.is_empty() || relative.starts_with('/') {
        return Err(format!("unsafe transaction directory {relative:?}"));
    }
    let mut current: Option<DirFd> = None;
    for part in relative.split('/') {
        let existing = match &current {
            Some(dir) => dir.open_dir_optional(part)?,
            None => root.open_dir_optional(part)?,
        };
        let next = match existing {
            Some(dir) => dir,
            None => match &current {
                Some(dir) => {
                    dir.mkdir(part)?;
                    dir.sync()?;
                    dir.open_dir(part)?
                }
                None => {
                    root.mkdir(part)?;
                    root.sync()?;
                    root.open_dir(part)?
                }
            },
        };
        current = Some(next);
    }
    current.ok_or_else(|| format!("empty transaction directory {relative:?}"))
}

fn read_file_state(file: &mut std::fs::File, label: &str) -> Result<PreviewTxnFileState, String> {
    use std::io::Read as _;
    let metadata = file
        .metadata()
        .map_err(|error| format!("metadata {label}: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("{label} is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take((MAX_TXN_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read {label}: {error}"))?;
    if bytes.len() > MAX_TXN_PREVIEW_BYTES {
        return Err(format!("{label} exceeds preview size limit"));
    }
    Ok(PreviewTxnFileState {
        dev: metadata.dev(),
        ino: metadata.ino(),
        len: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
    })
}

fn file_state_from_parent(
    parent: &DirFd,
    name: &str,
    label: &str,
) -> Result<Option<PreviewTxnFileState>, String> {
    let Some(stat) = parent.stat(name)? else {
        return Ok(None);
    };
    if stat.is_symlink || !stat.is_file {
        return Err(format!("{label} is not a regular file"));
    }
    let mut file = parent.open_file(name)?;
    read_file_state(&mut file, label).map(Some)
}

fn preview_file_state(root: &DirFd, relative: &str) -> Result<Option<PreviewTxnFileState>, String> {
    let Some((parent, file)) = open_preview_parent(root, relative)? else {
        return Ok(None);
    };
    file_state_from_parent(&parent, &file, relative)
}

fn manifest_file_state(root: &DirFd) -> Result<Option<PreviewTxnFileState>, String> {
    let Some(previews) = root.open_dir_optional(PREVIEW_DIR)? else {
        return Ok(None);
    };
    file_state_from_parent(&previews, "manifest.json", "previews/manifest.json")
}

fn valid_file_state(state: &PreviewTxnFileState) -> bool {
    state.len > 0 && sha256_is_valid(&state.sha256)
}

fn artifact_member_name(relative: &str, dir_name: &str) -> Result<String, String> {
    let prefix = format!("{dir_name}/");
    let Some(rest) = relative.strip_prefix(&prefix) else {
        return Err(format!(
            "artifact {relative:?} is outside transaction directory {dir_name}"
        ));
    };
    if rest.is_empty() || rest.contains('/') || rest == "." || rest == ".." {
        return Err(format!("invalid transaction artifact path {relative:?}"));
    }
    Ok(rest.to_string())
}

fn validate_journal_structure(
    journal: &PreviewTxnJournal,
    library: &ContentLibrary,
) -> Result<ValidatedJournal, String> {
    if journal.version != PREVIEW_TXN_VERSION {
        return Err(format!(
            "unsupported preview transaction version {} (preserved)",
            journal.version
        ));
    }
    if !valid_transaction_id(&journal.transaction_id) {
        return Err("invalid preview transaction identifier".into());
    }
    if journal.nonce.len() < 32
        || journal.nonce.len() > 128
        || !journal.nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("invalid preview transaction nonce".into());
    }
    let expected_dir = format!("{PREVIEW_TXN_DIR_PREFIX}{}", journal.transaction_id);
    if journal.staging_dir_relative != expected_dir {
        return Err(format!(
            "transaction staging directory {:?} does not match transaction identity",
            journal.staging_dir_relative
        ));
    }
    let mut artifacts = BTreeMap::new();
    for artifact in &journal.artifacts {
        artifact_member_name(&artifact.relative, &expected_dir)?;
        if artifact.len == 0 || !sha256_is_valid(&artifact.sha256) {
            return Err(format!(
                "invalid transaction artifact metadata for {}",
                artifact.relative
            ));
        }
        if artifacts
            .insert(artifact.relative.clone(), artifact.clone())
            .is_some()
        {
            return Err(format!(
                "duplicate transaction artifact {}",
                artifact.relative
            ));
        }
    }

    let mut expected_artifacts = BTreeMap::new();
    let mut seen_targets = BTreeSet::new();
    let mut seen_target_ids = BTreeSet::new();
    for target in &journal.targets {
        preview_parent_parts(&target.relative)?;
        if !seen_targets.insert(target.relative.clone()) {
            return Err(format!("duplicate transaction target {}", target.relative));
        }
        if !seen_target_ids.insert(target.record.id.clone()) {
            return Err(format!(
                "duplicate transaction target record {}",
                target.record.id
            ));
        }
        let generated = validated_generated_path(&target.record, library).ok_or_else(|| {
            format!(
                "transaction target {} is not an independently validated generated preview record",
                target.relative
            )
        })?;
        if generated != target.relative || target.record.path != target.relative {
            return Err(format!(
                "transaction target record path does not match {}",
                target.relative
            ));
        }
        if target.record.silent
            || target.new_len == 0
            || !sha256_is_valid(&target.new_sha256)
            || target.record.bytes != target.new_len
            || !target.record.duration_s.is_finite()
            || target.record.duration_s <= 0.0
        {
            return Err(format!(
                "transaction target {} has invalid new file metadata",
                target.relative
            ));
        }
        artifact_member_name(&target.staged_relative, &expected_dir)?;
        if expected_artifacts
            .insert(
                target.staged_relative.clone(),
                PreviewTxnArtifact {
                    relative: target.staged_relative.clone(),
                    len: target.new_len,
                    sha256: target.new_sha256.clone(),
                },
            )
            .is_some()
        {
            return Err(format!(
                "duplicate staged artifact {}",
                target.staged_relative
            ));
        }
        match (
            &target.old,
            &target.previous_record,
            &target.backup_relative,
        ) {
            (Some(old), Some(previous), Some(backup_relative)) => {
                if !valid_file_state(old) {
                    return Err(format!(
                        "transaction target {} has invalid previous file metadata",
                        target.relative
                    ));
                }
                if validated_generated_path(previous, library).as_deref()
                    != Some(target.relative.as_str())
                    || previous.path != target.relative
                {
                    return Err(format!(
                        "transaction target {} previous record is not independently valid",
                        target.relative
                    ));
                }
                artifact_member_name(backup_relative, &expected_dir)?;
                if expected_artifacts
                    .insert(
                        backup_relative.clone(),
                        PreviewTxnArtifact {
                            relative: backup_relative.clone(),
                            len: old.len,
                            sha256: old.sha256.clone(),
                        },
                    )
                    .is_some()
                {
                    return Err(format!("duplicate backup artifact {backup_relative}"));
                }
            }
            (None, Some(previous), None) => {
                if validated_generated_path(previous, library).as_deref()
                    != Some(target.relative.as_str())
                    || previous.path != target.relative
                {
                    return Err(format!(
                        "transaction target {} previous record is not independently valid",
                        target.relative
                    ));
                }
            }
            (None, None, None) => {}
            _ => {
                return Err(format!(
                    "transaction target {} has inconsistent previous-record/backup metadata",
                    target.relative
                ));
            }
        }
        if journal.manifest.old.is_none() && target.previous_record.is_some() {
            return Err(format!(
                "transaction target {} has a previous record without a previous manifest",
                target.relative
            ));
        }
    }

    let mut seen_dirs = BTreeSet::new();
    for relative in &journal.created_dirs {
        if relative.is_empty() || relative.starts_with('/') || !seen_dirs.insert(relative.clone()) {
            return Err(format!(
                "invalid transaction created directory {relative:?}"
            ));
        }
        let parts: Vec<_> = relative.split('/').collect();
        if parts.first().copied() != Some(PREVIEW_DIR)
            || parts
                .iter()
                .any(|part| part.is_empty() || *part == "." || *part == "..")
            || parts
                .iter()
                .any(|part| part.starts_with(PREVIEW_TXN_DIR_PREFIX))
            || parts.iter().any(|part| is_transaction_artifact_name(part))
        {
            return Err(format!("unsafe transaction created directory {relative:?}"));
        }
        let prefix = format!("{relative}/");
        let supports_new_target = journal
            .targets
            .iter()
            .any(|target| target.old.is_none() && target.relative.starts_with(&prefix));
        let conflicts_with_existing = journal
            .targets
            .iter()
            .any(|target| target.old.is_some() && target.relative.starts_with(&prefix))
            || journal
                .pending_removals
                .iter()
                .any(|removal| removal.relative.starts_with(&prefix));
        if !supports_new_target || conflicts_with_existing {
            return Err(format!(
                "transaction created directory {relative:?} is not corroborated by a new target"
            ));
        }
    }

    let mut seen_removals = BTreeSet::new();
    for removal in &journal.pending_removals {
        preview_parent_parts(&removal.relative)?;
        if !seen_removals.insert(removal.relative.clone())
            || seen_targets.contains(&removal.relative)
            || removal.records.is_empty()
            || !valid_file_state(&removal.state)
        {
            return Err(format!(
                "invalid transaction pending removal {}",
                removal.relative
            ));
        }
        for record in &removal.records {
            if validated_generated_path(record, library).as_deref()
                != Some(removal.relative.as_str())
                || record.path != removal.relative
            {
                return Err(format!(
                    "transaction pending removal {} has an unvalidated record",
                    removal.relative
                ));
            }
        }
    }

    let manifest_temp_name = match (
        &journal.manifest.old,
        &journal.manifest.new_digest,
        &journal.manifest.temp,
    ) {
        (Some(old), Some(new_digest), Some(temp)) => {
            if !valid_file_state(old) || !sha256_is_valid(new_digest) {
                return Err("invalid transaction manifest state metadata".into());
            }
            let expected = format!(
                "{PREVIEW_DIR}/.rusty-preview-manifest-{}.tmp",
                journal.transaction_id
            );
            if temp.relative != expected || temp.len == 0 || temp.sha256 != *new_digest {
                return Err("transaction manifest temporary artifact is inconsistent".into());
            }
            Some(format!(
                ".rusty-preview-manifest-{}.tmp",
                journal.transaction_id
            ))
        }
        (None, Some(new_digest), Some(temp)) => {
            if !sha256_is_valid(new_digest) {
                return Err("invalid transaction manifest digest".into());
            }
            let expected = format!(
                "{PREVIEW_DIR}/.rusty-preview-manifest-{}.tmp",
                journal.transaction_id
            );
            if temp.relative != expected || temp.len == 0 || temp.sha256 != *new_digest {
                return Err("transaction manifest temporary artifact is inconsistent".into());
            }
            Some(format!(
                ".rusty-preview-manifest-{}.tmp",
                journal.transaction_id
            ))
        }
        (None, None, None) => None,
        _ => return Err("inconsistent transaction manifest journal metadata".into()),
    };
    if let Some(old) = &journal.manifest.old {
        let relative = old_manifest_artifact_relative(&expected_dir);
        if expected_artifacts
            .insert(
                relative.clone(),
                PreviewTxnArtifact {
                    relative,
                    len: old.len,
                    sha256: old.sha256.clone(),
                },
            )
            .is_some()
        {
            return Err("duplicate old-manifest artifact".into());
        }
    } else if !journal.pending_removals.is_empty() {
        return Err("pending removals require a previous manifest".into());
    }
    if artifacts != expected_artifacts {
        return Err("transaction artifact list does not match target membership".into());
    }

    Ok(ValidatedJournal {
        dir_name: expected_dir,
        artifacts,
        manifest_temp_name,
    })
}

fn write_transaction_journal_file(root: &DirFd, journal_json: &str) -> Result<(), String> {
    if root.stat(PREVIEW_TXN_JOURNAL)?.is_some() {
        return Err(format!(
            "transaction journal {PREVIEW_TXN_JOURNAL} already exists (preserved)"
        ));
    }
    for sequence in 0..1024_u32 {
        let temporary = format!(
            "{PREVIEW_TXN_JOURNAL}.tmp-{}-{sequence}",
            std::process::id()
        );
        if root.stat(&temporary)?.is_some() {
            continue;
        }
        let mut guard = OwnedTempFile::create(root, &temporary)?;
        if let Err(error) = guard.file.write_all(journal_json.as_bytes()) {
            return Err(format!("Write {}: {error}", temporary));
        }
        if let Err(error) = guard.sync_all() {
            return Err(format!("Write {}: {error}", temporary));
        }
        if !guard.still_owned_by_parent(root)? {
            return Err("journal temporary was replaced".into());
        }
        match root.hard_link(&temporary, PREVIEW_TXN_JOURNAL) {
            Ok(()) => {
                if !guard.still_owned_by_parent(root)? {
                    return Err("journal temporary was replaced".into());
                }
                root.unlink(&temporary)?;
                guard.keep();
                test_failpoint("journal-sync")?;
                root.sync()?;
                return Ok(());
            }
            Err(error) => {
                return Err(format!(
                    "Acquire journal {PREVIEW_TXN_JOURNAL} without overwriting: {error}"
                ));
            }
        }
    }
    Err("could not create a temporary transaction journal".into())
}

fn acquire_transaction_journal(root: &DirFd, journal: &PreviewTxnJournal) -> Result<(), String> {
    if journal.phase != PreviewTxnPhase::Prepared {
        return Err("new preview transactions must start in the prepared phase".into());
    }
    let json = serialized_transaction_journal(journal)?;
    if root.stat(PREVIEW_TXN_JOURNAL)?.is_some() {
        return Err(format!(
            "transaction journal {PREVIEW_TXN_JOURNAL} already exists (preserved)"
        ));
    }
    write_transaction_trust_record(root, journal)?;
    match write_transaction_journal_file(root, &json) {
        Ok(()) => Ok(()),
        Err(error) => {
            // The link may already be visible when unlink or directory sync failed.
            if matches!(root.stat(PREVIEW_TXN_JOURNAL), Ok(None)) {
                let _ = remove_transaction_trust_record(root, &journal.transaction_id);
            }
            Err(error)
        }
    }
}

fn update_transaction_journal_phase(
    root: &DirFd,
    journal: &PreviewTxnJournal,
    phase: PreviewTxnPhase,
) -> Result<(), String> {
    record_event(root, &journal.transaction_id, WriterEvent::Phase(phase))
}

fn read_transaction_journal(root: &DirFd) -> Result<Option<PreviewTxnJournal>, String> {
    use std::io::Read as _;
    let Some(stat) = root.stat(PREVIEW_TXN_JOURNAL)? else {
        return Ok(None);
    };
    if stat.is_symlink || !stat.is_file {
        return Err(format!(
            "transaction journal {PREVIEW_TXN_JOURNAL} is not a regular file (preserved)"
        ));
    }
    let file = root.open_file(PREVIEW_TXN_JOURNAL)?;
    let mut bytes = Vec::new();
    file.take((MAX_TXN_JOURNAL_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Read {PREVIEW_TXN_JOURNAL}: {error}"))?;
    if bytes.len() > MAX_TXN_JOURNAL_BYTES {
        return Err(format!(
            "transaction journal exceeds {MAX_TXN_JOURNAL_BYTES} byte limit (preserved)"
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        format!("transaction journal {PREVIEW_TXN_JOURNAL} is not UTF-8 (preserved)")
    })?;
    let journal: PreviewTxnJournal = serde_json::from_str(&text)
        .map_err(|error| format!("Parse {PREVIEW_TXN_JOURNAL}: {error} (preserved)"))?;
    Ok(Some(journal))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecoveryMode {
    AbortPrepared,
    Rollback,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifestPosition {
    Old,
    New,
}

struct RecoveryPlan {
    journal: PreviewTxnJournal,
    validated: ValidatedJournal,
    mode: RecoveryMode,
    inspection: ArtifactInspection,
    proof: WriterEvidence,
    actions: Vec<TargetRollbackAction>,
    old_manifest: Option<PreviewManifest>,
    new_manifest: Option<PreviewManifest>,
}

struct OwnedTempFile {
    file: std::fs::File,
    parent: DirFd,
    name: String,
    dev: u64,
    ino: u64,
    armed: bool,
}

impl OwnedTempFile {
    fn create(parent: &DirFd, name: &str) -> Result<Self, String> {
        Self::create_with_mode(parent, name, 0o666)
    }

    fn create_with_mode(parent: &DirFd, name: &str, mode: libc::mode_t) -> Result<Self, String> {
        let parent_file = parent
            .file
            .try_clone()
            .map_err(|error| format!("duplicate directory descriptor: {error}"))?;
        let file = parent.create_file(name, mode)?;
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                return Err(format!("metadata temporary {name:?}: {error}"));
            }
        };
        Ok(Self {
            file,
            parent: DirFd { file: parent_file },
            name: name.to_string(),
            dev: metadata.dev(),
            ino: metadata.ino(),
            armed: true,
        })
    }

    fn sync_all(&self) -> Result<(), String> {
        self.file
            .sync_all()
            .map_err(|error| format!("sync temporary {}: {error}", self.name))
    }

    fn keep(mut self) {
        self.armed = false;
    }

    fn still_owned_by_parent(&self, parent: &DirFd) -> Result<bool, String> {
        match parent.stat(&self.name)? {
            Some(stat) => Ok(!stat.is_symlink
                && stat.is_file
                && stat.dev == self.dev
                && stat.ino == self.ino),
            None => Ok(false),
        }
    }

    fn rename_to(self, parent: &DirFd, target: &str) -> Result<(), String> {
        if !self.still_owned_by_parent(parent)? {
            return Err(format!(
                "temporary {} was replaced before rename (preserved)",
                self.name
            ));
        }
        parent.rename(&self.name, target)?;
        self.keep();
        Ok(())
    }
}

impl Drop for OwnedTempFile {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.still_owned_by_parent(&self.parent) == Ok(true) {
            let _ = self.parent.unlink(&self.name);
        }
    }
}

fn state_matches_old(old: &PreviewTxnFileState, actual: &PreviewTxnFileState) -> bool {
    actual.sha256 == old.sha256
        && actual.len == old.len
        && actual.dev == old.dev
        && actual.ino == old.ino
}

fn state_matches_content(expected: &PreviewTxnFileState, actual: &PreviewTxnFileState) -> bool {
    actual.sha256 == expected.sha256 && actual.len == expected.len
}

fn manifest_position(
    root: &DirFd,
    journal: &PreviewTxnJournal,
) -> Result<ManifestPosition, String> {
    let actual = manifest_file_state(root)?;
    match (&journal.manifest.old, &journal.manifest.new_digest, &actual) {
        (Some(old), _, Some(actual)) => {
            if state_matches_old(old, actual) {
                Ok(ManifestPosition::Old)
            } else if journal
                .manifest
                .new_digest
                .as_deref()
                .is_some_and(|digest| {
                    actual.sha256 == digest && (actual.dev != old.dev || actual.ino != old.ino)
                })
            {
                Ok(ManifestPosition::New)
            } else {
                Err("manifest changed outside the journaled transaction (preserved)".into())
            }
        }
        (Some(_), _, None) => Err("journaled previous manifest is missing (preserved)".into()),
        (None, Some(_), None) => Ok(ManifestPosition::Old),
        (None, Some(new_digest), Some(actual)) => {
            if actual.sha256 == *new_digest {
                Ok(ManifestPosition::New)
            } else {
                Err("manifest appeared with unexpected contents (preserved)".into())
            }
        }
        (None, None, None) => Ok(ManifestPosition::Old),
        (None, None, Some(_)) => {
            Err("manifest appeared outside the journaled transaction (preserved)".into())
        }
    }
}

fn read_manifest_bytes_raw(root: &DirFd) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read as _;
    let Some(previews) = root.open_dir_optional(PREVIEW_DIR)? else {
        return Ok(None);
    };
    let Some(stat) = previews.stat("manifest.json")? else {
        return Ok(None);
    };
    if stat.is_symlink || !stat.is_file {
        return Err("previews/manifest.json is not a regular file".into());
    }
    let file = previews.open_file("manifest.json")?;
    let mut bytes = Vec::new();
    file.take((MAX_TXN_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Read previews/manifest.json: {error}"))?;
    if bytes.len() > MAX_TXN_PREVIEW_BYTES {
        return Err("preview manifest exceeds recovery size limit".into());
    }
    Ok(Some(bytes))
}

fn parse_manifest_bytes(bytes: &[u8], label: &str) -> Result<PreviewManifest, String> {
    serde_json::from_slice(bytes).map_err(|error| format!("Parse {label}: {error}"))
}

fn verify_transaction_trust(
    root: &DirFd,
    journal: &mut PreviewTxnJournal,
) -> Result<WriterEvidence, String> {
    let file = writer_log(root, &journal.transaction_id, false)?;
    let mut text = String::new();
    file.take(MAX_TRUST_RECORD_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if !text.ends_with('\n') || text.len() as u64 > MAX_TRUST_RECORD_BYTES {
        return Err("incomplete transaction ownership record".into());
    }
    let mut lines = text.lines();
    let record: PreviewTrustRecord =
        serde_json::from_str(lines.next().ok_or("empty transaction ownership record")?)
            .map_err(|e| e.to_string())?;
    let old_sha256 = journal.manifest.old.as_ref().map(|old| old.sha256.as_str());
    if record.version != PREVIEW_TRUST_VERSION
        || record.transaction_id != journal.transaction_id
        || record.journal_sha256 != transaction_identity_sha256(journal)?
        || record.nonce != journal.nonce
        || record.old_manifest_sha256.as_deref() != old_sha256
        || record.new_manifest_digest != journal.manifest.new_digest
        || record.staging_dir_relative != journal.staging_dir_relative
    {
        return Err(
            "trusted transaction ownership record does not match journal (preserved)".into(),
        );
    }
    let mut proof = WriterEvidence::default();
    for line in lines {
        match serde_json::from_str::<WriterEvent>(line)
            .map_err(|e| format!("invalid ownership event: {e}"))?
        {
            WriterEvent::Staging(id) => proof.staging = Some(id),
            WriterEvent::Manifest(id) => proof.manifest = Some(id),
            WriterEvent::Install(i, id) => {
                proof.installed.insert(i, id);
            }
            WriterEvent::Phase(phase) => journal.phase = phase,
        }
    }
    Ok(proof)
}

fn inspect_transaction_artifacts(
    root: &DirFd,
    _journal: &PreviewTxnJournal,
    validated: &ValidatedJournal,
) -> Result<ArtifactInspection, String> {
    let Some(stat) = root.stat(&validated.dir_name)? else {
        return Ok(ArtifactInspection {
            dir: None,
            present: BTreeSet::new(),
        });
    };
    if stat.is_symlink || !stat.is_dir {
        return Err(format!(
            "transaction staging {} is not a real directory",
            validated.dir_name
        ));
    }
    let dir = root.open_dir(&validated.dir_name)?;
    let mut present = BTreeSet::new();
    for name in dir.entries()? {
        let relative = format!("{}/{}", validated.dir_name, name);
        let Some(artifact) = validated.artifacts.get(&relative) else {
            return Err(format!(
                "unexpected entry {relative} in transaction staging directory (preserved)"
            ));
        };
        let state = file_state_from_parent(&dir, &name, &relative)?
            .ok_or_else(|| format!("transaction artifact {relative} disappeared"))?;
        if state.len != artifact.len || state.sha256 != artifact.sha256 {
            return Err(format!(
                "transaction artifact {relative} changed (preserved)"
            ));
        }
        present.insert(relative);
    }
    Ok(ArtifactInspection {
        dir: Some(dir),
        present,
    })
}

// A crashed copy has no live exclusive-create guard. Never adopt or unlink a
// destination temporary on the strength of matching bytes, even on retry.
fn scan_destination_temps(
    root: &DirFd,
    journal: &PreviewTxnJournal,
    proof: &WriterEvidence,
) -> Result<(), String> {
    let Some(previews) = root.open_dir_optional(PREVIEW_DIR)? else {
        return Ok(());
    };
    let mut stack = vec![(previews, String::from(PREVIEW_DIR))];
    while let Some((dir, prefix)) = stack.pop() {
        for name in dir.entries()? {
            let relative = format!("{prefix}/{name}");
            if is_transaction_artifact_name(&name) {
                if let Some(temp) = &journal.manifest.temp
                    && temp.relative == relative
                {
                    check_manifest_temp(&dir, &name, temp, proof)?;
                } else {
                    return Err(format!(
                        "unowned transaction temporary {relative} (preserved)"
                    ));
                }
            } else if let Some(stat) = dir.stat(&name)?
                && stat.is_dir
                && !stat.is_symlink
            {
                stack.push((dir.open_dir(&name)?, relative));
            }
        }
    }
    Ok(())
}

fn check_manifest_temp(
    dir: &DirFd,
    name: &str,
    temp: &PreviewTxnArtifact,
    proof: &WriterEvidence,
) -> Result<(), String> {
    let state = file_state_from_parent(dir, name, &temp.relative)?
        .ok_or("manifest temporary disappeared")?;
    if proof.manifest != Some((state.dev, state.ino))
        || state.len != temp.len
        || state.sha256 != temp.sha256
    {
        return Err("manifest temporary changed (preserved)".into());
    }
    Ok(())
}

fn manifest_contains_records(
    manifest: &PreviewManifest,
    relative: &str,
    records: &[PreviewItem],
) -> bool {
    let items: Vec<&PreviewItem> = manifest
        .items
        .iter()
        .filter(|item| item.path == relative)
        .collect();
    items.len() == records.len() && records.iter().all(|record| items.contains(&record))
}

fn validate_previous_records(
    journal: &PreviewTxnJournal,
    old_manifest: Option<&PreviewManifest>,
    allow_unverified: bool,
) -> Result<(), String> {
    if let Some(old_manifest) = old_manifest {
        for target in &journal.targets {
            if old_manifest
                .items
                .iter()
                .find(|item| item.path == target.relative && item.id == target.record.id)
                != target.previous_record.as_ref()
            {
                return Err(format!(
                    "target {} previous record does not match the previous manifest (preserved)",
                    target.relative
                ));
            }
        }
        for removal in &journal.pending_removals {
            if !manifest_contains_records(old_manifest, &removal.relative, &removal.records) {
                return Err(format!(
                    "pending removal {} is not present in the previous manifest (preserved)",
                    removal.relative
                ));
            }
        }
    } else if !allow_unverified {
        if let Some(target) = journal
            .targets
            .iter()
            .find(|target| target.previous_record.is_some())
        {
            return Err(format!(
                "target {} requires the previous manifest for reconciliation (preserved)",
                target.relative
            ));
        }
        if let Some(removal) = journal.pending_removals.first() {
            return Err(format!(
                "pending removal {} requires the previous manifest (preserved)",
                removal.relative
            ));
        }
    }
    Ok(())
}

fn preflight_pending_removals(
    root: &DirFd,
    journal: &PreviewTxnJournal,
    mode: RecoveryMode,
    old_manifest: Option<&PreviewManifest>,
    new_manifest: Option<&PreviewManifest>,
    old_snapshot_present: bool,
) -> Result<(), String> {
    for removal in &journal.pending_removals {
        let state = preview_file_state(root, &removal.relative)?;
        match mode {
            RecoveryMode::Commit => {
                let new_manifest =
                    new_manifest.ok_or("committed transaction manifest is missing")?;
                if new_manifest.items.iter().any(|item| {
                    normalized_preview_relative(&item.path).as_deref()
                        == Some(removal.relative.as_str())
                }) {
                    return Err(format!(
                        "refusing cleanup of retained manifest path {}",
                        removal.relative
                    ));
                }
                if let Some(state) = state {
                    let old_manifest = old_manifest.ok_or_else(|| {
                        format!(
                            "missing previous manifest snapshot for pending removal {} (preserved)",
                            removal.relative
                        )
                    })?;
                    if !old_snapshot_present
                        || !manifest_contains_records(
                            old_manifest,
                            &removal.relative,
                            &removal.records,
                        )
                    {
                        return Err(format!(
                            "pending removal {} is not corroborated by the previous manifest (preserved)",
                            removal.relative
                        ));
                    }
                    if !state_matches_old(&removal.state, &state) {
                        return Err(format!(
                            "pending removal {} changed (preserved)",
                            removal.relative
                        ));
                    }
                }
            }
            RecoveryMode::AbortPrepared | RecoveryMode::Rollback => {
                let old_manifest = old_manifest.ok_or_else(|| {
                    format!(
                        "pending removal {} requires the previous manifest (preserved)",
                        removal.relative
                    )
                })?;
                if !manifest_contains_records(old_manifest, &removal.relative, &removal.records) {
                    return Err(format!(
                        "pending removal {} is not present in the previous manifest (preserved)",
                        removal.relative
                    ));
                }
                let state = state.ok_or_else(|| {
                    format!(
                        "pending removal {} disappeared before commit (preserved)",
                        removal.relative
                    )
                })?;
                if !state_matches_old(&removal.state, &state) {
                    return Err(format!(
                        "pending removal {} changed before commit (preserved)",
                        removal.relative
                    ));
                }
            }
        }
    }
    Ok(())
}

fn preflight_targets(
    root: &DirFd,
    journal: &PreviewTxnJournal,
    mode: RecoveryMode,
    artifacts: &ArtifactInspection,
    old_manifest: Option<&PreviewManifest>,
    new_manifest: Option<&PreviewManifest>,
    old_snapshot_present: bool,
) -> Result<Vec<TargetRollbackAction>, String> {
    let mut actions = Vec::new();
    for target in &journal.targets {
        let parent = open_preview_parent(root, &target.relative)?;
        let state = match &parent {
            Some((dir, file)) => file_state_from_parent(dir, file, &target.relative)?,
            None => None,
        };
        match mode {
            RecoveryMode::AbortPrepared => match (&target.old, state) {
                (Some(old), Some(current)) if state_matches_content(old, &current) => {
                    actions.push(TargetRollbackAction::Unchanged);
                }
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "target {} changed before the installation phase (preserved)",
                        target.relative
                    ));
                }
                (Some(_), None) => {
                    return Err(format!(
                        "expected previous target {} is missing before installation (preserved)",
                        target.relative
                    ));
                }
                (None, None) => actions.push(TargetRollbackAction::Unchanged),
                (None, Some(_)) => {
                    return Err(format!(
                        "target {} appeared before the installation phase (preserved)",
                        target.relative
                    ));
                }
            },
            RecoveryMode::Rollback => {
                if journal.manifest.old.is_some() && old_manifest.is_none() {
                    return Err("previous manifest is required for rollback (preserved)".into());
                }
                if let Some(old) = &target.old {
                    let Some(current) = state else {
                        return Err(format!(
                            "expected previous target {} is missing (preserved)",
                            target.relative
                        ));
                    };
                    if state_matches_content(old, &current) {
                        actions.push(TargetRollbackAction::AlreadyOld);
                    } else if current.len == target.new_len && current.sha256 == target.new_sha256 {
                        let backup = target.backup_relative.as_ref().ok_or_else(|| {
                            format!("missing backup path for {}", target.relative)
                        })?;
                        if !artifacts.present.contains(backup)
                            || !artifacts.present.contains(&target.staged_relative)
                            || artifacts.dir.is_none()
                            || (journal.manifest.old.is_some() && !old_snapshot_present)
                        {
                            return Err(format!(
                                "transaction evidence for restoring {} is incomplete (preserved)",
                                target.relative
                            ));
                        }
                        actions.push(TargetRollbackAction::Restore);
                    } else {
                        return Err(format!(
                            "target {} matches neither previous nor installed bytes (preserved)",
                            target.relative
                        ));
                    }
                } else if let Some(current) = state {
                    if current.len == target.new_len && current.sha256 == target.new_sha256 {
                        if !artifacts.present.contains(&target.staged_relative)
                            || artifacts.dir.is_none()
                            || (journal.manifest.old.is_some() && !old_snapshot_present)
                        {
                            return Err(format!(
                                "transaction evidence for removing {} is incomplete (preserved)",
                                target.relative
                            ));
                        }
                        actions.push(TargetRollbackAction::Remove);
                    } else {
                        return Err(format!(
                            "target {} changed after journal creation (preserved)",
                            target.relative
                        ));
                    }
                } else {
                    actions.push(TargetRollbackAction::AlreadyAbsent);
                }
            }
            RecoveryMode::Commit => {
                let new_manifest =
                    new_manifest.ok_or("committed transaction manifest is missing")?;
                let item = new_manifest.item(&target.record.id).ok_or_else(|| {
                    format!(
                        "committed manifest lacks transaction target {}",
                        target.record.id
                    )
                })?;
                if item != &target.record {
                    return Err(format!(
                        "committed manifest target {} differs from journal record",
                        target.record.id
                    ));
                }
                let state = state.ok_or_else(|| {
                    format!(
                        "installed target {} is missing (preserved)",
                        target.relative
                    )
                })?;
                if state.len != target.new_len || state.sha256 != target.new_sha256 {
                    return Err(format!(
                        "installed target {} changed (preserved)",
                        target.relative
                    ));
                }
                actions.push(TargetRollbackAction::Committed);
            }
        }
    }
    Ok(actions)
}

fn inspect_created_dirs(root: &DirFd, journal: &PreviewTxnJournal) -> Result<(), String> {
    for relative in &journal.created_dirs {
        let mut parts: Vec<_> = relative.split('/').collect();
        let Some(leaf) = parts.pop() else {
            continue;
        };
        let dirs: Vec<String> = parts.into_iter().map(str::to_string).collect();
        if dirs.is_empty() {
            if let Some(stat) = root.stat(leaf)?
                && (stat.is_symlink || !stat.is_dir)
            {
                return Err(format!(
                    "journal-created directory {relative} is not a real directory"
                ));
            }
            continue;
        }
        let Some(parent) = open_dir_chain(root, &dirs)? else {
            continue;
        };
        if let Some(stat) = parent.stat(leaf)?
            && (stat.is_symlink || !stat.is_dir)
        {
            return Err(format!(
                "journal-created directory {relative} is not a real directory"
            ));
        }
    }
    Ok(())
}

fn scan_unexpected_root_transaction_entries(
    root: &DirFd,
    validated: &ValidatedJournal,
) -> Result<(), String> {
    for name in root.entries()? {
        if is_transaction_artifact_name(&name)
            && name != PREVIEW_TXN_JOURNAL
            && name != validated.dir_name
        {
            return Err(format!(
                "unexpected preview transaction entry {name} alongside journal (preserved)"
            ));
        }
    }
    Ok(())
}

fn preflight_recovery_locked(
    root: &DirFd,
    library: &ContentLibrary,
) -> Result<Option<RecoveryPlan>, String> {
    let Some(mut journal) = read_transaction_journal(root)? else {
        let mut unexpected = Vec::new();
        for name in root.entries()? {
            if is_transaction_artifact_name(&name) {
                unexpected.push(format!("unexpected preview transaction entry {name}"));
            }
        }
        scan_preview_transaction_dirs(root, &mut unexpected)?;
        if !unexpected.is_empty() {
            return Err(format!("{} (preserved)", unexpected.join("; ")));
        }
        return Ok(None);
    };
    let validated = validate_journal_structure(&journal, library)?;
    let proof = verify_transaction_trust(root, &mut journal)?;
    let position = manifest_position(root, &journal)?;
    let mode = match (journal.phase, position) {
        (PreviewTxnPhase::Prepared, ManifestPosition::Old) => RecoveryMode::AbortPrepared,
        (PreviewTxnPhase::Prepared, ManifestPosition::New) => {
            return Err(
                "prepared transaction unexpectedly has a published manifest (preserved)".into(),
            );
        }
        (PreviewTxnPhase::Installing, ManifestPosition::Old) => RecoveryMode::Rollback,
        (PreviewTxnPhase::Installing, ManifestPosition::New) => {
            return Err(
                "installing transaction unexpectedly has a published manifest (preserved)".into(),
            );
        }
        (PreviewTxnPhase::PublicationUncertain, ManifestPosition::Old) => RecoveryMode::Rollback,
        (PreviewTxnPhase::PublicationUncertain, ManifestPosition::New) => RecoveryMode::Commit,
        (PreviewTxnPhase::DurablyCommitted, ManifestPosition::New) => RecoveryMode::Commit,
        (PreviewTxnPhase::DurablyCommitted, ManifestPosition::Old) => {
            return Err(
                "durably committed transaction lacks the published manifest (preserved)".into(),
            );
        }
    };
    let inspection = inspect_transaction_artifacts(root, &journal, &validated)?;
    scan_unexpected_root_transaction_entries(root, &validated)?;
    scan_destination_temps(root, &journal, &proof)?;
    if let Some(dir) = &inspection.dir {
        let meta = dir.file.metadata().map_err(|e| e.to_string())?;
        if proof.staging != Some((meta.dev(), meta.ino())) {
            return Err("unowned staging directory (preserved)".into());
        }
    }
    if mode == RecoveryMode::Commit {
        let state = manifest_file_state(root)?.ok_or("published manifest missing")?;
        if proof.manifest != Some((state.dev, state.ino)) {
            return Err("published manifest identity changed (preserved)".into());
        }
    }
    inspect_created_dirs(root, &journal)?;
    if mode == RecoveryMode::Commit && journal.phase == PreviewTxnPhase::PublicationUncertain {
        if !validated
            .artifacts
            .keys()
            .all(|relative| inspection.present.contains(relative))
        {
            return Err(
                "transaction artifact evidence is incomplete before durable commit (preserved)"
                    .into(),
            );
        }
        if !validated.artifacts.is_empty() && inspection.dir.is_none() {
            return Err(
                "transaction staging directory is missing before durable commit (preserved)".into(),
            );
        }
    }
    let old_artifact = old_manifest_artifact_relative(&validated.dir_name);
    let old_snapshot_present = inspection.present.contains(&old_artifact);
    let mut old_manifest = None;
    if let Some(old_state) = &journal.manifest.old {
        if old_snapshot_present {
            let dir = inspection
                .dir
                .as_ref()
                .ok_or("missing transaction staging directory for previous manifest")?;
            let name = artifact_member_name(&old_artifact, &validated.dir_name)?;
            let mut file = dir.open_file(&name)?;
            let bytes = read_bounded_bytes(&mut file, &old_artifact)?;
            if bytes.len() as u64 != old_state.len || sha256_hex(&bytes) != old_state.sha256 {
                return Err("previous manifest snapshot changed (preserved)".into());
            }
            let parsed = parse_manifest_bytes(&bytes, "previous manifest snapshot")?;
            old_manifest = Some(parsed);
        } else if mode == RecoveryMode::Commit {
            if journal.phase == PreviewTxnPhase::PublicationUncertain {
                return Err(
                    "previous manifest snapshot is missing before durable commit (preserved)"
                        .into(),
                );
            }
        } else {
            let bytes =
                read_manifest_bytes_raw(root)?.ok_or("previous manifest is missing (preserved)")?;
            if bytes.len() as u64 != old_state.len || sha256_hex(&bytes) != old_state.sha256 {
                return Err("previous manifest changed outside transaction (preserved)".into());
            }
            let parsed = parse_manifest_bytes(&bytes, "previous manifest")?;
            old_manifest = Some(parsed);
        }
    }
    let new_manifest = if mode == RecoveryMode::Commit {
        let bytes =
            read_manifest_bytes_raw(root)?.ok_or("published manifest is missing (preserved)")?;
        let digest = journal
            .manifest
            .new_digest
            .as_ref()
            .ok_or("committed transaction has no new manifest digest (preserved)")?;
        if sha256_hex(&bytes) != *digest {
            return Err("published manifest digest does not match journal (preserved)".into());
        }
        if let Some(temp) = &journal.manifest.temp
            && bytes.len() as u64 != temp.len
        {
            return Err("published manifest length does not match journal (preserved)".into());
        }
        Some(parse_manifest_bytes(&bytes, "published manifest")?)
    } else {
        None
    };
    validate_previous_records(
        &journal,
        old_manifest.as_ref(),
        mode == RecoveryMode::Commit && journal.phase == PreviewTxnPhase::DurablyCommitted,
    )?;
    preflight_pending_removals(
        root,
        &journal,
        mode,
        old_manifest.as_ref(),
        new_manifest.as_ref(),
        old_snapshot_present,
    )?;
    let actions = preflight_targets(
        root,
        &journal,
        mode,
        &inspection,
        old_manifest.as_ref(),
        new_manifest.as_ref(),
        old_snapshot_present,
    )?;
    for (index, (action, target)) in actions.iter().zip(&journal.targets).enumerate() {
        if matches!(
            action,
            TargetRollbackAction::Restore
                | TargetRollbackAction::Remove
                | TargetRollbackAction::Committed
        ) {
            verify_installed(root, target, proof.installed.get(&index))?;
        }
    }
    Ok(Some(RecoveryPlan {
        journal,
        validated,
        mode,
        inspection,
        proof,
        actions,
        old_manifest,
        new_manifest,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetRollbackAction {
    Committed,
    Unchanged,
    AlreadyOld,
    Restore,
    Remove,
    AlreadyAbsent,
}

fn copy_between(
    source: &mut std::fs::File,
    destination: &mut std::fs::File,
    label: &str,
) -> Result<(), String> {
    std::io::copy(source, destination).map_err(|error| format!("copy {label}: {error}"))?;
    destination
        .sync_all()
        .map_err(|error| format!("sync {label}: {error}"))
}

fn restore_target(
    root: &DirFd,
    txn_dir: &DirFd,
    journal: &PreviewTxnJournal,
    target: &PreviewTxnTarget,
    index: usize,
) -> Result<(), String> {
    test_failpoint("restore-target")?;
    let backup_relative = target
        .backup_relative
        .as_ref()
        .ok_or_else(|| format!("missing backup for {}", target.relative))?;
    let backup_name = artifact_member_name(backup_relative, &journal.staging_dir_relative)?;
    let old = target.old.as_ref().ok_or("missing previous state")?;
    let Some((parent, file)) = open_preview_parent(root, &target.relative)? else {
        return Err(format!(
            "target directory missing while restoring {}",
            target.relative
        ));
    };
    let temp = restore_temp_name(&journal.transaction_id, index);
    let mut backup = txn_dir.open_file(&backup_name)?;
    let mut guard = OwnedTempFile::create(&parent, &temp)?;
    copy_between(&mut backup, &mut guard.file, &target.relative)?;
    let state = file_state_from_parent(&parent, &temp, &temp)?.ok_or("missing restore copy")?;
    if !state_matches_content(old, &state) {
        return Err("restore copy changed".into());
    }
    guard.rename_to(&parent, &file)?;
    test_failpoint("restore-sync")?;
    parent.sync()
}

fn verify_installed(
    root: &DirFd,
    target: &PreviewTxnTarget,
    id: Option<&FileId>,
) -> Result<(), String> {
    let current =
        preview_file_state(root, &target.relative)?.ok_or("installed target disappeared")?;
    if Some(&(current.dev, current.ino)) != id
        || current.len != target.new_len
        || current.sha256 != target.new_sha256
    {
        return Err(format!(
            "installed target {} identity changed (preserved)",
            target.relative
        ));
    }
    Ok(())
}

fn remove_target(root: &DirFd, target: &PreviewTxnTarget) -> Result<(), String> {
    let Some((parent, file)) = open_preview_parent(root, &target.relative)? else {
        return Ok(());
    };
    let Some(stat) = parent.stat(&file)? else {
        return Ok(());
    };
    if stat.is_symlink || !stat.is_file {
        return Err(format!(
            "rollback target {} is not a regular file",
            target.relative
        ));
    }
    let state = file_state_from_parent(&parent, &file, &target.relative)?
        .ok_or_else(|| format!("rollback target {} disappeared", target.relative))?;
    if state.len != target.new_len || state.sha256 != target.new_sha256 {
        return Err(format!(
            "rollback target {} changed (preserved)",
            target.relative
        ));
    }
    parent.unlink(&file)?;
    parent.sync()?;
    Ok(())
}

fn remove_manifest_temp(root: &DirFd, plan: &RecoveryPlan) -> Result<(), String> {
    let (Some(temp), Some(name)) = (
        &plan.journal.manifest.temp,
        &plan.validated.manifest_temp_name,
    ) else {
        return Ok(());
    };
    let Some(previews) = root.open_dir_optional(PREVIEW_DIR)? else {
        return Ok(());
    };
    if previews.stat(name)?.is_some() {
        check_manifest_temp(&previews, name, temp, &plan.proof)?;
        previews.unlink(name)?;
    }
    previews.sync()
}

fn remove_transaction_artifacts(
    root: &DirFd,
    _journal: &PreviewTxnJournal,
    validated: &ValidatedJournal,
    inspection: &ArtifactInspection,
) -> Result<(), String> {
    if let Some(dir) = &inspection.dir {
        for (relative, artifact) in &validated.artifacts {
            if !inspection.present.contains(relative) {
                continue;
            }
            let name = artifact_member_name(relative, &validated.dir_name)?;
            let state = file_state_from_parent(dir, &name, relative)?
                .ok_or_else(|| format!("transaction artifact {relative} disappeared"))?;
            if state.len != artifact.len || state.sha256 != artifact.sha256 {
                return Err(format!(
                    "transaction artifact {relative} changed (preserved)"
                ));
            }
            dir.unlink(&name)?;
        }
        dir.sync()?;
        let remaining = dir.entries()?;
        if !remaining.is_empty() {
            return Err(format!(
                "transaction staging {} still contains unexpected entries: {}",
                validated.dir_name,
                remaining.join(", ")
            ));
        }
        let meta = dir.file.metadata().map_err(|e| e.to_string())?;
        if !root
            .stat(&validated.dir_name)?
            .is_some_and(|s| s.is_dir && s.dev == meta.dev() && s.ino == meta.ino())
        {
            return Err("staging directory replaced during cleanup (preserved)".into());
        }
        root.remove_dir(&validated.dir_name)?;
        root.sync()?;
    }
    Ok(())
}

// A plan to create a destination directory does not prove that the writer
// created it. Leave empty pack directories in place after rollback.
fn remove_journal(root: &DirFd) -> Result<(), String> {
    root.unlink(PREVIEW_TXN_JOURNAL)?;
    root.sync()?;
    Ok(())
}

fn remove_journal_and_trust(root: &DirFd, journal: &PreviewTxnJournal) -> Result<(), String> {
    remove_journal(root)?;
    remove_transaction_trust_record(root, &journal.transaction_id)
}

fn abort_prepared_transaction_locked(root: &DirFd, plan: &RecoveryPlan) -> Result<(), String> {
    let journal = &plan.journal;
    if manifest_position(root, journal)? != ManifestPosition::Old {
        return Err("manifest changed while aborting prepared transaction (preserved)".into());
    }
    remove_manifest_temp(root, plan)?;
    remove_transaction_artifacts(root, journal, &plan.validated, &plan.inspection)?;
    remove_journal_and_trust(root, journal)?;
    Ok(())
}

fn rollback_transaction_locked(root: &DirFd, plan: &RecoveryPlan) -> Result<(), String> {
    let journal = &plan.journal;
    let txn_dir = plan.inspection.dir.as_ref();
    for (index, (target, action)) in journal.targets.iter().zip(&plan.actions).enumerate() {
        match action {
            TargetRollbackAction::Restore => {
                let Some(txn_dir) = txn_dir else {
                    return Err(format!(
                        "transaction staging directory is missing before restoring {} (preserved)",
                        target.relative
                    ));
                };
                verify_installed(root, target, plan.proof.installed.get(&index))?;
                restore_target(root, txn_dir, journal, target, index)?;
            }
            TargetRollbackAction::Remove => {
                verify_installed(root, target, plan.proof.installed.get(&index))?;
                remove_target(root, target)?;
            }
            TargetRollbackAction::AlreadyOld
            | TargetRollbackAction::AlreadyAbsent
            | TargetRollbackAction::Unchanged => {}
            TargetRollbackAction::Committed => {
                return Err("internal error: committed target in rollback".into());
            }
        }
    }
    for target in &journal.targets {
        // Retry durability even when a previous rename/unlink is already visible.
        if let Some((parent, _)) = open_preview_parent(root, &target.relative)? {
            parent.sync()?;
        }
        let state = preview_file_state(root, &target.relative)?;
        match (&target.old, state) {
            (Some(old), Some(state)) => {
                if !state_matches_content(old, &state) {
                    return Err(format!(
                        "restored target {} failed verification (preserved)",
                        target.relative
                    ));
                }
            }
            (None, None) => {}
            (Some(_), None) => {
                return Err(format!(
                    "restored target {} is missing (preserved)",
                    target.relative
                ));
            }
            (None, Some(_)) => {
                return Err(format!(
                    "newly installed target {} survived rollback (preserved)",
                    target.relative
                ));
            }
        }
    }
    if manifest_position(root, journal)? != ManifestPosition::Old {
        return Err("manifest changed during rollback (preserved)".into());
    }
    remove_manifest_temp(root, plan)?;
    remove_transaction_artifacts(root, journal, &plan.validated, &plan.inspection)?;
    remove_journal_and_trust(root, journal)?;
    Ok(())
}

fn commit_transaction_locked(root: &DirFd, plan: &RecoveryPlan) -> Result<(), String> {
    let journal = &plan.journal;
    if manifest_position(root, journal)? != ManifestPosition::New {
        return Err("manifest no longer matches committed transaction (preserved)".into());
    }
    // Establish directory durability before any committed cleanup or phase
    // promotion. If this fails, every recovery artifact remains untouched.
    let previews = root.open_dir(PREVIEW_DIR)?;
    test_failpoint("recovery-sync")?;
    previews
        .sync()
        .map_err(|error| format!("sync previews before committed cleanup: {error}"))?;
    if journal.phase == PreviewTxnPhase::PublicationUncertain {
        update_transaction_journal_phase(root, journal, PreviewTxnPhase::DurablyCommitted)?;
    }
    for removal in &journal.pending_removals {
        let Some((parent, file)) = open_preview_parent(root, &removal.relative)? else {
            continue;
        };
        let Some(stat) = parent.stat(&file)? else {
            parent.sync()?;
            continue;
        };
        if stat.is_symlink || !stat.is_file {
            return Err(format!(
                "pending removal {} is not a regular file (preserved)",
                removal.relative
            ));
        }
        let state = file_state_from_parent(&parent, &file, &removal.relative)?
            .ok_or_else(|| format!("pending removal {} disappeared", removal.relative))?;
        if !state_matches_old(&removal.state, &state) {
            return Err(format!(
                "pending removal {} changed (preserved)",
                removal.relative
            ));
        }
        test_failpoint("cleanup-target")?;
        parent.unlink(&file)?;
        parent.sync()?;
    }
    remove_manifest_temp(root, plan)?;
    remove_transaction_artifacts(root, journal, &plan.validated, &plan.inspection)?;
    if manifest_position(root, journal)? != ManifestPosition::New {
        return Err("manifest no longer matches committed transaction (preserved)".into());
    }
    remove_journal_and_trust(root, journal)?;
    Ok(())
}

fn execute_recovery_locked(root: &DirFd, plan: RecoveryPlan) -> Result<(), String> {
    match plan.mode {
        RecoveryMode::AbortPrepared => abort_prepared_transaction_locked(root, &plan),
        RecoveryMode::Rollback => rollback_transaction_locked(root, &plan),
        RecoveryMode::Commit => commit_transaction_locked(root, &plan),
    }
}

/// Recover a journaled transaction for an authorized writer holding the
/// content-root lock. The complete journal, trust record, artifact membership,
/// manifest identity and all target states are preflighted before any mutation.
fn recover_preview_transaction_locked(
    root: &DirFd,
    library: &ContentLibrary,
) -> Result<bool, String> {
    let Some(plan) = preflight_recovery_locked(root, library)? else {
        return Ok(false);
    };
    execute_recovery_locked(root, plan)?;
    Ok(true)
}

fn validate_render_projection_before_recovery(
    args: &Args,
    library: &ContentLibrary,
    candidates: &[PreviewCandidate],
    exact_allowed: Option<&BTreeSet<String>>,
    plan: &RecoveryPlan,
) -> Result<(), String> {
    validate_preview_destination(&args.root, candidates)?;
    let projected_manifest = match plan.mode {
        RecoveryMode::Commit => &plan.new_manifest,
        RecoveryMode::AbortPrepared | RecoveryMode::Rollback => &plan.old_manifest,
    };
    if let Some(allowed) = exact_allowed
        && let Some(manifest) = projected_manifest
    {
        if let Some(unexpected) = manifest
            .items
            .iter()
            .find(|item| !allowed.contains(&item.id))
        {
            return Err(format!(
                "--set accepted requires an exact package destination: unexpected manifest item {}",
                unexpected.id
            ));
        }
        check_exact_manifest_files(
            &args.root,
            manifest,
            Some(allowed),
            false,
            false,
            &BTreeSet::new(),
            library,
        )
        .map_err(|error| format!("destination manifest is invalid: {error}"))?;
    }
    if exact_allowed.is_some() {
        let mut ignored_transaction_entries = BTreeSet::new();
        if let Some(name) = &plan.validated.manifest_temp_name {
            ignored_transaction_entries.insert(format!("{PREVIEW_DIR}/{name}"));
        }
        let mut physical = preview_ogg_files_ignoring(&args.root, &ignored_transaction_entries)
            .map_err(|error| format!("checking preview inventory before recovery: {error}"))?;
        match plan.mode {
            RecoveryMode::Rollback => {
                for target in &plan.journal.targets {
                    if target.old.is_none()
                        && let Some(normalized) = normalized_preview_relative(&target.relative)
                    {
                        physical.remove(&normalized);
                    }
                }
            }
            RecoveryMode::Commit => {
                for removal in &plan.journal.pending_removals {
                    if let Some(normalized) = normalized_preview_relative(&removal.relative) {
                        physical.remove(&normalized);
                    }
                }
            }
            RecoveryMode::AbortPrepared => {}
        }
        let mut expected_ogg = BTreeSet::new();
        if let Some(manifest) = projected_manifest {
            for item in &manifest.items {
                expected_ogg.insert(
                    normalized_preview_relative(&item.path).unwrap_or_else(|| item.path.clone()),
                );
            }
        }
        for candidate in candidates {
            let fingerprint = candidate.fingerprint();
            let relative = candidate.preview_path(&fingerprint);
            expected_ogg.insert(normalized_preview_relative(&relative).unwrap_or(relative));
        }
        if let Some(path) = physical
            .into_iter()
            .find(|path| !expected_ogg.contains(path))
        {
            return Err(format!(
                "unexpected preview file {path} is not referenced by the projected manifest or selected candidates"
            ));
        }
    }
    for candidate in candidates {
        let fingerprint = candidate.fingerprint();
        let relative = candidate.preview_path(&fingerprint);
        if !daw_core::preview::safe_relative(&relative) {
            continue;
        }
        let projected_exists =
            if let Some(target) = plan.journal.targets.iter().find(|t| t.relative == relative) {
                plan.mode == RecoveryMode::Commit || target.old.is_some()
            } else if plan
                .journal
                .pending_removals
                .iter()
                .any(|r| r.relative == relative)
            {
                plan.mode != RecoveryMode::Commit
            } else {
                args.root
                    .join(&relative)
                    .try_exists()
                    .map_err(|e| format!("inspect destination {relative}: {e}"))?
            };
        if projected_exists {
            let target = args.root.join(&relative);
            let owned = projected_manifest.as_ref().is_some_and(|manifest| {
                manifest.items.iter().any(|item| {
                    item.id == candidate.item.id
                        && item.path == relative
                        && validated_generated_path(item, library).as_deref()
                            == Some(relative.as_str())
                })
            });
            if !owned {
                return Err(format!(
                    "{}: existing destination {} is not owned by this manifest record in the projected package",
                    candidate.item.id,
                    target.display()
                ));
            }
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn transaction_root(label: &str) -> (PathBuf, DirFd, ContentLibrary) {
        let root = std::env::temp_dir().join(format!(
            "rusty-preview-transaction-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join(PREVIEW_DIR).join("ganjo")).unwrap();
        std::fs::create_dir_all(root.join(PREVIEW_DIR).join("other")).unwrap();
        let library = ContentLibrary {
            root: root.clone(),
            packs: vec![
                daw_core::content::InstalledPack {
                    dir: root.join("ganjo"),
                    manifest: daw_core::content::PackManifest {
                        id: "ganjo".into(),
                        name: "Ganjo".into(),
                        instruments: vec![
                            daw_core::content::InstrumentDef {
                                name: "ganjo".into(),
                                sfz: "ganjo.sfz".into(),
                                family: "Guitar".into(),
                                preview_role: String::new(),
                            },
                            daw_core::content::InstrumentDef {
                                name: "ganjo-extra".into(),
                                sfz: "ganjo-extra.sfz".into(),
                                family: "Guitar".into(),
                                preview_role: String::new(),
                            },
                        ],
                        ..Default::default()
                    },
                    assets: Vec::new(),
                },
                daw_core::content::InstalledPack {
                    dir: root.join("other"),
                    manifest: daw_core::content::PackManifest {
                        id: "other".into(),
                        name: "Other".into(),
                        instruments: vec![daw_core::content::InstrumentDef {
                            name: "other".into(),
                            sfz: "other.sfz".into(),
                            family: "Keys".into(),
                            preview_role: String::new(),
                        }],
                        ..Default::default()
                    },
                    assets: Vec::new(),
                },
            ],
            errors: Vec::new(),
        };
        let dir = DirFd::open_path(&root).unwrap();
        (root, dir, library)
    }

    fn record(
        pack: &str,
        pack_name: &str,
        sfz: &str,
        instrument: &str,
        digit: char,
    ) -> PreviewItem {
        let name = format!("{pack_name} · {instrument}");
        let fingerprint = std::iter::repeat_n(digit, 64).collect::<String>();
        PreviewItem {
            id: instrument_id(pack, sfz),
            name,
            kind: "instrument".into(),
            pack: pack.into(),
            source: sfz.into(),
            fingerprint,
            path: daw_core::preview::preview_rel_path(
                "instrument",
                pack,
                &format!("{pack_name} · {instrument}"),
                &std::iter::repeat_n(digit, 64).collect::<String>(),
            ),
            duration_s: 4.8,
            silent: false,
            ..Default::default()
        }
    }

    fn write_preview(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn manifest_with(items: Vec<PreviewItem>) -> PreviewManifest {
        PreviewManifest {
            format: 1,
            renderer: RENDERER_VERSION.into(),
            phrase: PHRASE_VERSION.into(),
            codec: CODEC_ID.into(),
            items,
        }
    }

    fn write_manifest(root: &Path, manifest: &PreviewManifest) -> Vec<u8> {
        let bytes = manifest.serialized().unwrap().into_bytes();
        std::fs::write(root.join(PREVIEW_DIR).join("manifest.json"), &bytes).unwrap();
        bytes
    }

    fn install_journal(dir: &DirFd, journal: &PreviewTxnJournal) {
        write_transaction_trust_record(dir, journal).unwrap();
        let event = |e| record_event(dir, &journal.transaction_id, e).unwrap();
        let dir_stat = dir.stat(&journal.staging_dir_relative).unwrap().unwrap();
        event(WriterEvent::Staging((dir_stat.dev, dir_stat.ino)));
        for (index, target) in journal.targets.iter().enumerate() {
            let state = preview_file_state(dir, &target.relative).unwrap().unwrap();
            event(WriterEvent::Install(index, (state.dev, state.ino)));
        }
        let json = serde_json::to_string_pretty(journal).unwrap();
        write_transaction_journal_file(dir, &json).unwrap();
    }

    fn cleanup(path: &Path, dir: Option<&DirFd>, txid: Option<&str>) {
        if let (Some(dir), Some(txid)) = (dir, txid) {
            let _ = remove_transaction_trust_record(dir, txid);
        }
        let _ = std::fs::remove_dir_all(path);
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    out.insert(format!("{relative}/"), Vec::new());
                    walk(&path, root, out);
                } else {
                    out.insert(relative, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    struct Fixture {
        root: PathBuf,
        dir: DirFd,
        library: ContentLibrary,
        journal: PreviewTxnJournal,
        rec_a: PreviewItem,
        rec_b: PreviewItem,
        rec_c: PreviewItem,
        old_a: Vec<u8>,
        new_a: Vec<u8>,
        old_b: Vec<u8>,
        new_b: Vec<u8>,
        new_c: Vec<u8>,
        old_manifest_bytes: Vec<u8>,
    }

    impl Fixture {
        fn cleanup(&self) {
            cleanup(
                &self.root,
                Some(&self.dir),
                Some(&self.journal.transaction_id),
            );
        }
    }

    fn rollback_fixture(label: &str) -> Fixture {
        let (root, dir, library) = transaction_root(label);
        let old_a = b"old preview A bytes".to_vec();
        let new_a = b"new preview A bytes".to_vec();
        let old_b = b"old preview B bytes".to_vec();
        let new_b = b"new preview B bytes".to_vec();
        let new_c = b"new preview C bytes".to_vec();
        let mut old_rec_a = record("ganjo", "Ganjo", "ganjo.sfz", "ganjo", 'a');
        let mut old_rec_b = record("other", "Other", "other.sfz", "other", 'b');
        old_rec_a.bytes = old_a.len() as u64;
        old_rec_b.bytes = old_b.len() as u64;
        let mut rec_a = old_rec_a.clone();
        let mut rec_b = old_rec_b.clone();
        let mut rec_c = record("ganjo", "Ganjo", "ganjo-extra.sfz", "ganjo-extra", 'c');
        rec_a.bytes = new_a.len() as u64;
        rec_b.bytes = new_b.len() as u64;
        rec_c.bytes = new_c.len() as u64;
        let old_manifest = manifest_with(vec![old_rec_a.clone(), old_rec_b.clone()]);
        let old_manifest_bytes = write_manifest(&root, &old_manifest);
        let old_manifest_state = manifest_file_state(&dir).unwrap().unwrap();
        write_preview(&root, &rec_a.path, &old_a);
        write_preview(&root, &rec_b.path, &old_b);
        let state_a = preview_file_state(&dir, &rec_a.path).unwrap().unwrap();
        let state_b = preview_file_state(&dir, &rec_b.path).unwrap().unwrap();
        write_preview(&root, &rec_a.path, &new_a);
        write_preview(&root, &rec_b.path, &new_b);
        write_preview(&root, &rec_c.path, &new_c);
        let new_manifest = manifest_with(vec![rec_a.clone(), rec_b.clone(), rec_c.clone()]);
        let new_manifest_bytes = new_manifest.serialized().unwrap().into_bytes();
        let new_manifest_digest = sha256_hex(&new_manifest_bytes);
        let txid = "fixture".to_string();
        let dir_name = format!("{PREVIEW_TXN_DIR_PREFIX}{txid}");
        std::fs::create_dir_all(root.join(&dir_name)).unwrap();
        std::fs::write(root.join(&dir_name).join("new-0.ogg"), &new_a).unwrap();
        std::fs::write(root.join(&dir_name).join("backup-0.ogg"), &old_a).unwrap();
        std::fs::write(root.join(&dir_name).join("new-1.ogg"), &new_b).unwrap();
        std::fs::write(root.join(&dir_name).join("backup-1.ogg"), &old_b).unwrap();
        std::fs::write(root.join(&dir_name).join("new-2.ogg"), &new_c).unwrap();
        std::fs::write(
            root.join(&dir_name).join(PREVIEW_OLD_MANIFEST_ARTIFACT),
            &old_manifest_bytes,
        )
        .unwrap();
        let target = |record: &PreviewItem,
                      previous_record: Option<&PreviewItem>,
                      old: Option<&PreviewTxnFileState>,
                      new_bytes: &[u8],
                      index: usize| PreviewTxnTarget {
            relative: record.path.clone(),
            record: record.clone(),
            previous_record: previous_record.cloned(),
            old: old.cloned(),
            new_len: new_bytes.len() as u64,
            new_sha256: sha256_hex(new_bytes),
            staged_relative: format!("{dir_name}/new-{index}.ogg"),
            backup_relative: old.map(|_| format!("{dir_name}/backup-{index}.ogg")),
        };
        let artifacts = vec![
            PreviewTxnArtifact {
                relative: old_manifest_artifact_relative(&dir_name),
                len: old_manifest_bytes.len() as u64,
                sha256: sha256_hex(&old_manifest_bytes),
            },
            PreviewTxnArtifact {
                relative: format!("{dir_name}/new-0.ogg"),
                len: new_a.len() as u64,
                sha256: sha256_hex(&new_a),
            },
            PreviewTxnArtifact {
                relative: format!("{dir_name}/backup-0.ogg"),
                len: old_a.len() as u64,
                sha256: sha256_hex(&old_a),
            },
            PreviewTxnArtifact {
                relative: format!("{dir_name}/new-1.ogg"),
                len: new_b.len() as u64,
                sha256: sha256_hex(&new_b),
            },
            PreviewTxnArtifact {
                relative: format!("{dir_name}/backup-1.ogg"),
                len: old_b.len() as u64,
                sha256: sha256_hex(&old_b),
            },
            PreviewTxnArtifact {
                relative: format!("{dir_name}/new-2.ogg"),
                len: new_c.len() as u64,
                sha256: sha256_hex(&new_c),
            },
        ];
        let journal = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: txid.clone(),
            nonce: "a".repeat(32),
            phase: PreviewTxnPhase::PublicationUncertain,
            staging_dir_relative: dir_name.clone(),
            manifest: PreviewTxnManifest {
                old: Some(old_manifest_state),
                new_digest: Some(new_manifest_digest.clone()),
                temp: Some(PreviewTxnArtifact {
                    relative: format!("{PREVIEW_DIR}/.rusty-preview-manifest-{txid}.tmp"),
                    len: new_manifest_bytes.len() as u64,
                    sha256: new_manifest_digest,
                }),
            },
            targets: vec![
                target(&rec_a, Some(&old_rec_a), Some(&state_a), &new_a, 0),
                target(&rec_b, Some(&old_rec_b), Some(&state_b), &new_b, 1),
                target(&rec_c, None, None, &new_c, 2),
            ],
            artifacts,
            created_dirs: Vec::new(),
            pending_removals: Vec::new(),
        };
        install_journal(&dir, &journal);
        Fixture {
            root,
            dir,
            library,
            journal,
            rec_a,
            rec_b,
            rec_c,
            old_a,
            new_a,
            old_b,
            new_b,
            new_c,
            old_manifest_bytes,
        }
    }

    #[test]
    fn failed_rollback_retains_evidence_and_restarts_idempotently() {
        let fixture = rollback_fixture("restartable-rollback");
        inject_failure("restore-target", 2);
        let failed = recover_preview_transaction_locked(&fixture.dir, &fixture.library);
        assert!(
            failed
                .as_ref()
                .unwrap_err()
                .contains("injected restore-target")
        );
        assert!(
            failed.is_err(),
            "failed restoration must leave a retryable journal"
        );
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_a.path)).unwrap(),
            fixture.old_a,
            "first replacement was restored before the failure"
        );
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_b.path)).unwrap(),
            fixture.new_b,
            "second replacement still needs restoration"
        );
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_c.path)).unwrap(),
            fixture.new_c,
            "new file still awaits rollback removal"
        );
        let txn = fixture.root.join(&fixture.journal.staging_dir_relative);
        assert!(txn.join("backup-0.ogg").is_file());
        assert!(txn.join("backup-1.ogg").is_file());
        assert!(fixture.root.join(PREVIEW_TXN_JOURNAL).is_file());
        assert!(
            recover_preview_transaction_locked(&fixture.dir, &fixture.library).unwrap(),
            "retry recovers the unfinished rollback"
        );
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_a.path)).unwrap(),
            fixture.old_a
        );
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_b.path)).unwrap(),
            fixture.old_b
        );
        assert!(
            !fixture.root.join(&fixture.rec_c.path).exists(),
            "new file is removed after retry"
        );
        assert!(!txn.exists());
        assert!(!fixture.root.join(PREVIEW_TXN_JOURNAL).exists());
        assert_eq!(
            std::fs::read(fixture.root.join(PREVIEW_DIR).join("manifest.json")).unwrap(),
            fixture.old_manifest_bytes
        );
        assert!(
            !recover_preview_transaction_locked(&fixture.dir, &fixture.library).unwrap(),
            "repeated recovery is harmless"
        );
        fixture.cleanup();
    }

    #[test]
    fn rollback_preflight_rejects_changed_target_before_mutating_any_file() {
        let fixture = rollback_fixture("changed-target");
        std::fs::write(
            fixture.root.join(&fixture.rec_b.path),
            b"changed target bytes",
        )
        .unwrap();
        let error = recover_preview_transaction_locked(&fixture.dir, &fixture.library).unwrap_err();
        assert!(error.contains("neither previous nor installed"), "{error}");
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_a.path)).unwrap(),
            fixture.new_a,
            "a later forged entry must prevent earlier target mutations"
        );
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_b.path)).unwrap(),
            b"changed target bytes"
        );
        assert!(fixture.root.join(PREVIEW_TXN_JOURNAL).is_file());
        fixture.cleanup();
    }

    #[test]
    fn rollback_preflight_rejects_foreign_artifacts_and_unvalidated_records() {
        let fixture = rollback_fixture("foreign-artifact");
        let foreign = fixture
            .root
            .join(&fixture.journal.staging_dir_relative)
            .join("foreign-backup");
        std::fs::write(&foreign, b"foreign sentinel").unwrap();
        let error = recover_preview_transaction_locked(&fixture.dir, &fixture.library).unwrap_err();
        assert!(error.contains("unexpected entry"), "{error}");
        assert_eq!(
            std::fs::read(fixture.root.join(&fixture.rec_a.path)).unwrap(),
            fixture.new_a
        );
        assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign sentinel");
        assert!(fixture.root.join(PREVIEW_TXN_JOURNAL).is_file());
        fixture.cleanup();

        let mut forged = rollback_fixture("forged-record");
        forged.journal.targets[1].previous_record =
            Some(record("ganjo", "Ganjo", "ganjo.sfz", "ganjo", 'c'));
        let json = serde_json::to_string_pretty(&forged.journal).unwrap();
        std::fs::write(forged.root.join(PREVIEW_TXN_JOURNAL), json).unwrap();
        let error = recover_preview_transaction_locked(&forged.dir, &forged.library).unwrap_err();
        assert!(
            error.contains("previous record is not independently valid")
                || error.contains("ownership record"),
            "{error}"
        );
        assert_eq!(
            std::fs::read(forged.root.join(&forged.rec_a.path)).unwrap(),
            forged.new_a
        );
        assert!(forged.root.join(PREVIEW_TXN_JOURNAL).is_file());
        forged.cleanup();
    }

    #[test]
    fn rollback_preflight_refuses_redirected_parent_and_preserves_external_file() {
        let fixture = rollback_fixture("redirected-parent");
        let pack_parent = fixture.root.join(PREVIEW_DIR).join("ganjo");
        std::fs::remove_dir_all(&pack_parent).unwrap();
        let external = fixture.root.join("external-ganjo");
        std::fs::create_dir_all(&external).unwrap();
        let file_name = Path::new(&fixture.rec_a.path)
            .file_name()
            .unwrap()
            .to_owned();
        let sentinel = external.join(&file_name);
        std::fs::write(&sentinel, &fixture.new_a).unwrap();
        std::os::unix::fs::symlink(&external, &pack_parent).unwrap();
        let error = recover_preview_transaction_locked(&fixture.dir, &fixture.library).unwrap_err();
        assert!(
            error.contains("without following links") || error.contains("not a real directory"),
            "{error}"
        );
        assert_eq!(std::fs::read(&sentinel).unwrap(), fixture.new_a);
        assert!(fixture.root.join(PREVIEW_TXN_JOURNAL).is_file());
        std::fs::remove_file(&pack_parent).unwrap();
        fixture.cleanup();
    }

    fn equal_digest_fixture(
        label: &str,
    ) -> (
        PathBuf,
        DirFd,
        ContentLibrary,
        PreviewItem,
        Vec<u8>,
        Vec<u8>,
        String,
    ) {
        let (root, dir, library) = transaction_root(label);
        let mut rec = record("ganjo", "Ganjo", "ganjo.sfz", "ganjo", 'd');
        let new_bytes = b"new bytes for equal manifest".to_vec();
        rec.bytes = new_bytes.len() as u64;
        let manifest = manifest_with(vec![rec.clone()]);
        let manifest_bytes = write_manifest(&root, &manifest);
        let old_manifest = manifest_file_state(&dir).unwrap().unwrap();
        let digest = sha256_hex(&manifest_bytes);
        write_preview(&root, &rec.path, &new_bytes);
        let txid = format!("equal-{label}");
        let dir_name = format!("{PREVIEW_TXN_DIR_PREFIX}{txid}");
        std::fs::create_dir_all(root.join(&dir_name)).unwrap();
        std::fs::write(root.join(&dir_name).join("new-0.ogg"), &new_bytes).unwrap();
        std::fs::write(
            root.join(&dir_name).join(PREVIEW_OLD_MANIFEST_ARTIFACT),
            &manifest_bytes,
        )
        .unwrap();
        let journal = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: txid.clone(),
            nonce: "b".repeat(32),
            phase: PreviewTxnPhase::PublicationUncertain,
            staging_dir_relative: dir_name.clone(),
            manifest: PreviewTxnManifest {
                old: Some(old_manifest),
                new_digest: Some(digest.clone()),
                temp: Some(PreviewTxnArtifact {
                    relative: format!("{PREVIEW_DIR}/.rusty-preview-manifest-{txid}.tmp"),
                    len: manifest_bytes.len() as u64,
                    sha256: digest.clone(),
                }),
            },
            targets: vec![PreviewTxnTarget {
                relative: rec.path.clone(),
                record: rec.clone(),
                previous_record: Some(rec.clone()),
                old: None,
                new_len: new_bytes.len() as u64,
                new_sha256: sha256_hex(&new_bytes),
                staged_relative: format!("{dir_name}/new-0.ogg"),
                backup_relative: None,
            }],
            artifacts: vec![
                PreviewTxnArtifact {
                    relative: format!("{dir_name}/new-0.ogg"),
                    len: new_bytes.len() as u64,
                    sha256: sha256_hex(&new_bytes),
                },
                PreviewTxnArtifact {
                    relative: old_manifest_artifact_relative(&dir_name),
                    len: manifest_bytes.len() as u64,
                    sha256: digest.clone(),
                },
            ],
            created_dirs: Vec::new(),
            pending_removals: Vec::new(),
        };
        install_journal(&dir, &journal);
        (root, dir, library, rec, new_bytes, manifest_bytes, txid)
    }

    fn attest_manifest(dir: &DirFd, id: &str) {
        let state = manifest_file_state(dir).unwrap().unwrap();
        record_event(dir, id, WriterEvent::Manifest((state.dev, state.ino))).unwrap();
    }

    #[test]
    fn equal_manifest_bytes_use_replacement_identity_to_classify_commit() {
        let (root, dir, library, rec, _new_bytes, manifest_bytes, txid) =
            equal_digest_fixture("uncommitted");
        assert!(recover_preview_transaction_locked(&dir, &library).unwrap());
        assert!(
            !root.join(&rec.path).exists(),
            "old manifest inode with equal bytes is uncommitted"
        );
        assert_eq!(
            std::fs::read(root.join(PREVIEW_DIR).join("manifest.json")).unwrap(),
            manifest_bytes
        );
        assert!(!root.join(PREVIEW_TXN_JOURNAL).exists());
        cleanup(&root, Some(&dir), Some(&txid));

        let (root, dir, library, rec, new_bytes, manifest_bytes, txid) =
            equal_digest_fixture("committed");
        let temp = root.join(PREVIEW_DIR).join("manifest.replacement.tmp");
        std::fs::write(&temp, &manifest_bytes).unwrap();
        std::fs::rename(&temp, root.join(PREVIEW_DIR).join("manifest.json")).unwrap();
        attest_manifest(&dir, &txid);
        assert!(recover_preview_transaction_locked(&dir, &library).unwrap());
        assert_eq!(
            std::fs::read(root.join(&rec.path)).unwrap(),
            new_bytes,
            "replaced manifest inode with equal bytes is committed"
        );
        assert!(!root.join(PREVIEW_TXN_JOURNAL).exists());
        cleanup(&root, Some(&dir), Some(&txid));
    }

    #[test]
    fn failed_journal_acquisition_preserves_foreign_journal_and_artifacts() {
        let (root, dir, _library) = transaction_root("journal-acquisition");
        let foreign_journal = b"foreign existing journal";
        std::fs::write(root.join(PREVIEW_TXN_JOURNAL), foreign_journal).unwrap();
        let foreign_dir = root.join(".rusty-preview-txn-existing");
        std::fs::create_dir_all(&foreign_dir).unwrap();
        std::fs::write(foreign_dir.join("sentinel"), b"preserve").unwrap();
        let journal = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: "attempt".into(),
            nonce: "c".repeat(32),
            phase: PreviewTxnPhase::Prepared,
            staging_dir_relative: ".rusty-preview-txn-attempt".into(),
            manifest: PreviewTxnManifest {
                old: None,
                new_digest: None,
                temp: None,
            },
            targets: Vec::new(),
            artifacts: Vec::new(),
            created_dirs: Vec::new(),
            pending_removals: Vec::new(),
        };
        assert!(acquire_transaction_journal(&dir, &journal).is_err());
        assert_eq!(
            std::fs::read(root.join(PREVIEW_TXN_JOURNAL)).unwrap(),
            foreign_journal
        );
        assert_eq!(
            std::fs::read(foreign_dir.join("sentinel")).unwrap(),
            b"preserve"
        );
        assert!(trust_directory(&dir, false).unwrap().is_none());
        cleanup(&root, Some(&dir), Some("attempt"));
    }

    fn committed_removal_fixture(
        label: &str,
        retained: bool,
    ) -> (PathBuf, DirFd, ContentLibrary, PreviewItem, Vec<u8>, String) {
        let (root, dir, library) = transaction_root(label);
        let rec = record("ganjo", "Ganjo", "ganjo.sfz", "ganjo", 'e');
        let old_bytes = b"previous preview to clean".to_vec();
        let mut old_rec = rec.clone();
        old_rec.bytes = old_bytes.len() as u64;
        write_preview(&root, &rec.path, &old_bytes);
        let old_state = preview_file_state(&dir, &rec.path).unwrap().unwrap();
        let old_manifest = manifest_with(vec![old_rec.clone()]);
        let old_manifest_bytes = write_manifest(&root, &old_manifest);
        let old_manifest_state = manifest_file_state(&dir).unwrap().unwrap();
        let new_manifest = if retained {
            old_manifest.clone()
        } else {
            manifest_with(Vec::new())
        };
        let new_manifest_bytes = new_manifest.serialized().unwrap().into_bytes();
        let digest = sha256_hex(&new_manifest_bytes);
        let txid = label.to_string();
        let dir_name = format!("{PREVIEW_TXN_DIR_PREFIX}{txid}");
        std::fs::create_dir_all(root.join(&dir_name)).unwrap();
        std::fs::write(
            root.join(&dir_name).join(PREVIEW_OLD_MANIFEST_ARTIFACT),
            &old_manifest_bytes,
        )
        .unwrap();
        let journal = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: txid.clone(),
            nonce: "d".repeat(32),
            phase: PreviewTxnPhase::DurablyCommitted,
            staging_dir_relative: dir_name.clone(),
            manifest: PreviewTxnManifest {
                old: Some(old_manifest_state),
                new_digest: Some(digest.clone()),
                temp: Some(PreviewTxnArtifact {
                    relative: format!("{PREVIEW_DIR}/.rusty-preview-manifest-{txid}.tmp"),
                    len: new_manifest_bytes.len() as u64,
                    sha256: digest.clone(),
                }),
            },
            targets: Vec::new(),
            artifacts: vec![PreviewTxnArtifact {
                relative: old_manifest_artifact_relative(&dir_name),
                len: old_manifest_bytes.len() as u64,
                sha256: sha256_hex(&old_manifest_bytes),
            }],
            created_dirs: Vec::new(),
            pending_removals: vec![PreviewTxnPendingRemoval {
                relative: rec.path.clone(),
                records: vec![old_rec],
                state: old_state,
            }],
        };
        install_journal(&dir, &journal);
        let replacement = root.join(PREVIEW_DIR).join("manifest.replacement.tmp");
        std::fs::write(&replacement, &new_manifest_bytes).unwrap();
        std::fs::rename(&replacement, root.join(PREVIEW_DIR).join("manifest.json")).unwrap();
        attest_manifest(&dir, &txid);
        (root, dir, library, rec, old_bytes, txid)
    }

    #[test]
    fn committed_cleanup_retries_after_failure_and_refuses_retained_paths() {
        let (root, dir, library, rec, _, txid) =
            committed_removal_fixture("committed-retry", false);
        inject_failure("cleanup-target", 1);
        let failed = recover_preview_transaction_locked(&dir, &library);
        assert!(
            failed
                .as_ref()
                .unwrap_err()
                .contains("injected cleanup-target")
        );
        assert!(failed.is_err(), "failed cleanup keeps the journal");
        assert!(root.join(&rec.path).is_file());
        assert!(root.join(PREVIEW_TXN_JOURNAL).is_file());
        assert!(recover_preview_transaction_locked(&dir, &library).unwrap());
        assert!(!root.join(&rec.path).exists());
        assert!(!root.join(PREVIEW_TXN_JOURNAL).exists());
        cleanup(&root, Some(&dir), Some(&txid));

        let (root, dir, library, rec, bytes, txid) =
            committed_removal_fixture("retained-removal", true);
        let error = recover_preview_transaction_locked(&dir, &library).unwrap_err();
        assert!(error.contains("retained manifest path"), "{error}");
        assert_eq!(std::fs::read(root.join(&rec.path)).unwrap(), bytes);
        assert!(root.join(PREVIEW_TXN_JOURNAL).is_file());
        cleanup(&root, Some(&dir), Some(&txid));
    }

    #[test]
    fn forged_journal_and_missing_evidence_are_refused_without_mutation() {
        let (root, dir, library) = transaction_root("forged-consistency");
        let mut rec = record("ganjo", "Ganjo", "ganjo-extra.sfz", "ganjo-extra", 'f');
        let bytes = b"existing generated-looking preview".to_vec();
        rec.bytes = bytes.len() as u64;
        write_preview(&root, &rec.path, &bytes);
        let new_digest = sha256_hex(b"forged manifest bytes");
        let txid = "forged".to_string();
        let dir_name = format!("{PREVIEW_TXN_DIR_PREFIX}{txid}");
        let mut journal = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: txid.clone(),
            nonce: "e".repeat(32),
            phase: PreviewTxnPhase::Installing,
            staging_dir_relative: dir_name.clone(),
            manifest: PreviewTxnManifest {
                old: None,
                new_digest: Some(new_digest.clone()),
                temp: Some(PreviewTxnArtifact {
                    relative: format!("{PREVIEW_DIR}/.rusty-preview-manifest-{txid}.tmp"),
                    len: 1,
                    sha256: new_digest.clone(),
                }),
            },
            targets: vec![PreviewTxnTarget {
                relative: rec.path.clone(),
                record: rec.clone(),
                previous_record: None,
                old: None,
                new_len: bytes.len() as u64,
                new_sha256: sha256_hex(&bytes),
                staged_relative: format!("{dir_name}/new-0.ogg"),
                backup_relative: None,
            }],
            artifacts: vec![PreviewTxnArtifact {
                relative: format!("{dir_name}/new-0.ogg"),
                len: bytes.len() as u64,
                sha256: sha256_hex(&bytes),
            }],
            created_dirs: Vec::new(),
            pending_removals: Vec::new(),
        };
        let json = serde_json::to_string_pretty(&journal).unwrap();
        std::fs::write(root.join(PREVIEW_TXN_JOURNAL), &json).unwrap();
        let before = snapshot_tree(&root);
        let error = recover_preview_transaction_locked(&dir, &library).unwrap_err();
        assert!(
            error.contains("trusted writer-owned ownership record")
                || error.contains("ownership record"),
            "{error}"
        );
        assert_eq!(snapshot_tree(&root), before);

        // Even a trusted journal cannot delete an existing target when its
        // claimed staged evidence is absent.
        write_transaction_trust_record(&dir, &journal).unwrap();
        let error = recover_preview_transaction_locked(&dir, &library).unwrap_err();
        assert!(
            error.contains("transaction evidence for removing"),
            "{error}"
        );
        assert_eq!(std::fs::read(root.join(&rec.path)).unwrap(), bytes);
        assert_eq!(snapshot_tree(&root), before);

        // A matching staged copy still lacks independent ownership without the
        // trusted writer record.
        remove_transaction_trust_record(&dir, &txid).unwrap();
        std::fs::create_dir_all(root.join(&dir_name)).unwrap();
        std::fs::write(root.join(&dir_name).join("new-0.ogg"), &bytes).unwrap();
        let staged_before = snapshot_tree(&root);
        let error = recover_preview_transaction_locked(&dir, &library).unwrap_err();
        assert!(error.contains("ownership record"), "{error}");
        assert_eq!(snapshot_tree(&root), staged_before);
        assert_eq!(std::fs::read(root.join(&rec.path)).unwrap(), bytes);

        // An unrelated empty directory listed as created is not corroborated.
        journal.created_dirs = vec!["previews/ganjo/unrelated".into()];
        std::fs::create_dir_all(root.join("previews/ganjo/unrelated")).unwrap();
        std::fs::write(
            root.join(PREVIEW_TXN_JOURNAL),
            serde_json::to_string_pretty(&journal).unwrap(),
        )
        .unwrap();
        let unrelated_before = snapshot_tree(&root);
        let error = recover_preview_transaction_locked(&dir, &library).unwrap_err();
        assert!(
            error.contains("not corroborated") || error.contains("supports"),
            "{error}"
        );
        assert_eq!(snapshot_tree(&root), unrelated_before);
        cleanup(&root, Some(&dir), Some(&txid));
    }

    #[test]
    fn temporary_collision_and_post_preflight_replacement_are_preserved() {
        let (root, dir, _library) = transaction_root("temp-collision");
        std::fs::write(root.join("sentinel.tmp"), b"sentinel").unwrap();
        assert!(OwnedTempFile::create(&dir, "sentinel.tmp").is_err());
        assert_eq!(
            std::fs::read(root.join("sentinel.tmp")).unwrap(),
            b"sentinel"
        );
        cleanup(&root, Some(&dir), None);

        let fixture = rollback_fixture("restore-temp-collision");
        let temp_path = fixture.root.join(PREVIEW_DIR).join("ganjo").join(format!(
            ".rusty-preview-restore-{}-0.tmp",
            fixture.journal.transaction_id
        ));
        std::fs::write(&temp_path, b"collision sentinel").unwrap();
        let before = snapshot_tree(&fixture.root);
        let error = recover_preview_transaction_locked(&fixture.dir, &fixture.library).unwrap_err();
        assert!(error.contains("unowned transaction temporary"), "{error}");
        assert_eq!(snapshot_tree(&fixture.root), before);
        assert_eq!(std::fs::read(&temp_path).unwrap(), b"collision sentinel");
        fixture.cleanup();

        let (root, dir, library, rec, new_bytes, manifest_bytes, txid) =
            equal_digest_fixture("temp-replaced");
        let temp = root.join(PREVIEW_DIR).join("manifest.replacement.tmp");
        std::fs::write(&temp, &manifest_bytes).unwrap();
        std::fs::rename(&temp, root.join(PREVIEW_DIR).join("manifest.json")).unwrap();
        attest_manifest(&dir, &txid);
        let install_temp = root
            .join(PREVIEW_DIR)
            .join("ganjo")
            .join(format!(".rusty-preview-install-{txid}-0.tmp"));
        std::fs::write(&install_temp, &new_bytes).unwrap();
        let before = snapshot_tree(&root);
        let error = recover_preview_transaction_locked(&dir, &library).unwrap_err();
        assert!(error.contains("unowned transaction temporary"), "{error}");
        assert_eq!(snapshot_tree(&root), before);
        let guard = OwnedTempFile::create(&dir, "replace.tmp").unwrap();
        std::fs::rename(root.join("replace.tmp"), root.join("moved.tmp")).unwrap();
        std::fs::write(root.join("replace.tmp"), b"replacement sentinel").unwrap();
        assert!(guard.rename_to(&dir, "dest").is_err());
        assert_eq!(
            std::fs::read(root.join("replace.tmp")).unwrap(),
            b"replacement sentinel"
        );
        assert_eq!(std::fs::read(root.join(&rec.path)).unwrap(), new_bytes);
        assert!(root.join(PREVIEW_TXN_JOURNAL).is_file());
        cleanup(&root, Some(&dir), Some(&txid));
    }

    #[test]
    fn journal_size_limit_is_enforced_before_acquisition() {
        let (root, dir, mut library) = transaction_root("journal-size");
        let mut item = record("ganjo", "Ganjo", "tap.wav", "tap", 'a');
        item.kind = "one-shot".into();
        item.path = owned_generated_path(&item).unwrap();
        item.bytes = 1;
        let staged = PreviewTxnArtifact {
            relative: ".rusty-preview-txn-oversized/new-0.ogg".into(),
            len: 1,
            sha256: sha256_hex(b"a"),
        };
        let manifest = manifest_with(vec![item.clone()]).serialized().unwrap();
        let digest = sha256_hex(manifest.as_bytes());
        let base = PreviewTxnJournal {
            version: PREVIEW_TXN_VERSION,
            transaction_id: "oversized".into(),
            nonce: "a".repeat(32),
            phase: PreviewTxnPhase::Prepared,
            staging_dir_relative: ".rusty-preview-txn-oversized".into(),
            manifest: PreviewTxnManifest {
                old: None,
                new_digest: Some(digest.clone()),
                temp: Some(PreviewTxnArtifact {
                    relative: "previews/.rusty-preview-manifest-oversized.tmp".into(),
                    len: manifest.len() as u64,
                    sha256: digest,
                }),
            },
            targets: vec![PreviewTxnTarget {
                relative: item.path.clone(),
                record: item.clone(),
                previous_record: None,
                old: None,
                new_len: 1,
                new_sha256: staged.sha256.clone(),
                staged_relative: staged.relative.clone(),
                backup_relative: None,
            }],
            artifacts: vec![staged],
            created_dirs: vec![],
            pending_removals: vec![],
        };
        let update_manifest = |journal: &mut PreviewTxnJournal| {
            let bytes = manifest_with(vec![journal.targets[0].record.clone()])
                .serialized()
                .unwrap();
            let temp = journal.manifest.temp.as_mut().unwrap();
            temp.len = bytes.len() as u64;
            temp.sha256 = sha256_hex(bytes.as_bytes());
            journal.manifest.new_digest = Some(temp.sha256.clone());
        };
        let mut exact = base;
        // Account for the extra decimal digits in the manifest length before
        // padding the asset id to the exact serialized journal boundary.
        exact.manifest.temp.as_mut().unwrap().len = MAX_TXN_JOURNAL_BYTES as u64;
        let pad = MAX_TXN_JOURNAL_BYTES - serialized_transaction_journal(&exact).unwrap().len();
        exact.targets[0].record.id.push_str(&"x".repeat(pad));
        update_manifest(&mut exact);
        library.packs[0]
            .assets
            .push(daw_core::content::AssetRecord {
                id: exact.targets[0].record.id.clone(),
                path: item.source,
                name: item.name,
                kind: item.kind,
                ..Default::default()
            });
        validate_journal_structure(&exact, &library).unwrap();
        assert_eq!(
            serialized_transaction_journal(&exact).unwrap().len(),
            MAX_TXN_JOURNAL_BYTES
        );
        let mut too_big = exact.clone();
        too_big.targets[0].record.id.push('c');
        update_manifest(&mut too_big);
        library.packs[0].assets[0].id.push('c');
        validate_journal_structure(&too_big, &library).unwrap();
        let error = serialized_transaction_journal(&too_big).unwrap_err();
        assert!(error.contains("exceeds"), "{error}");

        let before = snapshot_tree(&root);
        assert!(acquire_transaction_journal(&dir, &too_big).is_err());
        assert_eq!(snapshot_tree(&root), before);
        assert!(trust_directory(&dir, false).unwrap().is_none());
        acquire_transaction_journal(&dir, &exact).unwrap();
        assert_eq!(read_transaction_journal(&dir).unwrap().unwrap(), exact);
        cleanup(&root, Some(&dir), Some("oversized"));
    }
}
