// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline comparison. Same soft strike, hard strike and held chord on each patch.
//! cargo run -p daw-engine --example tines_check -- path/to/new-file.wav
use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};
use std::fs::File;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os().nth(1).ok_or("supply a new WAV path")?;
    let rate = 48000;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::new(std::io::BufWriter::new(File::create_new(path)?), spec)?;
    for (index, preset) in NativeKind::Tines.presets().iter().enumerate() {
        let mut piano = build_native_instrument(
            NativeKind::Tines,
            rate,
            NativeParamStore::new(preset.values),
        );
        let mut peak = 0.0_f32;
        for (notes, velocity, hold, rest) in [
            (&[60][..], 48, 24000, 12000),
            (&[60][..], 119, 24000, 12000),
            (&[48, 55, 60, 64][..], 96, 72000, 48000),
        ] {
            for &key in notes {
                piano.note_on(key, velocity);
            }
            for frames in [hold, rest] {
                let (mut l, mut r) = (vec![0.; frames], vec![0.; frames]);
                piano.render(&mut l, &mut r);
                for x in l.into_iter().zip(r).flat_map(|(a, b)| [a, b]) {
                    peak = peak.max(x.abs());
                    wav.write_sample((x * 32767.).round() as i16)?;
                }
                for &key in notes {
                    piano.note_off(key);
                }
            }
        }
        println!(
            "{:02}s  {}  peak {:.2} dBFS",
            index * 4,
            preset.name,
            20. * peak.log10()
        );
    }
    wav.finalize()?;
    Ok(())
}
