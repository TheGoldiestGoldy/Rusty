// SPDX-License-Identifier: GPL-3.0-or-later
// The vendored PulseAudio client, against a server in this process.
// See third_party/pulseaudio/RUSTY-PATCH.md.

use super::*;
use crate::studio::test_cpu::thread_cpu_time;
use futures::executor::block_on;
use pulseaudio::protocol as wire;

const CHANNEL: u32 = 7;
const PATIENCE: Duration = Duration::from_secs(20);

/// Connect a client and open one recording stream. `received` runs on the
/// client's own thread. Returns the server's end of the socket.
fn record_stream(
    received: impl FnMut(&[u8]) + Send + 'static,
) -> (UnixStream, pulseaudio::RecordStream) {
    let (client_end, mut server) = UnixStream::pair().unwrap();
    let setup = std::thread::spawn(move || {
        let version = wire::MAX_VERSION;
        let mut reader = io::BufReader::new(server.try_clone().unwrap());
        let (seq, _) = wire::read_command_message(&mut reader, version).unwrap();
        let auth = wire::AuthReply {
            version,
            ..Default::default()
        };
        wire::write_reply_message(&mut server, seq, &auth, version).unwrap();
        let (seq, _) = wire::read_command_message(&mut reader, version).unwrap();
        let name = wire::SetClientNameReply { client_id: 1 };
        wire::write_reply_message(&mut server, seq, &name, version).unwrap();
        let (seq, _) = wire::read_command_message(&mut reader, version).unwrap();
        let stream = wire::CreateRecordStreamReply {
            channel: CHANNEL,
            ..Default::default()
        };
        wire::write_reply_message(&mut server, seq, &stream, version).unwrap();
        server
    });
    let client = pulseaudio::Client::new_unix(c"rusty test", client_end, None::<&[u8]>).unwrap();
    let params = wire::RecordStreamParams {
        sample_spec: wire::SampleSpec {
            format: wire::SampleFormat::S16Le,
            sample_rate: 48_000,
            channels: 2,
        },
        channel_map: wire::ChannelMap::stereo(),
        ..Default::default()
    };
    let stream = block_on(client.create_record_stream(params, received)).unwrap();
    (setup.join().unwrap(), stream)
}

fn packet(data: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    wire::write_memblock(&mut bytes, CHANNEL, data, 0).unwrap();
    bytes
}

#[test]
fn a_small_packet_does_not_clear_the_read_buffer() {
    const PACKETS: usize = 400;
    let (done, handled) = mpsc::channel();
    let (mut server, _stream) = record_stream(move |_| {
        let _ = done.send(thread_cpu_time());
    });
    let bytes = packet(&[0; 64]);
    // The next packet waits for this one, so each costs its own reads.
    let mut times = Vec::new();
    for _ in 0..=PACKETS {
        server.write_all(&bytes).unwrap();
        times.push(handled.recv_timeout(PATIENCE).unwrap());
    }
    let used = times[PACKETS] - times[0];

    let mut buffer = vec![0_u8; 1024 * 1024];
    let started = thread_cpu_time();
    for _ in 0..PACKETS {
        std::hint::black_box(&mut buffer).fill(0);
    }
    let clearing = thread_cpu_time() - started;
    // Clearing before each read costs at least two of these per packet.
    assert!(
        used < clearing * 3 / 2,
        "{PACKETS} packets took {used:?}; clearing 1 MiB as often takes {clearing:?}"
    );
}

#[test]
fn recorded_audio_survives_any_split_of_the_byte_stream() {
    let (heard, received) = mpsc::channel();
    let (mut server, _stream) = record_stream(move |data| {
        let _ = heard.send(data.to_vec());
    });
    let sound = |len: usize, seed: usize| -> Vec<u8> {
        (0..len).map(|at| (at * 31 + seed) as u8).collect()
    };
    // The third is longer than the read buffer, so the buffer has to grow.
    let packets: Vec<_> = [1, 4096, 3 * 1024 * 1024 + 17, 5, 900]
        .into_iter()
        .enumerate()
        .map(|(seed, len)| sound(len, seed))
        .collect();
    let bytes: Vec<u8> = packets.iter().flat_map(|data| packet(data)).collect();
    for part in [bytes.len(), 65_537] {
        for chunk in bytes.chunks(part) {
            server.write_all(chunk).unwrap();
        }
        for data in &packets {
            assert!(received.recv_timeout(PATIENCE).unwrap() == *data);
        }
    }
    // Headers arrive one byte at a time.
    let (first, second) = (sound(3, 1), sound(40, 2));
    for byte in [packet(&first), packet(&second)].concat() {
        server.write_all(&[byte]).unwrap();
    }
    assert_eq!(received.recv_timeout(PATIENCE).unwrap(), first);
    assert_eq!(received.recv_timeout(PATIENCE).unwrap(), second);
}
