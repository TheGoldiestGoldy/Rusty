// SPDX-License-Identifier: GPL-3.0-or-later
// The project file on disk: whether another window holds it, whether someone
// else wrote it, and the copy kept before a newer format replaces it.

use super::*;

pub(super) const OPEN_ELSEWHERE: &str = "this project is open in another Rusty window, so it is read-only here. close it there and open it again, or use save as.";
pub(super) const READ_ONLY_HINT: &str =
    "opened read-only · to keep changes, use file → save as to make a new copy";
pub(super) const CHANGED_DURING_SAVE: &str = "the project file changed on disk during the save, so it was not overwritten. save again to choose.";

/// Which file a path named, and which write of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
}

impl FileStamp {
    pub(super) fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
        })
    }
}

/// Copy the project file at `path` into its backups folder when a save would
/// change its format version. An earlier backup is never overwritten. After
/// an error the original must stay as it is.
pub(super) fn keep_other_format(path: &Path) -> Result<Option<PathBuf>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read the project before replacing it: {error}")),
    };
    let version = daw_core::migrate::file_schema_version(&bytes);
    if version == Ok(daw_core::CURRENT_SCHEMA_VERSION) {
        return Ok(None);
    }
    let failed = |error: std::io::Error| {
        format!("not saved: the older project file could not be copied to backups: {error}")
    };
    let project_dir = path
        .parent()
        .ok_or("project path has no parent directory")?;
    let backups = project_dir.join("backups");
    std::fs::create_dir_all(&backups).map_err(failed)?;
    let label = version.map_or_else(|_| "unknown".to_owned(), |version| format!("v{version}"));
    let stem = path.file_stem().unwrap_or_default();
    let mut number = 1;
    loop {
        let mut name = stem.to_os_string();
        name.push(if number == 1 {
            format!(".{label}.rusty")
        } else {
            format!(".{label}-{number}.rusty")
        });
        let target = backups.join(name);
        let created = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target);
        match created {
            Ok(mut file) => {
                if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
                    let _ = std::fs::remove_file(&target);
                    return Err(failed(error));
                }
                // As for the project itself: some network filesystems cannot
                // sync a folder.
                for folder in [backups.as_path(), project_dir] {
                    if let Err(error) = crate::project_media::sync_directory(folder) {
                        eprintln!("Rusty kept a backup, but could not sync its folder: {error}");
                    }
                }
                return Ok(Some(target));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // An earlier save may have failed after making this copy.
                if std::fs::read(&target).is_ok_and(|kept| kept == bytes) {
                    return Ok(Some(target));
                }
                number += 1;
            }
            Err(error) => return Err(failed(error)),
        }
    }
}

impl Studio {
    /// Whether `path` is the open project's own file, also through a link.
    pub(super) fn is_current_file(&self, path: &Path) -> bool {
        self.project_path.as_deref().is_some_and(|current| {
            current == path
                || std::fs::canonicalize(current)
                    .ok()
                    .zip(std::fs::canonicalize(path).ok())
                    .is_some_and(|(current, target)| current == target)
        })
    }

    /// Finish opening a project file: remember which write of it was read, and
    /// say why it is read-only and what was repaired. `stamp` is from before
    /// the read, so a write in between counts as someone else's.
    pub(super) fn settle_opened_file(
        &mut self,
        stamp: Option<FileStamp>,
        mut read_only: Option<String>,
        warnings: &[String],
    ) {
        if read_only.is_none()
            && let Some(path) = &self.project_path
            && self.recovery.open_elsewhere(path)
        {
            read_only = Some(OPEN_ELSEWHERE.into());
            self.status = READ_ONLY_HINT.into();
        }
        self.recovery.file_seen(stamp);
        let mut notes: Vec<String> = read_only.iter().cloned().collect();
        notes.extend(self.error.take());
        notes.extend(warnings.iter().cloned());
        if !notes.is_empty() {
            self.error = Some(notes.join(" "));
        }
        self.read_only = read_only;
    }

    /// The project file as it is now, when someone else has written it since
    /// this window last read or saved it.
    pub(super) fn changed_on_disk(&self, path: &Path) -> Option<FileStamp> {
        let seen = self.recovery.seen_file()?;
        FileStamp::of(path).filter(|now| *now != seen && self.is_current_file(path))
    }

    pub(super) fn ask_to_replace_changed_file(
        &mut self,
        path: PathBuf,
        copy_media: Option<bool>,
        now: FileStamp,
    ) {
        self.open_file_window(
            &[
                "--question",
                "--title=project file changed",
                "--width=440",
                "--text=another program or window has changed this project file since you opened it. replace it with your version?",
                "--ok-label=replace",
                "--cancel-label=cancel",
                "--default-cancel",
            ],
            move |studio, answer| studio.finish_replace_choice(path, copy_media, now, answer),
        );
    }

    pub(super) fn finish_replace_choice(
        &mut self,
        path: PathBuf,
        copy_media: Option<bool>,
        now: FileStamp,
        answer: Answer,
    ) {
        match answer {
            Answer::Confirmed(_) => {
                // Only the version asked about: a newer write asks again.
                self.recovery.file_seen(Some(now));
                self.replace_changed_file(path, copy_media);
            }
            Answer::Cancelled => {
                self.keep_changed_file(&path);
                self.status =
                    "not saved: the changed file was kept. use save as to keep both.".into();
            }
            Answer::Failed(error) => {
                self.keep_changed_file(&path);
                self.error = Some(error);
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_project_file_tests.rs"]
mod project_file_tests;
