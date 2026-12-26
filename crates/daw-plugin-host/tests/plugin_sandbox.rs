// SPDX-License-Identifier: GPL-3.0-or-later
//! The limits on a plug-in worker, tried by a real plug-in in a real worker.
//! The test CLAP attempts each access while its bundle loads.
use daw_engine::plugin_sandbox::{LIMITS_ENV, landlock_version, supported};
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, UdpSocket};
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const REFUSED: &str = "PermissionDenied";

/// The test plug-in's newest build, in either Cargo target layout.
fn fixture_clap() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let mut found = Vec::new();
    for folder in exe.ancestors().skip(1).take(6) {
        let builds = fs::read_dir(folder.join("build/rusty-test-clap"));
        let mut places = vec![folder.to_path_buf(), folder.join("deps")];
        places.extend(
            builds
                .into_iter()
                .flatten()
                .flatten()
                .map(|b| b.path().join("out")),
        );
        for entry in places.iter().flat_map(fs::read_dir).flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("librusty_test_clap") && name.ends_with(".so") {
                found.push(entry.path());
            }
        }
    }
    found
        .into_iter()
        .max_by_key(|path| path.metadata().and_then(|data| data.modified()).ok())
        .expect("librusty_test_clap.so is built as a dev-dependency")
}

/// A home folder outside every temporary folder, because those stay writable.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("limits-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        let home = Self(path);
        for file in [
            ".ssh/id_test",
            ".config/chromium/cookies",
            ".config/rustie/plugin-limits",
            ".config/Vendor/licence",
            ".config/autostart/entry",
            ".config/loose",
            ".config/google-chrome-beta/cookies",
            ".config/Code - OSS/settings",
            ".cache/mozilla/page",
            ".cache/chromium/page",
            ".cache/Vendor/page",
            ".local/share/torbrowser/state",
            ".local/share/fish/fish_history",
            ".local/share/gnome-shell/extension",
            ".local/share/Steam/steam.sh",
            ".cargo/credentials.toml",
            ".cargo/config.toml",
            ".npmrc",
            ".local/share/Vendor/preset",
            ".local/share/keyrings/login",
            ".u-he/preset",
            ".clap/other.clap",
            "Documents/song.rusty",
            "Samples/kick.wav",
        ] {
            let file = home.path(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"original").unwrap();
        }
        fs::create_dir_all(home.path("tmp")).unwrap();
        home
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn worker(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
        command
            .args(arguments)
            .env("HOME", &self.0)
            .env("TMPDIR", self.path("tmp"))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove(LIMITS_ENV)
            .stdin(Stdio::null());
        command
    }

    /// Run the worker with `probes` and return each one's result.
    fn probe(&self, mut worker: Command, probes: &[String]) -> (Output, Vec<String>) {
        let report = self.path("tmp/report");
        let _ = fs::remove_file(&report);
        let output = worker
            .env("RUSTY_TEST_CLAP_PROBE", probes.join("\n"))
            .env("RUSTY_TEST_CLAP_PROBE_REPORT", &report)
            .output()
            .unwrap();
        let results = fs::read_to_string(&report)
            .unwrap_or_default()
            .lines()
            .map(|line| line.rsplit_once(": ").unwrap().1.to_owned())
            .collect();
        (output, results)
    }

    /// Each probe with limits off, then on.
    fn compare(&self, arguments: &[&str], probes: &[(&str, String, &str)]) {
        let lines: Vec<_> = probes
            .iter()
            .map(|(what, target, _)| format!("{what} {target}"))
            .collect();
        let mut limited = self.worker(arguments);
        limited.env(LIMITS_ENV, "1");
        let (output, results) = self.probe(limited, &lines);
        if !supported() {
            assert!(!output.status.success());
            assert!(results.is_empty(), "the plug-in was loaded without limits");
            return;
        }
        let expected: Vec<_> = probes.iter().map(|(_, _, result)| *result).collect();
        let named: Vec<_> = lines.iter().zip(&results).collect();
        assert_eq!(results, expected, "with limits: {named:?}\n{output:?}");
        // The refusals above come from the limits and nothing else.
        let (output, results) = self.probe(self.worker(arguments), &lines);
        let named: Vec<_> = lines.iter().zip(&results).collect();
        assert_eq!(results.len(), probes.len(), "{output:?}");
        assert!(
            results.iter().all(|result| result == "ok"),
            "without limits: {named:?}"
        );
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Make every Landlock call in `worker` fail as on a kernel without it.
fn without_landlock(worker: &mut Command) {
    let step = |code: u32, jt, jf, k| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    let mut filter = [
        step(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
        step(
            libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
            0,
            1,
            libc::SYS_landlock_create_ruleset as u32,
        ),
        step(
            libc::BPF_RET | libc::BPF_K,
            0,
            0,
            libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32,
        ),
        step(libc::BPF_RET | libc::BPF_K, 0, 0, libc::SECCOMP_RET_ALLOW),
    ];
    // SAFETY: the child only makes two prctl calls before exec. `program` and
    // the filter it points to live in this closure for that long.
    unsafe {
        worker.pre_exec(move || {
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_mut_ptr(),
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::prctl(
                    libc::PR_SET_SECCOMP,
                    libc::SECCOMP_MODE_FILTER,
                    &raw const program,
                ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[test]
fn the_running_kernels_landlock_version_decides_support() {
    let version = landlock_version();
    println!("Landlock version: {version:?}");
    assert_eq!(supported(), version.is_some_and(|version| version >= 4));
    // Readable on most systems; in a container it may be missing.
    if let Ok(modules) = fs::read_to_string("/sys/kernel/security/lsm") {
        assert_eq!(version.is_some(), modules.contains("landlock"));
    }
}

#[test]
fn a_plugin_reaches_its_own_files_but_not_private_ones_or_projects() {
    let home = Home::new("files");
    let at = |name: &str| home.path(name).display().to_string();
    let clap = fixture_clap().display().to_string();
    let socket = UnixListener::bind(home.path("tmp/socket")).unwrap();
    let aliased = format!("/proc/self/root{}", at(".ssh/id_test"));
    let probes = [
        ("read", at(".ssh/id_test"), REFUSED),
        ("read", aliased, REFUSED),
        ("child", at(".ssh/id_test"), REFUSED),
        ("read", at(".config/chromium/cookies"), REFUSED),
        ("read", at(".local/share/keyrings/login"), REFUSED),
        ("read", at(".config/google-chrome-beta/cookies"), REFUSED),
        ("read", at(".cache/mozilla/page"), REFUSED),
        ("write", at(".cache/mozilla/page"), REFUSED),
        ("read", at(".cache/chromium/page"), REFUSED),
        ("read", at(".local/share/torbrowser/state"), REFUSED),
        ("read", at(".local/share/fish/fish_history"), REFUSED),
        ("read", at(".cargo/credentials.toml"), REFUSED),
        ("read", at(".npmrc"), REFUSED),
        ("write", at(".config/Code - OSS/settings"), REFUSED),
        ("write", at(".local/share/gnome-shell/extension"), REFUSED),
        ("write", at(".local/share/Steam/steam.sh"), REFUSED),
        ("write", at("Documents/song.rusty"), REFUSED),
        ("write", at("Documents/new"), REFUSED),
        ("write", at(".bashrc"), REFUSED),
        ("write", at(".clap/other.clap"), REFUSED),
        ("write", at(".config/rustie/plugin-limits"), REFUSED),
        ("write", at(".config/autostart/new"), REFUSED),
        ("write", at(".config/loose"), REFUSED),
        ("write", clap.clone(), REFUSED),
        // The price: a first new folder of a plug-in's own.
        ("folder", at(".config/New Vendor"), REFUSED),
        ("read", at("Samples/kick.wav"), "ok"),
        ("child", at("Samples/kick.wav"), "ok"),
        ("read", at("Documents/song.rusty"), "ok"),
        ("read", "/etc/passwd".into(), "ok"),
        ("read", at(".cargo/config.toml"), "ok"),
        ("write", at(".cache/Vendor/page"), "ok"),
        ("write", at(".config/Vendor/licence"), "ok"),
        ("write", at(".local/share/Vendor/new"), "ok"),
        ("write", at(".u-he/preset"), "ok"),
        ("write", at("tmp/scratch"), "ok"),
        ("remove", at("tmp/scratch"), "ok"),
        ("write", "/dev/null".into(), "ok"),
        // Not covered. If one of these is ever refused, say so in the docs.
        ("list", at(".ssh"), "ok"),
        ("chmod", at("Documents/song.rusty"), "ok"),
        ("unix", at("tmp/socket"), "ok"),
    ];
    // `write` must not append to the shared bundle in the run without limits.
    let own_copy = home.path("copy.clap");
    fs::copy(&clap, &own_copy).unwrap();
    let probes = probes.map(|(what, target, result)| match target == clap {
        true => (what, own_copy.display().to_string(), result),
        false => (what, target, result),
    });
    home.compare(&["inspect-clap", &clap], &probes);
    drop(socket);
}

/// Moving the app folders protects the new places and keeps the usual ones.
#[test]
fn private_places_stay_private_when_the_app_folders_move() {
    let home = Home::new("moved");
    let clap = fixture_clap().display().to_string();
    let moved = home.path("moved/keyrings/login");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::write(&moved, b"original").unwrap();
    let probes = [moved, home.path(".local/share/keyrings/login")]
        .map(|path| format!("read {}", path.display()));
    let mut worker = home.worker(&["inspect-clap", &clap]);
    worker
        .env(LIMITS_ENV, "1")
        .env("XDG_DATA_HOME", home.path("moved"));
    let (output, results) = home.probe(worker, &probes);
    if supported() {
        assert_eq!(results, [REFUSED, REFUSED], "{output:?}");
    }
}

#[test]
fn tcp_is_refused_and_udp_is_not() {
    let home = Home::new("network");
    let clap = fixture_clap().display().to_string();
    let loopback = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let tcp = TcpListener::bind(loopback).unwrap();
    let udp = UdpSocket::bind(loopback).unwrap();
    home.compare(
        &["inspect-clap", &clap],
        &[
            ("tcp", tcp.local_addr().unwrap().to_string(), REFUSED),
            ("listen", loopback.to_string(), REFUSED),
            ("udp", udp.local_addr().unwrap().to_string(), "ok"),
        ],
    );
}

#[test]
fn a_playing_plugin_has_the_same_limits_as_an_inspected_one() {
    let home = Home::new("stream");
    let clap = fixture_clap().display().to_string();
    let probes = [
        (
            "write",
            home.path("Documents/song.rusty").display().to_string(),
            REFUSED,
        ),
        (
            "write",
            home.path(".config/Vendor/licence").display().to_string(),
            "ok",
        ),
    ];
    home.compare(
        &[
            "stream-clap-effect",
            &clap,
            rusty_test_clap::PLUGIN_ID,
            "48000",
        ],
        &probes,
    );
}

#[test]
fn a_render_writes_its_output_and_nothing_beside_it() {
    let home = Home::new("render");
    let clap = fixture_clap().display().to_string();
    let (input, out) = (home.path("Samples/in.wav"), home.path("Documents/out.wav"));
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..960 {
        wav.write_sample(0.5_f32).unwrap();
    }
    wav.finalize().unwrap();
    // This class passes its input through.
    let mut worker = home.worker(&[
        "render-clap-effect",
        &clap,
        input.to_str().unwrap(),
        out.to_str().unwrap(),
        rusty_test_clap::SIDECHAIN_ID,
    ]);
    worker.env(LIMITS_ENV, "1");
    let beside = home.path("Documents/song.rusty");
    let (output, results) = home.probe(worker, &[format!("write {}", beside.display())]);
    if supported() {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(results, [REFUSED]);
        assert_eq!(&fs::read(&out).unwrap()[..4], b"RIFF");
    } else {
        assert!(!output.status.success());
    }
    assert_eq!(fs::read(&beside).unwrap(), b"original");
}

/// Every way to start the worker stops before a plug-in is loaded when limits
/// are wanted and cannot be applied.
#[test]
fn without_landlock_no_mode_loads_a_plugin() {
    let home = Home::new("unsupported");
    let clap = fixture_clap().display().to_string();
    let source = include_str!("../src/main.rs");
    let main = &source[source.find("fn main()").unwrap()..];
    let modes: std::collections::BTreeSet<_> = main
        .split('"')
        .filter(|text| {
            ["scan-", "inspect-", "stream-", "save-state-", "render-"]
                .iter()
                .any(|start| text.starts_with(start))
                && !text.contains(' ')
        })
        .collect();
    assert!(modes.len() >= 20, "{modes:?}");
    for mode in modes {
        let mut worker = home.worker(&[mode, &clap, rusty_test_clap::PLUGIN_ID, "48000"]);
        worker.env(LIMITS_ENV, "1");
        without_landlock(&mut worker);
        let (output, results) = home.probe(worker, &["list /".into()]);
        assert!(!output.status.success(), "{mode}");
        assert!(results.is_empty(), "{mode} loaded the plug-in");
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            error.contains("limits could not be applied"),
            "{mode}: {error}"
        );
    }
}

#[test]
fn limits_without_a_home_folder_to_protect_load_nothing() {
    let home = Home::new("homeless");
    let clap = fixture_clap().display().to_string();
    for value in [None, Some(""), Some("relative"), Some("/")] {
        let mut worker = home.worker(&["inspect-clap", &clap]);
        worker.env(LIMITS_ENV, "1").env_remove("HOME");
        if let Some(value) = value {
            worker.env("HOME", value);
        }
        let (output, results) = home.probe(worker, &["list /".into()]);
        assert!(!output.status.success(), "{value:?}");
        assert!(results.is_empty(), "{value:?} loaded the plug-in");
    }
}
