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
/// The attack the crossfade correlation is measured over: 0.2 s of stereo.
const ATTACK_VALUES: usize = 8820 * 2;

/// One recording as interleaved stereo.
fn decode(name: &str) -> Vec<i16> {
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
    let mut all = Vec::new();
    let mut count = 0;
    while count < frames {
        let packet = format.next_packet().expect(name);
        let audio = decoder.decode(&packet).expect(name);
        assert_eq!(audio.spec().channels.count(), 2);
        let mut pcm = SampleBuffer::<i16>::new(audio.capacity() as u64, *audio.spec());
        pcm.copy_interleaved_ref(audio);
        count += (pcm.len() / 2) as u64;
        all.extend_from_slice(pcm.samples());
    }
    assert_eq!(count, frames);
    all
}

/// How alike two recordings are while they attack: 1 is the same wave, 0 is
/// unrelated. Held above -0.5 so a crossfade's gain stays bounded.
fn correlation(a: &[i16], b: &[i16]) -> f32 {
    let (mut ab, mut aa, mut bb) = (0., 0., 0.);
    for (&a, &b) in a.iter().zip(b).take(ATTACK_VALUES) {
        let (a, b) = (f64::from(a), f64::from(b));
        ab += a * b;
        aa += a * a;
        bb += b * b;
    }
    ((ab / f64::sqrt(aa * bb)) as f32).clamp(-0.5, 1.)
}

fn main() {
    println!("cargo:rerun-if-changed={SAMPLES}");
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("tines.pcm");
    let mut out = BufWriter::new(File::create(path).unwrap());
    // Each of five layers has fifteen regions in upstream SFZ order.
    // The upper register shares some samples across velocity bands.
    // The header holds 75 start/end pairs, then for each region its
    // correlation with the same zone one layer up.
    let mut index = Vec::new();
    let mut recordings = HashMap::new();
    let names: Vec<_> = include_str!("../daw-engine/assets/tines/regions.txt")
        .lines()
        .collect();
    out.seek_relative(75 * 8 + 75 * 4).unwrap();
    for &name in &names {
        let (start, end, _) = recordings.entry(name).or_insert_with(|| {
            let start = out.stream_position().unwrap() as u32;
            let pcm = decode(name);
            for value in &pcm {
                out.write_all(&value.to_le_bytes()).unwrap();
            }
            (start, out.stream_position().unwrap() as u32, pcm)
        });
        index.extend([*start, *end]);
    }
    assert_eq!(index.len(), 150);
    assert_eq!(recordings.len(), 65);
    out.rewind().unwrap();
    for offset in index {
        out.write_all(&offset.to_le_bytes()).unwrap();
    }
    for (region, name) in names.iter().enumerate() {
        let above = names.get(region + 15).unwrap_or(name);
        let alike = correlation(&recordings[name].2, &recordings[above].2);
        out.write_all(&alike.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
}
