// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline test tones and an isolated chord. No sound device or plug-ins.
//! cargo run -p daw-engine --example june_check -- new.wav [--calibrate]
use daw_core::native_params::june::*;
use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};
use std::fs::File;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os().nth(1).ok_or("supply a new WAV path")?;
    let calibration = std::env::args_os()
        .nth(2)
        .is_some_and(|s| s == "--calibrate");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::new(std::io::BufWriter::new(File::create_new(path)?), spec)?;
    for (index, preset) in PRESETS.iter().enumerate() {
        let mut p = preset.values.to_vec();
        let mut name = preset.name;
        if calibration {
            p.fill(0.0);
            p[RANGE] = 0.5;
            p[AIR] = 0.5;
            p[WIDTH] = 1.0 / 1.8;
            p[GATE] = 1.0;
            p[HP] = 1.0 / 3.0;
            p[LEVEL] = 0.75;
            p[CUT] = 1.0;
            p[SAW] = 1.0;
            name = [
                "saw",
                "square",
                "sub",
                "bass boost",
                "low pass",
                "resonance",
                "chorus I",
                "chorus II",
            ][index];
            match index {
                1 => {
                    p[PULSE] = 1.0;
                    p[SAW] = 0.0;
                }
                2 => {
                    p[SUB] = 1.0;
                    p[SUB_ON] = 1.0;
                    p[SAW] = 0.0;
                }
                3 => p[HP] = 0.0,
                4 => p[CUT] = 0.5,
                5 => {
                    p[CUT] = 0.5;
                    p[RES] = 1.0;
                    p[SAW] = 0.0;
                }
                6 => p[CHORUS] = 0.5,
                7 => p[CHORUS] = 1.0,
                _ => {}
            }
        }
        let mut synth = build_native_instrument(NativeKind::June, 48000, NativeParamStore::new(&p));
        let mut peak = 0.0_f32;
        let mut total = 0.0_f64;
        let events = if calibration {
            [(&[45][..], 216000, 24000), (&[][..], 0, 0)]
        } else {
            [
                (&[48][..], 48000, 12000),
                (&[48, 55, 60, 64][..], 108000, 72000),
            ]
        };
        for (keys, hold, rest) in events {
            for &key in keys {
                synth.note_on(key, 96);
            }
            for (release, count) in [(false, hold), (true, rest)] {
                if release {
                    for &key in keys {
                        synth.note_off(key);
                    }
                }
                let mut l = vec![0.0; count];
                let mut r = l.clone();
                synth.render(&mut l, &mut r);
                for x in l.into_iter().zip(r).flat_map(|(a, b)| [a, b]) {
                    assert!(x.is_finite() && x.abs() <= 1.0);
                    peak = peak.max(x.abs());
                    total += f64::from(x * x);
                    wav.write_sample((x * 32767.0).round() as i16)?;
                }
            }
        }
        println!(
            "{:02}s  {name}  peak {:.2}  RMS {:.2} dBFS",
            5 * index,
            20.0 * peak.log10(),
            10.0 * (total / 480000.0).log10()
        );
    }
    wav.finalize()?;
    Ok(())
}
