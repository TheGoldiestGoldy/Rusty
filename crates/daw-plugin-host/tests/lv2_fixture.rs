// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end checks for the isolated LV2 worker (launch 290).
//!
//! The worker binary is spawned exactly as the application bridge spawns it;
//! the fixture bundle is compiled here with the system LV2 headers. No LV2
//! code is linked into the test process.
use daw_engine::live_plugin::{
    LIVE_BLOCK, LIVE_MIDI_CAPACITY, LIVE_MIDI_PACKET_BYTES, LIVE_WORKER_READY_BYTES, LiveMidiEvent,
    PluginTransport, decode_worker_ready,
};
use daw_engine::plugin_params::{
    LIVE_PARAM_CAPACITY, LiveParamEvent, OPCODE_PARAMS, PluginParamValue, STATUS_PARAMS,
    decode_param_list, decode_param_report, encode_param_events,
};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const BLOCK: usize = LIVE_BLOCK;
const READY_BYTES: usize = LIVE_WORKER_READY_BYTES;
const STATE_SAVED: u8 = 1;
const STATE_FAILED: u8 = 2;
const CONTROL: u8 = 128;
const STATE_REQUEST: u8 = 1;

const GAIN_URI: &str = "urn:rusty:test:lv2:gain";
const INSTRUMENT_URI: &str = "urn:rusty:test:lv2:instrument";
const STEREO_URI: &str = "urn:rusty:test:lv2:stereo-gain";
const UNSUPPORTED_URI: &str = "urn:rusty:test:lv2:unsupported";
const CRASH_URI: &str = "urn:rusty:test:lv2:crash";
const LOG_URI: &str = "urn:rusty:test:lv2:log";
const WORKER_URI: &str = "urn:rusty:test:lv2:worker";
const TEMPO_URI: &str = "urn:rusty:test:lv2:tempo";
const FILESTATE_URI: &str = "urn:rusty:test:lv2:filestate";

struct Bundle {
    root: PathBuf,
    path: PathBuf,
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("05-lv2")
}

fn command_output(mut command: Command) -> Result<String, String> {
    let output = command.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "command failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn pkg_config(argument: &str) -> Result<String, String> {
    let mut command = Command::new("pkg-config");
    for part in argument.split_whitespace() {
        command.arg(part);
    }
    Ok(command_output(command)?.trim().to_string())
}

fn compile(source: &Path, out: &Path, lv2_cflags: &str) -> Result<(), String> {
    let mut command = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()));
    command.args([
        "-std=c11",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Wpedantic",
        "-Werror",
        "-fPIC",
        "-shared",
        "-fvisibility=hidden",
    ]);
    for flag in lv2_cflags.split_whitespace() {
        command.arg(flag);
    }
    command.arg(source).arg("-o").arg(out);
    let output = command.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "fixture compile failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn bundle() -> &'static Bundle {
    static BUNDLE: OnceLock<Bundle> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        let lv2_cflags = pkg_config("--cflags-only-I lv2").expect("pkg-config lv2 headers");
        let source = fixture_dir();
        let root = std::env::temp_dir().join(format!("rusty-lv2-fixture-{}", std::process::id()));
        let lv2 = root.join("lv2");
        let _ = std::fs::remove_dir_all(&root);
        for dir in [
            "rusty-test.lv2",
            "unsupported.lv2",
            "crash.lv2",
            "hang.lv2",
            "log.lv2",
            "worker.lv2",
        ] {
            std::fs::create_dir_all(lv2.join(dir)).unwrap();
        }
        for name in ["fixture.ttl", "manifest.ttl"] {
            std::fs::copy(
                source.join("rusty-test.lv2").join(name),
                lv2.join("rusty-test.lv2").join(name),
            )
            .unwrap();
        }
        for name in ["manifest.ttl", "unsupported.ttl"] {
            std::fs::copy(
                source.join("unsupported.lv2").join(name),
                lv2.join("unsupported.lv2").join(name),
            )
            .unwrap();
        }
        for name in ["manifest.ttl", "crash.ttl"] {
            std::fs::copy(
                source.join("crash.lv2").join(name),
                lv2.join("crash.lv2").join(name),
            )
            .unwrap();
        }
        for name in ["manifest.ttl", "hang.ttl"] {
            std::fs::copy(
                source.join("hang.lv2").join(name),
                lv2.join("hang.lv2").join(name),
            )
            .unwrap();
        }
        for name in ["manifest.ttl", "log.ttl"] {
            std::fs::copy(
                source.join("log.lv2").join(name),
                lv2.join("log.lv2").join(name),
            )
            .unwrap();
        }
        for name in ["manifest.ttl", "worker.ttl"] {
            std::fs::copy(
                source.join("worker.lv2").join(name),
                lv2.join("worker.lv2").join(name),
            )
            .unwrap();
        }
        compile(
            &source.join("fixture.c"),
            &lv2.join("rusty-test.lv2").join("rusty-test.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("stereo.c"),
            &lv2.join("rusty-test.lv2").join("rusty-stereo.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("tempo.c"),
            &lv2.join("rusty-test.lv2").join("rusty-tempo.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("filestate.c"),
            &lv2.join("rusty-test.lv2").join("rusty-filestate.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("crash.c"),
            &lv2.join("crash.lv2").join("rusty-crash.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("hang.c"),
            &lv2.join("hang.lv2").join("rusty-hang.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("log.c"),
            &lv2.join("log.lv2").join("rusty-log.so"),
            &lv2_cflags,
        )
        .unwrap();
        compile(
            &source.join("worker.c"),
            &lv2.join("worker.lv2").join("rusty-worker.so"),
            &lv2_cflags,
        )
        .unwrap();
        // The unsupported bundle only needs a loadable binary; processing is
        // rejected before instantiation.
        std::fs::copy(
            lv2.join("rusty-test.lv2").join("rusty-test.so"),
            lv2.join("unsupported.lv2").join("rusty-test.so"),
        )
        .unwrap();
        Bundle {
            root: root.clone(),
            path: lv2.join("rusty-test.lv2"),
        }
    })
}

fn lv2_path() -> String {
    let system = pkg_config("--variable=lv2dir lv2").unwrap_or_else(|_| "/usr/lib/lv2".into());
    format!("{}:{}", bundle().root.join("lv2").display(), system)
}

fn spawn_worker(
    mode: &str,
    uri: &str,
    arguments: &[&std::ffi::OsStr],
    env: &[(&str, &str)],
) -> (Child, ChildStdin, ChildStdout, ChildStderr) {
    let binary = env!("CARGO_BIN_EXE_daw-plugin-host");
    let mut command = Command::new(binary);
    command.arg(mode).arg(&bundle().path).arg(uri).arg("48000");
    for argument in arguments {
        command.arg(argument);
    }
    command
        .env("LV2_PATH", lv2_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn LV2 worker");
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    (child, input, output, stderr)
}

fn read_exact(output: &mut ChildStdout, bytes: &mut [u8], what: &str) -> Result<(), String> {
    output
        .read_exact(bytes)
        .map_err(|e| format!("read {what}: {e}"))
}

fn read_message(output: &mut ChildStdout, what: &str) -> Result<Vec<u8>, String> {
    let mut length = [0_u8; 4];
    read_exact(output, &mut length, what)?;
    let mut payload = vec![0_u8; u32::from_le_bytes(length) as usize];
    read_exact(output, &mut payload, what)?;
    Ok(payload)
}

struct Worker {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
    stderr: ChildStderr,
    instrument: bool,
}

impl Worker {
    /// Close stdin so the worker sees EOF, then collect its exit and stderr.
    fn finish(mut self) -> (std::process::ExitStatus, String) {
        drop(self.input.take());
        let mut stderr = String::new();
        self.stderr.read_to_string(&mut stderr).ok();
        let status = self.child.wait().expect("wait for worker");
        (status, stderr)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(
    mode: &str,
    uri: &str,
    env: &[(&str, &str)],
) -> (
    Worker,
    Vec<(daw_engine::plugin_params::PluginParamInfo, PluginParamValue)>,
) {
    let (child, input, mut output, stderr) = spawn_worker(mode, uri, &[], env);
    let mut ready = [0_u8; READY_BYTES];
    read_exact(&mut output, &mut ready, "readiness").unwrap();
    let timing = decode_worker_ready(&ready).expect("worker did not report activation");
    assert_eq!(timing.latency, 0);
    let payload = read_message(&mut output, "parameter list").unwrap();
    let list = decode_param_list(&payload).expect("valid parameter list");
    (
        Worker {
            child,
            input: Some(input),
            output,
            stderr,
            instrument: mode.ends_with("instrument"),
        },
        list,
    )
}

#[derive(Default)]
struct Reply {
    status: u8,
    left: Vec<f32>,
    right: Vec<f32>,
    state: Option<Vec<u8>>,
    report: Vec<PluginParamValue>,
}

fn transport(tempo: f64, beat_in_bar: f64, bar: i32, playing: bool) -> PluginTransport {
    let bar_start = 4.0 * f64::from(bar);
    let beats = bar_start + beat_in_bar;
    PluginTransport {
        flags: u8::from(playing),
        time_signature_numerator: 4,
        time_signature_denominator: 4,
        tempo,
        song_pos_beats: beats,
        song_pos_seconds: beats * 60.0 / tempo,
        bar_start_beats: bar_start,
        loop_start_beats: 0.0,
        loop_end_beats: 0.0,
        loop_start_seconds: 0.0,
        loop_end_seconds: 0.0,
        project_frame: 0,
        bar_number: bar,
    }
}

fn send(
    worker: &mut Worker,
    opcode: u8,
    audio: &[(f32, f32)],
    midi: &[LiveMidiEvent],
    params: &[LiveParamEvent],
    transport: PluginTransport,
) -> Reply {
    let control = opcode & CONTROL != 0;
    let mut packet =
        Vec::with_capacity(1 + 80 + 1024 + LIVE_MIDI_PACKET_BYTES + LIVE_PARAM_CAPACITY * 13);
    packet.push(opcode);
    if !control {
        packet.extend_from_slice(&transport.encode());
        for (left, right) in audio.iter().copied() {
            packet.extend_from_slice(&left.to_le_bytes());
            packet.extend_from_slice(&right.to_le_bytes());
        }
        if worker.instrument {
            let mut midi_packet = [0_u8; LIVE_MIDI_PACKET_BYTES];
            midi_packet[..2]
                .copy_from_slice(&(midi.len().min(LIVE_MIDI_CAPACITY) as u16).to_le_bytes());
            for (index, event) in midi.iter().take(LIVE_MIDI_CAPACITY).enumerate() {
                let at = 2 + index * 4;
                midi_packet[at..at + 4].copy_from_slice(&event.to_wire());
            }
            packet.extend_from_slice(&midi_packet);
        }
        if opcode & OPCODE_PARAMS != 0 {
            let mut param_packet = vec![0_u8; 1 + params.len().min(LIVE_PARAM_CAPACITY) * 13];
            let used = encode_param_events(params, &mut param_packet);
            packet.extend_from_slice(&param_packet[..used]);
        }
    }
    let input = worker.input.as_mut().expect("worker stdin");
    input.write_all(&packet).unwrap();
    input.flush().unwrap();

    let mut status = [0_u8; 1];
    read_exact(&mut worker.output, &mut status, "status").unwrap();
    let status = status[0];
    let mut reply = Reply {
        status,
        ..Reply::default()
    };
    if !control {
        let mut audio_bytes = [0_u8; BLOCK * 8];
        read_exact(&mut worker.output, &mut audio_bytes, "audio").unwrap();
        reply.left = (0..BLOCK)
            .map(|index| {
                f32::from_le_bytes(audio_bytes[index * 8..index * 8 + 4].try_into().unwrap())
            })
            .collect();
        reply.right = (0..BLOCK)
            .map(|index| {
                f32::from_le_bytes(
                    audio_bytes[index * 8 + 4..index * 8 + 8]
                        .try_into()
                        .unwrap(),
                )
            })
            .collect();
    }
    if status & STATE_SAVED != 0 {
        reply.state = Some(read_message(&mut worker.output, "state").unwrap());
    }
    assert_eq!(status & STATE_FAILED, 0, "worker refused to save state");
    if status & STATUS_PARAMS != 0 {
        let payload = read_message(&mut worker.output, "parameter report").unwrap();
        reply.report = decode_param_report(&payload).expect("valid report");
    }
    reply
}

fn silence() -> Vec<(f32, f32)> {
    vec![(0.0, 0.0); BLOCK]
}

#[test]
fn discovery_lists_effect_instrument_and_stereo() {
    let output = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"))
        .arg("inspect-lv2")
        .arg(&bundle().path)
        .env("LV2_PATH", lv2_path())
        .output()
        .expect("run inspect-lv2");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains(GAIN_URI), "{text}");
    assert!(text.contains("class=audio-effect"), "{text}");
    assert!(text.contains(INSTRUMENT_URI), "{text}");
    assert!(text.contains("class=instrument"), "{text}");
    assert!(text.contains(STEREO_URI), "{text}");
}

#[test]
fn mono_effect_sums_stereo_input_and_duplicates_the_output() {
    let (mut worker, list) = start("stream-lv2-effect", GAIN_URI, &[]);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].0.id, 2);
    assert_eq!((list[0].0.min, list[0].0.max), (0.0, 4.0));
    let input = vec![(0.25, 0.5); BLOCK];
    let reply = send(
        &mut worker,
        0,
        &input,
        &[],
        &[],
        transport(120.0, 0.0, 0, false),
    );
    assert_eq!(reply.status, 0);
    assert!((reply.left[0] - 0.375).abs() < 1e-6, "{}", reply.left[0]);
    assert!((reply.right[0] - 0.375).abs() < 1e-6, "{}", reply.right[0]);

    // Port 2 spans 0..4, so normalized 0.5 is a gain of 2.
    let params = [LiveParamEvent {
        offset: 0,
        id: 2,
        value: 0.5,
    }];
    let reply = send(
        &mut worker,
        OPCODE_PARAMS,
        &input,
        &[],
        &params,
        transport(120.0, 0.0, 0, false),
    );
    assert_eq!(reply.status & STATUS_PARAMS, STATUS_PARAMS);
    assert!((reply.left[0] - 0.75).abs() < 1e-6, "{}", reply.left[0]);
    assert!(
        reply
            .report
            .iter()
            .any(|value| value.id == 2 && (value.value - 0.5).abs() < 1e-9),
        "{:?}",
        reply.report
    );
}

#[test]
fn stereo_effect_preserves_both_channels() {
    let (mut worker, list) = start("stream-lv2-effect", STEREO_URI, &[]);
    assert_eq!(list.len(), 1);
    let params = [LiveParamEvent {
        offset: 0,
        id: 4,
        value: 0.5,
    }];
    let input = vec![(0.2, -0.8); BLOCK];
    let reply = send(
        &mut worker,
        OPCODE_PARAMS,
        &input,
        &[],
        &params,
        transport(120.0, 0.0, 0, false),
    );
    assert!((reply.left[0] - 0.4).abs() < 1e-6, "{}", reply.left[0]);
    assert!((reply.right[0] + 1.6).abs() < 1e-6, "{}", reply.right[0]);
}

#[test]
fn instrument_places_midi_at_its_sample_offset_and_reads_transport() {
    let (mut worker, _list) = start(
        "stream-lv2-instrument",
        INSTRUMENT_URI,
        &[("RUSTY_DEBUG_LV2_OUTPUTS", "1")],
    );
    let midi = [LiveMidiEvent {
        offset: 10,
        note: 60,
        velocity: 100,
        channel: 0,
        kind: 1,
    }];
    let reply = send(
        &mut worker,
        0,
        &silence(),
        &midi,
        &[],
        transport(140.0, 2.5, 3, true),
    );
    let expected = 61.0 / 128.0;
    assert_eq!(reply.left[9], 0.0);
    assert!(
        (reply.left[10] - expected).abs() < 1e-6,
        "{}",
        reply.left[10]
    );
    assert!((reply.left[127] - expected).abs() < 1e-6);

    let (status, stderr) = worker.finish();
    assert!(status.success(), "{status}: {stderr}");
    assert!(stderr.contains("bpm=140"), "{stderr}");
    assert!(stderr.contains("bar=3"), "{stderr}");
    assert!(stderr.contains("beat=2.5"), "{stderr}");
    assert!(stderr.contains("speed=1"), "{stderr}");
}

#[test]
fn full_mpe_setup_burst_reaches_the_lv2_instrument_note() {
    let (mut worker, _list) = start("stream-lv2-instrument", INSTRUMENT_URI, &[]);
    let setup = [(101, 0), (100, 0), (6, 48), (38, 0), (101, 127), (100, 127)];
    let mut midi = Vec::new();
    for channel in 0..16u8 {
        for (controller, value) in setup {
            midi.push(LiveMidiEvent {
                offset: 0,
                note: controller,
                velocity: value,
                channel,
                kind: 6,
            });
        }
    }
    midi.push(LiveMidiEvent {
        offset: 10,
        note: 60,
        velocity: 100,
        channel: 1,
        kind: 1,
    });
    assert_eq!(midi.len(), 97);
    let reply = send(
        &mut worker,
        0,
        &silence(),
        &midi,
        &[],
        transport(120.0, 0.0, 0, false),
    );
    let expected = 61.0 / 128.0;
    assert_eq!(reply.left[9], 0.0);
    assert!(
        (reply.left[10] - expected).abs() < 1e-6,
        "full MPE setup burst lost the trailing note: {}",
        reply.left[10]
    );
    assert!((reply.left[127] - expected).abs() < 1e-6);
    let (status, stderr) = worker.finish();
    assert!(status.success(), "{status}: {stderr}");
}

#[test]
fn maximum_size_panic_packet_keeps_the_trailing_lv2_note() {
    let (mut worker, _list) = start("stream-lv2-instrument", INSTRUMENT_URI, &[]);
    let mut midi = Vec::with_capacity(LIVE_MIDI_CAPACITY);
    for _ in 0..LIVE_MIDI_CAPACITY - 1 {
        midi.push(LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        });
    }
    midi.push(LiveMidiEvent {
        offset: 10,
        note: 60,
        velocity: 100,
        channel: 1,
        kind: 1,
    });
    assert_eq!(midi.len(), LIVE_MIDI_CAPACITY);
    let reply = send(
        &mut worker,
        0,
        &silence(),
        &midi,
        &[],
        transport(120.0, 0.0, 0, false),
    );
    let expected = 61.0 / 128.0;
    assert_eq!(reply.left[9], 0.0);
    assert!(
        (reply.left[10] - expected).abs() < 1e-6,
        "maximum-size panic burst lost the trailing note: {}",
        reply.left[10]
    );
    assert!((reply.left[127] - expected).abs() < 1e-6);
    let (status, stderr) = worker.finish();
    assert!(status.success(), "{status}: {stderr}");
}

#[test]
fn lv2_worker_rejects_a_malformed_trailing_midi_event_without_replying() {
    let (mut child, mut input, mut output, mut stderr) = spawn_worker(
        "stream-lv2-instrument",
        INSTRUMENT_URI,
        &[],
        &[("RUSTY_DEBUG_WORKER", "1")],
    );
    let mut ready = [0_u8; READY_BYTES];
    read_exact(&mut output, &mut ready, "readiness").unwrap();
    decode_worker_ready(&ready).unwrap();
    let _ = read_message(&mut output, "parameter list").unwrap();
    let mut packet = vec![0_u8];
    packet.extend_from_slice(&transport(120.0, 0.0, 0, false).encode());
    for _ in 0..BLOCK {
        packet.extend_from_slice(&0.0_f32.to_le_bytes());
        packet.extend_from_slice(&0.0_f32.to_le_bytes());
    }
    let mut midi_packet = [0_u8; LIVE_MIDI_PACKET_BYTES];
    midi_packet[..2].copy_from_slice(&2_u16.to_le_bytes());
    midi_packet[2..6].copy_from_slice(
        &LiveMidiEvent {
            offset: 0,
            note: 60,
            velocity: 100,
            channel: 0,
            kind: 1,
        }
        .to_wire(),
    );
    midi_packet[6..10].copy_from_slice(
        &LiveMidiEvent {
            offset: 0,
            note: 200,
            velocity: 100,
            channel: 0,
            kind: 1,
        }
        .to_wire(),
    );
    packet.extend_from_slice(&midi_packet);
    input.write_all(&packet).unwrap();
    input.flush().unwrap();
    let mut descriptor = libc::pollfd {
        fd: output.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: polls this test's own child stdout descriptor.
    let ready = unsafe { libc::poll(&mut descriptor, 1, 2_000) };
    assert_eq!(ready, 1, "LV2 worker neither replied nor exited");
    let mut status = [0_u8; 1];
    let read = output.read(&mut status);
    assert!(
        matches!(read, Ok(0) | Err(_)),
        "LV2 worker must not process a malformed packet: {read:?}"
    );
    let status = child.wait().unwrap();
    assert!(!status.success());
    let mut text = String::new();
    stderr.read_to_string(&mut text).ok();
    assert!(!text.is_empty(), "worker exited without a diagnostic");
}

#[test]
fn instrument_state_round_trips_into_a_fresh_worker() {
    let (mut worker, _list) = start("stream-lv2-instrument", INSTRUMENT_URI, &[]);
    let midi = [LiveMidiEvent {
        offset: 10,
        note: 60,
        velocity: 100,
        channel: 0,
        kind: 1,
    }];
    let _ = send(
        &mut worker,
        0,
        &silence(),
        &midi,
        &[],
        transport(120.0, 0.0, 0, false),
    );
    let reply = send(
        &mut worker,
        CONTROL | STATE_REQUEST,
        &[],
        &[],
        &[],
        PluginTransport::default(),
    );
    assert_eq!(reply.status & CONTROL, CONTROL);
    let state = reply.state.expect("state blob");
    assert!(state.starts_with(b"RLV3"), "unexpected state blob");

    let state_path = bundle().root.join("restored-state.bin");
    std::fs::write(&state_path, &state).unwrap();
    let (child, input, output, stderr) = spawn_worker(
        "stream-lv2-instrument",
        INSTRUMENT_URI,
        &[state_path.as_os_str()],
        &[],
    );
    let mut worker = Worker {
        child,
        input: Some(input),
        output,
        stderr,
        instrument: true,
    };
    let mut ready = [0_u8; READY_BYTES];
    read_exact(&mut worker.output, &mut ready, "restored readiness").unwrap();
    decode_worker_ready(&ready).expect("restored worker did not activate");
    let _ = read_message(&mut worker.output, "restored parameter list").unwrap();
    let reply = send(
        &mut worker,
        0,
        &silence(),
        &[],
        &[],
        transport(120.0, 0.0, 0, false),
    );
    let expected = 61.0 / 128.0;
    assert!(
        (reply.left[0] - expected).abs() < 1e-6,
        "restored held note did not sound: {}",
        reply.left[0]
    );
}

#[test]
fn unsupported_port_shape_is_rejected_before_instantiation() {
    let (mut child, _input, mut output, mut stderr) = spawn_worker(
        "stream-lv2-effect",
        UNSUPPORTED_URI,
        &[],
        &[("RUSTY_DEBUG_WORKER", "1")],
    );
    let mut ready = [0_u8; READY_BYTES];
    let read = output.read(&mut ready).unwrap_or(0);
    assert_eq!(
        read, 0,
        "worker unexpectedly activated an unsupported plug-in"
    );
    let mut stderr_text = String::new();
    stderr.read_to_string(&mut stderr_text).unwrap();
    let status = child.wait().expect("wait for worker");
    assert!(!status.success());
    assert!(
        stderr_text.contains("Unsupported LV2 port shape"),
        "expected an explicit rejection, got: {stderr_text}"
    );
}

#[test]
fn a_crashing_bundle_only_kills_its_worker() {
    let (mut child, _input, mut output, mut stderr) = spawn_worker(
        "stream-lv2-effect",
        CRASH_URI,
        &[],
        &[("RUSTY_DEBUG_WORKER", "1")],
    );
    let mut ready = [0_u8; READY_BYTES];
    let read = output.read(&mut ready).unwrap_or(0);
    assert_eq!(read, 0, "worker unexpectedly activated a crashing plug-in");
    let mut stderr_text = String::new();
    stderr.read_to_string(&mut stderr_text).unwrap();
    let status = child.wait().expect("wait for worker");
    assert!(!status.success(), "crashing worker reported success");
    // A crashing bundle may abort before the worker can print its own error;
    // Lilv may also emit duplicate-load warnings. The invariant is that no
    // readiness byte arrived and the worker did not report success.
    let _ = stderr_text;
}

#[test]
fn log_feature_reaches_stderr_without_crashing() {
    let (mut child, _input, mut output, mut stderr) = spawn_worker(
        "stream-lv2-effect",
        LOG_URI,
        &[],
        &[("RUSTY_DEBUG_WORKER", "1")],
    );
    let mut ready = [0_u8; READY_BYTES];
    read_exact(&mut output, &mut ready, "log readiness").unwrap();
    decode_worker_ready(&ready).expect("log worker did not activate");
    let _ = read_message(&mut output, "log parameter list").unwrap();
    drop(_input);
    let mut text = String::new();
    stderr.read_to_string(&mut text).unwrap();
    let status = child.wait().expect("wait for log worker");
    assert_eq!(status.code(), Some(0));
    assert!(text.contains("LV2 log: log printf 42 ok"), "{text}");
    assert!(text.contains("LV2 log: log printf plain"), "{text}");
}

#[test]
fn worker_response_completes_on_the_next_run() {
    let (mut worker, _list) = start("stream-lv2-effect", WORKER_URI, &[]);
    let reply = send(
        &mut worker,
        0,
        &silence(),
        &[],
        &[],
        transport(120.0, 0.0, 0, false),
    );
    assert_eq!(
        reply.left[0], 0.0,
        "work must not be visible in its first block"
    );
    // The plug-in's work runs on its own thread, which needs processor time.
    // Send blocks at the pace of real audio until the response arrives:
    // blocks sent back to back can all pass before that thread wakes.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reply = send(
            &mut worker,
            0,
            &silence(),
            &[],
            &[],
            transport(120.0, 0.0, 0, false),
        );
        if (reply.left[0] - 0.5).abs() < 1e-6 {
            break;
        }
        assert_eq!(reply.left[0], 0.0, "unexpected output before the response");
        assert!(
            Instant::now() < deadline,
            "worker response never reached work_response"
        );
        std::thread::sleep(Duration::from_secs_f64(BLOCK as f64 / 48_000.0));
    }
}

/// Start a worker from saved state bytes, exactly as the application does for
/// a cold project reopen (new process, new URID map, new scratch directory).
fn start_from_state(mode: &str, uri: &str, state: &[u8], name: &str) -> Worker {
    let state_path = bundle().root.join(name);
    std::fs::write(&state_path, state).unwrap();
    let (child, input, output, stderr) = spawn_worker(mode, uri, &[state_path.as_os_str()], &[]);
    let mut worker = Worker {
        child,
        input: Some(input),
        output,
        stderr,
        instrument: mode.ends_with("instrument"),
    };
    let mut ready = [0_u8; READY_BYTES];
    read_exact(&mut worker.output, &mut ready, "restored readiness").unwrap();
    decode_worker_ready(&ready).expect("restored worker did not activate");
    let _ = read_message(&mut worker.output, "restored parameter list").unwrap();
    worker
}

fn request_state(worker: &mut Worker) -> Vec<u8> {
    let reply = send(
        worker,
        CONTROL | STATE_REQUEST,
        &[],
        &[],
        &[],
        PluginTransport::default(),
    );
    reply.state.expect("state blob")
}

#[test]
fn file_backed_state_survives_a_cold_reopen() {
    let (mut worker, _list) = start("stream-lv2-effect", FILESTATE_URI, &[]);
    let input = vec![(0.25, 0.5); BLOCK];
    let params = [LiveParamEvent {
        offset: 0,
        id: 2,
        value: 0.5,
    }];
    let reply = send(
        &mut worker,
        OPCODE_PARAMS,
        &input,
        &[],
        &params,
        transport(120.0, 0.0, 0, false),
    );
    assert!((reply.left[0] - 0.75).abs() < 1e-6, "{}", reply.left[0]);
    let state = request_state(&mut worker);
    drop(worker);

    // The blob carries the project-local file, so the new process does not
    // depend on any scratch directory from the first one.
    let mut restored = start_from_state("stream-lv2-effect", FILESTATE_URI, &state, "file.bin");
    let reply = send(
        &mut restored,
        0,
        &input,
        &[],
        &[],
        transport(120.0, 0.0, 0, false),
    );
    assert!(
        (reply.left[0] - 0.75).abs() < 1e-6,
        "file-backed gain did not return: {}",
        reply.left[0]
    );
    // Saving again from the restored worker is stable.
    let again = request_state(&mut restored);
    assert_eq!(again, state, "second save differs from the first");
}

#[test]
fn state_paths_cannot_escape_the_project_state_folder() {
    let (mut worker, _list) = start("stream-lv2-effect", FILESTATE_URI, &[]);
    let state = request_state(&mut worker);
    // A blob that names a file outside the folder is refused, not extracted.
    let mut forged = state.clone();
    let needle = b"sub/gain.bin";
    let at = forged
        .windows(needle.len())
        .rposition(|window| window == needle)
        .expect("saved file name in blob");
    forged[at..at + 3].copy_from_slice(b"../");
    let state_path = bundle().root.join("forged.bin");
    std::fs::write(&state_path, &forged).unwrap();
    let escape = bundle().root.join("sub");
    let _ = std::fs::remove_dir_all(&escape);
    let (mut child, input, _output, mut stderr) = spawn_worker(
        "stream-lv2-effect",
        FILESTATE_URI,
        &[state_path.as_os_str()],
        &[],
    );
    drop(input);
    let status = child.wait().unwrap();
    let mut text = String::new();
    stderr.read_to_string(&mut text).ok();
    assert!(!status.success(), "forged state was accepted: {text}");
    assert!(!escape.exists(), "state file escaped its folder");
}

fn run_render(mode: &str, input: &Path, out: &Path, uri: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"))
        .arg(mode)
        .arg(&bundle().path)
        .arg(input)
        .arg(out)
        .arg(uri)
        .env("LV2_PATH", lv2_path())
        .output()
        .expect("run LV2 render")
}

fn read_wav(path: &Path) -> Vec<f32> {
    hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn offline_effect_render_is_deterministic_and_matches_the_dsp() {
    let dir = bundle().root.join("render-effect");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for n in 0..9_000_u32 {
        let value = (n as f32 * 0.05).sin() * 0.5;
        writer.write_sample(value).unwrap();
        writer.write_sample(-value).unwrap();
    }
    writer.finalize().unwrap();

    let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
    for out in [&a, &b] {
        let result = run_render("render-lv2-effect", &input, out, STEREO_URI);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert_eq!(
        std::fs::read(&a).unwrap(),
        std::fs::read(&b).unwrap(),
        "two renders differ"
    );
    // Stereo gain defaults to 1.0, so the head of the file is the input.
    let rendered = read_wav(&a);
    let source = read_wav(&input);
    assert_eq!(rendered.len(), (9_000 + 48_000) * 2);
    for (index, expected) in source.iter().enumerate() {
        assert!((rendered[index] - expected).abs() < 1e-6, "sample {index}");
    }
    assert!(rendered[source.len()..].iter().all(|s| *s == 0.0));
}

#[test]
fn offline_render_applies_a_worker_response_on_the_next_block() {
    let dir = bundle().root.join("render-worker");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&input, spec).unwrap();
    for _ in 0..BLOCK * 2 {
        writer.write_sample(0.0_f32).unwrap();
        writer.write_sample(0.0_f32).unwrap();
    }
    writer.finalize().unwrap();
    let out = dir.join("out.wav");
    let result = run_render("render-lv2-effect", &input, &out, WORKER_URI);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    // An export has no deadline, so the plug-in's work is always finished
    // before the next block and two exports are the same.
    let rendered = read_wav(&out);
    let changed = rendered.iter().position(|sample| *sample == 0.5);
    assert_eq!(changed, Some(BLOCK * 2), "response landed in another block");
    assert!(rendered[..BLOCK * 2].iter().all(|sample| *sample == 0.0));
    assert!(rendered[BLOCK * 2..].iter().all(|sample| *sample == 0.5));
}

#[test]
fn offline_instrument_render_places_notes_at_their_frames() {
    let dir = bundle().root.join("render-midi");
    std::fs::create_dir_all(&dir).unwrap();
    let request = dir.join("events.json");
    std::fs::write(
        &request,
        r#"{"length_frames":1024,"bpm":120.0,"events":[
            {"frame":300,"note":60,"velocity":100,"on":true},
            {"frame":600,"note":60,"velocity":0,"on":false}]}"#,
    )
    .unwrap();
    let out = dir.join("out.wav");
    let result = run_render("render-lv2-midi", &request, &out, INSTRUMENT_URI);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let samples = read_wav(&out);
    let at = |frame: usize| samples[frame * 2];
    assert_eq!(at(299), 0.0);
    assert!((at(300) - 61.0 / 128.0).abs() < 1e-6, "{}", at(300));
    assert!((at(599) - 61.0 / 128.0).abs() < 1e-6);
    assert_eq!(at(600), 0.0);
}

#[test]
fn offline_render_refuses_the_wrong_plugin_role() {
    let dir = bundle().root.join("render-role");
    std::fs::create_dir_all(&dir).unwrap();
    let request = dir.join("events.json");
    std::fs::write(&request, r#"{"length_frames":256,"bpm":120.0,"events":[]}"#).unwrap();
    let result = run_render("render-lv2-midi", &request, &dir.join("o.wav"), GAIN_URI);
    // Error text stays withheld by design; the role check still fails the run.
    assert!(!result.status.success());
}

#[test]
fn knob_positions_of_a_stateless_plugin_survive_a_cold_reopen() {
    // The gain plug-in has no state:interface; the host saves its ports.
    let (mut worker, _list) = start("stream-lv2-effect", GAIN_URI, &[]);
    let input = vec![(0.25, 0.5); BLOCK];
    let params = [LiveParamEvent {
        offset: 0,
        id: 2,
        value: 0.5,
    }];
    let reply = send(
        &mut worker,
        OPCODE_PARAMS,
        &input,
        &[],
        &params,
        transport(120.0, 0.0, 0, false),
    );
    assert!((reply.left[0] - 0.75).abs() < 1e-6);
    let state = request_state(&mut worker);
    drop(worker);
    let mut restored = start_from_state("stream-lv2-effect", GAIN_URI, &state, "knob.bin");
    let reply = send(
        &mut restored,
        0,
        &input,
        &[],
        &[],
        transport(120.0, 0.0, 0, false),
    );
    assert!(
        (reply.left[0] - 0.75).abs() < 1e-6,
        "knob did not return: {}",
        reply.left[0]
    );
}

fn write_ramp(path: &Path) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for _ in 0..2_000 {
        writer.write_sample(0.5_f32).unwrap();
        writer.write_sample(0.5_f32).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn offline_effect_render_uses_the_project_tempo() {
    let dir = bundle().root.join("render-tempo");
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.wav");
    write_ramp(&input);
    let head = |bpm: Option<&str>| {
        let out = dir.join(format!("out-{}.wav", bpm.unwrap_or("default")));
        let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
        command
            .arg("render-lv2-effect")
            .arg(&bundle().path)
            .arg(&input)
            .arg(&out)
            .arg(TEMPO_URI);
        if let Some(bpm) = bpm {
            command.arg(bpm);
        }
        let result = command.env("LV2_PATH", lv2_path()).output().unwrap();
        assert!(result.status.success(), "render with {bpm:?} failed");
        read_wav(&out)[1_000]
    };
    // Output is 0.5 * bpm / 100: the worker must apply the passed tempo.
    assert!((head(Some("60")) - 0.3).abs() < 1e-5);
    assert!((head(Some("200")) - 1.0).abs() < 1e-5);
    // No tempo argument keeps the old 120 BPM behaviour.
    assert!((head(None) - 0.6).abs() < 1e-5);
    // An out-of-range tempo is refused.
    let refused = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"))
        .arg("render-lv2-effect")
        .arg(&bundle().path)
        .arg(&input)
        .arg(dir.join("bad.wav"))
        .arg(TEMPO_URI)
        .arg("5")
        .env("LV2_PATH", lv2_path())
        .output()
        .unwrap();
    assert!(!refused.status.success());
}
