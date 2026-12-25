// SPDX-License-Identifier: GPL-3.0-or-later
//! Either side of the shared region may write anything into it. The host must
//! never take non-finite audio from it, and the worker must refuse a block it
//! cannot trust, before any plug-in code sees it.
use super::*;
use crate::live_plugin::LiveAudioBlock;
use std::os::fd::IntoRawFd;
use std::time::{Duration, Instant};

#[path = "../../daw-core/tests/support/hostile.rs"]
mod hostile;
use hostile::{Rng, survive_every};

fn exchange() -> (HostShm, ChildShm) {
    let (host, fds) = HostShm::create(48_000).expect("shm region");
    let [memfd, ready, done] = [fds.memfd, fds.ready, fds.done]
        .map(|fd| duplicate_child_source(fd).unwrap().into_raw_fd());
    // SAFETY: the duplicates belong solely to the child endpoint.
    let child = unsafe { ChildShm::attach_fds(memfd, ready, done, 48_000) }.expect("child attach");
    (host, child)
}

/// Overwrite a few spans of one slot, the first four header words included.
fn scribble(map: *mut u8, rng: &mut Rng) {
    // SAFETY: slot 0 lies inside the mapping, and no one else runs meanwhile.
    let slot = unsafe { std::slice::from_raw_parts_mut(map.add(slot_offset(0)), SLOT_BYTES) };
    for _ in 0..=rng.below(5) {
        let at = match rng.below(5) {
            0 => rng.below(SLOT_HEADER_BYTES),
            1 => INPUT_TRANSPORT_AT + rng.below(PLUGIN_TRANSPORT_BYTES),
            2 => input_midi_at() + rng.below(16),
            3 => input_params_at() + rng.below(32),
            _ => rng.below(SLOT_BYTES),
        };
        let end = (at + 1 + rng.below(64)).min(SLOT_BYTES);
        let fill = [0x00, 0x7F, 0x80, 0xC0, 0xFF, rng.below(256) as u8][rng.below(6)];
        slot[at..end].fill(fill);
    }
}

#[test]
fn a_scribbled_region_is_a_missed_block_or_finite_audio() {
    let block = LiveAudioBlock::new(0);
    survive_every(
        4,
        "shared memory",
        |rng| rng.below(usize::MAX).to_le_bytes().to_vec(),
        |bytes| {
            let mut rng = Rng(u64::from_le_bytes(bytes.try_into().unwrap()));

            // Host to worker: the worker checks the block before using it.
            let (mut host, mut child) = exchange();
            let sequence = host.publish(&block, 0).expect("free slot");
            scribble(host.map, &mut rng);
            if let Some(job) = child.begin(sequence) {
                assert!(job.transport().is_some());
                let mut events = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
                LiveMidiEvent::decode_packet_into(&job.midi_packet(), &mut events)
                    .expect("validated notes");
                job.finish(0);
            }

            // Worker to host: audio, flags and sequence are all its to write.
            let (mut host, _child) = exchange();
            let sequence = host.publish(&block, 0).expect("free slot");
            scribble(host.map, &mut rng);
            if rng.below(8) != 0 {
                host.slot(0)
                    .header
                    .output_sequence
                    .store(sequence, Ordering::Release);
            }
            assert!(eventfd_write(host.done_event));
            let deadline = Instant::now() + Duration::from_millis(1);
            if let Some(out) = host.wait_done(sequence, deadline) {
                for frame in &out.frames {
                    assert!(frame.left.is_finite() && frame.right.is_finite());
                }
                host.output_flags(sequence);
            }
        },
    );
}
