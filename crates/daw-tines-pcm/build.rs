// SPDX-License-Identifier: GPL-3.0-or-later
//! Bake jRhodes3d into one shared, read-only PCM table. Never decompress
//! recordings on a key press, graph rebuild or UI thread. The recordings stay
//! with the engine's other bundled sounds.
use std::{
    collections::HashMap,
    env,
    fs::File,
    io::{BufWriter, Seek, Write},
    path::PathBuf,
};
use symphonia::{
    core::{audio::SampleBuffer, io::MediaSourceStream, probe::Hint},
    default::{get_codecs, get_probe},
};

const SAMPLES: &str = "../daw-engine/assets/tines";

fn decode(name: &str, out: &mut impl Write) {
    let source = File::open(format!("{SAMPLES}/{name}")).expect(name);
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut format = get_probe()
        .format(
            Hint::new().with_extension("flac"),
            stream,
            &Default::default(),
            &Default::default(),
        )
        .unwrap()
        .format;
    let params = &format.default_track().unwrap().codec_params;
    assert_eq!(params.sample_rate, Some(44100));
    assert_eq!(params.bits_per_sample, Some(16));
    let frames = params.n_frames.unwrap();
    let mut decoder = get_codecs().make(params, &Default::default()).unwrap();
    let mut count = 0;
    while count < frames {
        let packet = format.next_packet().expect(name);
        let audio = decoder.decode(&packet).expect(name);
        assert_eq!(audio.spec().channels.count(), 2);
        let mut pcm = SampleBuffer::<i16>::new(audio.capacity() as u64, *audio.spec());
        pcm.copy_interleaved_ref(audio);
        count += (pcm.len() / 2) as u64;
        for value in pcm.samples() {
            out.write_all(&value.to_le_bytes()).unwrap();
        }
    }
    assert_eq!(count, frames);
}

fn main() {
    println!("cargo:rerun-if-changed={SAMPLES}");
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("tines.pcm");
    let mut out = BufWriter::new(File::create(path).unwrap());
    // Each of five layers has fifteen regions in upstream SFZ order.
    // The upper register shares some samples across velocity bands.
    let mut index = Vec::new();
    let mut offsets = HashMap::new();
    out.seek_relative(75 * 8).unwrap();
    for name in include_str!("../daw-engine/assets/tines/regions.txt").lines() {
        let (start, end) = *offsets.entry(name).or_insert_with(|| {
            let start = out.stream_position().unwrap() as u32;
            decode(name, &mut out);
            (start, out.stream_position().unwrap() as u32)
        });
        index.extend([start, end]);
    }
    assert_eq!(index.len(), 150);
    assert_eq!(offsets.len(), 65);
    out.rewind().unwrap();
    for offset in index {
        out.write_all(&offset.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
}
