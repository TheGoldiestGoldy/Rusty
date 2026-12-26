// SPDX-License-Identifier: GPL-3.0-or-later
//! Finishes or undoes a preview installation that was interrupted.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecoveryMode {
    AbortPrepared,
    Rollback,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManifestPosition {
    Old,
    New,
}

pub(super) struct RecoveryPlan {
    pub(super) journal: PreviewTxnJournal,
    pub(super) validated: ValidatedJournal,
    pub(super) mode: RecoveryMode,
    inspection: ArtifactInspection,
    pub(super) proof: WriterEvidence,
    actions: Vec<TargetRollbackAction>,
    pub(super) old_manifest: Option<PreviewManifest>,
    pub(super) new_manifest: Option<PreviewManifest>,
}

pub(super) struct OwnedTempFile {
    pub(super) file: std::fs::File,
    pub(super) parent: DirFd,
    pub(super) name: String,
    pub(super) dev: u64,
    pub(super) ino: u64,
    armed: bool,
}

impl OwnedTempFile {
    pub(super) fn create(parent: &DirFd, name: &str) -> Result<Self, String> {
        Self::create_with_mode(parent, name, 0o666)
    }

    pub(super) fn create_with_mode(
        parent: &DirFd,
        name: &str,
        mode: libc::mode_t,
    ) -> Result<Self, String> {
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

    pub(super) fn sync_all(&self) -> Result<(), String> {
        self.file
            .sync_all()
            .map_err(|error| format!("sync temporary {}: {error}", self.name))
    }

    pub(super) fn keep(mut self) {
        self.armed = false;
    }

    pub(super) fn still_owned_by_parent(&self, parent: &DirFd) -> Result<bool, String> {
        match parent.stat(&self.name)? {
            Some(stat) => Ok(!stat.is_symlink
                && stat.is_file
                && stat.dev == self.dev
                && stat.ino == self.ino),
            None => Ok(false),
        }
    }

    pub(super) fn rename_to(self, parent: &DirFd, target: &str) -> Result<(), String> {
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

pub(super) fn state_matches_old(old: &PreviewTxnFileState, actual: &PreviewTxnFileState) -> bool {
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

pub(super) fn read_manifest_bytes_raw(root: &DirFd) -> Result<Option<Vec<u8>>, String> {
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

pub(super) fn verify_transaction_trust(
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

pub(super) fn check_manifest_temp(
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

pub(super) fn preflight_recovery_locked(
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

pub(super) fn copy_between(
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

pub(super) fn execute_recovery_locked(root: &DirFd, plan: RecoveryPlan) -> Result<(), String> {
    match plan.mode {
        RecoveryMode::AbortPrepared => abort_prepared_transaction_locked(root, &plan),
        RecoveryMode::Rollback => rollback_transaction_locked(root, &plan),
        RecoveryMode::Commit => commit_transaction_locked(root, &plan),
    }
}

/// Recover a journaled transaction for an authorized writer holding the
/// content-root lock. The complete journal, trust record, artifact membership,
/// manifest identity and all target states are preflighted before any mutation.
pub(super) fn recover_preview_transaction_locked(
    root: &DirFd,
    library: &ContentLibrary,
) -> Result<bool, String> {
    let Some(plan) = preflight_recovery_locked(root, library)? else {
        return Ok(false);
    };
    execute_recovery_locked(root, plan)?;
    Ok(true)
}

pub(super) fn validate_render_projection_before_recovery(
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
