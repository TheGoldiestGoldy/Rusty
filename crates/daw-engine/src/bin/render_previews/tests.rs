// SPDX-License-Identifier: GPL-3.0-or-later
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

fn record(pack: &str, pack_name: &str, sfz: &str, instrument: &str, digit: char) -> PreviewItem {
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
    let (root, dir, library, rec, _, txid) = committed_removal_fixture("committed-retry", false);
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
