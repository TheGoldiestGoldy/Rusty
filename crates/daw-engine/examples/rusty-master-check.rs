// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline Q39 comparison. Run cargo run -p daw-engine --example rusty-master-check -- MIX [REFERENCE].
//! Both sources are decoded locally at 48 kHz. Only attenuation is proposed for monitoring.
use daw_engine::{
    AudioLoadError, LoudnessMeter, StereoFrame, TruePeakMeter, audio_file::decode_to_chunks,
};
use std::path::Path;
const RATE: u32 = 48_000;
#[derive(Debug)]
struct Reading {
    lufs: Option<f64>,
    peak: f64,
    frames: u64,
}
fn measure(path: &Path) -> Result<Reading, AudioLoadError> {
    let mut meter = LoudnessMeter::new(RATE);
    let mut peak = TruePeakMeter::new(RATE);
    let mut buf = Vec::with_capacity(8192);
    let frames = decode_to_chunks(path, RATE, |block: &[StereoFrame]| {
        for part in block.chunks(4096) {
            buf.clear();
            for x in part {
                if !x.left.is_finite() || !x.right.is_finite() {
                    return Err(AudioLoadError::Decode("nonfinite signal".into()));
                }
                buf.extend_from_slice(&[x.left, x.right]);
            }
            meter.push(&buf);
            peak.push(part);
        }
        Ok(())
    })?;
    let p = f64::from(peak.peaks().0);
    let lufs = meter.integrated_lufs();
    if !p.is_finite() || lufs.is_some_and(|x| !x.is_finite()) {
        return Err(AudioLoadError::Decode("invalid measurement".into()));
    }
    Ok(Reading {
        frames,
        lufs,
        peak: p,
    })
}
fn match_trim(a: &Reading, b: &Reading) -> Option<(f64, f64)> {
    let (x, y) = (a.lufs?, b.lufs?);
    let target = x.min(y);
    Some((target - x, target - y))
}
fn show(name: &str, r: &Reading) {
    println!(
        "{name} · {:.2} s at 48 kHz",
        r.frames as f64 / f64::from(RATE)
    );
    if r.peak > 0.0 {
        let db = 20.0 * r.peak.log10();
        println!("True peak {db:.2} dBTP");
        if db > -1.0 {
            println!(
                "Check peaks before delivery. Reaching -1 dBTP would require {:.2} dB attenuation.",
                db + 1.0
            );
        }
    }
    match r.lufs {
        Some(v) => println!("{v:.2} LUFS integrated"),
        None => println!("Insufficient gated signal. No loudness recommendation."),
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !(1..=2).contains(&args.len()) {
        return Err("Expected MIX [REFERENCE]".into());
    }
    let a = measure(Path::new(&args[0]))?;
    show("Mix", &a);
    if let Some(path) = args.get(1) {
        let b = measure(Path::new(path))?;
        show("Reference", &b);
        if let Some((x, y)) = match_trim(&a, &b) {
            println!(
                "Listening trim only, for comparable passages: mix {x:.2} dB, reference {y:.2} dB. No changes written."
            );
        } else {
            println!("Cannot level-match these files.");
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(amplitude: f32, frames: u32) -> Reading {
        let p = std::env::temp_dir().join(format!(
            "rusty-q39-{}-{}-{frames}.wav",
            std::process::id(),
            amplitude.to_bits()
        ));
        let file = std::fs::File::create_new(&p).unwrap();
        let mut wav = hound::WavWriter::new(
            std::io::BufWriter::new(file),
            hound::WavSpec {
                channels: 2,
                sample_rate: RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for i in 0..frames {
            let x = amplitude * (std::f32::consts::TAU * (i % 48) as f32 / 48.0).sin();
            for _ in 0..2 {
                wav.write_sample(x).unwrap();
            }
        }
        wav.finalize().unwrap();
        let bytes = std::fs::read(&p).unwrap();
        let r = measure(&p).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), bytes);
        std::fs::remove_file(p).unwrap();
        r
    }
    #[test]
    fn measured_six_db_match() {
        let a = fixture(0.5, RATE);
        let b = fixture(0.25, RATE);
        assert_eq!(a.frames, u64::from(RATE));
        assert!((a.peak - 0.5).abs() < 0.02);
        let (x, y) = match_trim(&a, &b).unwrap();
        assert!((x + 6.0206).abs() < 0.02);
        assert_eq!(y, 0.0);
        assert_eq!(match_trim(&b, &a), Some((y, x)));
    }
    #[test]
    fn silence_refuses_match() {
        let a = fixture(0., RATE);
        assert_eq!(a.lufs, None);
        assert!(match_trim(&a, &a).is_none());
    }
    #[test]
    fn short_region_refuses_match() {
        assert_eq!(fixture(0.3, RATE / 5).lufs, None);
    }
    #[test]
    fn unavailable_file_fails() {
        assert!(measure(Path::new("")).is_err());
    }
    #[test]
    fn equal_level_needs_no_trim() {
        let a = fixture(0.4, RATE);
        let b = fixture(0.4, RATE);
        assert!(a.lufs.is_some());
        assert_eq!(a.lufs, b.lufs);
        assert_eq!(a.frames, b.frames);
        let (x, y) = match_trim(&a, &b).unwrap();
        assert_eq!(x, 0.0);
        assert_eq!(y, 0.0);
    }
    #[test]
    fn quieter_mix_swapped_order_attenuates_reference_only() {
        let mix = fixture(0.15, RATE);
        let reference = fixture(0.6, RATE);
        let (x, y) = match_trim(&mix, &reference).unwrap();
        assert_eq!(x, 0.0);
        assert!((y + 12.0412).abs() < 0.02);
        let (sx, sy) = match_trim(&reference, &mix).unwrap();
        assert_eq!((sx, sy), (y, x));
    }
    #[test]
    fn gated_quiet_reference_refuses_match() {
        let mix = fixture(0.35, RATE);
        let reference = fixture(1.0e-5, RATE);
        assert!(mix.lufs.is_some());
        assert_eq!(reference.frames, u64::from(RATE));
        assert!(reference.peak > 0.0);
        assert!(reference.peak < 1.0e-3);
        assert_eq!(reference.lufs, None);
        assert!(match_trim(&mix, &reference).is_none());
        assert!(match_trim(&reference, &mix).is_none());
        assert!(match_trim(&reference, &reference).is_none());
    }
    #[test]
    fn trims_are_never_positive() {
        let readings = [fixture(0.7, RATE), fixture(0.2, RATE), fixture(0.05, RATE)];
        for a in &readings {
            for b in &readings {
                let (x, y) = match_trim(a, b).unwrap();
                assert!(x.is_finite() && y.is_finite());
                assert!(x <= 0.0);
                assert!(y <= 0.0);
                assert!(x == 0.0 || y == 0.0);
                let (la, lb) = (a.lufs.unwrap(), b.lufs.unwrap());
                assert!(((la + x) - (lb + y)).abs() < 1e-9);
                assert!((la + x - la.min(lb)).abs() < 1e-9);
            }
        }
    }
    #[test]
    fn reading_has_exactly_three_real_fields() {
        let Reading { lufs, peak, frames } = fixture(0.45, RATE * 2);
        assert_eq!(frames, u64::from(RATE) * 2);
        assert!(peak.is_finite());
        assert!((peak - 0.45).abs() < 0.02);
        let v = lufs.unwrap();
        assert!(v.is_finite());
        assert!(v < 0.0);
        assert!(v > -70.0);
    }
    #[test]
    fn duration_does_not_change_steady_level_match() {
        let short = fixture(0.33, RATE);
        let long = fixture(0.33, RATE * 2);
        assert_eq!(long.frames, short.frames * 2);
        assert!((short.peak - long.peak).abs() < 0.02);
        let (x, y) = match_trim(&short, &long).unwrap();
        assert!(x <= 0.0 && y <= 0.0);
        assert!(x.abs() < 0.1);
        assert!(y.abs() < 0.1);
    }
}
