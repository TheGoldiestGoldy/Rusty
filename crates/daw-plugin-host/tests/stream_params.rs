// SPDX-License-Identifier: GPL-3.0-or-later
//! Launch 02: the stream worker's parameter protocol, end to end against the
//! in-tree test CLAP (`tests/fixtures/rusty-test-clap`), whose output is its
//! Level parameter as DC.
use daw_engine::live_plugin::{LiveAudioBlock, PluginTransport};
use daw_engine::live_shm::{
    FLAG_PARAMS_REPORT, FLAG_STATE_REPLY, FLAG_WANT_STATE, HostShm, STATE_SAVED_MARKER,
};
use daw_engine::plugin_params::{
    LiveParamEvent, OPCODE_PARAMS, OPCODE_REFRESH, PluginParamValue, STATUS_PARAMS,
    decode_param_list, decode_param_report, encode_param_events, flags,
};
use std::io::{Read, Write};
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
    spawn_transport(mode, state, None)
}

fn spawn_transport(
    mode: &str,
    state: Option<&Path>,
    shared: Option<&HostShm>,
) -> (Worker, Vec<(u32, PluginParamValue, u32)>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_daw-plugin-host"));
    command
        .arg(mode)
        .arg(fixture_clap())
        .arg(rusty_test_clap::PLUGIN_ID)
        .arg("48000");
    if let Some(state) = state {
        command.arg(state);
    }
    if let Some(shared) = shared {
        shared.configure_child(&mut command).unwrap();
        command.env("RUSTY_TEST_CLAP_LARGE_STATE", "1");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut ready = [0_u8; 9];
    output.read_exact(&mut ready).unwrap();
    assert_eq!(ready[0], b'R');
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
        let (mut worker, _) = spawn_transport(mode, None, Some(&ring));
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
        assert_eq!(
            ring.output_flags(sequence),
            FLAG_PARAMS_REPORT | FLAG_STATE_REPLY
        );
        let values = decode_param_report(&read_sized(&mut worker.output)).unwrap();
        assert!(
            values
                .iter()
                .any(|value| value.id == 7 && value.value == 0.75)
        );
        let mut marker = [0];
        worker.output.read_exact(&mut marker).unwrap();
        assert_eq!(marker, [STATE_SAVED_MARKER]);
        let state = read_sized(&mut worker.output);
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

fn read_sized(output: &mut ChildStdout) -> Vec<u8> {
    let mut length = [0_u8; 4];
    output.read_exact(&mut length).unwrap();
    let mut payload = vec![0_u8; u32::from_le_bytes(length) as usize];
    output.read_exact(&mut payload).unwrap();
    payload
}

struct Reply {
    left: Vec<f32>,
    state: Option<Vec<u8>>,
    report: Vec<PluginParamValue>,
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
    let state = (status[0] & 1 != 0).then(|| read_sized(&mut worker.output));
    let report = if status[0] & STATUS_PARAMS != 0 {
        decode_param_report(&read_sized(&mut worker.output)).unwrap()
    } else {
        Vec::new()
    };
    Reply {
        left,
        state,
        report,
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
    let state = block(&mut worker, 1, &[], false)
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
