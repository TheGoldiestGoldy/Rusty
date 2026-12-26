// SPDX-License-Identifier: GPL-3.0-or-later
//! The journal of a preview installation, and the private record that proves who wrote it.

use super::*;

pub(super) const PREVIEW_TXN_JOURNAL: &str = ".rusty-preview-transaction.json";
pub(super) const PREVIEW_TXN_DIR_PREFIX: &str = ".rusty-preview-txn-";
pub(super) const PREVIEW_TXN_VERSION: u32 = 3;
pub(super) const MAX_TXN_JOURNAL_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_TXN_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
pub(super) const PREVIEW_OLD_MANIFEST_ARTIFACT: &str = "old-manifest.json";
pub(super) const PREVIEW_TRUST_VERSION: u32 = 1;
pub(super) const MAX_TRUST_RECORD_BYTES: u64 = MAX_TXN_JOURNAL_BYTES as u64;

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

pub(super) fn is_transaction_artifact_name(name: &str) -> bool {
    name == PREVIEW_TXN_JOURNAL
        || name.starts_with(PREVIEW_TXN_DIR_PREFIX)
        || is_journal_temp_name(name)
        || (name.starts_with(".rusty-preview-manifest-") && name.ends_with(".tmp"))
        || is_install_temp_name(name)
        || is_restore_temp_name(name)
}

pub(super) fn old_manifest_artifact_relative(staging_dir: &str) -> String {
    format!("{staging_dir}/{PREVIEW_OLD_MANIFEST_ARTIFACT}")
}

pub(super) fn install_temp_name(transaction_id: &str, index: usize) -> String {
    format!(".rusty-preview-install-{transaction_id}-{index}.tmp")
}

pub(super) fn restore_temp_name(transaction_id: &str, index: usize) -> String {
    format!(".rusty-preview-restore-{transaction_id}-{index}.tmp")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct PreviewTxnFileState {
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) len: u64,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct PreviewTxnManifest {
    pub(super) old: Option<PreviewTxnFileState>,
    pub(super) new_digest: Option<String>,
    pub(super) temp: Option<PreviewTxnArtifact>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct PreviewTxnArtifact {
    pub(super) relative: String,
    pub(super) len: u64,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct PreviewTxnTarget {
    pub(super) relative: String,
    pub(super) record: PreviewItem,
    pub(super) previous_record: Option<PreviewItem>,
    pub(super) old: Option<PreviewTxnFileState>,
    pub(super) new_len: u64,
    pub(super) new_sha256: String,
    pub(super) staged_relative: String,
    pub(super) backup_relative: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct PreviewTxnPendingRemoval {
    pub(super) relative: String,
    pub(super) records: Vec<PreviewItem>,
    pub(super) state: PreviewTxnFileState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PreviewTxnPhase {
    Prepared,
    Installing,
    PublicationUncertain,
    DurablyCommitted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct PreviewTxnJournal {
    pub(super) version: u32,
    pub(super) transaction_id: String,
    pub(super) nonce: String,
    pub(super) phase: PreviewTxnPhase,
    pub(super) staging_dir_relative: String,
    pub(super) manifest: PreviewTxnManifest,
    pub(super) targets: Vec<PreviewTxnTarget>,
    pub(super) artifacts: Vec<PreviewTxnArtifact>,
    pub(super) created_dirs: Vec<String>,
    pub(super) pending_removals: Vec<PreviewTxnPendingRemoval>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct PreviewTrustRecord {
    pub(super) version: u32,
    pub(super) transaction_id: String,
    pub(super) journal_sha256: String,
    pub(super) nonce: String,
    pub(super) old_manifest_sha256: Option<String>,
    pub(super) new_manifest_digest: Option<String>,
    pub(super) staging_dir_relative: String,
}

pub(super) struct ValidatedJournal {
    pub(super) dir_name: String,
    pub(super) artifacts: BTreeMap<String, PreviewTxnArtifact>,
    pub(super) manifest_temp_name: Option<String>,
}

pub(super) struct ArtifactInspection {
    pub(super) dir: Option<DirFd>,
    pub(super) present: BTreeSet<String>,
}

pub(super) fn sha256_is_valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_transaction_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

pub(super) fn transaction_identity_sha256(journal: &PreviewTxnJournal) -> Result<String, String> {
    Ok(sha256_hex(
        serialized_transaction_journal(journal)?.as_bytes(),
    ))
}

pub(super) fn serialized_transaction_journal(
    journal: &PreviewTxnJournal,
) -> Result<String, String> {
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
pub(super) fn trust_directory(root: &DirFd, create: bool) -> Result<Option<DirFd>, String> {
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
    // Whoever owns `/` controls every folder below it. That is root, except in a
    // container, where root's files can carry another owner.
    let system = std::fs::symlink_metadata("/")
        .map_err(|error| format!("inspect the system folder: {error}"))?
        .uid();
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
        // SAFETY: geteuid takes no arguments and always succeeds.
        let user = unsafe { libc::geteuid() };
        if !meta.is_dir()
            || (meta.uid() != user && meta.uid() != system)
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

pub(super) fn random_transaction_nonce() -> String {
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
pub(super) type FileId = (u64, u64);

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum WriterEvent {
    Staging(FileId),
    Manifest(FileId),
    Install(usize, FileId),
    Phase(PreviewTxnPhase),
}

#[derive(Default)]
pub(super) struct WriterEvidence {
    pub(super) staging: Option<FileId>,
    pub(super) manifest: Option<FileId>,
    pub(super) installed: BTreeMap<usize, FileId>,
}

pub(super) fn write_transaction_trust_record(
    root: &DirFd,
    journal: &PreviewTxnJournal,
) -> Result<(), String> {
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

pub(super) fn writer_log(root: &DirFd, id: &str, append: bool) -> Result<std::fs::File, String> {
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
    // SAFETY: dir keeps its descriptor open, and c_name is a NUL-terminated name that
    // outlives the call.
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
    // SAFETY: fd >= 0 was checked above, so this File is the sole owner of a new descriptor.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // SAFETY: geteuid takes no arguments and always succeeds.
    let user = unsafe { libc::geteuid() };
    if !meta.is_file()
        || meta.uid() != user
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.len() > MAX_TRUST_RECORD_BYTES
    {
        return Err("unsafe transaction ownership record (preserved)".into());
    }
    Ok(file)
}

pub(super) fn record_event(root: &DirFd, id: &str, event: WriterEvent) -> Result<(), String> {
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

pub(super) fn remove_transaction_trust_record(root: &DirFd, id: &str) -> Result<(), String> {
    if let Some(dir) = trust_directory(root, false)? {
        dir.unlink(&format!("{id}.jsonl"))?;
        dir.sync()?;
    }
    Ok(())
}

pub(super) fn validate_journal_structure(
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

pub(super) fn write_transaction_journal_file(
    root: &DirFd,
    journal_json: &str,
) -> Result<(), String> {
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

pub(super) fn acquire_transaction_journal(
    root: &DirFd,
    journal: &PreviewTxnJournal,
) -> Result<(), String> {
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

pub(super) fn update_transaction_journal_phase(
    root: &DirFd,
    journal: &PreviewTxnJournal,
    phase: PreviewTxnPhase,
) -> Result<(), String> {
    record_event(root, &journal.transaction_id, WriterEvent::Phase(phase))
}

pub(super) fn read_transaction_journal(root: &DirFd) -> Result<Option<PreviewTxnJournal>, String> {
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
