// SPDX-License-Identifier: GPL-3.0-or-later
//! LV2 state paths and the saved-state blob (launch 300).
//!
//! A plug-in that stores files (`state:makePath`/`state:mapPath`) works in a
//! private scratch folder owned by its worker. Everything it writes there is
//! carried inside the saved state blob and extracted again on the next
//! activation, so a project stays self-contained and a cold reopen never
//! depends on a previous process's folder. Paths are always resolved inside
//! that folder; a path that would leave it is refused.
//!
//! Blob v3 (`RLV3`) names property keys and types by URI instead of by the
//! per-process URID, so the same bytes mean the same thing in a new process.
//! Legacy `RLV2` blobs (raw URIDs, no files) are still read.
use crate::lv2_sys as sys;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const MAGIC_V2: &[u8; 4] = b"RLV2";
const MAGIC_V3: &[u8; 4] = b"RLV3";
const MAX_ENTRIES: usize = 4096;
const MAX_FILES: usize = 256;
const MAX_NAME_BYTES: usize = 1024;
const VALUE_RAW: u8 = 0;
const VALUE_URID: u8 = 1;

pub struct StateEntry {
    pub key: u32,
    pub type_: u32,
    pub flags: u32,
    pub value: Vec<u8>,
}

/// Decoded state: property values plus the files that belong to them.
#[derive(Default)]
pub struct StateData {
    pub entries: Vec<StateEntry>,
    pub files: Vec<(String, Vec<u8>)>,
    /// Control-input port values by port symbol. The host owns these in LV2:
    /// most plug-ins keep their knob positions here and have no state of
    /// their own.
    pub ports: Vec<(String, f32)>,
}

/// URID translation supplied by the instance's feature map.
pub trait UridTable {
    fn map(&self, uri: &str) -> u32;
    fn unmap(&self, urid: u32) -> Option<String>;
}

/// A relative path made only of normal components, or `None`.
pub fn safe_relative(text: &str) -> Option<PathBuf> {
    if text.is_empty() || text.len() > MAX_NAME_BYTES || text.contains('\0') {
        return None;
    }
    let path = Path::new(text);
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

/// The scratch folder a plug-in instance keeps its state files in.
pub struct StateDir {
    path: PathBuf,
}

static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

const DIR_PREFIX: &str = "rusty-lv2-state-";

/// The owning pid of a folder named exactly `rusty-lv2-state-<pid>-<n>`.
fn owner_pid(name: &str) -> Option<i32> {
    let rest = name.strip_prefix(DIR_PREFIX)?;
    let (pid, counter) = rest.split_once('-')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(counter) {
        return None;
    }
    pid.parse().ok().filter(|pid| *pid > 0)
}

fn process_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

impl StateDir {
    /// Remove state folders left by workers that were killed (a render under
    /// `timeout`, a crash): only real directories named exactly
    /// `rusty-lv2-state-<pid>-<n>` whose pid is no longer running. Links are
    /// never followed and other workers' folders are never touched. Returns
    /// how many folders were removed.
    pub fn sweep_stale_in(root: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(root) else {
            return 0;
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(owner_pid) else {
                continue;
            };
            // DirEntry::file_type does not follow links.
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) || process_alive(pid) {
                continue;
            }
            if std::fs::remove_dir_all(entry.path()).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    pub fn sweep_stale() -> usize {
        Self::sweep_stale_in(&std::env::temp_dir())
    }

    pub fn create() -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        static SWEPT: std::sync::Once = std::sync::Once::new();
        SWEPT.call_once(|| {
            Self::sweep_stale();
        });
        let path = std::env::temp_dir().join(format!(
            "{DIR_PREFIX}{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| format!("Create LV2 state folder: {e}"))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Every regular file below the folder, sorted by name, bounded in count
    /// and bytes. A link or special file is an error rather than a silent skip.
    pub fn collect_files(&self, budget: usize) -> Result<Vec<(String, Vec<u8>)>, String> {
        let mut found = Vec::new();
        let mut total = 0_usize;
        collect(&self.path, &self.path, &mut found, &mut total, budget)?;
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    /// Write saved files into the folder, validating every name first.
    pub fn extract_files(&self, files: &[(String, Vec<u8>)]) -> Result<(), String> {
        for (name, bytes) in files {
            let relative = safe_relative(name)
                .ok_or_else(|| format!("LV2 state file name is not allowed: {name:?}"))?;
            let target = self.path.join(&relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Create LV2 state subfolder: {e}"))?;
            }
            std::fs::write(&target, bytes).map_err(|e| format!("Write LV2 state file: {e}"))?;
        }
        Ok(())
    }
}

impl Drop for StateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn collect(
    root: &Path,
    dir: &Path,
    found: &mut Vec<(String, Vec<u8>)>,
    total: &mut usize,
    budget: usize,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("Read LV2 state folder: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Read LV2 state folder: {e}"))?;
        let path = entry.path();
        let kind = entry
            .metadata()
            .map_err(|e| format!("Inspect LV2 state file: {e}"))?
            .file_type();
        if kind.is_dir() {
            collect(root, &path, found, total, budget)?;
        } else if kind.is_file() {
            if found.len() >= MAX_FILES {
                return Err("LV2 state has too many files".into());
            }
            let bytes = std::fs::read(&path).map_err(|e| format!("Read LV2 state file: {e}"))?;
            *total = total.saturating_add(bytes.len());
            if *total > budget {
                return Err("LV2 state files exceed the native state limit".into());
            }
            let name = path
                .strip_prefix(root)
                .map_err(|_| "LV2 state file left its folder".to_string())?
                .to_str()
                .ok_or("LV2 state file name is not UTF-8")?
                .to_owned();
            found.push((name, bytes));
        } else {
            return Err("LV2 state folder holds a link or special file".into());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// state:mapPath / makePath / freePath
// ---------------------------------------------------------------------------

/// The path features for one instance. Boxed so the handles stay valid.
pub struct PathFeatures {
    dir: PathBuf,
    map: sys::LV2_State_Map_Path,
    make: sys::LV2_State_Make_Path,
    free: sys::LV2_State_Free_Path,
    uris: Vec<CString>,
    features: Vec<sys::LV2_Feature>,
    pointers: Vec<*const sys::LV2_Feature>,
}

fn malloc_string(text: &std::ffi::OsStr) -> *mut c_char {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = CString::new(text.as_bytes()) else {
        return std::ptr::null_mut();
    };
    // SAFETY: c is NUL-terminated; strdup copies it into malloc memory that
    // the plug-in releases with free()/free_path().
    unsafe { libc::strdup(c.as_ptr()) }
}

fn handle_dir<'a>(handle: *mut c_void) -> Option<&'a Path> {
    if handle.is_null() {
        None
    } else {
        // SAFETY: handle is the PathFeatures box that outlives every call.
        Some(unsafe { &(*(handle.cast::<PathFeatures>())).dir })
    }
}

fn arg_text<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the plug-in passes a NUL-terminated string valid for the call.
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

unsafe extern "C" fn abstract_path(handle: *mut c_void, absolute: *const c_char) -> *mut c_char {
    let (Some(dir), Some(text)) = (handle_dir(handle), arg_text(absolute)) else {
        return std::ptr::null_mut();
    };
    let path = Path::new(text);
    if let Ok(inside) = path.strip_prefix(dir)
        && let Some(relative) = safe_relative(&inside.to_string_lossy())
    {
        return malloc_string(relative.as_os_str());
    }
    // Outside the state folder the host cannot make the file portable; the
    // plug-in keeps the absolute path (and the file is not saved).
    malloc_string(path.as_os_str())
}

unsafe extern "C" fn absolute_path(handle: *mut c_void, abstract_: *const c_char) -> *mut c_char {
    let (Some(dir), Some(text)) = (handle_dir(handle), arg_text(abstract_)) else {
        return std::ptr::null_mut();
    };
    if Path::new(text).is_absolute() {
        return malloc_string(Path::new(text).as_os_str());
    }
    match safe_relative(text) {
        Some(relative) => malloc_string(dir.join(relative).as_os_str()),
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn make_path(handle: *mut c_void, requested: *const c_char) -> *mut c_char {
    let (Some(dir), Some(text)) = (handle_dir(handle), arg_text(requested)) else {
        return std::ptr::null_mut();
    };
    let Some(relative) = safe_relative(text) else {
        return std::ptr::null_mut();
    };
    let target = dir.join(relative);
    if let Some(parent) = target.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return std::ptr::null_mut();
    }
    malloc_string(target.as_os_str())
}

unsafe extern "C" fn free_path(_handle: *mut c_void, path: *mut c_char) {
    // SAFETY: every string this feature hands out came from strdup.
    unsafe { libc::free(path.cast()) };
}

impl PathFeatures {
    /// `urid_map` and `urid_unmap` are the instance's URID feature structs.
    pub fn new(dir: &Path, urid_map: *mut c_void, urid_unmap: *mut c_void) -> Box<Self> {
        let uris: Vec<CString> = [
            sys::LV2_URID__MAP,
            sys::LV2_URID__UNMAP,
            sys::LV2_STATE__MAP_PATH,
            sys::LV2_STATE__MAKE_PATH,
            sys::LV2_STATE__FREE_PATH,
        ]
        .iter()
        .filter_map(|uri| CString::new(*uri).ok())
        .collect();
        let mut boxed = Box::new(Self {
            dir: dir.to_path_buf(),
            map: sys::LV2_State_Map_Path {
                handle: std::ptr::null_mut(),
                abstract_path,
                absolute_path,
            },
            make: sys::LV2_State_Make_Path {
                handle: std::ptr::null_mut(),
                path: make_path,
            },
            free: sys::LV2_State_Free_Path {
                handle: std::ptr::null_mut(),
                free_path,
            },
            uris,
            features: Vec::new(),
            pointers: Vec::new(),
        });
        let handle = (&mut *boxed) as *mut Self as *mut c_void;
        boxed.map.handle = handle;
        boxed.make.handle = handle;
        boxed.free.handle = handle;
        let data: [*mut c_void; 5] = [
            urid_map,
            urid_unmap,
            (&mut boxed.map) as *mut sys::LV2_State_Map_Path as *mut c_void,
            (&mut boxed.make) as *mut sys::LV2_State_Make_Path as *mut c_void,
            (&mut boxed.free) as *mut sys::LV2_State_Free_Path as *mut c_void,
        ];
        let features: Vec<sys::LV2_Feature> = boxed
            .uris
            .iter()
            .zip(data)
            .map(|(uri, data)| sys::LV2_Feature {
                uri: uri.as_ptr(),
                data,
            })
            .collect();
        let pointers = features
            .iter()
            .map(|feature| feature as *const sys::LV2_Feature)
            .chain(std::iter::once(std::ptr::null()))
            .collect();
        boxed.features = features;
        boxed.pointers = pointers;
        boxed
    }

    pub fn as_ptr(&self) -> *const *const sys::LV2_Feature {
        self.pointers.as_ptr()
    }
}

// ---------------------------------------------------------------------------
// Blob encoding
// ---------------------------------------------------------------------------

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// Encode entries (numeric keys from the live map) and files as an `RLV3` blob.
pub fn encode(
    entries: &[StateEntry],
    files: &[(String, Vec<u8>)],
    ports: &[(String, f32)],
    urids: &dyn UridTable,
) -> Result<Vec<u8>, String> {
    // Do not save a blob that this worker would refuse when reopening it.
    if entries.len() > MAX_ENTRIES || files.len() > MAX_FILES || ports.len() > MAX_ENTRIES {
        return Err("LV2 state has too many entries, files or port values".into());
    }
    let atom_urid = urids.map(sys::LV2_ATOM__URID);
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC_V3);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        let key = urids.unmap(entry.key).ok_or("LV2 state key has no URI")?;
        let type_ = urids
            .unmap(entry.type_)
            .ok_or("LV2 state type has no URI")?;
        put_bytes(&mut out, key.as_bytes());
        put_bytes(&mut out, type_.as_bytes());
        out.extend_from_slice(&entry.flags.to_le_bytes());
        if entry.type_ == atom_urid && entry.value.len() == 4 {
            // A stored URID is only meaningful in this process: keep its URI.
            let urid = u32::from_le_bytes(entry.value[..4].try_into().expect("four"));
            let uri = urids.unmap(urid).ok_or("LV2 state URID has no URI")?;
            out.push(VALUE_URID);
            put_bytes(&mut out, uri.as_bytes());
        } else {
            out.push(VALUE_RAW);
            put_bytes(&mut out, &entry.value);
        }
    }
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (name, bytes) in files {
        put_bytes(&mut out, name.as_bytes());
        put_bytes(&mut out, bytes);
    }
    out.extend_from_slice(&(ports.len() as u32).to_le_bytes());
    for (symbol, value) in ports {
        put_bytes(&mut out, symbol.as_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    if out.len() > daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES {
        return Err("LV2 state exceeds the native state limit".into());
    }
    Ok(out)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("Truncated LV2 state")?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("four")))
    }

    fn sized(&mut self) -> Result<&'a [u8], String> {
        let length = self.u32()? as usize;
        self.take(length)
    }

    fn text(&mut self) -> Result<String, String> {
        String::from_utf8(self.sized()?.to_vec()).map_err(|_| "LV2 state text is not UTF-8".into())
    }
}

/// Decode either blob generation; URIs are mapped through this process's table.
pub fn decode(bytes: &[u8], urids: &dyn UridTable) -> Result<StateData, String> {
    if bytes.len() < 8 {
        return Err("Invalid LV2 state blob".into());
    }
    let mut reader = Reader { bytes, at: 4 };
    let legacy = &bytes[..4] == MAGIC_V2;
    if !legacy && &bytes[..4] != MAGIC_V3 {
        return Err("Invalid LV2 state blob".into());
    }
    let count = reader.u32()? as usize;
    if count > MAX_ENTRIES {
        return Err("Invalid LV2 state entry count".into());
    }
    let mut data = StateData::default();
    for _ in 0..count {
        if legacy {
            let key = reader.u32()?;
            let type_ = reader.u32()?;
            let flags = reader.u32()?;
            let value = reader.sized()?.to_vec();
            data.entries.push(StateEntry {
                key,
                type_,
                flags,
                value,
            });
        } else {
            let key = urids.map(&reader.text()?);
            let type_ = urids.map(&reader.text()?);
            let flags = reader.u32()?;
            let kind = reader.take(1)?[0];
            let value = match kind {
                VALUE_RAW => reader.sized()?.to_vec(),
                VALUE_URID => urids.map(&reader.text()?).to_le_bytes().to_vec(),
                _ => return Err("Invalid LV2 state value kind".into()),
            };
            if key == 0 || type_ == 0 {
                return Err("LV2 state key could not be mapped".into());
            }
            data.entries.push(StateEntry {
                key,
                type_,
                flags,
                value,
            });
        }
    }
    if !legacy {
        let files = reader.u32()? as usize;
        if files > MAX_FILES {
            return Err("LV2 state has too many files".into());
        }
        for _ in 0..files {
            let name = reader.text()?;
            let content = reader.sized()?.to_vec();
            data.files.push((name, content));
        }
        let ports = reader.u32()? as usize;
        if ports > MAX_ENTRIES {
            return Err("Invalid LV2 port value count".into());
        }
        for _ in 0..ports {
            let symbol = reader.text()?;
            let value = f32::from_le_bytes(reader.take(4)?.try_into().expect("four"));
            data.ports.push((symbol, value));
        }
    }
    Ok(data)
}

#[cfg(test)]
#[path = "lv2_state_hostile_tests.rs"]
mod hostile_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Table {
        ids: std::cell::RefCell<HashMap<String, u32>>,
        offset: u32,
    }

    impl Table {
        fn new(offset: u32, order: &[&str]) -> Self {
            let table = Self {
                ids: Default::default(),
                offset,
            };
            for uri in order {
                table.map(uri);
            }
            table
        }
    }

    impl UridTable for Table {
        fn map(&self, uri: &str) -> u32 {
            let mut ids = self.ids.borrow_mut();
            let next = ids.len() as u32 + 1 + self.offset;
            *ids.entry(uri.to_owned()).or_insert(next)
        }
        fn unmap(&self, urid: u32) -> Option<String> {
            self.ids
                .borrow()
                .iter()
                .find(|(_, id)| **id == urid)
                .map(|(uri, _)| uri.clone())
        }
    }

    #[test]
    fn blob_keys_survive_a_different_urid_order() {
        let first = Table::new(0, &["urn:a", "urn:b", sys::LV2_ATOM__URID]);
        let key = first.map("urn:key");
        let type_ = first.map("urn:type");
        let target = first.map("urn:target");
        let entries = vec![
            StateEntry {
                key,
                type_,
                flags: 3,
                value: b"v".to_vec(),
            },
            StateEntry {
                key: first.map("urn:link"),
                type_: first.map(sys::LV2_ATOM__URID),
                flags: 3,
                value: target.to_le_bytes().to_vec(),
            },
        ];
        let files = vec![("sub/a.bin".to_string(), vec![1, 2, 3])];
        let ports = vec![("gain".to_string(), 1.5_f32)];
        let blob = encode(&entries, &files, &ports, &first).unwrap();
        assert_eq!(&blob[..4], b"RLV3");

        // A new process maps the same URIs in another order, with other ids.
        let second = Table::new(100, &["urn:type", "urn:target", "urn:key"]);
        let data = decode(&blob, &second).unwrap();
        assert_eq!(data.entries.len(), 2);
        assert_eq!(data.entries[0].key, second.map("urn:key"));
        assert_eq!(data.entries[0].type_, second.map("urn:type"));
        assert_eq!(data.entries[0].value, b"v");
        assert_eq!(
            data.entries[1].value,
            second.map("urn:target").to_le_bytes().to_vec()
        );
        assert_eq!(data.files, files);
        assert_eq!(data.ports, ports);
    }

    #[test]
    fn captured_state_cannot_exceed_the_restore_count_limits() {
        let table = Table::new(0, &[]);
        let key = table.map("urn:key");
        let type_ = table.map("urn:type");
        let mut entries: Vec<_> = (0..MAX_ENTRIES)
            .map(|_| StateEntry {
                key,
                type_,
                flags: 3,
                value: vec![7; 256],
            })
            .collect();
        let saved = encode(&entries, &[], &[], &table).unwrap();
        assert_eq!(decode(&saved, &table).unwrap().entries.len(), MAX_ENTRIES);
        entries.push(StateEntry {
            key,
            type_,
            flags: 3,
            value: vec![7; 256],
        });
        assert!(encode(&entries, &[], &[], &table).is_err());
        let files = vec![("state.bin".into(), vec![7]); MAX_FILES + 1];
        assert!(encode(&[], &files, &[], &table).is_err());
        let ports = vec![("gain".into(), 1.0); MAX_ENTRIES + 1];
        assert!(encode(&[], &[], &ports, &table).is_err());
    }

    #[test]
    fn legacy_blobs_still_decode_and_truncation_is_rejected() {
        let mut legacy = b"RLV2".to_vec();
        legacy.extend_from_slice(&1_u32.to_le_bytes());
        for word in [7_u32, 8, 3, 2] {
            legacy.extend_from_slice(&word.to_le_bytes());
        }
        legacy.extend_from_slice(b"ok");
        let table = Table::new(0, &[]);
        let data = decode(&legacy, &table).unwrap();
        assert_eq!(
            (data.entries[0].key, data.entries[0].value.clone()),
            (7, b"ok".to_vec())
        );
        assert!(decode(&legacy[..legacy.len() - 1], &table).is_err());
        assert!(decode(b"RLV3\xff\xff\xff\xff", &table).is_err());
        assert!(decode(b"nope....", &table).is_err());
    }

    #[test]
    fn relative_paths_cannot_leave_the_folder() {
        assert!(safe_relative("a/b.bin").is_some());
        assert!(safe_relative("./a").is_some());
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a\0b"] {
            assert!(safe_relative(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn stale_state_folders_are_swept_but_live_and_foreign_ones_are_not() {
        let root = std::env::temp_dir().join(format!("rusty-sweep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // A pid that has exited.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        let live = std::process::id();
        let stale = root.join(format!("rusty-lv2-state-{dead}-0"));
        let alive = root.join(format!("rusty-lv2-state-{live}-9"));
        let foreign = root.join("other-folder");
        let near_miss = root.join(format!("rusty-lv2-state-{dead}-x"));
        let no_pid = root.join("rusty-lv2-state-abc-1");
        for dir in [&stale, &alive, &foreign, &near_miss, &no_pid] {
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            std::fs::write(dir.join("sub/file"), b"x").unwrap();
        }
        // A link with a stale name must not be followed or removed through.
        let target = root.join("link-target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep"), b"keep").unwrap();
        let link = root.join(format!("rusty-lv2-state-{dead}-7"));
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert_eq!(StateDir::sweep_stale_in(&root), 1);
        assert!(!stale.exists(), "dead worker's folder was not swept");
        for kept in [&alive, &foreign, &near_miss, &no_pid] {
            assert!(kept.join("sub/file").exists(), "{kept:?} was removed");
        }
        assert!(target.join("keep").exists(), "link target was followed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn state_dir_round_trips_files_and_is_removed() {
        let dir = StateDir::create().unwrap();
        dir.extract_files(&[("x/y.bin".into(), vec![9; 5])])
            .unwrap();
        assert!(dir.extract_files(&[("../z".into(), vec![1])]).is_err());
        let found = dir.collect_files(1024).unwrap();
        assert_eq!(found, vec![("x/y.bin".to_string(), vec![9; 5])]);
        assert!(dir.collect_files(4).is_err(), "budget must bound the files");
        let path = dir.path().to_path_buf();
        drop(dir);
        assert!(!path.exists());
    }
}
