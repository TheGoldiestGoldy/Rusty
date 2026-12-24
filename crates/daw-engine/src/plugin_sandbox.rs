// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional limits on what a plug-in worker process can reach, using Linux
//! Landlock. The worker applies them to itself before it loads a plug-in, and
//! neither it nor a program it starts can lift them again.
//!
//! With limits on, a plug-in cannot:
//! - read the private places in `PRIVATE` and `PRIVATE_APPS`, such as keys and
//!   browser profiles;
//! - create, change or delete files, except in temporary folders, `/dev`, the
//!   existing app folders under `~/.config`, `~/.local/share` and `~/.cache`
//!   that are not in `GUARDED`, and the folders in `PLUGIN_DATA`;
//! - open or accept ordinary TCP connections.
//!
//! This contains mistakes and nosy plug-ins. It does not hold a hostile one:
//! - Landlock leaves UDP, Multipath TCP and Unix sockets alone. Through D-Bus
//!   a plug-in can ask another program to act for it, and an SSH agent still
//!   signs. X11 lets it watch other windows' input.
//! - Descriptors that were open before the limits stay usable.
//! - File names, sizes, permissions and times are not covered, so a plug-in
//!   can list folders and change a file's permissions.
//! - A private file is still readable through a second mount or a hard link.
//! - It can signal the user's other processes.
//! - The lists of private and guarded places cannot be complete. An app folder
//!   that is not listed stays writable, also if its content runs as a program.
//! - `TMPDIR` and the XDG variables are believed. One that names a broad folder,
//!   such as a whole disk, makes that folder writable.
//!
//! Landlock only adds rights to a folder and everything below it. An exception
//! is made by giving rights to each neighbour instead, as they exist when the
//! worker starts. A plug-in therefore cannot make its first new folder directly
//! in `~/.config`, for example. That, and online activation, is why the limits
//! are off unless the user turns them on.

use std::collections::BTreeSet;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Set, to any value, in the environment of a worker that must limit itself.
/// Only Rusty's own preference decides it; nothing in a project does.
pub const LIMITS_ENV: &str = "RUSTY_PLUGIN_LIMITS";

/// TCP rules came with version 4 (Linux 6.7). Older kernels could enforce only
/// a part, so they count as unsupported.
const NEEDED_VERSION: i64 = 4;

// No list below can be complete. Each name also covers its variants, such as
// `google-chrome-beta`, as they exist when the worker starts.

/// Not readable, relative to the home folder.
const PRIVATE: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".pki",
    ".password-store",
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".claude",
    ".claude.json",
    ".codex",
    ".mozilla",
    ".thunderbird",
    ".librewolf",
    ".waterfox",
    ".zen",
    ".var",
    ".bash_history",
    ".zsh_history",
];
/// Not readable, in any of the three app folders.
const PRIVATE_APPS: &[&str] = &[
    "mozilla",
    "firefox",
    "librewolf",
    "waterfox",
    "zen",
    "torbrowser",
    "google-chrome",
    "chromium",
    "BraveSoftware",
    "microsoft-edge",
    "vivaldi",
    "opera",
    "epiphany",
    "falkon",
    "qutebrowser",
    "thunderbird",
    "evolution",
    "gh",
    "gcloud",
    "Signal",
    "Signal Beta",
    "1Password",
    "Bitwarden",
    "keepassxc",
    "fish",
    "keyrings",
    "kwalletd",
    "pki",
];

/// Readable but never writable, in any of the three app folders: Rusty's own
/// settings and files, and common places whose content runs as a program.
const GUARDED: &[&str] = &[
    "rusty",
    "rustie",
    // Started with the desktop or by it.
    "autostart",
    "systemd",
    "environment.d",
    "applications",
    "dbus-1",
    "gnome-shell",
    "cinnamon",
    "plasma",
    "plasmashell",
    "kwin",
    "kio",
    "kservices5",
    "nautilus",
    "nautilus-python",
    "nemo",
    "nemo-python",
    "caja-python",
    "Thunar",
    "hypr",
    "sway",
    "i3",
    "niri",
    "river",
    "labwc",
    "openbox",
    "awesome",
    "bspwm",
    "sxhkd",
    "qtile",
    "waybar",
    "polybar",
    "rofi",
    // Programs and their packages.
    "flatpak",
    "containers",
    "Steam",
    "pnpm",
    "npm",
    "yarn",
    "pip",
    "pipx",
    "uv",
    "mise",
    // Shells, terminals and editors.
    "fish",
    "zsh",
    "nushell",
    "powershell",
    "tmux",
    "kitty",
    "alacritty",
    "ghostty",
    "wezterm",
    "foot",
    "git",
    "nvim",
    "vim",
    "emacs",
    "helix",
    "micro",
    "Code",
    "Code - OSS",
    "Code - Insiders",
    "VSCodium",
    "Cursor",
    "zed",
    "sublime-text",
    "JetBrains",
];

/// Plug-in data kept outside the app folders, relative to the home folder.
const PLUGIN_DATA: &[&str] = &[".u-he", ".Surge XT", "Documents/Surge XT"];

// From <linux/landlock.h>.
const RULE_PATH_BENEATH: libc::c_int = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
/// Removing, making, linking and truncating (bits 4 to 14). Execute, listing
/// and device ioctls are left out, so they stay as they were.
const CHANGE_TREE: u64 = 0x7ff << 4;
const TRUNCATE: u64 = 1 << 14;
const FILE_RIGHTS: u64 = WRITE_FILE | READ_FILE | TRUNCATE;
const ALL_RIGHTS: u64 = FILE_RIGHTS | CHANGE_TREE;
const NET_BIND_AND_CONNECT_TCP: u64 = 0b11;

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
}

#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// The running kernel's Landlock version. `None` when it has none or it is
/// turned off.
pub fn landlock_version() -> Option<i64> {
    // SAFETY: a null attribute with size 0 and flag 1 only asks for the version.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0_usize,
            1_u32,
        )
    };
    (version > 0).then_some(version)
}

/// Whether this system can apply the limits.
pub fn supported() -> bool {
    landlock_version().is_some_and(|version| version >= NEEDED_VERSION)
}

struct Ruleset(OwnedFd);

impl Ruleset {
    fn new() -> io::Result<Self> {
        let attr = RulesetAttr {
            handled_access_fs: ALL_RIGHTS,
            handled_access_net: NET_BIND_AND_CONNECT_TCP,
        };
        // SAFETY: `attr` is a valid attribute of the size passed with it.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &raw const attr,
                size_of::<RulesetAttr>(),
                0_u32,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the kernel just returned this new descriptor to us alone.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd as i32) }))
    }

    /// Give `rights` to `path` and everything below it. A path that cannot be
    /// opened gets no rule, which only leaves less access.
    fn allow(&self, path: &Path, rights: u64) -> io::Result<()> {
        let Ok(target) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)
        else {
            return Ok(());
        };
        let kind = target.metadata()?.file_type();
        if kind.is_symlink() {
            return Ok(());
        }
        let attr = PathBeneathAttr {
            allowed_access: if kind.is_dir() {
                rights
            } else {
                rights & FILE_RIGHTS
            },
            parent_fd: target.as_raw_fd(),
        };
        // SAFETY: both descriptors are open and `attr` has the kernel's layout
        // for this rule type.
        let done = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                self.0.as_raw_fd(),
                RULE_PATH_BENEATH,
                &raw const attr,
                0_u32,
            )
        };
        if done == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Give `rights` to everything below `path`, which has no links in it,
    /// apart from `except`. Links on the way are skipped: their target has
    /// its own place in the tree.
    fn allow_except(&self, path: &Path, rights: u64, except: &[PathBuf]) -> io::Result<()> {
        if except.iter().any(|kept| path.starts_with(kept)) {
            return Ok(());
        }
        if !except.iter().any(|kept| kept.starts_with(path)) {
            return self.allow(path, rights);
        }
        // The way to each exception is known even in a folder that may not be
        // listed.
        let mut children: BTreeSet<PathBuf> = except
            .iter()
            .filter_map(|kept| kept.strip_prefix(path).ok()?.components().next())
            .map(|next| path.join(next))
            .collect();
        if let Ok(entries) = std::fs::read_dir(path) {
            children.extend(entries.flatten().map(|entry| entry.path()));
        }
        for child in children {
            if !child.is_symlink() {
                self.allow_except(&child, rights, except)?;
            }
        }
        Ok(())
    }

    fn enforce(self) -> io::Result<()> {
        // SAFETY: takes plain numbers and changes only this process.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is our open ruleset; no memory is passed.
        let done =
            unsafe { libc::syscall(libc::SYS_landlock_restrict_self, self.0.as_raw_fd(), 0_u32) };
        if done == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// `path` without links. The last part may not exist yet.
fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        match (path.parent().map(Path::canonicalize), path.file_name()) {
            (Some(Ok(parent)), Some(name)) => parent.join(name),
            _ => path.to_owned(),
        }
    })
}

/// The usual place of an app folder, and the one its XDG variable names. Both
/// count: Rusty and older programs do not follow the variable.
fn app_folders(home: &Path) -> BTreeSet<PathBuf> {
    [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_CACHE_HOME", ".cache"),
    ]
    .into_iter()
    .flat_map(|(variable, usual)| {
        let chosen = std::env::var_os(variable).map(PathBuf::from);
        [Some(home.join(usual)), chosen]
    })
    .flatten()
    .filter(|folder| folder.is_absolute())
    .map(|folder| resolved(&folder))
    .collect()
}

/// `names` in `folder`, whether they exist or not, and existing variants of
/// them such as `name-beta`.
fn named(folder: &Path, names: &[&str]) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let variants = entries.filter(|entry| {
        let entry = entry.file_name();
        names.iter().any(|name| {
            let rest = entry.to_str().and_then(|entry| entry.strip_prefix(name));
            rest.is_some_and(|rest| rest.starts_with('-'))
        })
    });
    names
        .iter()
        .map(|name| folder.join(name))
        .chain(variants.map(|entry| entry.path()))
        .map(|path| resolved(&path))
        .collect()
}

/// Limit this process, and every program it starts, for good. Call it before
/// any plug-in code is loaded and before a second thread starts, because
/// Landlock limits only the calling thread and its descendants.
///
/// `output` is the one file outside the usual folders that the worker was asked
/// to write. It is created here, so its folder needs no rights.
pub fn limit_this_process(output: Option<&Path>) -> Result<(), String> {
    if !supported() {
        return Err("this system cannot limit plug-ins".into());
    }
    let threads =
        std::fs::read_dir("/proc/self/task").map_err(|e| format!("Count threads: {e}"))?;
    if threads.count() != 1 {
        return Err("limits must be applied before other threads start".into());
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .and_then(|home| home.canonicalize().ok())
        .filter(|home| home.parent().is_some())
        .ok_or("no home folder to protect")?;
    apply(&home, output).map_err(|error| format!("Limit the plug-in: {error}"))
}

fn apply(home: &Path, output: Option<&Path>) -> io::Result<()> {
    let app_folders = app_folders(home);
    let mut private = named(home, PRIVATE);
    for folder in &app_folders {
        private.extend(named(folder, PRIVATE_APPS));
    }
    let mut guarded = private.clone();
    for folder in &app_folders {
        guarded.extend(named(folder, GUARDED));
        // Loose files here belong to the desktop.
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                guarded.push(entry.path());
            }
        }
    }

    let rules = Ruleset::new()?;
    rules.allow_except(Path::new("/"), READ_FILE, &private)?;
    let shared = [
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        std::env::temp_dir(),
        PathBuf::from("/dev"),
        PathBuf::from("/proc/self"),
    ];
    let own = PLUGIN_DATA.iter().map(|name| home.join(name));
    for folder in shared.into_iter().chain(app_folders).chain(own) {
        let Ok(folder) = folder.canonicalize() else {
            continue;
        };
        // A setting such as TMPDIR=/home must not open the home folder.
        if home.starts_with(&folder) {
            rules.allow_except(&folder, ALL_RIGHTS, &[home.to_owned()])?;
        } else {
            rules.allow_except(&folder, ALL_RIGHTS, &guarded)?;
        }
    }
    if let Some(output) = output {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(output)?;
        rules.allow(&output.canonicalize()?, FILE_RIGHTS)?;
    }
    rules.enforce()
}
