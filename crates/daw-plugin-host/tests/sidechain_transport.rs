// SPDX-License-Identifier: GPL-3.0-or-later
//! Brief 280: the CLAP fixture's second input port carries the key signal,
//! separately tagged from primary audio, on both worker transports.
use daw_engine::graph::StereoFrame;
use daw_engine::live_plugin::{
    LIVE_WORKER_READY_BYTES, LiveAudioBlock, PluginTransport, decode_worker_ready,
};
use daw_engine::live_shm::HostShm;
use daw_engine::plugin_editor::OPCODE_SIDECHAIN;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const BLOCK: usize = 128;
const AUDIO_BYTES: usize = BLOCK * 2 * 4;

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

fn fixture_clap() -> PathBuf {
    if let Some(path) = std::env::var_os("RUSTY_TEST_CLAP") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().unwrap();
    for dir in exe.ancestors().skip(1).take(6) {
        for candidate in [dir.to_path_buf(), dir.join("deps")] {
            if let Ok(entries) = std::fs::read_dir(&candidate) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("librusty_test_clap") && n.ends_with(".so"))
                    {
                        return path;
                    }
                }
            }
        }
    }
    panic!("librusty_test_clap.so is built as a dev-dependency");
}

fn read_sized(output: &mut ChildStdout) -> Vec<u8> {
    let mut length = [0_u8; 4];
    output.read_exact(&mut length).unwrap();
    let mut payload = vec![0_u8; u32::from_le_bytes(length) as usize];
    output.read_exact(&mut payload).unwrap();
    payload
}

fn spawn(mode: &str, shared: Option<&HostShm>) -> Worker {
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command
        .arg(mode)
        .arg(fixture_clap())
        .arg(rusty_test_clap::SIDECHAIN_ID)
        .arg("48000");
    if let Some(shared) = shared {
        shared.configure_child(&mut command).unwrap();
    }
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
    read_sized(&mut output); // parameter list
    Worker {
        child,
        input,
        output,
    }
}

fn encode_frames(frames: &[StereoFrame; BLOCK]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(AUDIO_BYTES);
    for frame in frames {
        bytes.extend_from_slice(&frame.left.to_le_bytes());
        bytes.extend_from_slice(&frame.right.to_le_bytes());
    }
    bytes
}

fn decode_left(bytes: &[u8]) -> Vec<f32> {
    (0..BLOCK)
        .map(|i| f32::from_le_bytes(bytes[i * 8..i * 8 + 4].try_into().unwrap()))
        .collect()
}

fn fixture_vst3() -> PathBuf {
    if let Some(path) = std::env::var_os("RUSTY_TEST_VST3") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().unwrap();
    for dir in exe.ancestors().skip(1).take(6) {
        let candidate = dir.join("librusty_slow_view_fixture.so");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("build crates/daw-plugin-host/tests/fixtures/rusty-test-vst3 first");
}

fn spawn_vst3(mode: &str) -> Worker {
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command.arg(mode).arg(fixture_vst3()).arg("48000");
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
    decode_worker_ready(&ready).expect("versioned VST3 worker handshake");
    let mut uid = [0_u8; 32];
    output.read_exact(&mut uid).unwrap();
    read_sized(&mut output); // parameter list
    Worker {
        child,
        input,
        output,
    }
}

#[test]
fn pipe_carries_a_tagged_second_input_distinctly() {
    let mut worker = spawn("stream-clap-effect", None);
    let main = [StereoFrame {
        left: 0.25,
        right: 0.25,
    }; BLOCK];
    let key = [StereoFrame {
        left: 0.5,
        right: 0.5,
    }; BLOCK];
    let mut packet = vec![OPCODE_SIDECHAIN];
    packet.extend_from_slice(&PluginTransport::default().encode());
    packet.extend_from_slice(&encode_frames(&main));
    packet.extend_from_slice(&encode_frames(&key));
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();

    let mut status = [0_u8; 1];
    worker.output.read_exact(&mut status).unwrap();
    assert_eq!(status[0] & 2, 0, "worker refused audio");
    let mut audio = [0_u8; AUDIO_BYTES];
    worker.output.read_exact(&mut audio).unwrap();
    let left = decode_left(&audio);
    // Fixture: main + 2 x key. Silence as key would give 0.25, not 1.25.
    assert!(
        left.iter().all(|value| (*value - 1.25).abs() < 1e-5),
        "unexpected key output: {:?}",
        &left[..4]
    );
}

#[test]
#[ignore = "requires the in-tree VST3 fixture built by tests/fixtures/rusty-test-vst3"]
fn vst3_aux_bus_receives_the_tagged_second_input() {
    // The in-tree VST3 fixture exposes a second, initially inactive input bus.
    // The worker must activate it before processing and feed the key there.
    let mut worker = spawn_vst3("stream-vst3-effect");
    let main = [StereoFrame {
        left: 0.25,
        right: 0.25,
    }; BLOCK];
    let key = [StereoFrame {
        left: 0.5,
        right: 0.5,
    }; BLOCK];
    let mut packet = vec![OPCODE_SIDECHAIN];
    packet.extend_from_slice(&PluginTransport::default().encode());
    packet.extend_from_slice(&encode_frames(&main));
    packet.extend_from_slice(&encode_frames(&key));
    worker.input.write_all(&packet).unwrap();
    worker.input.flush().unwrap();

    let mut status = [0_u8; 1];
    worker.output.read_exact(&mut status).unwrap();
    assert_eq!(status[0] & 2, 0, "worker refused audio");
    let mut audio = [0_u8; AUDIO_BYTES];
    worker.output.read_exact(&mut audio).unwrap();
    let left = decode_left(&audio);
    let right: Vec<f32> = (0..BLOCK)
        .map(|i| f32::from_le_bytes(audio[i * 8 + 4..i * 8 + 8].try_into().unwrap()))
        .collect();
    assert!(
        left.iter()
            .chain(&right)
            .all(|value| (*value - 1.125).abs() < 1e-5),
        "unexpected aux-bus output: {:?} / {:?}",
        &left[..4],
        &right[..4]
    );
}

#[test]
fn shared_memory_carries_a_tagged_second_input_distinctly() {
    let (mut host, _) = HostShm::create(48_000).unwrap();
    // Keep the worker alive until the keyed block has been answered.
    let _worker = spawn("stream-clap-shm-effect", Some(&host));
    let mut block = LiveAudioBlock::new(1);
    block.transport = PluginTransport::default();
    for frame in &mut block.frames {
        *frame = StereoFrame {
            left: 0.25,
            right: 0.25,
        };
    }
    for frame in &mut block.sidechain {
        *frame = StereoFrame {
            left: 0.5,
            right: 0.5,
        };
    }
    block.has_sidechain = true;
    let sequence = host.publish(&block, 0).unwrap();
    let processed = host
        .wait_done(
            sequence,
            std::time::Instant::now() + std::time::Duration::from_secs(3),
        )
        .expect("worker answered the keyed block");
    assert!(
        processed
            .frames
            .iter()
            .all(|frame| (frame.left - 1.25).abs() < 1e-5),
        "unexpected key output: {:?}",
        &processed.frames[..4]
    );
}
