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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    if let Some(pack) = &args.pack {
        candidates.retain(|candidate| candidate.item.pack == *pack);
        excluded.retain(|item| item.pack == *pack);
    }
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
    if candidates.is_empty() {
        eprintln!("No candidates selected.");
        std::process::exit(if missing.is_empty() { 0 } else { 1 });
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
        check(&args, &candidates, &excluded);
        return;
    }
    if args.dry_run {
        for candidate in &candidates {
            println!("{} {}", candidate.item.id, candidate.item.role.label());
        }
        println!("{} candidate(s); nothing written", candidates.len());
        return;
    }
    render(&args, &candidates, &excluded, &missing);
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
    match PreviewManifest::load(root) {
        Ok(manifest) => Ok(manifest),
        Err(error) => {
            if daw_core::preview::manifest_path(root).exists() {
                Err(error)
            } else {
                Ok(PreviewManifest::default())
            }
        }
    }
}

fn check(args: &Args, candidates: &[PreviewCandidate], excluded: &[ExcludedPreview]) {
    let manifest = match existing_manifest(&args.root) {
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
    println!(
        "checked {}: {ok} ok, {stale} stale, {missing_files} missing file(s), {invalid_audio} invalid audio; {} excluded instrument(s)",
        candidates.len(),
        excluded.len()
    );
    if stale > 0 || missing_files > 0 || invalid_audio > 0 {
        std::process::exit(1);
    }
}

fn render(
    args: &Args,
    candidates: &[PreviewCandidate],
    excluded: &[ExcludedPreview],
    missing: &[String],
) {
    let mut manifest = match existing_manifest(&args.root) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!("FAILED reading preview manifest: {error}");
            std::process::exit(1);
        }
    };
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
    let mut previous_paths = Vec::new();
    for item in excluded {
        if let Some(old) = items.remove(&item.id) {
            previous_paths.push(old.path);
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
                    previous_paths.push(old.path.clone());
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
                    previous_paths.push(old.path.clone());
                    items.remove(&candidate.item.id);
                }
            }
        }
    }
    manifest.items = items.into_values().collect();
    if let Err(error) = manifest.save(&args.root) {
        eprintln!("FAILED writing manifest: {error}");
        std::process::exit(1);
    }
    for old in previous_paths {
        if daw_core::preview::safe_relative(&old) && old.starts_with(PREVIEW_DIR) {
            let _ = std::fs::remove_file(args.root.join(old));
        }
    }
    let storage = folder_size(&args.root.join(PREVIEW_DIR));
    println!(
        "rendered {rendered}, skipped {skipped}, failed {failed}, excluded {}, missing fixtures {}, wrote {} this run, previews folder {:.1} MB",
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
