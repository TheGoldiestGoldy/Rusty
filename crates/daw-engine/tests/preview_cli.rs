// SPDX-License-Identifier: GPL-3.0-or-later
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use daw_core::preview::{PreviewItem, PreviewManifest, instrument_id};
use daw_core::recorded::RecordedCatalogue;
use daw_engine::preview_render::encode_ogg;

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

#[test]
fn factory_generation_excludes_unaccepted_instruments_and_prunes_stale_previews() {
    let rejected = RecordedCatalogue::embedded()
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
        .clone();
    let root = preview_root("exclude");
    write_ganjo_pack(&root, false);
    let rejected_dir = root.join(&rejected.pack_id);
    fs::create_dir_all(&rejected_dir).unwrap();
    fs::write(
        rejected_dir.join("pack.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "id": rejected.pack_id.clone(),
            "name": "Unaccepted",
            "instruments": [{
                "name": "unaccepted",
                "sfz": rejected.sfz_path.clone(),
                "family": "Keys"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let rejected_id = instrument_id(&rejected.pack_id, &rejected.sfz_path);
    let stale_rel = "previews/stale/rejected.ogg";
    fs::create_dir_all(root.join("previews/stale")).unwrap();
    fs::write(root.join(stale_rel), b"stale").unwrap();
    let stale_manifest = serde_json::json!({
        "format": 1,
        "renderer": "old",
        "phrase": "old",
        "codec": "old",
        "items": [{
            "id": rejected_id.clone(),
            "name": "Unaccepted",
            "role": "keys",
            "kind": "instrument",
            "pack": rejected.pack_id.clone(),
            "source": rejected.sfz_path.clone(),
            "path": stale_rel,
            "fingerprint": "0123456789abcdef",
            "bytes": 5
        }]
    });
    fs::write(
        root.join("previews/manifest.json"),
        serde_json::to_string_pretty(&stale_manifest).unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "--set",
            "factory",
            "--yes",
        ])
        .output()
        .unwrap();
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
        !root.join(stale_rel).exists(),
        "stale rejected OGG must be pruned"
    );
    assert!(manifest.item("ganjo:instrument:ganjo.sfz").is_some());
    assert_eq!(manifest.items.len(), 1);
    let checked = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "--set",
            "factory",
            "--check",
        ])
        .output()
        .unwrap();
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
    let output = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "--set",
            "accepted",
            "--yes",
        ])
        .output()
        .unwrap();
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
    let checked = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "--set",
            "accepted",
            "--check",
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(
        checked.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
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

fn write_pack_manifest(root: &Path, name: &str, manifest: &serde_json::Value) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("pack.json"),
        serde_json::to_string_pretty(manifest).unwrap(),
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

#[test]
fn stale_cleanup_protects_reserved_shared_sibling_and_symlink_paths() {
    let root = preview_root("cleanup-guards");
    write_ganjo_pack(&root, false);
    let rejected = rejected_catalogue_row();
    write_pack_manifest(
        &root,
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
    let symlink_path = root.join("previews/escape.ogg");
    std::os::unix::fs::symlink(&outside_target, &symlink_path).unwrap();
    let variants = [
        ("reserved manifest", "previews/manifest.json"),
        ("shared retained path", ganjo.path.as_str()),
        ("sibling prefix", "previews-backup/keep.ogg"),
        ("symlink escape", "previews/escape.ogg"),
    ];
    for (label, attack_path) in variants {
        let with_excluded = PreviewManifest {
            items: vec![
                ganjo.clone(),
                PreviewItem {
                    id: rejected_id.clone(),
                    path: attack_path.into(),
                    fingerprint: "0123456789abcdef".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        with_excluded.save(&root).unwrap();
        let output = run_previews(&root, &["--set", "accepted", "--yes"]);
        assert!(
            output.status.success(),
            "{label}: stdout {}\nstderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let after = PreviewManifest::load(&root).unwrap();
        assert!(
            after.item("ganjo:instrument:ganjo.sfz").is_some(),
            "{label}"
        );
        assert!(after.item(&rejected_id).is_none(), "{label}");
        assert!(
            root.join("previews/manifest.json").is_file(),
            "{label}: manifest must remain"
        );
        assert!(ganjo_path.is_file(), "{label}: retained Ogg must remain");
        assert!(sibling_dir.join("keep.ogg").is_file(), "{label}");
        assert!(
            outside_target.is_file(),
            "{label}: symlink target must remain"
        );
    }
    // A real cleanup failure (non-regular target) must be surfaced, not ignored.
    fs::create_dir_all(root.join("previews/ganjo/dir.ogg")).unwrap();
    let failing = PreviewManifest {
        items: vec![
            ganjo.clone(),
            PreviewItem {
                id: rejected_id.clone(),
                path: "previews/ganjo/dir.ogg".into(),
                fingerprint: "0123456789abcdef".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    failing.save(&root).unwrap();
    let output = run_previews(&root, &["--set", "accepted", "--yes"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    fs::remove_dir_all(&root).unwrap();
    assert!(
        !output.status.success(),
        "cleanup failure must exit nonzero"
    );
    assert!(stderr.contains("FAILED cleanup"), "{stderr}");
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
    let stale_rel = "previews/ixox-flute/stale.ogg";
    fs::create_dir_all(root.join("previews/ixox-flute")).unwrap();
    fs::write(root.join(stale_rel), b"stale").unwrap();
    let stale = PreviewManifest {
        items: vec![PreviewItem {
            id: rejected_id.clone(),
            path: stale_rel.into(),
            fingerprint: "0123456789abcdef".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    stale.save(&root).unwrap();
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
    assert!(!root.join(stale_rel).exists(), "stale excluded Ogg pruned");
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
    fs::write(root.join(native_rel), b"native").unwrap();
    with_native.items.push(PreviewItem {
        id: "native:rusty-syn-1:Mono Glide".into(),
        kind: "native-preset".into(),
        path: native_rel.into(),
        fingerprint: "0123456789abcdef".into(),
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
    let output = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "--set",
            "native",
            "--limit",
            "1",
        ])
        .output()
        .unwrap();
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
    let output = Command::new(env!("CARGO_BIN_EXE_render-previews"))
        .args(["--root", root.to_str().unwrap(), "--set", "all", "--yes"])
        .output()
        .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid content pack"));
}
