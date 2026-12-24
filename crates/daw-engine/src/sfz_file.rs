// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads an SFZ file and its `#include` files from disk, within limits.

use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use daw_core::sfz::{SfzInstrument, parse_sfz_cancellable};

/// The parser accepts no more than this from the main file.
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// The parser's cumulative input limit, applied here to bytes read.
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// Read and parse the SFZ file at `path`. A missing or unreadable include is
/// skipped. A file that is too large, or a pipe or device, is an error.
pub fn parse_sfz_file(path: &Path) -> Result<SfzInstrument, String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut remaining = MAX_TOTAL_BYTES;
    let fail = |path: &Path, error: String| format!("{}: {error}", path.display());
    let text = read_bounded(path, &mut remaining)
        .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string().into()))
        .map_err(|error: ReadError| fail(path, error.0))?;
    // Depth and include count are limited by the parser.
    let mut include = |name: &str| match read_bounded(&dir.join(name), &mut remaining) {
        Ok(bytes) => Ok(String::from_utf8(bytes).ok()),
        Err(ReadError(_, true)) => Ok(None),
        Err(error) => Err(format!("{name}: {}", error.0)),
    };
    parse_sfz_cancellable(&text, &mut include, &|| false).map_err(|e| e.to_string())
}

/// What went wrong, and whether an include may be skipped for it.
struct ReadError(String, bool);

impl From<String> for ReadError {
    fn from(message: String) -> Self {
        Self(message, false)
    }
}

impl From<std::io::Error> for ReadError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string(), true)
    }
}

/// Read a regular file of at most `MAX_FILE_BYTES`, taking from `remaining`.
fn read_bounded(path: &Path, remaining: &mut usize) -> Result<Vec<u8>, ReadError> {
    // O_NONBLOCK keeps opening a named pipe from waiting for a writer.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("not a regular file".to_string().into());
    }
    let limit = MAX_FILE_BYTES.min(*remaining);
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("file exceeds {MAX_FILE_BYTES} byte limit").into());
    }
    if bytes.len() > *remaining {
        return Err(format!("SFZ files together exceed {MAX_TOTAL_BYTES} bytes").into());
    }
    *remaining -= bytes.len();
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::PathBuf;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("rusty-sfz-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, text).unwrap();
            path
        }

        fn fifo(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: `c` is a NUL-terminated path that outlives the call.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Fail instead of hanging when a read blocks.
    fn parse_in_time(path: PathBuf) -> Result<SfzInstrument, String> {
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || sent.send(parse_sfz_file(&path)));
        received
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("reading the instrument blocked")
    }

    fn comment(bytes: usize) -> String {
        format!("//{}", "x".repeat(bytes - 2))
    }

    #[test]
    fn nested_includes_and_a_missing_include_still_load() {
        let dir = Dir::new("valid");
        dir.write("a.inc", "#include \"b.inc\"\n");
        dir.write("b.inc", "<region> sample=kick.wav key=36\n");
        let main = dir.write("kit.sfz", "#include \"a.inc\"\n#include \"gone.inc\"\n");
        let parsed = parse_in_time(main).unwrap();
        assert_eq!(parsed.regions.len(), 1);
        assert_eq!(parsed.regions[0].sample, "kick.wav");
    }

    #[test]
    fn oversized_files_are_refused() {
        let dir = Dir::new("oversized");
        dir.write("big.inc", &comment(MAX_FILE_BYTES + 1));
        let main = dir.write("kit.sfz", "#include \"big.inc\"\n");
        let error = parse_in_time(main).unwrap_err();
        assert!(error.contains("file exceeds"), "{error}");

        let main = dir.write("big.sfz", &comment(MAX_FILE_BYTES + 1));
        let error = parse_in_time(main).unwrap_err();
        assert!(error.contains("file exceeds"), "{error}");
    }

    #[test]
    fn unparsed_includes_still_count_towards_the_total() {
        let dir = Dir::new("total");
        // Not UTF-8, so the parser never sees it and cannot count it.
        std::fs::write(dir.0.join("junk.inc"), vec![0xff; MAX_FILE_BYTES]).unwrap();
        let main = dir.write("kit.sfz", &"#include \"junk.inc\"\n".repeat(3));
        let error = parse_in_time(main).unwrap_err();
        assert!(error.contains("together exceed"), "{error}");
    }

    #[test]
    fn devices_and_pipes_are_refused() {
        let dir = Dir::new("special");
        dir.fifo("pipe.inc");
        for name in ["pipe.inc", "/dev/null"] {
            let main = dir.write("kit.sfz", &format!("#include \"{name}\"\n"));
            let error = parse_in_time(main).unwrap_err();
            assert!(error.contains("not a regular file"), "{name}: {error}");
        }
        let error = parse_in_time(dir.fifo("main.sfz")).unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
    }

    #[test]
    fn include_depth_is_bounded() {
        let dir = Dir::new("depth");
        dir.write("loop.inc", "#include \"loop.inc\"\n");
        let main = dir.write("kit.sfz", "#include \"loop.inc\"\n");
        let error = parse_in_time(main).unwrap_err();
        assert!(error.contains("nested too deeply"), "{error}");
    }
}
