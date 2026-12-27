// SPDX-License-Identifier: GPL-3.0-or-later
//! Launch 03A: plug-in editor windows, headless under Xvfb, against the
//! in-tree test CLAP (its editor is one X11 child window and takes 50 ms to
//! build). The tests start a private Xvfb unless CI supplies one explicitly
//! with `RUSTY_EDITOR_TEST_USE_DISPLAY`. `RUSTY_REQUIRE_X11_TEST` fails the
//! suite if it cannot start or connect to its test display.
use daw_engine::live_plugin::{LIVE_WORKER_READY_BYTES, PluginTransport, decode_worker_ready};
use daw_engine::plugin_editor::{
    EditorCommand, Notice, OPCODE_COMMAND, OPCODE_CONTROL, STATUS_CONTROL, STATUS_NOTICES, notice,
    read_notices,
};
use daw_engine::plugin_params::decode_param_list;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, ButtonPressEvent, ConnectionExt, EventMask, MapState,
};

const BLOCK: usize = 128;
const AUDIO_BYTES: usize = BLOCK * 2 * 4;
const RATE: u32 = 48_000;
/// The live bridge plays a block 512 frames after it sent it: a reply later
/// than this is a missed block (dry fallback) in Rusty.
const BLOCK_DEADLINE: Duration = Duration::from_micros(512 * 1_000_000 / RATE as u64);
const TITLE: &str = "Bass · Rusty DC Param";
/// What the fixture plays: its saved Level. The tests send silence, so
/// neither a dry block nor an empty one can pass for the plug-in's audio.
const WET: f32 = 0.25;

fn fixture_clap() -> PathBuf {
    if let Some(path) = std::env::var_os("RUSTY_TEST_CLAP") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().unwrap();
    let mut found: Vec<PathBuf> = Vec::new();
    for dir in exe.ancestors().skip(1).take(6) {
        for candidate in [dir.to_path_buf(), dir.join("deps")] {
            if let Ok(entries) = std::fs::read_dir(&candidate) {
                found.extend(entries.flatten().map(|e| e.path()).filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("librusty_test_clap") && n.ends_with(".so"))
                }));
            }
        }
    }
    found
        .into_iter()
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .expect("librusty_test_clap.so is built as a dev-dependency")
}

/// A private Xvfb server, killed on drop.
struct Xvfb {
    child: Option<Child>,
    display: String,
    // Keep a client connected while the worker is killed/restarted so the
    // server does not reset while the test is inspecting its window tree.
    _connection: Option<x11rb::rust_connection::RustConnection>,
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn start_xvfb() -> Option<Xvfb> {
    // Let Xvfb choose and reserve its own display atomically. Checking the
    // lock file and spawning separately races parallel test processes.
    let child = Command::new("Xvfb")
        .args([
            "-displayfd",
            "1",
            "-screen",
            "0",
            "1280x800x24",
            "-nolisten",
            "tcp",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .ok()?;
    let mut server = Xvfb {
        child: Some(child),
        display: String::new(),
        _connection: None,
    };
    let mut output = server.child.as_mut()?.stdout.take()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut number = Vec::new();
    while Instant::now() < deadline {
        let mut fd = libc::pollfd {
            fd: output.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: fd points to one initialized pollfd and remains valid for the call.
        let ready = unsafe { libc::poll(&mut fd, 1, 100) };
        if ready > 0 {
            let mut buf = [0_u8; 16];
            let count = output.read(&mut buf).ok()?;
            if count == 0 {
                return None;
            }
            number.extend_from_slice(&buf[..count]);
            if number.len() > 16 {
                return None;
            }
            if number.contains(&b'\n') {
                let display = std::str::from_utf8(&number).ok()?.trim();
                if display.is_empty() || !display.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                server.display = format!(":{display}");
                let (connection, screen) = x11rb::connect(Some(&server.display)).ok()?;
                let root = connection.setup().roots[screen].root;
                connection.query_tree(root).ok()?.reply().ok()?;
                server._connection = Some(connection);
                return Some(server);
            }
        }
        if server.child.as_mut()?.try_wait().ok().flatten().is_some() {
            return None;
        }
    }
    None
}

struct Worker {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn(display: &str) -> Worker {
    spawn_from(Command::new(env!("CARGO_BIN_EXE_daw-plugin-host")), display)
}

/// A saved state in which the fixture's Level is [`WET`].
static WET_STATE: LazyLock<PathBuf> = LazyLock::new(|| {
    let level = f64::from(WET);
    let path = std::env::temp_dir().join(format!("rusty-editor-wet-{}", std::process::id()));
    std::fs::write(&path, [level, -level, 0.0].map(f64::to_le_bytes).concat()).unwrap();
    path
});

fn spawn_from(mut command: Command, display: &str) -> Worker {
    // A second worker of one test must not inherit the priority asked below.
    let normal = libc::sched_param { sched_priority: 0 };
    // SAFETY: changes only the calling thread, with a valid parameter.
    unsafe { libc::sched_setscheduler(0, libc::SCHED_OTHER, &normal) };
    let mut child = command
        .arg("stream-clap-effect")
        .arg(fixture_clap())
        .arg(rusty_test_clap::PLUGIN_ID)
        .arg(RATE.to_string())
        .arg(&*WET_STATE)
        .env("DISPLAY", display)
        .env(daw_engine::live_plugin::LIVE_WORKER_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut ready = [0_u8; LIVE_WORKER_READY_BYTES];
    output.read_exact(&mut ready).unwrap();
    decode_worker_ready(&ready).expect("versioned worker handshake");
    let mut length = [0_u8; 4];
    output.read_exact(&mut length).unwrap();
    let mut list = vec![0_u8; u32::from_le_bytes(length) as usize];
    output.read_exact(&mut list).unwrap();
    decode_param_list(&list).unwrap();
    // The app's bridge thread waits for replies at real-time priority, so the
    // thread that times them here does too.
    let _ = daw_engine::realtime::request_realtime_for_tid(
        daw_engine::realtime::current_kernel_tid(),
        daw_engine::realtime::DEFAULT_RT_PRIORITY,
    );
    Worker {
        child,
        input,
        output,
    }
}

/// One exchange: an audio block (or a control packet) with an optional
/// command. Returns the notices and how long the reply took.
fn exchange(
    worker: &mut Worker,
    command: Option<EditorCommand>,
    control: bool,
) -> (Vec<Notice>, Duration) {
    let (notices, elapsed, _) = audio_exchange(worker, command, control);
    (notices, elapsed)
}

fn audio_exchange(
    worker: &mut Worker,
    command: Option<EditorCommand>,
    control: bool,
) -> (Vec<Notice>, Duration, [u8; AUDIO_BYTES]) {
    let mut packet = vec![0_u8];
    if control {
        packet[0] |= OPCODE_CONTROL;
    } else {
        packet.extend_from_slice(&PluginTransport::default().encode());
        packet.extend_from_slice(&[0_u8; AUDIO_BYTES]);
    }
    if let Some(command) = command {
        packet[0] |= OPCODE_COMMAND;
        command.encode(&mut packet);
    }
    let started = Instant::now();
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();
    let mut status = [0_u8; 1];
    worker.output.read_exact(&mut status).unwrap();
    assert_eq!(status[0] & STATUS_CONTROL != 0, control);
    let mut audio = [0_u8; AUDIO_BYTES];
    if !control {
        worker.output.read_exact(&mut audio).unwrap();
    }
    let took = started.elapsed();
    assert_eq!(status[0] & !(STATUS_NOTICES | STATUS_CONTROL), 0);
    let notices = if status[0] & STATUS_NOTICES != 0 {
        read_notices(&mut worker.output).unwrap()
    } else {
        Vec::new()
    };
    (notices, took, audio)
}

/// Is a top-level window titled `title` mapped, with the plug-in's child
/// window inside it?
fn editor_window_mapped(display: &str, title: &str) -> bool {
    plugin_window(display, title).is_some()
}

/// The plug-in's window inside the mapped top-level window titled `title`.
fn plugin_window(display: &str, title: &str) -> Option<u32> {
    let (conn, screen) = x11rb::connect(Some(display)).unwrap();
    let root = conn.setup().roots[screen].root;
    let tree = conn.query_tree(root).unwrap().reply().unwrap();
    tree.children.iter().find_map(|window| {
        let name = conn
            .get_property(
                false,
                *window,
                x11rb::protocol::xproto::AtomEnum::WM_NAME,
                x11rb::protocol::xproto::AtomEnum::STRING,
                0,
                256,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.value)
            .unwrap_or_default();
        let mapped = name == title.as_bytes()
            && conn
                .get_window_attributes(*window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE);
        if !mapped {
            return None;
        }
        let inner = conn.query_tree(*window).ok()?.reply().ok()?;
        inner.children.first().copied()
    })
}

/// Press the mouse in `window`. The event goes to the plug-in, which owns it.
fn press(display: &str, window: u32) {
    let (conn, screen) = x11rb::connect(Some(display)).unwrap();
    let event = ButtonPressEvent {
        response_type: BUTTON_PRESS_EVENT,
        detail: 1,
        sequence: 0,
        time: 0,
        root: conn.setup().roots[screen].root,
        event: window,
        child: 0,
        root_x: 1,
        root_y: 1,
        event_x: 1,
        event_y: 1,
        state: 0_u16.into(),
        same_screen: true,
    };
    conn.send_event(false, window, EventMask::NO_EVENT, event)
        .unwrap()
        .check()
        .unwrap();
}

fn x_server() -> Option<Xvfb> {
    if std::env::var_os("RUSTY_EDITOR_TEST_USE_DISPLAY").is_some() {
        let display = std::env::var("DISPLAY").expect("CI must supply a private Xvfb display");
        let (connection, screen) = x11rb::connect(Some(&display)).expect("connect to CI Xvfb");
        let root = connection.setup().roots[screen].root;
        connection.query_tree(root).unwrap().reply().unwrap();
        return Some(Xvfb {
            child: None,
            display,
            _connection: Some(connection),
        });
    }
    let server = start_xvfb();
    if server.is_none() {
        assert!(
            std::env::var_os("RUSTY_REQUIRE_X11_TEST").is_none(),
            "could not start the private Xvfb required for the editor test"
        );
        eprintln!("skipped: Xvfb is not installed");
    }
    server
}

#[test]
fn editor_opens_and_closes_twenty_times_without_a_late_audio_block() {
    let Some(x) = x_server() else { return };
    let mut worker = spawn(&x.display);
    let mut slowest = Duration::ZERO;
    let (mut blocks, mut late, mut substituted) = (0, 0, 0);
    let block_time = Duration::from_micros(BLOCK as u64 * 1_000_000 / u64::from(RATE));
    let mut play = |worker: &mut Worker, command: Option<EditorCommand>| {
        let (notices, took, pcm) = audio_exchange(worker, command, false);
        blocks += 1;
        late += u32::from(took >= BLOCK_DEADLINE);
        substituted += u32::from(!is_wet(&pcm));
        slowest = slowest.max(took);
        std::thread::sleep(block_time.saturating_sub(took));
        notices
    };
    for _ in 0..10 {
        play(&mut worker, None);
    }
    for cycle in 0..20 {
        let asked = Instant::now();
        let mut notices = play(
            &mut worker,
            Some(EditorCommand::Open {
                title: TITLE.into(),
            }),
        );
        while !notices.iter().any(|n| n.kind == notice::EDITOR_OPEN) {
            assert!(
                asked.elapsed() < Duration::from_secs(1),
                "cycle {cycle}: window not mapped within 1 s"
            );
            assert!(!notices.iter().any(|n| n.kind == notice::EDITOR_FAILED));
            notices = play(&mut worker, None);
        }
        assert!(editor_window_mapped(&x.display, TITLE), "cycle {cycle}");
        let mut notices = play(&mut worker, Some(EditorCommand::Close));
        let asked = Instant::now();
        while !notices.iter().any(|n| n.kind == notice::EDITOR_CLOSED) {
            assert!(asked.elapsed() < Duration::from_secs(1), "cycle {cycle}");
            notices = play(&mut worker, None);
        }
        assert!(!editor_window_mapped(&x.display, TITLE), "cycle {cycle}");
    }
    eprintln!(
        "20 editor cycles: {blocks} blocks, {late} late, {substituted} substituted, slowest {slowest:?}"
    );
    assert_eq!(
        (late, substituted),
        (0, 0),
        "slowest block reply {slowest:?}, bridge deadline {BLOCK_DEADLINE:?}"
    );
}

/// Whether every sample is the plug-in's own.
fn is_wet(pcm: &[u8; AUDIO_BYTES]) -> bool {
    pcm.chunks_exact(4).all(|s| s == WET.to_le_bytes())
}

/// Closing a real editor (LSP under software OpenGL) can leave Xlib with a
/// request that the server refuses, and Xlib then ends the process.
#[test]
fn an_x_error_in_the_plugins_window_does_not_end_its_audio() {
    const X_ERROR_TITLE: &str = "X error · Rusty DC Param";
    let Some(x) = x_server() else { return };
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command.env("RUSTY_TEST_CLAP_GUI_X_ERROR", "1");
    let mut worker = spawn_from(command, &x.display);
    for (command, kind) in [
        (Some(X_ERROR_TITLE), notice::EDITOR_OPEN),
        (None, notice::EDITOR_CLOSED),
        (Some(X_ERROR_TITLE), notice::EDITOR_OPEN),
        (None, notice::EDITOR_CLOSED),
    ] {
        let mut command = Some(
            command.map_or(EditorCommand::Close, |title| EditorCommand::Open {
                title: title.into(),
            }),
        );
        let asked = Instant::now();
        loop {
            let (notices, _, pcm) = audio_exchange(&mut worker, command.take(), false);
            assert!(is_wet(&pcm));
            if notices.iter().any(|n| n.kind == kind) {
                break;
            }
            assert!(asked.elapsed() < Duration::from_secs(2), "{notices:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    assert!(worker.child.try_wait().unwrap().is_none());
}

/// The plug-in's editor is destroyed and has told the host so, while a close
/// command from Rusty waits for the same busy main thread. The host may then
/// only acknowledge: the fixture ends its worker on any other editor call.
#[test]
fn a_host_close_that_crosses_the_plugins_own_only_acknowledges_it() {
    const CROSSED_TITLE: &str = "Crossed · Rusty DC Param";
    let Some(x) = x_server() else { return };
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command.env("RUSTY_TEST_CLAP_GUI_SELF_CLOSE", "while-host-closes");
    let mut worker = spawn_from(command, &x.display);
    let mut play_until = |command: Option<EditorCommand>, done: &dyn Fn(&[Notice]) -> bool| {
        let asked = Instant::now();
        let mut notices = Vec::new();
        let mut command = command;
        loop {
            let (new, took, pcm) = audio_exchange(&mut worker, command.take(), false);
            assert!(is_wet(&pcm) && took < BLOCK_DEADLINE, "{took:?}");
            notices.extend(new);
            if done(&notices) {
                return notices;
            }
            assert!(asked.elapsed() < Duration::from_secs(2), "{notices:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let saw = |kind: u8| move |notices: &[Notice]| notices.iter().any(|n| n.kind == kind);
    let open = || {
        Some(EditorCommand::Open {
            title: CROSSED_TITLE.into(),
        })
    };
    play_until(open(), &saw(notice::EDITOR_OPEN));
    press(
        &x.display,
        plugin_window(&x.display, CROSSED_TITLE).expect("an open editor"),
    );
    // The plug-in's window goes first; its main thread is busy after that.
    play_until(None, &|_| {
        plugin_window(&x.display, CROSSED_TITLE).is_none()
    });
    let notices = play_until(Some(EditorCommand::Close), &saw(notice::EDITOR_CLOSED));
    assert_eq!(notices.len(), 1, "one close, reported once: {notices:?}");
    play_until(open(), &saw(notice::EDITOR_OPEN));
    assert!(editor_window_mapped(&x.display, CROSSED_TITLE));
    assert!(worker.child.try_wait().unwrap().is_none());
}

#[test]
fn clap_self_close_reports_once_and_keeps_wet_audio_on_the_same_worker() {
    // The tests share one display in CI, so another test's window must not
    // match this title.
    const SELF_CLOSE_TITLE: &str = "Self-close · Rusty DC Param";
    let Some(x) = x_server() else { return };
    let block_time = Duration::from_micros(BLOCK as u64 * 1_000_000 / u64::from(RATE));
    for mode in ["host-destroys", "already-destroyed"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
        command.env("RUSTY_TEST_CLAP_GUI_SELF_CLOSE", mode);
        let mut worker = spawn_from(command, &x.display);
        let pid = worker.child.id();
        let mut play = |command| {
            let (notices, elapsed, pcm) = audio_exchange(&mut worker, command, false);
            assert!(elapsed < BLOCK_DEADLINE, "{mode}: {elapsed:?}");
            assert!(is_wet(&pcm), "{mode}: expected wet fixture PCM");
            std::thread::sleep(block_time.saturating_sub(elapsed));
            notices
        };
        let open = || EditorCommand::Open {
            title: SELF_CLOSE_TITLE.into(),
        };
        let mut notices = play(Some(open()));
        let asked = Instant::now();
        while !notices.iter().any(|n| n.kind == notice::EDITOR_CLOSED) {
            assert!(
                asked.elapsed() < Duration::from_secs(1),
                "{mode}: missing self-close"
            );
            notices.extend(play(None));
        }
        for _ in 0..10 {
            notices.extend(play(None));
        }
        let lifecycle: Vec<_> = notices
            .iter()
            .map(|n| n.kind)
            .filter(|kind| {
                matches!(
                    *kind,
                    notice::EDITOR_OPEN | notice::EDITOR_CLOSED | notice::EDITOR_FAILED
                )
            })
            .collect();
        // An embedded editor can close before the host observes its X11 map.
        // In that case the worker reports only the close.
        assert!(
            matches!(
                lifecycle.as_slice(),
                [notice::EDITOR_CLOSED] | [notice::EDITOR_OPEN, notice::EDITOR_CLOSED]
            ),
            "{mode}: unexpected lifecycle {lifecycle:?}"
        );
        assert!(
            !editor_window_mapped(&x.display, SELF_CLOSE_TITLE),
            "{mode}"
        );

        let mut notices = play(Some(open()));
        let asked = Instant::now();
        while !notices.iter().any(|n| n.kind == notice::EDITOR_OPEN) {
            assert!(
                asked.elapsed() < Duration::from_secs(1),
                "{mode}: did not reopen"
            );
            notices.extend(play(None));
        }
        assert!(editor_window_mapped(&x.display, SELF_CLOSE_TITLE), "{mode}");
        assert_eq!(worker.child.id(), pid);
        assert!(worker.child.try_wait().unwrap().is_none(), "{mode}");
    }
}

#[test]
fn control_packets_reach_the_editor_while_no_audio_flows() {
    const IDLE_EDITOR_TITLE: &str = "Idle · Rusty DC Param";
    let Some(x) = x_server() else { return };
    let mut worker = spawn(&x.display);
    let (mut notices, _) = exchange(
        &mut worker,
        Some(EditorCommand::Open {
            title: IDLE_EDITOR_TITLE.into(),
        }),
        true,
    );
    let asked = Instant::now();
    while !notices.iter().any(|n| n.kind == notice::EDITOR_OPEN) {
        assert!(asked.elapsed() < Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(5));
        notices = exchange(&mut worker, None, true).0;
    }
    assert!(editor_window_mapped(&x.display, IDLE_EDITOR_TITLE));
    // Audio blocks still work after control packets.
    exchange(&mut worker, None, false);
    // The worker exiting takes its window with it.
    drop(worker);
    let gone = Instant::now();
    while editor_window_mapped(&x.display, IDLE_EDITOR_TITLE) {
        assert!(gone.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_plugin_without_an_editor_says_so_and_audio_continues() {
    // The worker sees no X display at all: the open fails cleanly.
    let mut worker = spawn(":rusty-no-such-display");
    let (mut notices, _) = exchange(
        &mut worker,
        Some(EditorCommand::Open {
            title: TITLE.into(),
        }),
        false,
    );
    let asked = Instant::now();
    while notices.is_empty() {
        assert!(asked.elapsed() < Duration::from_secs(2));
        notices = exchange(&mut worker, None, false).0;
    }
    assert_eq!(notices[0].kind, notice::EDITOR_FAILED);
    exchange(&mut worker, None, false);
}

#[test]
fn the_window_opens_and_audio_flows_with_plugin_limits_on() {
    const LIMITED_TITLE: &str = "Limited · Rusty DC Param";
    if !daw_engine::plugin_sandbox::supported() {
        eprintln!("skipped: this kernel cannot limit plug-ins");
        return;
    }
    let Some(x) = x_server() else { return };
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command.env(daw_engine::plugin_sandbox::LIMITS_ENV, "1");
    let mut worker = spawn_from(command, &x.display);
    let open = EditorCommand::Open {
        title: LIMITED_TITLE.into(),
    };
    let (mut notices, _) = exchange(&mut worker, Some(open), false);
    let asked = Instant::now();
    while !notices.iter().any(|n| n.kind == notice::EDITOR_OPEN) {
        assert!(asked.elapsed() < Duration::from_secs(2), "{notices:?}");
        std::thread::sleep(Duration::from_millis(5));
        notices = exchange(&mut worker, None, false).0;
    }
    assert!(editor_window_mapped(&x.display, LIMITED_TITLE));
}
