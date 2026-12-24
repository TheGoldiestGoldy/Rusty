// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeps the last internal failures in `~/.cache/rusty/crash.log`. Started
//! from the desktop, Rusty has no terminal, so a panic message would be lost.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Beyond this size the log moves to `crash.old.log`.
const LIMIT: u64 = 256 * 1024;

/// Add a report to every later panic, on any thread. The usual message on
/// the terminal stays. The report holds the place and text of the failure
/// and is never sent anywhere.
pub(crate) fn install(version: String) {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let folder = home.join(".cache/rusty");
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        usual(panic);
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let mut report = format!("{version}, unix time {seconds}, thread {name}: {panic}\n");
        // Naming every frame can take seconds, which audio threads and the
        // file loaders waiting on them must not spend.
        if name == "main" {
            report += &format!("{}\n", std::backtrace::Backtrace::force_capture());
        }
        let _ = append(&folder, &report);
    }));
}

fn append(folder: &Path, report: &str) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let path = folder.join("crash.log");
    if fs::metadata(&path).is_ok_and(|log| log.len() > LIMIT) {
        fs::rename(&path, folder.join("crash.old.log"))?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(report.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rusty-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// The hook belongs to the whole process, so a child installs it.
    #[test]
    fn a_panic_on_any_thread_is_written_down() {
        const CHILD: &str = "RUSTY_CRASH_LOG_CHILD";
        if std::env::var_os(CHILD).is_some() {
            install("Rusty test".into());
            let _ = std::thread::Builder::new()
                .name("worker".into())
                .spawn(|| panic!("a deliberate failure"))
                .unwrap()
                .join();
            return;
        }
        let home = scratch("crash-log");
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_log::tests::a_panic_on_any_thread_is_written_down",
            ])
            .env(CHILD, "1")
            .env("HOME", &home)
            .output()
            .unwrap();
        assert!(child.status.success());
        let log = fs::read_to_string(home.join(".cache/rusty/crash.log")).unwrap();
        assert!(log.starts_with("Rusty test, unix time "), "{log}");
        assert!(log.contains("thread worker: "), "{log}");
        assert!(
            log.contains("a deliberate failure") && log.contains("crash_log.rs"),
            "{log}"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn the_log_stays_small() {
        let folder = scratch("crash-log-limit");
        let report = "x".repeat(100 * 1024);
        for _ in 0..12 {
            append(&folder, &report).unwrap();
        }
        for name in ["crash.log", "crash.old.log"] {
            let size = fs::metadata(folder.join(name)).unwrap().len();
            assert!(size <= LIMIT + 100 * 1024, "{name}: {size}");
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
