// SPDX-License-Identifier: GPL-3.0-or-later
//! A plug-in worker may be broken or hostile. Every message parser, in both
//! directions, must answer any bytes with an error or a bounded, finite
//! value. The damage is seeded, so a failure prints the case that repeats it.
use daw_engine::StereoFrame;
use daw_engine::live_plugin::{
    LIVE_BLOCK, LIVE_MIDI_CAPACITY, LIVE_MIDI_PACKET_BYTES, LIVE_WORKER_READY_BYTES, LiveMidiEvent,
    PLUGIN_TRANSPORT_BYTES, PluginTiming, PluginTransport, decode_worker_ready,
    encode_worker_ready, live_plugin_pair,
};
use daw_engine::plugin_editor::{
    EditorCommand, MAX_NOTICES, MAX_TITLE_BYTES, Notice, encode_notices, read_notices,
};
use daw_engine::plugin_params::{
    LiveParamEvent, PluginParamInfo, PluginParamTable, PluginParamValue, decode_param_list,
    decode_param_report, encode_param_list, encode_param_report, flags,
};

#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
use hostile::{Rng, damage_bytes, survive, survive_every};

/// A valid message, damaged; now and then nothing but noise.
fn damaged(valid: &[u8], rng: &mut Rng) -> Vec<u8> {
    if rng.below(16) == 0 {
        return (0..rng.below(valid.len() * 2 + 2))
            .map(|_| rng.below(256) as u8)
            .collect();
    }
    let mut bytes = valid.to_vec();
    damage_bytes(&mut bytes, rng);
    bytes
}

/// A fixed-size packet keeps its size: damage, then pad or cut.
fn packet<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut out = [0; N];
    let count = bytes.len().min(N);
    out[..count].copy_from_slice(&bytes[..count]);
    out
}

fn params() -> Vec<(PluginParamInfo, PluginParamValue)> {
    [(1, -24.0, 24.0, 0), (2, 0.0, 4.0, 4), (3, 0.0, 100.0, 0)]
        .into_iter()
        .map(|(id, min, max, steps)| {
            let info = PluginParamInfo {
                id,
                name: format!("Cutoff {id}"),
                module: "Filter/A".into(),
                min,
                max,
                default: min,
                flags: if id == 3 {
                    flags::STEPPED
                } else {
                    flags::AUTOMATABLE
                },
                steps,
            };
            let value = PluginParamValue {
                id,
                value: 0.5,
                text: "half".into(),
            };
            (info, value)
        })
        .collect()
}

fn check_param(info: &PluginParamInfo, value: &PluginParamValue) {
    assert!((0.0..=1.0).contains(&value.value));
    assert!([info.min, info.max, info.default].map(f64::is_finite) == [true; 3]);
    for normalized in [-1.0, 0.0, value.value, 1.0, f64::NAN] {
        let plain = info.to_plain(normalized);
        assert!(plain.is_finite(), "{info:?} {normalized} -> {plain}");
        assert!((0.0..=1.0).contains(&info.to_normalized(plain)));
    }
    assert!((0.0..=1.0).contains(&info.default_normalized()));
}

#[test]
fn damaged_parameter_lists_are_refused_or_finite_and_bounded() {
    let valid = encode_param_list(&params());
    assert_eq!(decode_param_list(&valid).unwrap(), params());
    survive(
        "parameter list",
        |rng| {
            let mut bytes = damaged(&valid, rng);
            // The plug-in's own range is any eight bytes.
            if bytes.len() >= 48 && rng.below(3) == 0 {
                let extreme = [f64::MAX, f64::MIN, f64::INFINITY, f64::NAN, 1e-320];
                for at in [16, 24, 32, 40] {
                    bytes[at..at + 8].copy_from_slice(&extreme[rng.below(5)].to_le_bytes());
                }
            }
            bytes
        },
        |bytes| {
            let Ok(list) = decode_param_list(bytes) else {
                return;
            };
            assert!(list.len() <= bytes.len() / 49 + 1);
            list.iter()
                .for_each(|(info, value)| check_param(info, value));
            let mut table = PluginParamTable::default();
            table.load(list);
        },
    );
}

#[test]
fn damaged_parameter_reports_are_refused_or_finite_and_bounded() {
    let report: Vec<_> = params().into_iter().map(|(_, value)| value).collect();
    let valid = encode_param_report(&report);
    assert_eq!(decode_param_report(&valid).unwrap(), report);
    survive(
        "parameter report",
        |rng| damaged(&valid, rng),
        |bytes| {
            let Ok(values) = decode_param_report(bytes) else {
                return;
            };
            assert!(values.len() <= bytes.len() / 13 + 1);
            assert!(values.iter().all(|v| (0.0..=1.0).contains(&v.value)));
            let mut table = PluginParamTable::default();
            table.load(params());
            table.apply_report(&values);
            assert_eq!(table.params.len(), 3);
        },
    );
}

#[test]
fn damaged_handshakes_are_refused() {
    let timing = PluginTiming {
        latency: 64,
        tail: 4_800,
    };
    let valid = encode_worker_ready(timing);
    assert_eq!(decode_worker_ready(&valid), Ok(timing));
    survive(
        "handshake",
        |rng| damaged(&valid, rng),
        |bytes| {
            let ready = packet::<LIVE_WORKER_READY_BYTES>(bytes);
            if decode_worker_ready(&ready).is_ok() {
                assert_eq!(ready[..8], valid[..8], "only this protocol is accepted");
            }
        },
    );
}

#[test]
fn damaged_notices_and_editor_commands_are_refused_or_bounded() {
    let mut notices = Vec::new();
    encode_notices(&[Notice { kind: 5, value: 9 }; 4], &mut notices);
    assert_eq!(read_notices(&mut notices.as_slice()).unwrap().len(), 4);
    survive(
        "notices",
        |rng| damaged(&notices, rng),
        |mut bytes| {
            if let Ok(found) = read_notices(&mut bytes) {
                assert!(found.len() <= MAX_NOTICES);
            }
        },
    );
    let mut command = Vec::new();
    EditorCommand::Open {
        title: "Synth".into(),
    }
    .encode(&mut command);
    survive(
        "editor command",
        |rng| damaged(&command, rng),
        |mut bytes| {
            if let Ok(EditorCommand::Open { title }) = EditorCommand::read(&mut bytes) {
                // Each bad byte may become a three-byte replacement mark.
                assert!(title.len() <= MAX_TITLE_BYTES * 3);
            }
        },
    );
}

#[test]
fn damaged_block_packets_are_refused_or_within_the_block() {
    let transport = PluginTransport {
        song_pos_beats: 4.0,
        project_frame: 96_000,
        ..PluginTransport::default()
    };
    let valid = transport.encode();
    assert_eq!(PluginTransport::decode(&valid), Ok(transport));
    survive(
        "transport",
        |rng| damaged(&valid, rng),
        |bytes| {
            let Ok(read) = PluginTransport::decode(&packet::<PLUGIN_TRANSPORT_BYTES>(bytes)) else {
                return;
            };
            assert!(read.tempo.is_finite() && read.tempo > 0.0);
            assert!(read.song_pos_beats.is_finite() && read.loop_end_seconds.is_finite());
            assert!(read.time_signature_denominator.is_power_of_two());
        },
    );

    let event = LiveParamEvent {
        offset: 3,
        id: 7,
        value: 0.25,
    };
    assert_eq!(LiveParamEvent::from_wire(&event.to_wire()), Ok(event));
    survive(
        "parameter event",
        |rng| damaged(&event.to_wire(), rng),
        |bytes| {
            if let Ok(event) = LiveParamEvent::from_wire(&packet(bytes)) {
                assert!(usize::from(event.offset) < LIVE_BLOCK);
                assert!((0.0..=1.0).contains(&event.value));
            }
        },
    );

    let mut notes = vec![3, 0];
    for offset in [0, 64, 127] {
        notes.extend_from_slice(&[offset, 60, 100, 1]);
    }
    survive_every(
        4,
        "MIDI packet",
        |rng| damaged(&notes, rng),
        |bytes| {
            let notes = packet::<LIVE_MIDI_PACKET_BYTES>(bytes);
            let mut out = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
            let Ok(count) = LiveMidiEvent::decode_packet_into(&notes, &mut out) else {
                return;
            };
            assert!(count <= LIVE_MIDI_CAPACITY);
            for event in &out[..count] {
                assert!(usize::from(event.offset) < LIVE_BLOCK);
                assert!(event.note < 128 && event.velocity < 128 && event.kind <= 8);
                event.message();
            }
        },
    );
}

/// A worker may claim any latency. The delay history stays bounded, so the
/// claim can never turn into gigabytes.
#[test]
fn an_impossible_latency_claim_does_not_reserve_impossible_memory() {
    let (mut effect, worker) = live_plugin_pair();
    worker.control().set_reported_latency(u32::MAX, u32::MAX);
    assert!(effect.declared_latency_samples() >= u32::MAX as usize);
    for _ in 0..LIVE_BLOCK * 8 {
        let out = effect.process(StereoFrame {
            left: 0.5,
            right: -0.5,
        });
        assert!(out.left.is_finite() && out.right.is_finite());
    }
}
