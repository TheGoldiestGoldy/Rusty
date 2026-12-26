// SPDX-License-Identifier: GPL-3.0-or-later
//! Files and directories of a content root, opened without following links.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EntryStat {
    pub(super) is_file: bool,
    pub(super) is_dir: bool,
    pub(super) is_symlink: bool,
    pub(super) dev: u64,
    pub(super) ino: u64,
    pub(super) len: u64,
}

/// Small Linux descriptor-relative directory helper. Recovery and
/// installation only mutate files through a directory descriptor opened with
/// O_NOFOLLOW, so a symlink swapped into a parent or leaf path cannot redirect
/// a read, rename, unlink or recursive removal outside the content tree.
pub(super) struct DirFd {
    pub(super) file: std::fs::File,
}

impl DirFd {
    pub(super) fn open_path(path: &Path) -> Result<Self, String> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|error| format!("open directory {}: {error}", path.display()))?;
        Ok(Self { file })
    }

    pub(super) fn raw_fd(&self) -> i32 {
        use std::os::fd::AsRawFd as _;
        self.file.as_raw_fd()
    }

    pub(super) fn check_component(name: &str) -> Result<CString, String> {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(format!("invalid transaction path component {name:?}"));
        }
        CString::new(name).map_err(|_| format!("invalid transaction path component {name:?}"))
    }

    pub(super) fn open_dir_optional(&self, name: &str) -> Result<Option<Self>, String> {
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

    pub(super) fn open_dir(&self, name: &str) -> Result<Self, String> {
        self.open_dir_optional(name)?
            .ok_or_else(|| format!("missing directory {name:?}"))
    }

    pub(super) fn open_file(&self, name: &str) -> Result<std::fs::File, String> {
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

    pub(super) fn create_file(
        &self,
        name: &str,
        mode: libc::mode_t,
    ) -> Result<std::fs::File, String> {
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

    pub(super) fn stat(&self, name: &str) -> Result<Option<EntryStat>, String> {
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

    pub(super) fn rename(&self, from: &str, to: &str) -> Result<(), String> {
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

    pub(super) fn hard_link(&self, from: &str, to: &str) -> Result<(), String> {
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

    pub(super) fn unlink(&self, name: &str) -> Result<(), String> {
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

    pub(super) fn remove_dir(&self, name: &str) -> Result<(), String> {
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

    pub(super) fn mkdir(&self, name: &str) -> Result<(), String> {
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

    pub(super) fn sync(&self) -> Result<(), String> {
        self.file
            .sync_all()
            .map_err(|error| format!("sync directory: {error}"))
    }

    pub(super) fn entries(&self) -> Result<Vec<String>, String> {
        let path = PathBuf::from(format!("/proc/self/fd/{}", self.raw_fd()));
        let mut names = Vec::new();
        for entry in std::fs::read_dir(path).map_err(|error| format!("list directory: {error}"))? {
            let entry = entry.map_err(|error| format!("list directory entry: {error}"))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    pub(super) fn path(&self) -> Result<PathBuf, String> {
        let link = format!("/proc/self/fd/{}", self.raw_fd());
        let path = std::fs::read_link(&link)
            .map_err(|error| format!("resolve content root descriptor: {error}"))?;
        if path.to_string_lossy().ends_with(" (deleted)") {
            return Err("content root directory was deleted".into());
        }
        Ok(std::fs::canonicalize(&path).unwrap_or(path))
    }

    pub(super) fn lock_exclusive(&self) -> Result<(), String> {
        #[cfg(feature = "test-gates")]
        if let Some(marker) = std::env::var_os("RUSTY_PREVIEW_TEST_LOCK_MARKER") {
            loop {
                // SAFETY: self.file keeps the descriptor open for the lock call.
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

    pub(super) fn try_lock_shared(&self) -> Result<bool, String> {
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

pub(super) fn preview_parent_parts(relative: &str) -> Result<(Vec<String>, String), String> {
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

pub(super) fn open_dir_chain(root: &DirFd, parts: &[String]) -> Result<Option<DirFd>, String> {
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

pub(super) fn open_preview_parent(
    root: &DirFd,
    relative: &str,
) -> Result<Option<(DirFd, String)>, String> {
    let (dirs, file) = preview_parent_parts(relative)?;
    let Some(dir) = open_dir_chain(root, &dirs)? else {
        return Ok(None);
    };
    Ok(Some((dir, file)))
}

pub(super) fn plan_missing_preview_dirs(
    root: &DirFd,
    relative: &str,
) -> Result<Vec<String>, String> {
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

pub(super) fn ensure_relative_dir(root: &DirFd, relative: &str) -> Result<DirFd, String> {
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

pub(super) fn file_state_from_parent(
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

pub(super) fn preview_file_state(
    root: &DirFd,
    relative: &str,
) -> Result<Option<PreviewTxnFileState>, String> {
    let Some((parent, file)) = open_preview_parent(root, relative)? else {
        return Ok(None);
    };
    file_state_from_parent(&parent, &file, relative)
}

pub(super) fn manifest_file_state(root: &DirFd) -> Result<Option<PreviewTxnFileState>, String> {
    let Some(previews) = root.open_dir_optional(PREVIEW_DIR)? else {
        return Ok(None);
    };
    file_state_from_parent(&previews, "manifest.json", "previews/manifest.json")
}

pub(super) fn valid_file_state(state: &PreviewTxnFileState) -> bool {
    state.len > 0 && sha256_is_valid(&state.sha256)
}

pub(super) fn artifact_member_name(relative: &str, dir_name: &str) -> Result<String, String> {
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
