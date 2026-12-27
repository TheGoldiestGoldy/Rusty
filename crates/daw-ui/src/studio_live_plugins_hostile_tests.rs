// SPDX-License-Identifier: GPL-3.0-or-later
//! Everything a plug-in worker sends after its audio. The process may be
//! broken or hostile: any bytes, lengths or counts must end in a refusal or a
//! bounded, finite value, never a panic or an endless wait.
use super::*;
use daw_engine::live_plugin::{MAX_PLUGIN_STATE_BYTES, encode_worker_ready, live_plugin_pair};
use daw_engine::plugin_editor::{Notice, STATUS_NOTICES, encode_notices};
use daw_engine::plugin_params::{
    PluginParamInfo, PluginParamValue, STATUS_PARAM_LIST, STATUS_PARAMS, encode_param_list,
    encode_param_report,
};
use std::os::unix::net::UnixStream;

#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
use hostile::{damage_bytes, survive_every};

const WAIT: Duration = Duration::from_millis(100);

/// A worker that wrote `bytes` and then closed its end.
fn worker(bytes: &[u8]) -> UnixStream {
    let (app, mut plugin) = UnixStream::pair().unwrap();
    plugin.write_all(bytes).unwrap();
    app.set_nonblocking(true).unwrap();
    app
}

fn sized(out: &mut Vec<u8>, payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

/// A status byte and every trailer it can announce.
fn reply() -> Vec<u8> {
    let info = PluginParamInfo {
        id: 4,
        name: "Gain".into(),
        module: String::new(),
        min: 0.0,
        max: 1.0,
        default: 0.5,
        flags: 1,
        steps: 0,
    };
    let value = PluginParamValue {
        id: 4,
        value: 0.5,
        text: "-6 dB".into(),
    };
    let mut bytes = vec![STATUS_PARAM_LIST | STATUS_PARAMS | STATUS_NOTICES | 1];
    sized(&mut bytes, &encode_param_list(&[(info, value.clone())]));
    sized(&mut bytes, b"native state");
    sized(&mut bytes, &encode_param_report(&[value]));
    encode_notices(&[Notice { kind: 5, value: 4 }; 3], &mut bytes);
    bytes
}

/// Damage, or a length that lies.
fn lie(bytes: &mut Vec<u8>, rng: &mut hostile::Rng) {
    if rng.below(2) == 0 {
        damage_bytes(bytes, rng);
    } else if bytes.len() > 4 {
        let lies = [
            0,
            1,
            255,
            1 << 20,
            (1 << 20) + 1,
            (8 << 20) + 1,
            MAX_PLUGIN_STATE_BYTES as u32 + 1,
            0x7FFF_FFFF,
            u32::MAX,
        ];
        let at = rng.below(bytes.len() - 4);
        bytes[at..at + 4].copy_from_slice(&lies[rng.below(lies.len())].to_le_bytes());
    }
}

fn check(control: &LivePluginControl) {
    control.with_params(|table| {
        assert!(table.params.iter().all(|p| (0.0..=1.0).contains(&p.value)));
    });
}

#[test]
fn a_damaged_reply_is_refused_or_bounded() {
    let valid = reply();
    let (_effect, plugin) = live_plugin_pair();
    let control = plugin.control();
    let read = |bytes: &[u8]| {
        let Some((&status, trailers)) = bytes.split_first() else {
            return false;
        };
        let mut pending = Some(PendingState::new(1));
        let whole =
            read_reply_trailers(&mut worker(trailers), status, &control, WAIT, &mut pending);
        check(&control);
        whole
    };
    assert!(read(&valid), "a whole reply is read");
    survive_every(
        4,
        "worker reply",
        |rng| {
            let mut bytes = valid.clone();
            lie(&mut bytes, rng);
            bytes
        },
        |bytes| {
            read(bytes);
        },
    );
}

#[test]
fn a_damaged_state_or_handshake_reply_is_refused_or_bounded() {
    let (_effect, plugin) = live_plugin_pair();
    let control = plugin.control();
    let mut state = vec![daw_engine::live_shm::STATE_SAVED_MARKER];
    sized(&mut state, b"native state");
    let mut pending = Some(PendingState::new(1));
    assert!(deliver_shm_state(
        &mut worker(&state),
        &control,
        &mut pending
    ));
    let ready = encode_worker_ready(PluginTiming {
        latency: 12,
        tail: 34,
    });
    assert!(read_live_worker_ready(&mut worker(&ready), WAIT).is_ok());
    survive_every(
        4,
        "worker state and handshake",
        |rng| {
            let mut bytes = if rng.below(2) == 0 {
                state.clone()
            } else {
                ready.to_vec()
            };
            lie(&mut bytes, rng);
            bytes
        },
        |bytes| {
            let mut pending = Some(PendingState::new(1));
            deliver_shm_state(&mut worker(bytes), &control, &mut pending);
            assert!(pending.is_none(), "the save is always answered");
            let _ = read_live_worker_ready(&mut worker(bytes), WAIT);
            let mut timing = PluginTiming::default();
            read_plugin_timing(&mut worker(bytes), &control, WAIT, &mut timing);
        },
    );
}

#[test]
fn a_worker_that_stops_halfway_is_given_up_on() {
    let (_effect, plugin) = live_plugin_pair();
    let control = plugin.control();
    let (mut app, mut held) = UnixStream::pair().unwrap();
    app.set_nonblocking(true).unwrap();
    // A length with no payload, from a process that stays alive.
    held.write_all(&64_u32.to_le_bytes()).unwrap();
    let mut pending = None;
    assert!(!read_reply_trailers(
        &mut app,
        STATUS_PARAMS,
        &control,
        Duration::from_millis(20),
        &mut pending
    ));
}

#[test]
fn a_late_state_continuation_cannot_keep_the_bridge_waiting() {
    use daw_engine::live_shm::STATE_SAVED_MARKER;
    use daw_engine::plugin_state_parts::STATE_PART_BYTES;

    let completed = [false, true].map(|shared| {
        let (_effect, plugin) = live_plugin_pair();
        let control = plugin.control();
        let (mut app, mut child) = UnixStream::pair().unwrap();
        app.set_nonblocking(true).unwrap();
        let write = std::thread::spawn(move || {
            let frame = vec![3; STATE_PART_BYTES];
            if shared {
                child.write_all(&[STATE_SAVED_MARKER]).unwrap();
            }
            child
                .write_all(&((STATE_PART_BYTES + 1) as u32).to_le_bytes())
                .unwrap();
            child.write_all(&frame).unwrap();
            child
        });
        let mut pending = Some(PendingState::new(1));
        assert!(if shared {
            deliver_shm_state(&mut app, &control, &mut pending)
        } else {
            read_reply_trailers(&mut app, 1, &control, WAIT, &mut pending)
        });
        let _child = write.join().unwrap();
        assert!(pending.is_some());
        std::thread::sleep(STATE_TIMEOUT);
        // Even a well-formed control reply without state must not extend
        // the transaction or make the bridge accept a future capture.
        let live = read_reply_trailers(&mut app, 0, &control, WAIT, &mut pending);
        (live, pending.is_some())
    });
    assert_eq!(completed, [(false, false); 2], "pipe and shared memory");
}

#[test]
fn reply_audio_is_always_finite() {
    let mut bytes = Vec::new();
    for sample in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5] {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    let mut frames = [StereoFrame::ZERO; LIVE_BLOCK];
    decode_reply_audio(&bytes, &mut frames);
    assert_eq!((frames[0].left, frames[0].right), (0.0, 0.0));
    assert_eq!((frames[1].left, frames[1].right), (0.0, 0.5));
}

#[test]
fn a_large_state_arrives_over_several_replies() {
    use daw_engine::plugin_state_parts::{OutgoingState, STATE_PART_BYTES};
    let (_effect, plugin) = live_plugin_pair();
    let control = plugin.control();
    let saved: Vec<u8> = (0..3 * STATE_PART_BYTES - 5)
        .map(|at| (at % 251) as u8)
        .collect();
    let (mut app, mut held) = UnixStream::pair().unwrap();
    app.set_nonblocking(true).unwrap();
    let mut outgoing = OutgoingState::new(saved.clone()).unwrap();
    let writer = std::thread::spawn(move || {
        loop {
            let mut part = Vec::new();
            let last = outgoing.write_part(&mut part);
            held.write_all(&part).unwrap();
            if last {
                return held;
            }
        }
    });
    std::thread::scope(|scope| {
        let save = scope.spawn(|| control.capture_state(Duration::from_secs(5)));
        let mut pending = None;
        while !claim_state_request(&control, &mut pending) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut replies = 0;
        while pending.is_some() {
            let wait = Duration::from_secs(5);
            assert!(read_reply_trailers(
                &mut app,
                1,
                &control,
                wait,
                &mut pending
            ));
            replies += 1;
        }
        assert_eq!(replies, 3);
        assert!(save.join().unwrap().unwrap() == saved);
    });
    drop(writer.join().unwrap());
}
