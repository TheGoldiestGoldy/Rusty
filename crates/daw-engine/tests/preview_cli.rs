// SPDX-License-Identifier: GPL-3.0-or-later
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use daw_core::preview::{PreviewItem, PreviewManifest, instrument_id, preview_rel_path};
use daw_core::recorded::RecordedCatalogue;
use daw_engine::preview_render::encode_ogg;

const FULL_FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"; // DevSkim: ignore DS173237 - synthetic test fixture data, not a secret

fn preview_root(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rusty-preview-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn write_tone_wav(path: &Path) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..4_800 {
        writer
            .write_sample(((frame as f32 * 0.1).sin() * 20_000.0) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
}

fn write_ganjo_pack(root: &Path, with_asset: bool) {
    let dir = root.join("ganjo");
    fs::create_dir_all(&dir).unwrap();
    write_tone_wav(&dir.join("tone.wav"));
    fs::write(dir.join("ganjo.sfz"), "<region> sample=tone.wav key=60\n").unwrap();
    fs::write(
        dir.join("pack.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "id": "ganjo",
            "name": "Ganjo",
            "instruments": [{"name": "ganjo", "sfz": "ganjo.sfz", "family": "Guitar"}]
        }))
        .unwrap(),
    )
    .unwrap();
    if with_asset {
        fs::write(
            dir.join("index.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "assets": [{
                    "id": "ganjo:tone.wav", "path": "tone.wav", "name": "Tone",
                    "kind": "one-shot", "family": "Drums"
                }]
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

fn write_pack_manifest(root: &Path, name: &str, manifest: &serde_json::Value) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("pack.json"),
        serde_json::to_string_pretty(manifest).unwrap(),
    )
    .unwrap();
}

fn write_rejected_pack(root: &Path, rejected: &daw_core::recorded::RecordedPatch) {
    write_pack_manifest(
        root,
        &rejected.pack_id,
        &serde_json::json!({
            "id": rejected.pack_id.clone(),
            "name": "Rejected",
            "instruments": [{
                "name": "rejected",
                "sfz": rejected.sfz_path.clone(),
                "family": "Keys"
            }]
        }),
    );
}

fn write_kit_pack(root: &Path) {
    let kit_dir = root.join("octal-house-core");
    fs::create_dir_all(&kit_dir).unwrap();
    write_tone_wav(&kit_dir.join("kick.wav"));
    fs::write(
        kit_dir.join("pack.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "id": "octal-house-core",
            "name": "Octal",
            "kits": [{
                "name": "Octal House 1",
                "pads": [{"note": 36, "path": "kick.wav", "role": "kick"}]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
}

fn run_previews(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn rejected_catalogue_row() -> daw_core::recorded::RecordedPatch {
    RecordedCatalogue::embedded()
        .patches()
        .iter()
        .find(|patch| {
            !patch.accepted
                && patch
                    .reasons
                    .iter()
                    .any(|reason| reason.starts_with("sfz_check"))
        })
        .expect("a rejected catalogue row")
        .clone()
}

fn owned_item(id: &str, pack: &str, name: &str, kind: &str, fingerprint: &str) -> PreviewItem {
    PreviewItem {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        pack: pack.into(),
        path: preview_rel_path(kind, pack, name, fingerprint),
        fingerprint: fingerprint.into(),
        ..Default::default()
    }
}

fn write_item_file(root: &Path, item: &PreviewItem, bytes: &[u8]) {
    let path = root.join(&item.path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

fn stale_rejected_item(rejected: &daw_core::recorded::RecordedPatch) -> PreviewItem {
    let id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    owned_item(
        &id,
        &rejected.pack_id,
        "Rejected · rejected",
        "instrument",
        FULL_FP,
    )
}

#[test]
fn factory_generation_excludes_unaccepted_instruments_and_prunes_stale_previews() {
    let rejected = rejected_catalogue_row();
    let root = preview_root("exclude");
    write_ganjo_pack(&root, false);
    write_rejected_pack(&root, &rejected);
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let stale = stale_rejected_item(&rejected);
    write_item_file(&root, &stale, b"stale");
    let stale_manifest = PreviewManifest {
        items: vec![stale.clone()],
        ..Default::default()
    };
    stale_manifest.save(&root).unwrap();
    let output = run_previews(&root, &["--set", "factory", "--yes"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("EXCLUDED") && stderr.contains(&rejected_id),
        "{stderr}"
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    assert!(manifest.item(&rejected_id).is_none());
    assert!(
        !root.join(&stale.path).exists(),
        "owned stale rejected OGG must be pruned"
    );
    assert!(manifest.item("ganjo:instrument:ganjo.sfz").is_some());
    assert_eq!(manifest.items.len(), 1);
    let checked = run_previews(&root, &["--set", "factory", "--check"]);
    fs::remove_dir_all(&root).unwrap();
    assert!(
        checked.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn accepted_scope_renders_only_accepted_instruments_and_kits() {
    let root = preview_root("accepted");
    write_ganjo_pack(&root, true);
    write_kit_pack(&root);
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let mut ids: Vec<&str> = manifest.items.iter().map(|item| item.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "ganjo:instrument:ganjo.sfz",
            "octal-house-core:kit:Octal House 1"
        ],
        "accepted scope must pack only accepted instruments and kits"
    );
    assert!(
        !manifest
            .items
            .iter()
            .any(|item| item.id == "ganjo:tone.wav")
    );
    let checked = run_previews(&root, &["--set", "accepted", "--check"]);
    fs::remove_dir_all(&root).unwrap();
    assert!(
        checked.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn stale_cleanup_verifies_generated_ownership_and_protects_reserved_paths() {
    let root = preview_root("cleanup-guards");
    write_ganjo_pack(&root, false);
    let rejected = rejected_catalogue_row();
    write_rejected_pack(&root, &rejected);
    let rendered = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(
        rendered.status.success(),
        "{}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let ganjo = manifest
        .item("ganjo:instrument:ganjo.sfz")
        .expect("ganjo item")
        .clone();
    let ganjo_path = root.join(&ganjo.path);
    assert!(ganjo_path.is_file());
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let sibling_dir = root.join("previews-backup");
    fs::create_dir_all(&sibling_dir).unwrap();
    fs::write(sibling_dir.join("keep.ogg"), b"sibling").unwrap();
    let outside_target = root.join("outside-target.ogg");
    fs::write(&outside_target, b"outside").unwrap();
    let attack_item = owned_item(
        &rejected_id,
        &rejected.pack_id,
        "Rejected · rejected",
        "instrument",
        FULL_FP,
    );
    let personal_rel = "previews/ganjo/personal-reference.ogg";
    fs::create_dir_all(root.join("previews/ganjo")).unwrap();
    fs::write(root.join(personal_rel), b"personal").unwrap();
    let mut personal = attack_item.clone();
    personal.path = personal_rel.into();
    let sibling_item = {
        let mut item = attack_item.clone();
        item.path = "previews-backup/keep.ogg".into();
        item
    };
    let manifest_item = {
        let mut item = attack_item.clone();
        item.path = "previews/manifest.json".into();
        item
    };
    let shared_item = {
        let mut item = owned_item(
            &rejected_id,
            &ganjo.pack,
            &ganjo.name,
            &ganjo.kind,
            &ganjo.fingerprint,
        );
        item.path = ganjo.path.clone();
        item
    };
    let symlink_item = owned_item(
        &rejected_id,
        "ganjo",
        "escape preview",
        "instrument",
        FULL_FP,
    );
    let symlink_rel = symlink_item.path.clone();
    std::os::unix::fs::symlink(&outside_target, root.join(&symlink_rel)).unwrap();
    let variants: [(&str, PreviewItem); 5] = [
        ("personal reference", personal),
        ("reserved manifest", manifest_item),
        ("shared retained path", shared_item),
        ("sibling prefix", sibling_item),
        ("symlink escape", symlink_item),
    ];
    for (label, item) in variants {
        let with_excluded = PreviewManifest {
            items: vec![ganjo.clone(), item],
            ..Default::default()
        };
        with_excluded.save(&root).unwrap();
        let manifest_path = root.join("previews/manifest.json");
        let saved_manifest = fs::read(&manifest_path).unwrap();
        let output = run_previews(&root, &["--set", "accepted", "--yes"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "{label}: exact render must refuse uncertain old paths, stdout {}\nstderr {stderr}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            stderr.contains("destination manifest is invalid")
                && (stderr.contains("unsafe preview path")
                    || stderr.contains("does not match expected generated preview")
                    || stderr.contains("reference the same preview path")
                    || stderr.contains("not a regular file")),
            "{label}: {stderr}"
        );
        assert_eq!(
            fs::read(&manifest_path).unwrap(),
            saved_manifest,
            "{label}: failed exact render must not replace the manifest"
        );
        assert!(root.join("previews/manifest.json").is_file(), "{label}");
        assert!(ganjo_path.is_file(), "{label}: retained Ogg must remain");
        assert!(
            root.join(personal_rel).is_file(),
            "{label}: personal Ogg preserved"
        );
        assert!(sibling_dir.join("keep.ogg").is_file(), "{label}");
        assert!(
            outside_target.is_file(),
            "{label}: symlink target must remain"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ordinary_cleanup_preserves_unrecognized_legacy_paths() {
    let root = preview_root("cleanup-legacy");
    write_ganjo_pack(&root, false);
    let rejected = rejected_catalogue_row();
    write_rejected_pack(&root, &rejected);
    let rendered = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(
        rendered.status.success(),
        "{}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let ganjo = manifest
        .item("ganjo:instrument:ganjo.sfz")
        .expect("ganjo item")
        .clone();
    let ganjo_path = root.join(&ganjo.path);
    assert!(ganjo_path.is_file());
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let sibling_dir = root.join("previews-backup");
    fs::create_dir_all(&sibling_dir).unwrap();
    fs::write(sibling_dir.join("keep.ogg"), b"sibling").unwrap();
    let outside_target = root.join("outside-target.ogg");
    fs::write(&outside_target, b"outside").unwrap();
    let attack_item = owned_item(
        &rejected_id,
        &rejected.pack_id,
        "Rejected · rejected",
        "instrument",
        FULL_FP,
    );
    let personal_rel = "previews/ganjo/personal-reference.ogg";
    fs::create_dir_all(root.join("previews/ganjo")).unwrap();
    fs::write(root.join(personal_rel), b"personal").unwrap();
    let mut personal = attack_item.clone();
    personal.path = personal_rel.into();
    let mut sibling = attack_item.clone();
    sibling.path = "previews-backup/keep.ogg".into();
    let mut reserved = attack_item.clone();
    reserved.path = "previews/manifest.json".into();
    let mut shared = owned_item(
        &rejected_id,
        &ganjo.pack,
        &ganjo.name,
        &ganjo.kind,
        &ganjo.fingerprint,
    );
    shared.path = ganjo.path.clone();
    let symlink_item = owned_item(
        &rejected_id,
        "ganjo",
        "escape preview",
        "instrument",
        FULL_FP,
    );
    let symlink_rel = symlink_item.path.clone();
    std::os::unix::fs::symlink(&outside_target, root.join(&symlink_rel)).unwrap();
    let variants: [(&str, PreviewItem); 5] = [
        ("personal reference", personal),
        ("reserved manifest", reserved),
        ("shared retained path", shared),
        ("sibling prefix", sibling),
        ("symlink escape", symlink_item),
    ];
    for (label, item) in variants {
        let with_excluded = PreviewManifest {
            items: vec![ganjo.clone(), item],
            ..Default::default()
        };
        with_excluded.save(&root).unwrap();
        let output = run_previews(&root, &["--set", "factory", "--pack", &rejected.pack_id]);
        assert!(
            output.status.success(),
            "{label}: stdout {}\nstderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let after = PreviewManifest::load(&root).unwrap();
        assert!(after.item(&rejected_id).is_none(), "{label}");
        assert!(
            after.item("ganjo:instrument:ganjo.sfz").is_some(),
            "{label}"
        );
        assert!(ganjo_path.is_file(), "{label}: retained Ogg remains");
        assert!(
            root.join(personal_rel).is_file(),
            "{label}: personal Ogg preserved"
        );
        assert!(sibling_dir.join("keep.ogg").is_file(), "{label}");
        assert!(outside_target.is_file(), "{label}: symlink target remains");
        assert!(
            root.join(&symlink_rel).symlink_metadata().is_ok(),
            "{label}: symlink preserved"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn replacing_a_candidate_removes_only_owned_old_paths() {
    let root = preview_root("candidate-replace");
    write_ganjo_pack(&root, false);
    write_kit_pack(&root);
    assert!(
        run_previews(&root, &["--set", "accepted", "--yes"])
            .status
            .success()
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let kit = manifest
        .item("octal-house-core:kit:Octal House 1")
        .expect("kit item")
        .clone();
    let old_fp = "1111111111111111111111111111111111111111111111111111111111111111"; // DevSkim: ignore DS173237 - synthetic test fixture data, not a secret
    let old = owned_item(
        "ganjo:instrument:ganjo.sfz",
        "ganjo",
        "Ganjo · ganjo",
        "instrument",
        old_fp,
    );
    write_item_file(&root, &old, b"old generated");
    let with_old = PreviewManifest {
        items: vec![old.clone(), kit.clone()],
        ..Default::default()
    };
    with_old.save(&root).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(
        output.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !root.join(&old.path).exists(),
        "owned old candidate path pruned"
    );
    // A malformed old candidate path is protected, not deleted.
    let personal_rel = "previews/ganjo/personal-reference.ogg";
    fs::create_dir_all(root.join("previews/ganjo")).unwrap();
    fs::write(root.join(personal_rel), b"personal").unwrap();
    let mut malformed_old = owned_item(
        "ganjo:instrument:ganjo.sfz",
        "ganjo",
        "Ganjo · ganjo",
        "instrument",
        old_fp,
    );
    malformed_old.path = personal_rel.into();
    let malformed_manifest = PreviewManifest {
        items: vec![malformed_old, kit],
        ..Default::default()
    };
    malformed_manifest.save(&root).unwrap();
    let manifest_path = root.join("previews/manifest.json");
    let saved_manifest = fs::read(&manifest_path).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "malformed old candidate path must refuse exact rendering, stdout {}\nstderr {stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains("destination manifest is invalid")
            && stderr.contains("does not match expected generated preview"),
        "{stderr}"
    );
    assert!(
        root.join(personal_rel).is_file(),
        "non-owned replacement path preserved"
    );
    assert_eq!(
        fs::read(&manifest_path).unwrap(),
        saved_manifest,
        "failed exact render must preserve the old manifest"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unsafe_preview_destinations_fail_before_external_mutation() {
    // 1) previews directory is a symlink to an external folder with manifest.
    let root = preview_root("unsafe-previews-link");
    write_pack_manifest(
        &root,
        "ixox-flute",
        &serde_json::json!({
            "id": "ixox-flute",
            "name": "Ixox Flute",
            "instruments": [{
                "name": "Flute",
                "sfz": "Ixox Flute.sfz",
                "family": "Winds"
            }]
        }),
    );
    let external = preview_root("external-previews");
    let external_manifest = serde_json::to_string_pretty(&PreviewManifest::default()).unwrap();
    fs::write(external.join("manifest.json"), &external_manifest).unwrap();
    fs::write(external.join("keep.bin"), b"keep").unwrap();
    std::os::unix::fs::symlink(&external, root.join("previews")).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--pack", "ixox-flute"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unsafe preview destination"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(external.join("manifest.json")).unwrap(),
        external_manifest
    );
    assert_eq!(fs::read(external.join("keep.bin")).unwrap(), b"keep");
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&external);

    // 2) A pack directory inside previews is a symlink to external storage.
    let root = preview_root("unsafe-pack-link");
    write_ganjo_pack(&root, false);
    fs::create_dir_all(root.join("previews")).unwrap();
    let external_pack = preview_root("external-pack");
    fs::write(external_pack.join("keep.bin"), b"keep").unwrap();
    std::os::unix::fs::symlink(&external_pack, root.join("previews/ganjo")).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unsafe preview destination"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(external_pack.join("keep.bin")).unwrap(), b"keep");
    assert_eq!(fs::read_dir(&external_pack).unwrap().count(), 1);
    assert!(!root.join("previews/manifest.json").exists());
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&external_pack);

    // 3) A symlinked manifest temporary file cannot redirect writes.
    let root = preview_root("unsafe-temp-link");
    write_ganjo_pack(&root, false);
    fs::create_dir_all(root.join("previews")).unwrap();
    let external_file = root.join("outside-sentinel.json");
    fs::write(&external_file, b"sentinel").unwrap();
    std::os::unix::fs::symlink(&external_file, root.join("previews/manifest.json.tmp")).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unsafe preview destination"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(&external_file).unwrap(), b"sentinel");
    assert!(!root.join("previews/manifest.json").exists());
    let _ = fs::remove_dir_all(&root);

    // 4) A regular hard link at the legacy manifest temp path is refused
    //    without truncating the unrelated linked inode.
    let root = preview_root("unsafe-temp-hardlink");
    write_ganjo_pack(&root, false);
    fs::create_dir_all(root.join("previews")).unwrap();
    let sentinel = root.join("outside-hardlink-sentinel.json");
    fs::write(&sentinel, b"hardlink sentinel").unwrap();
    fs::hard_link(&sentinel, root.join("previews/manifest.json.tmp")).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unsafe preview destination"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"hardlink sentinel");
    assert!(!root.join("previews/manifest.json").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn exclusion_only_pack_is_checked_pruned_and_corrupt_manifest_fails() {
    let root = preview_root("exclusion-only");
    let rejected = RecordedCatalogue::embedded()
        .patches()
        .iter()
        .find(|patch| patch.pack_id == "ixox-flute" && !patch.accepted)
        .expect("ixox-flute rejected row")
        .clone();
    write_pack_manifest(
        &root,
        "ixox-flute",
        &serde_json::json!({
            "id": "ixox-flute",
            "name": "Ixox Flute",
            "instruments": [{
                "name": "Flute",
                "sfz": rejected.sfz_path.clone(),
                "family": "Winds"
            }]
        }),
    );
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let stale = stale_rejected_item(&rejected);
    write_item_file(&root, &stale, b"stale");
    let manifest = PreviewManifest {
        items: vec![stale.clone()],
        ..Default::default()
    };
    manifest.save(&root).unwrap();
    let checked = run_previews(
        &root,
        &["--set", "accepted", "--pack", "ixox-flute", "--check"],
    );
    assert!(!checked.status.success());
    assert!(
        String::from_utf8_lossy(&checked.stdout).contains("STALE"),
        "{}",
        String::from_utf8_lossy(&checked.stdout)
    );
    let pruned = run_previews(&root, &["--set", "accepted", "--pack", "ixox-flute"]);
    assert!(
        pruned.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&pruned.stdout),
        String::from_utf8_lossy(&pruned.stderr)
    );
    let after = PreviewManifest::load(&root).unwrap();
    assert!(after.item(&rejected_id).is_none());
    assert!(
        !root.join(&stale.path).exists(),
        "owned stale excluded Ogg pruned"
    );
    assert!(
        run_previews(
            &root,
            &["--set", "accepted", "--pack", "ixox-flute", "--check"],
        )
        .status
        .success()
    );
    fs::write(root.join("previews/manifest.json"), "{not json").unwrap();
    for args in [
        vec!["--set", "accepted", "--pack", "ixox-flute", "--check"],
        vec!["--set", "accepted", "--pack", "ixox-flute"],
    ] {
        let output = run_previews(&root, &args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("FAILED reading preview manifest"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(
        fs::read_to_string(root.join("previews/manifest.json")).unwrap(),
        "{not json"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn accepted_scope_is_exact_and_limit_zero_checks_the_existing_package() {
    let root = preview_root("exact-package");
    write_ganjo_pack(&root, false);
    write_kit_pack(&root);
    let rendered = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(
        rendered.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&rendered.stdout),
        String::from_utf8_lossy(&rendered.stderr)
    );
    let limit_zero = run_previews(&root, &["--set", "accepted", "--limit", "0", "--check"]);
    assert!(
        limit_zero.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&limit_zero.stdout),
        String::from_utf8_lossy(&limit_zero.stderr)
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let mut with_native = manifest.clone();
    let native_rel = "previews/native-extra.ogg";
    fs::create_dir_all(root.join("previews")).unwrap();
    fs::write(root.join(native_rel), b"native").unwrap();
    with_native.items.push(PreviewItem {
        id: "native:rusty-syn-1:Mono Glide".into(),
        kind: "native-preset".into(),
        path: native_rel.into(),
        fingerprint: FULL_FP.into(),
        ..Default::default()
    });
    with_native.save(&root).unwrap();
    let checked = run_previews(&root, &["--set", "accepted", "--check"]);
    assert!(!checked.status.success());
    assert!(
        String::from_utf8_lossy(&checked.stdout).contains("UNEXPECTED"),
        "{}",
        String::from_utf8_lossy(&checked.stdout)
    );
    let refused = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("exact package destination"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let after = PreviewManifest::load(&root).unwrap();
    assert!(after.item("native:rusty-syn-1:Mono Glide").is_some());
    assert!(root.join(native_rel).is_file());
    // Ordinary selections remain incremental and tolerate unrelated entries.
    let factory_check = run_previews(&root, &["--set", "factory", "--check"]);
    assert!(
        factory_check.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&factory_check.stdout),
        String::from_utf8_lossy(&factory_check.stderr)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn accepted_pack_filter_rejects_out_of_navigation_exclusions() {
    let root = preview_root("exact-pack-filter");
    write_ganjo_pack(&root, false);
    write_kit_pack(&root);
    let rejected = RecordedCatalogue::embedded()
        .patches()
        .iter()
        .find(|patch| patch.pack_id == "ixox-flute" && !patch.accepted)
        .expect("ixox-flute rejected row")
        .clone();
    write_pack_manifest(
        &root,
        "ixox-flute",
        &serde_json::json!({
            "id": "ixox-flute",
            "name": "Ixox Flute",
            "instruments": [{
                "name": "Flute",
                "sfz": rejected.sfz_path.clone(),
                "family": "Winds"
            }]
        }),
    );
    assert!(
        run_previews(&root, &["--set", "accepted", "--yes"])
            .status
            .success()
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let stale = stale_rejected_item(&rejected);
    write_item_file(&root, &stale, b"stale");
    let mut with_stale = manifest.clone();
    with_stale.items.push(stale.clone());
    with_stale.save(&root).unwrap();

    let checked = run_previews(&root, &["--set", "accepted", "--pack", "ganjo", "--check"]);
    assert!(!checked.status.success());
    assert!(
        String::from_utf8_lossy(&checked.stdout).contains("UNEXPECTED")
            && String::from_utf8_lossy(&checked.stdout).contains(&rejected_id),
        "{}",
        String::from_utf8_lossy(&checked.stdout)
    );
    let refused = run_previews(&root, &["--set", "accepted", "--pack", "ganjo"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("exact package destination"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(root.join(&stale.path).is_file());
    let after_refusal = PreviewManifest::load(&root).unwrap();
    assert!(after_refusal.item(&rejected_id).is_some());
    let pruned = run_previews(&root, &["--set", "accepted", "--pack", "ixox-flute"]);
    assert!(
        pruned.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&pruned.stdout),
        String::from_utf8_lossy(&pruned.stderr)
    );
    assert!(!root.join(&stale.path).exists());
    assert!(
        run_previews(
            &root,
            &["--set", "accepted", "--pack", "ixox-flute", "--check"]
        )
        .status
        .success()
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn partial_cleanup_failure_rolls_back_and_remains_retryable() {
    use std::os::unix::fs::PermissionsExt;

    let root = preview_root("cleanup-partial");
    write_ganjo_pack(&root, false);
    write_kit_pack(&root);
    assert!(
        run_previews(&root, &["--set", "accepted", "--yes"])
            .status
            .success()
    );
    let manifest_path = root.join("previews/manifest.json");
    let mut manifest = PreviewManifest::load(&root).unwrap();
    assert_eq!(manifest.items.len(), 2);
    let mut old_files = Vec::new();
    for (index, old_pack) in ["old-pack-a", "old-pack-b"].iter().enumerate() {
        let item = &mut manifest.items[index];
        let old_path = root.join(&item.path);
        let relocated = preview_rel_path(&item.kind, old_pack, &item.name, &item.fingerprint);
        let new_path = root.join(&relocated);
        fs::create_dir_all(new_path.parent().unwrap()).unwrap();
        fs::rename(&old_path, &new_path).unwrap();
        item.pack = (*old_pack).into();
        item.path = relocated;
        old_files.push(new_path);
    }
    manifest.save(&root).unwrap();
    let old_manifest_bytes = fs::read(&manifest_path).unwrap();

    let readonly = root.join("previews/old-pack-b");
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o555)).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "partial cleanup failure must exit nonzero: stdout {}\nstderr {stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(stderr.contains("FAILED cleanup staging"), "{stderr}");
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        fs::read(&manifest_path).unwrap(),
        old_manifest_bytes,
        "failed cleanup must preserve the published manifest"
    );
    for old in &old_files {
        assert!(
            old.is_file(),
            "published old file must be restored: {}",
            old.display()
        );
    }
    for actual_pack in ["ganjo", "octal-house-core"] {
        let dir = root.join("previews").join(actual_pack);
        if dir.is_dir() {
            assert_eq!(
                fs::read_dir(&dir).unwrap().count(),
                0,
                "newly rendered files must roll back on cleanup failure"
            );
        }
    }
    let retry = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(
        retry.status.success(),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&retry.stdout),
        String::from_utf8_lossy(&retry.stderr)
    );
    for old in &old_files {
        assert!(!old.exists(), "retry removes old published file");
    }
    assert!(
        run_previews(&root, &["--set", "accepted", "--check"])
            .status
            .success()
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn exact_check_rejects_aliased_symlinked_and_hardlinked_members() {
    let root = preview_root("exact-members");
    write_ganjo_pack(&root, false);
    write_kit_pack(&root);
    assert!(
        run_previews(&root, &["--set", "accepted", "--yes"])
            .status
            .success()
    );
    let manifest = PreviewManifest::load(&root).unwrap();
    let instrument = manifest
        .items
        .iter()
        .find(|item| item.kind == "instrument")
        .expect("instrument item")
        .clone();
    let kit = manifest
        .items
        .iter()
        .find(|item| item.kind == "kit")
        .expect("kit item")
        .clone();
    let instrument_path = root.join(&instrument.path);
    let kit_path = root.join(&kit.path);
    let instrument_bytes = fs::read(&instrument_path).unwrap();

    // 1) Instrument record aliased to the kit's valid Ogg; original file removed.
    fs::remove_file(&instrument_path).unwrap();
    let mut aliased = manifest.clone();
    aliased
        .items
        .iter_mut()
        .find(|item| item.kind == "instrument")
        .unwrap()
        .path = kit.path.clone();
    aliased.save(&root).unwrap();
    let checked = run_previews(&root, &["--set", "accepted", "--check"]);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    assert!(!checked.status.success(), "{combined}");
    assert!(
        combined.contains("does not match expected generated preview")
            || combined.contains("STALE"),
        "{combined}"
    );
    assert!(kit_path.is_file());
    fs::write(&instrument_path, &instrument_bytes).unwrap();
    manifest.save(&root).unwrap();

    // 2) Referenced Ogg replaced by a symlink to valid external audio.
    let external = preview_root("external-audio");
    let external_audio = external.join("external.ogg");
    fs::write(&external_audio, &instrument_bytes).unwrap();
    fs::remove_file(&instrument_path).unwrap();
    std::os::unix::fs::symlink(&external_audio, &instrument_path).unwrap();
    let checked = run_previews(&root, &["--set", "accepted", "--check"]);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    assert!(!checked.status.success(), "{combined}");
    assert!(combined.contains("not a regular file"), "{combined}");
    let rendered = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(!rendered.status.success());
    assert!(
        String::from_utf8_lossy(&rendered.stderr).contains("not a regular file"),
        "{}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    assert_eq!(fs::read(&external_audio).unwrap(), instrument_bytes);
    fs::remove_file(&instrument_path).unwrap();
    fs::write(&instrument_path, &instrument_bytes).unwrap();

    // 3) Distinct paths hard-linked to share one physical preview file.
    fs::remove_file(&instrument_path).unwrap();
    fs::hard_link(&kit_path, &instrument_path).unwrap();
    let checked = run_previews(&root, &["--set", "accepted", "--check"]);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    assert!(!checked.status.success(), "{combined}");
    assert!(
        combined.contains("share one physical preview file"),
        "{combined}"
    );
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&external);
}

#[test]
fn exact_manifest_rejects_malformed_records_and_orphaned_audio() {
    let root = preview_root("exact-integrity");
    write_ganjo_pack(&root, false);
    write_kit_pack(&root);
    assert!(
        run_previews(&root, &["--set", "accepted", "--yes"])
            .status
            .success()
    );
    let manifest_path = root.join("previews/manifest.json");
    let original_manifest = fs::read_to_string(&manifest_path).unwrap();
    let malformed_manifest = original_manifest.replace(
        "\"items\": [",
        "\"items\": [\n    {\"id\":\"native:broken\",\"kind\":\"native-preset\",\"path\":\"previews/native-broken.ogg\",\"fingerprint\":\"short\"},",
    );
    fs::write(&manifest_path, &malformed_manifest).unwrap();
    let native_extra = root.join("previews/native-broken.ogg");
    fs::write(&native_extra, b"native").unwrap();
    for args in [
        vec!["--set", "accepted", "--check"],
        vec!["--set", "accepted", "--yes"],
    ] {
        let output = run_previews(&root, &args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("malformed manifest item"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(&manifest_path).unwrap(),
            malformed_manifest
        );
        assert_eq!(fs::read(&native_extra).unwrap(), b"native");
    }
    // Restore the valid manifest then test orphaned physical audio refusal.
    fs::write(&manifest_path, &original_manifest).unwrap();
    fs::remove_file(&native_extra).unwrap();
    let orphan_rel = "previews/ganjo/orphan.ogg";
    fs::write(root.join(orphan_rel), b"orphan").unwrap();
    let checked = run_previews(&root, &["--set", "accepted", "--check"]);
    assert!(!checked.status.success());
    assert!(
        String::from_utf8_lossy(&checked.stdout).contains("UNEXPECTED FILE")
            && String::from_utf8_lossy(&checked.stdout).contains(orphan_rel),
        "{}",
        String::from_utf8_lossy(&checked.stdout)
    );
    let refused = run_previews(&root, &["--set", "accepted", "--yes"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("unexpected preview file"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(root.join(orphan_rel).is_file(), "orphan file not deleted");
    assert_eq!(
        fs::read_to_string(&manifest_path).unwrap(),
        original_manifest
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn check_rejects_a_silent_ogg_even_when_the_manifest_claims_it_is_audible() {
    let root = std::env::temp_dir().join(format!("rusty-preview-silence-{}", std::process::id()));
    let run = |check: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_render-previews"));
        command
            .arg("--root")
            .arg(&root)
            .args(["--set", "native", "--limit", "1"]);
        if check {
            command.arg("--check");
        }
        command.output().unwrap()
    };
    let render = run(false);
    assert!(
        render.status.success(),
        "{}",
        String::from_utf8_lossy(&render.stderr)
    );
    assert!(run(true).status.success());
    let manifest = PreviewManifest::load(&root).unwrap();
    let path = manifest.item_path(&root, &manifest.items[0]).unwrap();
    std::fs::write(path, encode_ogg(&vec![0.0; 96_000], 48_000).unwrap()).unwrap();
    let check = run(true);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("preview decodes to silence"));
}

#[test]
fn corrupt_existing_preview_manifest_fails_instead_of_being_overwritten() {
    let root = preview_root("corrupt-manifest");
    fs::create_dir_all(root.join("previews")).unwrap();
    fs::write(root.join("previews/manifest.json"), "{not json").unwrap();
    let output = run_previews(&root, &["--set", "native", "--limit", "1"]);
    let still_corrupt = fs::read_to_string(root.join("previews/manifest.json")).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("FAILED reading preview manifest"));
    assert_eq!(still_corrupt, "{not json", "a broken manifest is preserved");
}

#[test]
fn invalid_pack_fails_instead_of_skipping_its_previews() {
    let root = std::env::temp_dir().join(format!("rusty-preview-invalid-{}", std::process::id()));
    let pack = root.join("broken-pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("pack.json"), "not valid JSON").unwrap();
    let output = run_previews(&root, &["--set", "all", "--yes"]);
    std::fs::remove_dir_all(&root).unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid content pack"));
}
