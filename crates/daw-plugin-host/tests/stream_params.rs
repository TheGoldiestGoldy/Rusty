// SPDX-License-Identifier: GPL-3.0-or-later
//! Launch 02: the stream worker's parameter protocol, end to end against the
//! in-tree test CLAP (`tests/fixtures/rusty-test-clap`), whose output is its
//! Level parameter as DC.
use daw_engine::live_plugin::{
    LIVE_MIDI_PACKET_BYTES, LIVE_WORKER_READY_BYTES, LiveAudioBlock, LiveMidiEvent,
    PluginTransport, decode_worker_ready,
};
use daw_engine::live_shm::{
    FLAG_EDITOR_NOTICES, FLAG_PARAMS_REPORT, FLAG_STATE_REPLY, FLAG_WANT_STATE, HostShm,
    STATE_SAVED_MARKER,
};
use daw_engine::plugin_editor::{
    EditorCommand, OPCODE_COMMAND, OPCODE_CONTROL, STATUS_CONTROL, STATUS_NOTICES, notice,
    read_notices,
};
use daw_engine::plugin_params::{
    LiveParamEvent, OPCODE_PARAMS, OPCODE_REFRESH, PluginParamValue, STATUS_PARAMS,
    decode_param_list, decode_param_report, encode_param_events, flags,
};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const BLOCK: usize = 128;
const AUDIO_BYTES: usize = BLOCK * 2 * 4;

/// The fixture's shared object, in either Cargo target layout.
pub fn fixture_clap() -> PathBuf {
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
        if let Ok(builds) = std::fs::read_dir(dir.join("build").join("rusty-test-clap")) {
            for build in builds.flatten() {
                let so = build.path().join("out").join("librusty_test_clap.so");
                if so.is_file() {
                    found.push(so);
                }
            }
        }
    }
    found
        .into_iter()
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .expect("librusty_test_clap.so is built as a dev-dependency")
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

fn spawn(mode: &str, state: Option<&Path>) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    spawn_transport(mode, state, None, None, false)
}

fn spawn_transport(
    mode: &str,
    state: Option<&Path>,
    shared: Option<&HostShm>,
    gate: Option<&Path>,
    transport_fixture: bool,
) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    spawn_transport_configured(mode, state, shared, gate, transport_fixture, false)
}

fn spawn_raw_midi(
    mode: &str,
    shared: Option<&HostShm>,
) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    spawn_transport_flags(mode, None, shared, None, false, true, false)
}

fn spawn_note_dialect(
    mode: &str,
    shared: Option<&HostShm>,
) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    spawn_transport_flags(mode, None, shared, None, false, false, true)
}

fn spawn_transport_configured(
    mode: &str,
    state: Option<&Path>,
    shared: Option<&HostShm>,
    gate: Option<&Path>,
    transport_fixture: bool,
    raw_midi: bool,
) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    spawn_transport_flags(
        mode,
        state,
        shared,
        gate,
        transport_fixture,
        raw_midi,
        false,
    )
}

fn spawn_transport_flags(
    mode: &str,
    state: Option<&Path>,
    shared: Option<&HostShm>,
    gate: Option<&Path>,
    transport_fixture: bool,
    raw_midi: bool,
    note_events: bool,
) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command
        .arg(mode)
        .arg(fixture_clap())
        .arg(rusty_test_clap::PLUGIN_ID)
        .arg("48000");
    if transport_fixture {
        command.env("RUSTY_TEST_CLAP_TRANSPORT", "1");
    }
    if raw_midi {
        command.env("RUSTY_TEST_CLAP_RAW_MIDI", "1");
    }
    if note_events {
        command.env("RUSTY_TEST_CLAP_NOTE_EVENTS", "1");
    }
    if let Some(state) = state {
        command.arg(state);
    }
    if let Some(shared) = shared {
        shared.configure_child(&mut command).unwrap();
        if !raw_midi && !note_events {
            command.env("RUSTY_TEST_CLAP_LARGE_STATE", "1");
        }
    }
    if let Some(gate) = gate {
        command.env("RUSTY_TEST_CLAP_STATE_GATE", gate);
    }
    start(command)
}

/// Start the worker and read what it announces.
fn start(mut command: Command) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    let mut child = command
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
    let list = read_sized(&mut output);
    let list = decode_param_list(&list)
        .unwrap()
        .into_iter()
        .map(|(info, value)| (info.id, value, info.flags))
        .collect();
    (
        Worker {
            child,
            input,
            output,
        },
        list,
    )
}

#[test]
fn shared_worker_publishes_audio_before_writing_large_state() {
    for mode in ["stream-clap-shm-effect", "stream-clap-shm-instrument"] {
        let (mut ring, _) = HostShm::create(48_000).unwrap();
        let (mut worker, _) = spawn_transport(mode, None, Some(&ring), None, false);
        let mut audio = LiveAudioBlock::new(0);
        audio.params[0] = LiveParamEvent {
            offset: 50,
            id: 7,
            value: 0.75,
        };
        audio.param_count = 1;
        let sequence = ring.publish(&audio, FLAG_WANT_STATE).unwrap();
        let output = ring
            .wait_done(sequence, Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert!(
            output.frames[..50].iter().all(|frame| frame.left == 0.0),
            "{mode}"
        );
        assert!(
            output.frames[50..].iter().all(|frame| frame.left == 0.5),
            "{mode}"
        );
        let flags = ring.output_flags(sequence);
        let mut reply = Reply::default();
        if flags & FLAG_PARAMS_REPORT != 0 {
            reply.report = decode_param_report(&read_sized(&mut worker.output)).unwrap();
        }
        if flags & FLAG_STATE_REPLY != 0 {
            let mut marker = [0];
            worker.output.read_exact(&mut marker).unwrap();
            assert_eq!(marker, [STATE_SAVED_MARKER]);
            reply.state = Some(read_sized(&mut worker.output));
        }
        let reply = wait_for_control_reply(&mut worker, reply, |reply| {
            reply.state.is_some() && reply.report.iter().any(|value| value.id == 7)
        });
        assert!(
            reply
                .report
                .iter()
                .any(|value| value.id == 7 && value.value == 0.75)
        );
        let state = reply.state.unwrap();
        assert_eq!(state.len(), 128 * 1024);
        assert_eq!(f64::from_le_bytes(state[..8].try_into().unwrap()), 0.5);

        let next = ring.publish(&LiveAudioBlock::new(1), 0).unwrap();
        let output = ring
            .wait_done(next, Instant::now() + Duration::from_secs(2))
            .unwrap();
        assert!(
            output.frames.iter().all(|frame| frame.left == 0.5),
            "{mode}"
        );
        assert_eq!(ring.output_flags(next), 0);
    }
}

#[test]
#[ignore = "requires RUSTY_TEST_CLAP_STATE_GATE and an Xvfb display"]
fn active_clap_audio_survives_held_control_work_on_both_transports() {
    let gate = PathBuf::from(std::env::var_os("RUSTY_TEST_CLAP_STATE_GATE").unwrap());
    let limit = Duration::from_secs_f64(512.0 / 48_000.0);
    let gain = LiveParamEvent {
        offset: 0,
        id: 7,
        value: 0.75,
    };
    for shared in [false, true] {
        let mut ring = shared.then(|| HostShm::create(48_000).unwrap().0);
        let mode = if shared {
            "stream-clap-shm-effect"
        } else {
            "stream-clap-effect"
        };
        let (mut worker, _) = spawn_transport(mode, None, ring.as_ref(), Some(&gate), false);
        let mut sequence = 0;
        let mut process = |worker: &mut Worker, want_state: bool, param: bool| {
            let start = Instant::now();
            if let Some(ring) = ring.as_mut() {
                let mut packet = LiveAudioBlock::new(sequence);
                sequence += 1;
                if param {
                    packet.params[0] = gain;
                    packet.param_count = 1;
                }
                let flags = if want_state { FLAG_WANT_STATE } else { 0 };
                let seq = ring.publish(&packet, flags).unwrap();
                let output = ring.wait_done(seq, start + Duration::from_secs(2)).unwrap();
                let elapsed = start.elapsed();
                assert!(output.frames.iter().all(|frame| frame.left == 0.5));
                let flags = ring.output_flags(seq);
                if flags & FLAG_PARAMS_REPORT != 0 {
                    read_sized(&mut worker.output);
                }
                assert_eq!(flags & FLAG_STATE_REPLY, 0, "state callback is held");
                let notices = if flags & FLAG_EDITOR_NOTICES != 0 {
                    read_notices(&mut worker.output)
                        .unwrap()
                        .into_iter()
                        .map(|value| value.kind)
                        .collect()
                } else {
                    Vec::new()
                };
                (elapsed, notices)
            } else {
                let opcode = u8::from(want_state) | if param { OPCODE_PARAMS } else { 0 };
                let reply = block(worker, opcode, &[gain], false);
                assert!(reply.state.is_none(), "state callback is held");
                assert!(reply.left.iter().all(|value| *value == 0.5));
                (start.elapsed(), reply.notices)
            }
        };
        // Warm DSP before making wall-clock assertions.
        process(&mut worker, false, true);
        let entered = gate.join("entered");
        let hold = gate.join("hold");
        if entered.exists() {
            std::fs::remove_file(&entered).unwrap();
        }
        std::fs::write(&hold, b"").unwrap();
        let requested = process(&mut worker, true, false).0;
        let deadline = Instant::now() + Duration::from_secs(1);
        while !entered.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let callback_entered = entered.exists();
        let control_start = Instant::now();
        worker
            .input
            .write_all(&[OPCODE_CONTROL | OPCODE_REFRESH])
            .unwrap();
        worker.input.flush().unwrap();
        let mut status = [0];
        worker.output.read_exact(&mut status).unwrap();
        assert_ne!(status[0] & STATUS_CONTROL, 0);
        assert!(read_trailers(&mut worker, status[0]).state.is_none());
        let control_elapsed = control_start.elapsed();
        let next = process(&mut worker, false, false).0;
        let third = process(&mut worker, false, false).0;
        std::fs::remove_file(&hold).unwrap();
        assert!(callback_entered, "no CLAP state callback in {mode}");
        assert!(
            [requested, control_elapsed, next, third]
                .iter()
                .all(|&elapsed| elapsed < limit),
            "{mode} missed the {limit:?} deadline: {requested:?}, {control_elapsed:?}, {next:?}, {third:?}"
        );
        let state =
            wait_for_control_reply(&mut worker, Reply::default(), |reply| reply.state.is_some());
        assert_eq!(
            f64::from_le_bytes(state.state.unwrap()[..8].try_into().unwrap()),
            0.5
        );

        if shared {
            let mut command = vec![OPCODE_CONTROL | OPCODE_COMMAND];
            EditorCommand::Open {
                title: "CLAP ring editor".into(),
            }
            .encode(&mut command);
            worker.input.write_all(&command).unwrap();
            worker.input.flush().unwrap();
            let mut status = [0];
            worker.output.read_exact(&mut status).unwrap();
            let reply = read_trailers(&mut worker, status[0]);
            assert!(reply.notices.is_empty(), "the editor is still opening");
            // No control packets while playback runs. The open notice must
            // travel with an audio slot once the real X11 view is mapped.
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                let (_, notices) = process(&mut worker, false, false);
                assert!(!notices.contains(&notice::EDITOR_FAILED));
                if notices.contains(&notice::EDITOR_OPEN) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "SHM playback lost the editor open notice"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

fn read_sized(output: &mut ChildStdout) -> Vec<u8> {
    let mut length = [0_u8; 4];
    output.read_exact(&mut length).unwrap();
    let mut payload = vec![0_u8; u32::from_le_bytes(length) as usize];
    output.read_exact(&mut payload).unwrap();
    payload
}

#[derive(Default)]
struct Reply {
    left: Vec<f32>,
    state: Option<Vec<u8>>,
    report: Vec<PluginParamValue>,
    notices: Vec<u8>,
}

fn block(worker: &mut Worker, opcode: u8, events: &[LiveParamEvent], instrument: bool) -> Reply {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&PluginTransport::default().encode());
    packet.extend_from_slice(&[0_u8; AUDIO_BYTES]);
    if instrument {
        packet.extend_from_slice(&[0_u8; daw_engine::live_plugin::LIVE_MIDI_PACKET_BYTES]);
    }
    if opcode & OPCODE_PARAMS != 0 {
        let mut params = [0_u8; daw_engine::plugin_params::LIVE_PARAM_PACKET_BYTES];
        let size = encode_param_events(events, &mut params);
        packet.extend_from_slice(&params[..size]);
    }
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();
    let mut status = [0_u8; 1];
    worker.output.read_exact(&mut status).unwrap();
    let mut audio = [0_u8; AUDIO_BYTES];
    worker.output.read_exact(&mut audio).unwrap();
    let left = (0..BLOCK)
        .map(|i| f32::from_le_bytes(audio[i * 8..i * 8 + 4].try_into().unwrap()))
        .collect();
    Reply {
        left,
        ..read_trailers(worker, status[0])
    }
}

fn read_trailers(worker: &mut Worker, status: u8) -> Reply {
    assert_eq!(status & 2, 0, "worker refused state capture");
    Reply {
        state: (status & 1 != 0).then(|| read_sized(&mut worker.output)),
        report: if status & STATUS_PARAMS != 0 {
            decode_param_report(&read_sized(&mut worker.output)).unwrap()
        } else {
            Vec::new()
        },
        notices: if status & STATUS_NOTICES != 0 {
            read_notices(&mut worker.output)
                .unwrap()
                .into_iter()
                .map(|value| value.kind)
                .collect()
        } else {
            Vec::new()
        },
        ..Reply::default()
    }
}

fn wait_for_control_reply(
    worker: &mut Worker,
    mut reply: Reply,
    complete: impl Fn(&Reply) -> bool,
) -> Reply {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !complete(&reply) {
        assert!(
            Instant::now() < deadline,
            "worker did not return the control result"
        );
        worker.input.write_all(&[OPCODE_CONTROL]).unwrap();
        worker.input.flush().unwrap();
        let mut status = [0];
        worker.output.read_exact(&mut status).unwrap();
        assert_ne!(status[0] & STATUS_CONTROL, 0);
        let next = read_trailers(worker, status[0]);
        reply.report.extend(next.report);
        reply.state = reply.state.or(next.state);
        std::thread::sleep(Duration::from_millis(1));
    }
    reply
}

/// A worker whose plug-in has the fixture's window without a display, on either
/// transport, driven as the app drives it.
struct Windowed {
    folder: PathBuf,
    worker: Worker,
    ring: Option<HostShm>,
    sequence: u64,
    /// What the worker has told Rusty so far.
    report: Vec<PluginParamValue>,
    notices: Vec<u8>,
}

impl Drop for Windowed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.folder.parent().unwrap());
    }
}

impl Windowed {
    fn start(shared: bool, name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!(
            "rusty-clap-window-{}-{name}-{shared}",
            std::process::id()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let ring = shared.then(|| HostShm::create(48_000).unwrap().0);
        let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
        command
            .arg(if shared {
                "stream-clap-shm-effect"
            } else {
                "stream-clap-effect"
            })
            .arg(fixture_clap())
            .arg(rusty_test_clap::PLUGIN_ID)
            .arg("48000")
            .env("RUSTY_TEST_CLAP_WINDOW", &folder);
        if let Some(ring) = &ring {
            ring.configure_child(&mut command).unwrap();
        }
        let worker = start(command).0;
        Self {
            // The plug-in made its window's folder when it was created.
            folder: folder.join(worker.child.id().to_string()),
            worker,
            ring,
            sequence: 0,
            report: Vec::new(),
            notices: Vec::new(),
        }
    }

    fn told(&mut self, reply: Reply) -> Option<Vec<u8>> {
        self.report.extend(reply.report);
        self.notices.extend(reply.notices);
        reply.state
    }

    /// One block of the playing stream. Returns the state, when this reply
    /// holds it.
    fn play(&mut self) -> Option<Vec<u8>> {
        let transport = PluginTransport {
            flags: daw_engine::live_plugin::transport_flags::PLAYING,
            ..PluginTransport::default()
        };
        let Some(ring) = self.ring.as_mut() else {
            let mut packet = vec![0];
            packet.extend_from_slice(&transport.encode());
            packet.extend_from_slice(&[0_u8; AUDIO_BYTES]);
            self.worker.input.write_all(&packet).unwrap();
            self.worker.input.flush().unwrap();
            let mut reply = [0_u8; 1 + AUDIO_BYTES];
            self.worker.output.read_exact(&mut reply).unwrap();
            let reply = read_trailers(&mut self.worker, reply[0]);
            return self.told(reply);
        };
        let mut audio = LiveAudioBlock::new(self.sequence);
        self.sequence += 1;
        audio.transport = transport;
        let sequence = ring.publish(&audio, 0).unwrap();
        ring.wait_done(sequence, Instant::now() + Duration::from_secs(2))
            .unwrap();
        let flags = ring.output_flags(sequence);
        if flags & FLAG_PARAMS_REPORT != 0 {
            let report = decode_param_report(&read_sized(&mut self.worker.output));
            self.report.extend(report.unwrap());
        }
        let state = (flags & FLAG_STATE_REPLY != 0).then(|| {
            let mut marker = [0];
            self.worker.output.read_exact(&mut marker).unwrap();
            assert_eq!(marker, [STATE_SAVED_MARKER]);
            read_sized(&mut self.worker.output)
        });
        if flags & FLAG_EDITOR_NOTICES != 0 {
            let notices = read_notices(&mut self.worker.output).unwrap();
            self.notices
                .extend(notices.iter().map(|notice| notice.kind));
        }
        state
    }

    /// Stop parks the stream: from here on the worker gets control packets
    /// only. No stream leaves a gap this long between two of its blocks.
    fn park(&self) {
        std::thread::sleep(Duration::from_millis(400));
    }

    /// One control packet. Returns the state, when this reply holds it.
    fn control(&mut self, opcode: u8) -> Option<Vec<u8>> {
        self.worker
            .input
            .write_all(&[OPCODE_CONTROL | opcode])
            .unwrap();
        self.worker.input.flush().unwrap();
        let mut status = [0];
        self.worker.output.read_exact(&mut status).unwrap();
        assert_ne!(status[0] & STATUS_CONTROL, 0);
        let reply = read_trailers(&mut self.worker, status[0]);
        self.told(reply)
    }

    /// Ask the plug-in what it sounds like, as a save does: one request, then
    /// a packet every 5 ms. Returns Level.
    fn saved_level(&mut self) -> f64 {
        let mut state = self.control(1);
        let deadline = Instant::now() + Duration::from_secs(2);
        while state.is_none() {
            assert!(Instant::now() < deadline, "the plug-in never answered");
            std::thread::sleep(Duration::from_millis(5));
            state = self.control(0);
        }
        level_of(state.unwrap())
    }

    /// The same while the stream plays: a block after every packet.
    fn saved_level_playing(&mut self) -> f64 {
        let mut state = self.control(1);
        let deadline = Instant::now() + Duration::from_secs(2);
        while state.is_none() {
            assert!(Instant::now() < deadline, "the plug-in never answered");
            state = self.play().or_else(|| self.control(0));
        }
        level_of(state.unwrap())
    }

    /// Leave `name` for the window and wait until it has taken it.
    fn order(&self, name: &str, text: &str) {
        let part = self.folder.join(format!("{name}.part"));
        std::fs::write(&part, text).unwrap();
        std::fs::rename(part, self.folder.join(name)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.folder.join(name).exists() {
            assert!(Instant::now() < deadline, "the window never took {name}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Move the mouse in the window. Returns once the plug-in has asked for
    /// the block it needs to take the value.
    fn turn(&self, steps: &str) {
        self.order("turn", steps);
    }

    /// How many blocks the plug-in has run, and how many of them playing.
    fn blocks(&self) -> (u64, u64) {
        self.order("count", "");
        let text = std::fs::read_to_string(self.folder.join("blocks")).unwrap();
        let mut counts = text.split(' ').map(|count| count.parse().unwrap());
        (counts.next().unwrap(), counts.next().unwrap())
    }
}

/// Level in a state of the fixture.
fn level_of(state: Vec<u8>) -> f64 {
    f64::from_le_bytes(state[..8].try_into().unwrap())
}

/// Nothing but the plug-in's window moves a knob while the stream is parked.
#[test]
fn a_parked_plugin_that_moves_one_knob_without_a_gesture_was_touched() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "flick");
        stream.play();
        // While the stream plays, a value alone can be automation.
        stream.turn("0.2 click");
        stream.play();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stream.report.iter().any(|value| value.id == 7) {
            assert!(Instant::now() < deadline, "Level was never reported");
            stream.control(0);
        }
        assert!(!stream.notices.contains(&notice::PARAM_TOUCHED));
        stream.park();
        stream.turn("0.8 click");
        assert_eq!(stream.saved_level(), 0.8, "shared memory: {shared}");
        // The touch comes with the value.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stream.notices.contains(&notice::PARAM_TOUCHED) {
            assert!(Instant::now() < deadline, "no touch, shared: {shared}");
            stream.control(0);
        }
    }
}

/// The value of a block is reported an exchange later. A plug-in that always
/// asks has run its next block by then.
#[test]
fn a_plugin_that_asks_for_ever_still_tells_of_a_knob_without_a_gesture() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "asks-flick");
        std::fs::write(stream.folder.join("asks"), "").unwrap();
        stream.play();
        stream.park();
        stream.turn("0.8 click");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stream.notices.contains(&notice::PARAM_TOUCHED) {
            assert!(Instant::now() < deadline, "no touch, shared: {shared}");
            stream.control(0);
            // As often as Rusty looks at an open window.
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// He stops, turns a knob in the plug-in's window and saves, all at once.
#[test]
fn a_save_right_after_stop_waits_for_the_block_the_plugin_is_owed() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "at-once");
        let before = Instant::now();
        stream.play();
        stream.turn("0.2 0.8 end");
        assert_eq!(stream.saved_level(), 0.8, "shared memory: {shared}");
        // The worker cannot know that the stream has stopped before no block
        // of it came for 250 ms, and a silent one before that could be heard.
        assert!(before.elapsed() >= Duration::from_millis(250));
        assert_eq!(stream.blocks(), (2, 1), "shared memory: {shared}");
    }
}

#[test]
fn a_save_while_playing_takes_the_value_from_the_next_block_of_the_stream() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "playing");
        stream.play();
        stream.turn("0.2 0.8 end");
        assert_eq!(stream.saved_level_playing(), 0.8, "shared memory: {shared}");
        let (blocks, playing) = stream.blocks();
        assert_eq!(blocks, playing, "a silent block between playing ones");
    }
}

#[test]
fn a_parked_plugin_saves_what_its_window_set_last() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "saves");
        stream.play();
        stream.park();
        // The save comes right after the mouse button, and the plug-in takes
        // a value from its window only in a block.
        stream.turn("0.2 0.5 0.8 end");
        assert_eq!(stream.saved_level(), 0.8, "shared memory: {shared}");
        // It got one block for that, with the transport stopped, and the
        // block told Rusty what the window had moved.
        assert_eq!(stream.blocks(), (2, 1), "shared memory: {shared}");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stream.report.iter().any(|value| value.id == 7) {
            assert!(Instant::now() < deadline, "Level was never reported");
            stream.control(0);
        }
        let level = stream.report.iter().find(|value| value.id == 7).unwrap();
        assert!((level.value - 0.9).abs() < 1e-9, "plain 0.8 in -1..1");
        assert!(stream.notices.contains(&notice::PARAM_TOUCHED));
    }
}

#[test]
fn a_parked_plugin_that_asks_for_nothing_runs_no_block() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "quiet");
        stream.play();
        stream.park();
        for _ in 0..3 {
            assert_eq!(stream.saved_level(), 0.0);
            stream.control(OPCODE_REFRESH);
        }
        assert_eq!(stream.blocks(), (1, 1), "shared memory: {shared}");
    }
}

#[test]
fn a_plugin_that_asks_for_ever_gets_a_block_per_save_and_ten_a_second() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "asks");
        std::fs::write(stream.folder.join("asks"), "").unwrap();
        // While the stream plays, its own blocks are all the plug-in gets:
        // a block of silence between two of them would be heard.
        for _ in 0..20 {
            stream.play();
            assert_eq!(stream.saved_level_playing(), 0.0);
        }
        let (played, playing) = stream.blocks();
        assert_eq!(played, playing, "a silent block between playing ones");
        stream.park();
        // Parked: each save gives it a block at once.
        let started = Instant::now();
        for saves in 1..=2 {
            stream.saved_level();
            // The window has asked again by the time it answers.
            assert_eq!(stream.blocks().0, played + saves, "shared: {shared}");
        }
        // Otherwise ten a second at most, while a save polls every 5 ms.
        while started.elapsed() < Duration::from_secs(1) {
            stream.control(0);
            std::thread::sleep(Duration::from_millis(5));
        }
        let (blocks, still_playing) = stream.blocks();
        let more = blocks - played - 2;
        assert!((3..=10).contains(&more), "{more} more blocks in a second");
        assert_eq!(still_playing, playing, "a parked block was playing");
    }
}

#[test]
fn a_request_from_before_stop_runs_no_block_afterwards() {
    for shared in [false, true] {
        let mut stream = Windowed::start(shared, "left");
        std::fs::write(stream.folder.join("asks"), "").unwrap();
        stream.play();
        // The window has asked by the time it answers.
        stream.blocks();
        std::fs::remove_file(stream.folder.join("asks")).unwrap();
        stream.blocks();
        stream.play();
        stream.park();
        assert_eq!(stream.saved_level(), 0.0);
        stream.control(OPCODE_REFRESH);
        assert_eq!(stream.blocks(), (2, 2), "shared memory: {shared}");
    }
}

#[test]
fn worker_lists_params_applies_sample_stamped_values_and_reports_plugin_changes() {
    for (mode, instrument) in [
        ("stream-clap-effect", false),
        ("stream-clap-instrument", true),
    ] {
        let (mut worker, list) = spawn(mode, None);
        let ids: Vec<u32> = list.iter().map(|(id, _, _)| *id).collect();
        assert_eq!(ids, [7, 8, 20, 21]);
        let (_, level, level_flags) = &list[0];
        assert_eq!(level.value, 0.5, "plain 0 in -1..1 is normalized 0.5");
        assert_eq!(level.text, "0.00 V", "text comes from the plug-in");
        assert!(level_flags & flags::AUTOMATABLE != 0);
        assert!(list[2].2 & flags::HIDDEN != 0);
        assert!(list[3].2 & flags::STEPPED != 0);
        assert!(list[3].2 & flags::AUTOMATABLE == 0);

        // Level to plain 0.5 at sample 50 of the block.
        let reply = block(
            &mut worker,
            OPCODE_PARAMS,
            &[LiveParamEvent {
                offset: 50,
                id: 7,
                value: 0.75,
            }],
            instrument,
        );
        assert!(reply.left[..50].iter().all(|s| *s == 0.0), "{mode}");
        assert!(reply.left[50..].iter().all(|s| *s == 0.5), "{mode}");
        let reply = wait_for_control_reply(&mut worker, reply, |reply| {
            [7, 8]
                .into_iter()
                .all(|id| reply.report.iter().any(|value| value.id == id))
        });
        let level = reply.report.iter().find(|v| v.id == 7).unwrap();
        assert_eq!((level.value, level.text.as_str()), (0.75, "0.50 V"));
        // Follower moved inside the plug-in (output event): Rusty hears of it.
        let follower = reply.report.iter().find(|v| v.id == 8).unwrap();
        assert_eq!((follower.value, follower.text.as_str()), (0.25, "-0.50 F"));

        // Nothing moved: a refresh reports nothing; unknown ids are ignored.
        let reply = block(
            &mut worker,
            OPCODE_REFRESH | OPCODE_PARAMS,
            &[LiveParamEvent {
                offset: 0,
                id: 999,
                value: 1.0,
            }],
            instrument,
        );
        assert!(reply.report.is_empty());
        assert!(reply.left.iter().all(|s| *s == 0.5));

        // Stepped Mode snaps; the plug-in's text names the step.
        let reply = block(
            &mut worker,
            OPCODE_PARAMS,
            &[LiveParamEvent {
                offset: 0,
                id: 21,
                value: 0.7,
            }],
            instrument,
        );
        let reply = wait_for_control_reply(&mut worker, reply, |reply| {
            reply.report.iter().any(|value| value.id == 21)
        });
        let mode_value = reply.report.iter().find(|v| v.id == 21).unwrap();
        assert_eq!(mode_value.text, "Mode 2");
    }
}

#[test]
fn values_set_live_survive_the_native_state_blob() {
    let (mut worker, _) = spawn("stream-clap-effect", None);
    block(
        &mut worker,
        OPCODE_PARAMS,
        &[LiveParamEvent {
            offset: 0,
            id: 7,
            value: 0.25,
        }],
        false,
    );
    let reply = block(&mut worker, 1, &[], false);
    let state = wait_for_control_reply(&mut worker, reply, |reply| reply.state.is_some())
        .state
        .expect("state saved");
    drop(worker);
    let dir = std::env::temp_dir().join(format!("rusty-param-state-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.bin");
    std::fs::write(&path, &state).unwrap();
    let (mut worker, list) = spawn("stream-clap-effect", Some(&path));
    let _ = std::fs::remove_dir_all(&dir);
    let level = &list[0].1;
    assert_eq!((level.value, level.text.as_str()), (0.25, "-0.50 V"));
    assert!(
        block(&mut worker, 0, &[], false)
            .left
            .iter()
            .all(|s| *s == -0.5)
    );
}

#[test]
fn transport_and_host_notifications_cross_both_clap_paths() {
    use daw_engine::live_plugin::{PluginTiming, transport_flags::*};
    use daw_engine::plugin_params::{SHM_PARAM_LIST, STATUS_PARAM_LIST};
    for mode in ["stream-clap-effect", "stream-clap-shm-effect"] {
        let mut ring = mode
            .contains("shm")
            .then(|| HostShm::create(48_000).unwrap().0);
        let (mut worker, _) = spawn_transport(mode, None, ring.as_ref(), None, true);
        let mut announced = false;
        let mut dirty = false;
        let mut touched = false;
        let mut observe = |worker: &mut Worker, has_list, has_notices| {
            if has_list {
                let list = decode_param_list(&read_sized(&mut worker.output)).unwrap();
                assert!(
                    list.iter()
                        .any(|(info, _)| info.id == rusty_test_clap::LEVEL)
                );
                announced = true;
            }
            if has_notices {
                for notice in read_notices(&mut worker.output).unwrap() {
                    dirty |= notice.kind == notice::STATE_DIRTY;
                    touched |= notice.kind == notice::PARAM_TOUCHED
                        && notice.value == rusty_test_clap::LEVEL;
                }
            }
        };
        // With no audio submitted, request_flush must still deliver gestures.
        for _ in 0..10 {
            worker.input.write_all(&[OPCODE_CONTROL]).unwrap();
            worker.input.flush().unwrap();
            let mut status = [0];
            worker.output.read_exact(&mut status).unwrap();
            observe(
                &mut worker,
                status[0] & STATUS_PARAM_LIST != 0,
                status[0] & STATUS_NOTICES != 0,
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            announced && dirty && touched,
            "{mode}: {announced} {dirty} {touched}"
        );
        for (sequence, (flags, frame, beats, tempo, num, den, bar)) in [
            (PLAYING, 0, 0.0, 120.0, 4, 4, 0.0),
            (
                PLAYING | RECORDING | LOOP_ACTIVE,
                48_000,
                6.0,
                90.0,
                7,
                8,
                3.5,
            ),
            (PLAYING | LOOP_ACTIVE, 16_000, 2.0, 90.0, 7, 8, 0.0),
            (0, 0, 0.0, 120.0, 4, 4, 0.0),
        ]
        .into_iter()
        .enumerate()
        {
            let looping = flags & LOOP_ACTIVE != 0;
            let (start, end) = if looping { (2.0, 8.0) } else { (0.0, 0.0) };
            let seconds = frame as f64 / 48_000.0;
            let transport = PluginTransport {
                flags,
                project_frame: frame,
                song_pos_beats: beats,
                song_pos_seconds: seconds,
                tempo,
                time_signature_numerator: num,
                time_signature_denominator: den,
                bar_start_beats: bar,
                loop_start_beats: start,
                loop_end_beats: end,
                ..PluginTransport::default()
            };
            let (pcm, has_timing) = if let Some(ring) = ring.as_mut() {
                let mut packet = LiveAudioBlock::new(sequence as u64);
                packet.transport = transport;
                let seq = ring.publish(&packet, 0).unwrap();
                let pcm = ring
                    .wait_done(seq, Instant::now() + Duration::from_secs(2))
                    .unwrap();
                let flags = ring.output_flags(seq);
                assert_eq!(
                    flags & (SHM_PARAM_LIST | FLAG_EDITOR_NOTICES | FLAG_PARAMS_REPORT),
                    0
                );
                (
                    pcm.frames
                        .iter()
                        .map(|frame| frame.left)
                        .collect::<Vec<_>>(),
                    flags & PluginTiming::SHM_FLAG != 0,
                )
            } else {
                let mut packet = vec![0];
                packet.extend_from_slice(&transport.encode());
                packet.extend_from_slice(&[0; AUDIO_BYTES]);
                worker.input.write_all(&packet).unwrap();
                worker.input.flush().unwrap();
                let mut status = [0];
                let mut pcm = [0; AUDIO_BYTES];
                worker.output.read_exact(&mut status).unwrap();
                worker.output.read_exact(&mut pcm).unwrap();
                assert_eq!(status[0] & !PluginTiming::STATUS, 0);
                (
                    pcm.chunks_exact(8)
                        .map(|p| f32::from_le_bytes(p[..4].try_into().unwrap()))
                        .collect(),
                    status[0] & PluginTiming::STATUS != 0,
                )
            };
            assert_eq!(has_timing, sequence == 0);
            if has_timing {
                let mut timing = [0; 8];
                worker.output.read_exact(&mut timing).unwrap();
                assert_eq!(PluginTiming::decode(timing).tail, 256);
            }
            let expected = [
                tempo / 100.0,
                beats / 16.0,
                seconds,
                bar / 16.0,
                start / 16.0,
                end / 16.0,
                f64::from(num) / 16.0,
                f64::from(den) / 16.0,
                f64::from(flags & PLAYING != 0),
                f64::from(flags & RECORDING != 0),
                f64::from(looping),
            ];
            for (actual, expected) in pcm.iter().zip(expected) {
                assert!(
                    (f64::from(*actual) - expected).abs() < 1e-6,
                    "{mode}: {actual} != {expected}"
                );
            }
        }
    }
}

#[test]
fn rejected_processor_start_never_announces_readiness() {
    let output = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"))
        .arg("stream-clap-effect")
        .arg(fixture_clap())
        .arg(rusty_test_clap::PLUGIN_ID)
        .arg("48000")
        .env("RUSTY_TEST_CLAP_REJECT_START", "1")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "worker announced readiness");
}

fn mpe_setup_burst_with_notes() -> Vec<LiveMidiEvent> {
    let setup = [(101, 0), (100, 0), (6, 48), (38, 0), (101, 127), (100, 127)];
    let mut events = Vec::new();
    for channel in 0..16u8 {
        for (controller, value) in setup {
            events.push(LiveMidiEvent {
                offset: 0,
                note: controller,
                velocity: value,
                channel,
                kind: 6,
            });
        }
    }
    events.push(LiveMidiEvent {
        offset: 40,
        note: 60,
        velocity: 101,
        channel: 1,
        kind: 1,
    });
    events.push(LiveMidiEvent {
        offset: 40,
        note: 60,
        velocity: 102,
        channel: 2,
        kind: 1,
    });
    assert_eq!(events.len(), 98);
    events
}

fn encode_midi_packet(events: &[LiveMidiEvent]) -> [u8; LIVE_MIDI_PACKET_BYTES] {
    let mut packet = [0_u8; LIVE_MIDI_PACKET_BYTES];
    packet[..2].copy_from_slice(&(events.len() as u16).to_le_bytes());
    for (index, event) in events.iter().enumerate() {
        let at = 2 + index * 4;
        packet[at..at + 4].copy_from_slice(&event.to_wire());
    }
    packet
}

#[test]
fn full_mpe_burst_and_note_survive_both_clap_transports() {
    let events = mpe_setup_burst_with_notes();
    let midi = encode_midi_packet(&events);
    // Pipe transport.
    let (mut worker, _) = spawn("stream-clap-instrument", None);
    let mut packet = vec![OPCODE_PARAMS];
    packet.extend_from_slice(&PluginTransport::default().encode());
    packet.extend_from_slice(&[0_u8; AUDIO_BYTES]);
    packet.extend_from_slice(&midi);
    let param = LiveParamEvent {
        offset: 0,
        id: 7,
        value: 0.75,
    };
    let mut param_bytes = vec![0_u8; daw_engine::plugin_params::LIVE_PARAM_PACKET_BYTES];
    let used = encode_param_events(&[param], &mut param_bytes);
    packet.extend_from_slice(&param_bytes[..used]);
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();
    let mut status = [0_u8; 1];
    let mut audio = [0_u8; AUDIO_BYTES];
    worker.output.read_exact(&mut status).unwrap();
    worker.output.read_exact(&mut audio).unwrap();
    assert_eq!(status[0] & 2, 0, "pipe worker refused the full MPE burst");
    for (index, frame) in audio.chunks_exact(8).enumerate() {
        let left = f32::from_le_bytes(frame[..4].try_into().unwrap());
        assert!((left - 0.5).abs() < 1e-6, "pipe frame {index}: {left}");
    }

    // Shared-memory transport.
    let (mut ring, _) = HostShm::create(48_000).unwrap();
    let (_worker, _) =
        spawn_transport("stream-clap-shm-instrument", None, Some(&ring), None, false);
    let mut block = LiveAudioBlock::new(0);
    for (index, event) in events.iter().enumerate() {
        block.midi[index] = *event;
    }
    block.midi_count = events.len() as u16;
    block.params[0] = param;
    block.param_count = 1;
    let sequence = ring.publish(&block, 0).unwrap();
    let output = ring
        .wait_done(sequence, Instant::now() + Duration::from_secs(2))
        .expect("shared worker answered the full MPE burst");
    assert!(
        output
            .frames
            .iter()
            .all(|frame| (frame.left - 0.5).abs() < 1e-6),
        "shared worker refused or mangled the full MPE burst"
    );
}

#[test]
fn malformed_trailing_midi_event_rejects_the_whole_shared_block() {
    let (mut ring, _) = HostShm::create(48_000).unwrap();
    let (_worker, _) =
        spawn_transport("stream-clap-shm-instrument", None, Some(&ring), None, false);
    let events = mpe_setup_burst_with_notes();
    let mut broken = LiveAudioBlock::new(0);
    for (index, event) in events.iter().enumerate() {
        broken.midi[index] = *event;
    }
    broken.midi[events.len() - 1].note = 200;
    broken.midi_count = events.len() as u16;
    let sequence = ring.publish(&broken, 0).unwrap();
    assert!(
        ring.wait_done(sequence, Instant::now() + Duration::from_millis(150))
            .is_none(),
        "a block with a malformed trailing event must not be processed"
    );
    let mut valid = LiveAudioBlock::new(1);
    valid.params[0] = LiveParamEvent {
        offset: 0,
        id: 7,
        value: 0.75,
    };
    valid.param_count = 1;
    let sequence = ring.publish(&valid, 0).unwrap();
    let output = ring
        .wait_done(sequence, Instant::now() + Duration::from_secs(2))
        .expect("the next valid block still flows");
    assert!(
        output
            .frames
            .iter()
            .all(|frame| (frame.left - 0.5).abs() < 1e-6)
    );
}

fn raw_midi_block_pipe(
    worker: &mut Worker,
    events: &[LiveMidiEvent],
    params: &[LiveParamEvent],
) -> Reply {
    let opcode = if params.is_empty() { 0 } else { OPCODE_PARAMS };
    let mut packet = vec![opcode];
    packet.extend_from_slice(&PluginTransport::default().encode());
    packet.extend_from_slice(&[0_u8; AUDIO_BYTES]);
    packet.extend_from_slice(&encode_midi_packet(events));
    if !params.is_empty() {
        let mut param_bytes = vec![0_u8; daw_engine::plugin_params::LIVE_PARAM_PACKET_BYTES];
        let used = encode_param_events(params, &mut param_bytes);
        packet.extend_from_slice(&param_bytes[..used]);
    }
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();
    let mut status = [0_u8; 1];
    worker.output.read_exact(&mut status).unwrap();
    let mut audio = [0_u8; AUDIO_BYTES];
    worker.output.read_exact(&mut audio).unwrap();
    let left = (0..BLOCK)
        .map(|i| f32::from_le_bytes(audio[i * 8..i * 8 + 4].try_into().unwrap()))
        .collect();
    Reply {
        left,
        ..read_trailers(worker, status[0])
    }
}

fn decode_raw_midi_state(state: &[u8]) -> Vec<RawMidiRecord> {
    assert!(state.len() >= 28, "short raw MIDI state: {}", state.len());
    let count = u32::from_le_bytes(state[24..28].try_into().unwrap()) as usize;
    assert_eq!(
        state.len(),
        28 + count * 12,
        "raw MIDI state length does not match its event count"
    );
    state[28..]
        .chunks_exact(12)
        .map(|chunk| {
            let time = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let port = u16::from_le_bytes(chunk[4..6].try_into().unwrap());
            let data = [chunk[6], chunk[7], chunk[8]];
            assert_eq!(&chunk[9..12], &[0, 0, 0]);
            (time, port, data)
        })
        .collect()
}

fn expected_raw_midi(events: &[LiveMidiEvent]) -> Vec<RawMidiRecord> {
    let mut out = Vec::new();
    for event in events {
        let time = u32::from(event.offset);
        let channel = event.channel & 0x0f;
        match event.kind {
            0 => out.push((time, 0, [0x80 | channel, event.note, 0])),
            1 => out.push((time, 0, [0x90 | channel, event.note, event.velocity])),
            2 => {
                for target in 0..16u8 {
                    for controller in [64u8, 123, 120] {
                        out.push((time, 0, [0xb0 | target, controller, 0]));
                    }
                }
            }
            3 => out.push((time, 0, [0xb0 | channel, 64, event.velocity])),
            4 => out.push((time, 0, [0xe0 | channel, event.note, event.velocity])),
            5 => out.push((time, 0, [0xb0 | channel, 123, 0])),
            6 => out.push((time, 0, [0xb0 | channel, event.note, event.velocity])),
            7 => out.push((time, 0, [0xd0 | channel, event.velocity, 0])),
            8 => out.push((time, 0, [0xa0 | channel, event.note, event.velocity])),
            other => panic!("unexpected event kind {other}"),
        }
    }
    out
}

fn clap_rpn_note_panic_events() -> Vec<LiveMidiEvent> {
    let setup = [(101, 0), (100, 0), (6, 48), (38, 0), (101, 127), (100, 127)];
    let mut events = Vec::new();
    for channel in 0..16u8 {
        for (controller, value) in setup {
            events.push(LiveMidiEvent {
                offset: 0,
                note: controller,
                velocity: value,
                channel,
                kind: 6,
            });
        }
    }
    events.push(LiveMidiEvent {
        offset: 17,
        note: 60,
        velocity: 101,
        channel: 1,
        kind: 1,
    });
    events.push(LiveMidiEvent {
        offset: 29,
        note: 60,
        velocity: 102,
        channel: 2,
        kind: 1,
    });
    events.push(LiveMidiEvent {
        offset: 63,
        note: 0,
        velocity: 0,
        channel: 0,
        kind: 2,
    });
    events.push(LiveMidiEvent {
        offset: 99,
        note: 64,
        velocity: 77,
        channel: 3,
        kind: 1,
    });
    events
}

fn clap_maximum_panic_events() -> Vec<LiveMidiEvent> {
    let mut events = Vec::with_capacity(255);
    for _ in 0..254 {
        events.push(LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        });
    }
    events.push(LiveMidiEvent {
        offset: 117,
        note: 72,
        velocity: 90,
        channel: 5,
        kind: 1,
    });
    events
}

type RawMidiRecord = (u32, u16, [u8; 3]);
type RawMidiReceipt = (Vec<f32>, Vec<RawMidiRecord>);

fn raw_midi_receipt(
    shared: bool,
    events: &[LiveMidiEvent],
    params: &[LiveParamEvent],
) -> RawMidiReceipt {
    if !shared {
        let (mut worker, _) = spawn_raw_midi("stream-clap-instrument", None);
        let reply = raw_midi_block_pipe(&mut worker, events, params);
        let state_reply = block(&mut worker, 1, &[], true);
        let state_reply =
            wait_for_control_reply(&mut worker, state_reply, |reply| reply.state.is_some());
        let state = state_reply.state.expect("state reply with MIDI log");
        return (reply.left, decode_raw_midi_state(&state));
    }
    let (mut ring, _) = HostShm::create(48_000).unwrap();
    let (mut worker, _) = spawn_raw_midi("stream-clap-shm-instrument", Some(&ring));
    let mut audio = LiveAudioBlock::new(0);
    for (index, event) in events.iter().enumerate() {
        audio.midi[index] = *event;
    }
    audio.midi_count = events.len() as u16;
    for (index, param) in params.iter().enumerate() {
        audio.params[index] = *param;
    }
    audio.param_count = params.len() as u8;
    let sequence = ring.publish(&audio, FLAG_WANT_STATE).unwrap();
    let output = ring
        .wait_done(sequence, Instant::now() + Duration::from_secs(2))
        .expect("shared raw MIDI worker answered");
    let left = output.frames.iter().map(|frame| frame.left).collect();
    let flags = ring.output_flags(sequence);
    let mut reply = Reply::default();
    if flags & FLAG_PARAMS_REPORT != 0 {
        reply.report = decode_param_report(&read_sized(&mut worker.output)).unwrap();
    }
    if flags & FLAG_STATE_REPLY != 0 {
        let mut marker = [0_u8; 1];
        worker.output.read_exact(&mut marker).unwrap();
        assert_eq!(marker, [STATE_SAVED_MARKER]);
        reply.state = Some(read_sized(&mut worker.output));
    }
    let reply = wait_for_control_reply(&mut worker, reply, |reply| reply.state.is_some());
    let state = reply.state.expect("shared state reply with MIDI log");
    (left, decode_raw_midi_state(&state))
}

#[test]
fn raw_midi_rpn_same_pitch_members_panic_and_offsets_survive_both_clap_transports() {
    let events = clap_rpn_note_panic_events();
    let param = LiveParamEvent {
        offset: 43,
        id: 7,
        value: 0.75,
    };
    for shared in [false, true] {
        let (left, actual) = raw_midi_receipt(shared, &events, &[param]);
        let expected = expected_raw_midi(&events);
        assert_eq!(
            actual, expected,
            "raw MIDI receipt/order mismatch (shared={shared})"
        );
        assert!(
            left[..43].iter().all(|sample| sample.abs() < 1e-6),
            "shared={shared}: {:?}",
            &left[..4]
        );
        assert!(
            left[43..].iter().all(|sample| (*sample - 0.5).abs() < 1e-6),
            "shared={shared}: {:?}",
            &left[43..47]
        );
    }
}

#[test]
fn maximum_panic_packet_reaches_the_trailing_raw_midi_note_in_both_clap_transports() {
    let events = clap_maximum_panic_events();
    assert_eq!(events.len(), 255);
    let expected = expected_raw_midi(&events);
    assert_eq!(expected.len(), 254 * 48 + 1);
    for shared in [false, true] {
        let (_left, actual) = raw_midi_receipt(shared, &events, &[]);
        assert_eq!(
            actual, expected,
            "maximum panic expansion mismatch (shared={shared})"
        );
        assert_eq!(
            actual.last().copied(),
            Some((117, 0, [0x95, 72, 90])),
            "trailing note lost or reordered (shared={shared})"
        );
    }
}

#[test]
fn pipe_worker_rejects_a_malformed_trailing_midi_event_without_replying() {
    let (mut worker, _) = spawn("stream-clap-instrument", None);
    let mut events = mpe_setup_burst_with_notes();
    events.last_mut().unwrap().note = 200;
    let mut packet = vec![0_u8];
    packet.extend_from_slice(&PluginTransport::default().encode());
    packet.extend_from_slice(&[0_u8; AUDIO_BYTES]);
    packet.extend_from_slice(&encode_midi_packet(&events));
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();
    let mut descriptor = libc::pollfd {
        fd: worker.output.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: polls our own child stdout descriptor.
    let ready = unsafe { libc::poll(&mut descriptor, 1, 2_000) };
    assert_eq!(ready, 1, "worker neither replied nor exited");
    let mut status = [0_u8; 1];
    let read = worker.output.read(&mut status);
    assert!(
        matches!(read, Ok(0) | Err(_)),
        "worker must not process a malformed packet: {read:?}"
    );
    assert!(!worker.child.wait().unwrap().success());
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct NoteLogRecord {
    time: u32,
    kind: u32,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    expression_id: i32,
    value: f64,
}

fn decode_note_state(state: &[u8]) -> Vec<NoteLogRecord> {
    assert!(state.len() >= 28, "short note-event state: {}", state.len());
    let count = u32::from_le_bytes(state[24..28].try_into().unwrap()) as usize;
    assert_eq!(
        state.len(),
        28 + count * 32,
        "note-event state length does not match its event count"
    );
    state[28..]
        .chunks_exact(32)
        .map(|chunk| {
            let record = NoteLogRecord {
                time: u32::from_le_bytes(chunk[0..4].try_into().unwrap()),
                kind: u32::from_le_bytes(chunk[4..8].try_into().unwrap()),
                note_id: i32::from_le_bytes(chunk[8..12].try_into().unwrap()),
                port_index: i16::from_le_bytes(chunk[12..14].try_into().unwrap()),
                channel: i16::from_le_bytes(chunk[14..16].try_into().unwrap()),
                key: i16::from_le_bytes(chunk[16..18].try_into().unwrap()),
                expression_id: i32::from_le_bytes(chunk[20..24].try_into().unwrap()),
                value: f64::from_le_bytes(chunk[24..32].try_into().unwrap()),
            };
            assert_eq!(&chunk[18..20], &[0, 0]);
            record
        })
        .collect()
}

fn note_dialect_receipt(
    shared: bool,
    events: &[LiveMidiEvent],
    params: &[LiveParamEvent],
) -> (Vec<f32>, Vec<NoteLogRecord>) {
    if !shared {
        let (mut worker, _) = spawn_note_dialect("stream-clap-instrument", None);
        let reply = raw_midi_block_pipe(&mut worker, events, params);
        let state_reply = block(&mut worker, 1, &[], true);
        let state_reply =
            wait_for_control_reply(&mut worker, state_reply, |reply| reply.state.is_some());
        let state = state_reply.state.expect("state reply with note-event log");
        return (reply.left, decode_note_state(&state));
    }
    let (mut ring, _) = HostShm::create(48_000).unwrap();
    let (mut worker, _) = spawn_note_dialect("stream-clap-shm-instrument", Some(&ring));
    let mut audio = LiveAudioBlock::new(0);
    for (index, event) in events.iter().enumerate() {
        audio.midi[index] = *event;
    }
    audio.midi_count = events.len() as u16;
    for (index, param) in params.iter().enumerate() {
        audio.params[index] = *param;
    }
    audio.param_count = params.len() as u8;
    let sequence = ring.publish(&audio, FLAG_WANT_STATE).unwrap();
    let output = ring
        .wait_done(sequence, Instant::now() + Duration::from_secs(2))
        .expect("shared note-dialect worker answered");
    let left = output.frames.iter().map(|frame| frame.left).collect();
    let flags = ring.output_flags(sequence);
    let mut reply = Reply::default();
    if flags & FLAG_PARAMS_REPORT != 0 {
        reply.report = decode_param_report(&read_sized(&mut worker.output)).unwrap();
    }
    if flags & FLAG_STATE_REPLY != 0 {
        let mut marker = [0_u8; 1];
        worker.output.read_exact(&mut marker).unwrap();
        assert_eq!(marker, [STATE_SAVED_MARKER]);
        reply.state = Some(read_sized(&mut worker.output));
    }
    let reply = wait_for_control_reply(&mut worker, reply, |reply| reply.state.is_some());
    let state = reply.state.expect("shared state reply with note-event log");
    (left, decode_note_state(&state))
}

const NOTE_ON: u32 = 0;
const NOTE_OFF: u32 = 1;
const NOTE_CHOKE: u32 = 2;
const NOTE_EXPRESSION: u32 = 4;
const EXPR_TUNING: i32 = 2;
const EXPR_BRIGHTNESS: i32 = 5;
const EXPR_PRESSURE: i32 = 6;
const HALF_UP_TUNING_RANGE_12: f64 = 4096.0 / 8191.0 * 12.0;

fn note_record(
    time: u32,
    kind: u32,
    note_id: i32,
    channel: i16,
    key: i16,
    expression_id: i32,
    value: f64,
) -> NoteLogRecord {
    NoteLogRecord {
        time,
        kind,
        note_id,
        port_index: 0,
        channel,
        key,
        expression_id,
        value,
    }
}

fn assert_note_records(actual: &[NoteLogRecord], expected: &[NoteLogRecord]) {
    assert_eq!(
        actual.len(),
        expected.len(),
        "note-event count mismatch\nactual: {actual:#?}\nexpected: {expected:#?}"
    );
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual.time, expected.time, "event {index} time");
        assert_eq!(actual.kind, expected.kind, "event {index} kind");
        assert_eq!(actual.note_id, expected.note_id, "event {index} note id");
        assert_eq!(actual.port_index, expected.port_index, "event {index} port");
        assert_eq!(actual.channel, expected.channel, "event {index} channel");
        assert_eq!(actual.key, expected.key, "event {index} key");
        assert_eq!(
            actual.expression_id, expected.expression_id,
            "event {index} expression id"
        );
        assert!(
            (actual.value - expected.value).abs() < 1e-9,
            "event {index} value: actual {} expected {}",
            actual.value,
            expected.value
        );
    }
}

fn live_event(offset: u8, channel: u8, kind: u8, note: u8, velocity: u8) -> LiveMidiEvent {
    LiveMidiEvent {
        offset,
        channel,
        kind,
        note,
        velocity,
    }
}

#[test]
fn member_channel_pitch_pressure_and_cc74_reach_note_dialect_clap_fixture_on_both_transports() {
    let mut events = Vec::new();
    for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
        events.push(live_event(0, 1, 6, controller, value));
    }
    events.push(live_event(10, 1, 4, 0, 96)); // 12288 with range 12 = +6 semitones
    events.push(live_event(11, 1, 6, 74, 100));
    events.push(live_event(12, 1, 7, 0, 65));
    events.push(live_event(20, 2, 4, 0, 32)); // 4096 with default range 2 = -1 semitone
    events.push(live_event(21, 2, 6, 74, 30));
    events.push(live_event(22, 2, 7, 0, 20));
    // Master channel 0 stays legacy: channel-wide expression is ignored.
    events.push(live_event(30, 0, 4, 0, 96));
    events.push(live_event(31, 0, 6, 74, 100));
    events.push(live_event(32, 0, 7, 0, 65));
    events.push(live_event(35, 0, 1, 61, 80));
    events.push(live_event(40, 1, 1, 60, 100));
    events.push(live_event(50, 2, 1, 60, 90));
    events.push(live_event(60, 1, 8, 60, 70)); // poly pressure targets key 60 on channel 1
    events.push(live_event(70, 1, 0, 60, 0));
    events.push(live_event(80, 2, 0, 60, 0));

    let param = LiveParamEvent {
        offset: 45,
        id: 7,
        value: 0.75,
    };
    let expected = vec![
        note_record(
            10,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            11,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(12, NOTE_EXPRESSION, -1, 1, -1, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(20, NOTE_EXPRESSION, -1, 2, -1, EXPR_TUNING, -1.0),
        note_record(
            21,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_BRIGHTNESS,
            30.0 / 127.0,
        ),
        note_record(22, NOTE_EXPRESSION, -1, 2, -1, EXPR_PRESSURE, 20.0 / 127.0),
        note_record(35, NOTE_ON, 0, 0, 61, -1, 80.0 / 127.0),
        note_record(40, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(
            40,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            40,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(40, NOTE_EXPRESSION, 0, 1, 60, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(50, NOTE_ON, 0, 2, 60, -1, 90.0 / 127.0),
        note_record(50, NOTE_EXPRESSION, 0, 2, 60, EXPR_TUNING, -1.0),
        note_record(50, NOTE_EXPRESSION, 0, 2, 60, EXPR_BRIGHTNESS, 30.0 / 127.0),
        note_record(50, NOTE_EXPRESSION, 0, 2, 60, EXPR_PRESSURE, 20.0 / 127.0),
        note_record(60, NOTE_EXPRESSION, 0, 1, 60, EXPR_PRESSURE, 70.0 / 127.0),
        note_record(70, NOTE_OFF, 0, 1, 60, -1, 0.0),
        note_record(80, NOTE_OFF, 0, 2, 60, -1, 0.0),
    ];

    for shared in [false, true] {
        let (left, actual) = note_dialect_receipt(shared, &events, &[param]);
        assert_note_records(&actual, &expected);
        assert!(
            left[..45].iter().all(|sample| sample.abs() < 1e-6),
            "shared={shared}: {:?}",
            &left[..4]
        );
        assert!(
            left[45..].iter().all(|sample| (*sample - 0.5).abs() < 1e-6),
            "shared={shared}: {:?}",
            &left[45..49]
        );
    }
}

#[test]
fn note_dialect_explicit_rests_clear_retained_expression_for_next_owner_on_both_transports() {
    let mut events = Vec::new();
    let bend = 13_000_u16;
    events.push(live_event(0, 1, 4, (bend & 0x7F) as u8, (bend >> 7) as u8));
    events.push(live_event(1, 1, 7, 0, 80));
    events.push(live_event(2, 1, 6, 74, 110));
    events.push(live_event(10, 1, 1, 60, 90));
    events.push(live_event(20, 1, 0, 60, 0));
    // The router's complete neutral state before a reallocated channel's
    // next NoteOn must clear the previous owner's retained expression.
    events.push(live_event(30, 1, 4, 0, 64));
    events.push(live_event(31, 1, 7, 0, 0));
    events.push(live_event(32, 1, 6, 74, 64));
    events.push(live_event(40, 1, 1, 60, 100));
    events.push(live_event(50, 1, 0, 60, 0));
    for shared in [false, true] {
        let (_left, actual) = note_dialect_receipt(shared, &events, &[]);
        let next: Vec<_> = actual
            .iter()
            .filter(|record| record.kind == NOTE_EXPRESSION && record.time == 40)
            .map(|record| (record.expression_id, record.value))
            .collect();
        assert_eq!(next.len(), 3, "shared={shared}: {actual:#?}");
        assert_eq!(next[0].0, EXPR_TUNING);
        assert!(next[0].1.abs() < 1e-9, "shared={shared}: {:?}", next[0]);
        assert_eq!(next[1].0, EXPR_BRIGHTNESS);
        assert!(
            (next[1].1 - 64.0 / 127.0).abs() < 1e-9,
            "shared={shared}: {:?}",
            next[1]
        );
        assert_eq!(next[2].0, EXPR_PRESSURE);
        assert!(next[2].1.abs() < 1e-9, "shared={shared}: {:?}", next[2]);
    }
}

#[test]
fn note_dialect_clap_panic_channel_panic_and_cc121_isolate_member_state_on_both_transports() {
    let mut events = Vec::new();
    for channel in [1, 2] {
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            events.push(live_event(0, channel, 6, controller, value));
        }
    }
    let set_state = |events: &mut Vec<LiveMidiEvent>, channel: u8, time: u8| {
        events.push(live_event(time, channel, 4, 0, 96));
        events.push(live_event(time + 1, channel, 6, 74, 100));
        events.push(live_event(time + 2, channel, 7, 0, 65));
    };
    set_state(&mut events, 1, 1);
    set_state(&mut events, 2, 4);
    events.push(live_event(10, 1, 1, 60, 100));
    events.push(live_event(11, 2, 1, 60, 90));
    events.push(live_event(20, 1, 5, 0, 0)); // channel panic clears channel 1 only
    events.push(live_event(30, 1, 1, 60, 100));
    events.push(live_event(31, 2, 1, 60, 90));
    events.push(live_event(40, 2, 6, 121, 0)); // reset all controllers clears channel 2
    events.push(live_event(50, 2, 1, 60, 90));
    for channel in [1, 2] {
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            events.push(live_event(59, channel, 6, controller, value));
        }
    }
    set_state(&mut events, 1, 60);
    set_state(&mut events, 2, 63);
    events.push(live_event(70, 0, 2, 0, 0)); // global panic clears both
    events.push(live_event(80, 1, 1, 60, 100));
    events.push(live_event(81, 2, 1, 60, 90));

    let expected = vec![
        note_record(
            1,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            2,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(3, NOTE_EXPRESSION, -1, 1, -1, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(
            4,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            5,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(6, NOTE_EXPRESSION, -1, 2, -1, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(10, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(
            10,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            10,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(10, NOTE_EXPRESSION, 0, 1, 60, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(11, NOTE_ON, 0, 2, 60, -1, 90.0 / 127.0),
        note_record(
            11,
            NOTE_EXPRESSION,
            0,
            2,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            11,
            NOTE_EXPRESSION,
            0,
            2,
            60,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(11, NOTE_EXPRESSION, 0, 2, 60, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(20, NOTE_CHOKE, -1, 1, -1, -1, 0.0),
        note_record(30, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(31, NOTE_ON, 0, 2, 60, -1, 90.0 / 127.0),
        note_record(
            31,
            NOTE_EXPRESSION,
            0,
            2,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            31,
            NOTE_EXPRESSION,
            0,
            2,
            60,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(31, NOTE_EXPRESSION, 0, 2, 60, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(40, NOTE_EXPRESSION, -1, 2, -1, EXPR_TUNING, 0.0),
        note_record(
            40,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_BRIGHTNESS,
            64.0 / 127.0,
        ),
        note_record(40, NOTE_EXPRESSION, -1, 2, -1, EXPR_PRESSURE, 0.0),
        note_record(50, NOTE_ON, 0, 2, 60, -1, 90.0 / 127.0),
        note_record(
            60,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            61,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(62, NOTE_EXPRESSION, -1, 1, -1, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(
            63,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(
            64,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_BRIGHTNESS,
            100.0 / 127.0,
        ),
        note_record(65, NOTE_EXPRESSION, -1, 2, -1, EXPR_PRESSURE, 65.0 / 127.0),
        note_record(70, NOTE_CHOKE, -1, -1, -1, -1, 0.0),
        note_record(80, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(81, NOTE_ON, 0, 2, 60, -1, 90.0 / 127.0),
    ];

    for shared in [false, true] {
        let (_left, actual) = note_dialect_receipt(shared, &events, &[]);
        assert_note_records(&actual, &expected);
    }
}

#[test]
fn note_dialect_clap_panic_preserves_configured_bend_range_on_both_transports() {
    let mut events = Vec::new();
    for channel in [1, 2] {
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            events.push(live_event(0, channel, 6, controller, value));
        }
    }
    events.push(live_event(10, 0, 2, 0, 0)); // global panic
    events.push(live_event(20, 1, 4, 0, 96)); // half-up with range 12 = +6 semitones
    events.push(live_event(21, 1, 1, 60, 100));
    events.push(live_event(22, 1, 0, 60, 0));
    events.push(live_event(30, 2, 5, 0, 0)); // channel panic channel 2
    events.push(live_event(40, 2, 4, 0, 96));
    events.push(live_event(41, 2, 1, 60, 90));
    events.push(live_event(42, 2, 0, 60, 0));

    let expected = vec![
        note_record(10, NOTE_CHOKE, -1, -1, -1, -1, 0.0),
        note_record(
            20,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(21, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(
            21,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(22, NOTE_OFF, 0, 1, 60, -1, 0.0),
        note_record(30, NOTE_CHOKE, -1, 2, -1, -1, 0.0),
        note_record(
            40,
            NOTE_EXPRESSION,
            -1,
            2,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(41, NOTE_ON, 0, 2, 60, -1, 90.0 / 127.0),
        note_record(
            41,
            NOTE_EXPRESSION,
            0,
            2,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(42, NOTE_OFF, 0, 2, 60, -1, 0.0),
    ];
    for shared in [false, true] {
        let (_left, actual) = note_dialect_receipt(shared, &events, &[]);
        assert_note_records(&actual, &expected);
    }
}

#[test]
fn session_start_reset_and_clip_switch_keep_both_half_scale_bends_on_both_transports() {
    let mut events = Vec::new();
    // Graph reset on the initial Session Seek: panic, configured RPN setup,
    // then member rests emitted before the first bend.
    events.push(live_event(2, 0, 2, 0, 0));
    for (controller, value) in [(101, 0), (100, 0), (6, 12), (38, 0), (101, 127), (100, 127)] {
        events.push(live_event(2, 1, 6, controller, value));
    }
    events.push(live_event(2, 1, 4, 0, 64)); // pitch bend rest 8192
    events.push(live_event(2, 1, 6, 74, 64)); // timbre rest 64
    events.push(live_event(2, 1, 7, 0, 0)); // pressure rest 0
    events.push(live_event(10, 1, 4, 0, 96)); // half-up with range 12 = +6 semitones
    events.push(live_event(11, 1, 1, 60, 100));
    events.push(live_event(12, 1, 0, 60, 0));
    // Clip switch panic on the same member channel, then the same bend.
    events.push(live_event(20, 0, 2, 0, 0));
    events.push(live_event(30, 1, 4, 0, 96));
    events.push(live_event(31, 1, 1, 60, 100));
    events.push(live_event(32, 1, 0, 60, 0));

    let expected = vec![
        note_record(2, NOTE_CHOKE, -1, -1, -1, -1, 0.0),
        note_record(
            10,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(11, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(
            11,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(12, NOTE_OFF, 0, 1, 60, -1, 0.0),
        note_record(20, NOTE_CHOKE, -1, -1, -1, -1, 0.0),
        note_record(
            30,
            NOTE_EXPRESSION,
            -1,
            1,
            -1,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(31, NOTE_ON, 0, 1, 60, -1, 100.0 / 127.0),
        note_record(
            31,
            NOTE_EXPRESSION,
            0,
            1,
            60,
            EXPR_TUNING,
            HALF_UP_TUNING_RANGE_12,
        ),
        note_record(32, NOTE_OFF, 0, 1, 60, -1, 0.0),
    ];
    for shared in [false, true] {
        let (_left, actual) = note_dialect_receipt(shared, &events, &[]);
        assert_note_records(&actual, &expected);
    }
}
