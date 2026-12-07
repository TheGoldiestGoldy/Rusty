// SPDX-License-Identifier: GPL-3.0-or-later
//! Load an SFZ instrument the way Rusty's MULTI-SAMPLER does, report what it
//! supports, and optionally render a short test phrase to a WAV file.
//!
//!     rusty-sfz-check INSTRUMENT.sfz [--render out.wav] [--json]
//!
//! The phrase is a velocity sweep on middle C, a C major chord held with the
//! sustain pedal, a fast repeated note (round robins), then each mapped key once. It measures load
//! time, decoded memory and render speed, so performance can be compared
//! between instruments and builds.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use daw_engine::Instrument;
use daw_engine::multisample::{
    LoadProgress, MultiSamplerInstrument, MultiSamplerShared, load_multisample,
};

const RATE: u32 = 48_000;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: rusty-sfz-check INSTRUMENT.sfz [--render out.wav] [--json]");
        std::process::exit(2);
    };
    let mut render_to = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--render" => render_to = args.next().map(PathBuf::from),
            "--json" => json = true,
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let progress = LoadProgress::default();
    let started = Instant::now();
    let set = match load_multisample(&path, None, &progress) {
        Ok(set) => Arc::new(set),
        Err(error) => {
            eprintln!("FAILED: {error}");
            std::process::exit(1);
        }
    };
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let shared = MultiSamplerShared::new(&daw_core::MultiSamplerState::default());
    let mut inst = MultiSamplerInstrument::new(RATE, Arc::clone(&set), shared);

    // Test phrase: (frame, event)
    let mut events: Vec<(usize, [u8; 3])> = Vec::new();
    let s = |seconds: f32| (seconds * RATE as f32) as usize;
    for (i, vel) in [20_u8, 50, 80, 110, 127].iter().enumerate() {
        events.push((s(i as f32 * 0.5), [0x90, 60, *vel]));
        events.push((s(i as f32 * 0.5 + 0.4), [0x80, 60, 0]));
    }
    events.push((s(2.6), [0xB0, 64, 127]));
    for (i, note) in [48_u8, 60, 64, 67, 72].iter().enumerate() {
        events.push((s(2.7 + i as f32 * 0.03), [0x90, *note, 90]));
        events.push((s(3.2), [0x80, *note, 0]));
    }
    events.push((s(5.0), [0xB0, 64, 0]));
    for i in 0..8 {
        events.push((s(6.0 + i as f32 * 0.12), [0x90, 62, 100]));
        events.push((s(6.08 + i as f32 * 0.12), [0x80, 62, 0]));
    }
    // Then every mapped key once, so single-drum and narrow instruments that
    // ignore the phrase above are still heard (at most 48 keys).
    let mut keys: Vec<u8> = set
        .zones
        .iter()
        .filter(|z| z.region.on_cc64.is_none())
        .flat_map(|z| z.region.lokey..=z.region.hikey.min(127))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let step = keys.len().div_ceil(48).max(1);
    let sweep: Vec<u8> = keys.into_iter().step_by(step).collect();
    for (i, key) in sweep.iter().enumerate() {
        events.push((s(8.5 + i as f32 * 0.1), [0x90, *key, 100]));
        events.push((s(8.58 + i as f32 * 0.1), [0x80, *key, 0]));
    }
    events.sort_by_key(|e| e.0);
    let total = s(9.5 + sweep.len() as f32 * 0.1);
    let block = 256;
    let mut left = vec![0.0_f32; block];
    let mut right = vec![0.0_f32; block];
    let mut out = Vec::with_capacity(total * 2);
    let mut next = 0;
    let mut peak = 0.0_f32;
    let mut max_voices = 0;
    let render_started = Instant::now();
    let mut frame = 0;
    while frame < total {
        while next < events.len() && events[next].0 < frame + block {
            let [status, a, b] = events[next].1;
            inst.midi_message(0, status, a, b);
            next += 1;
        }
        inst.render(&mut left, &mut right);
        max_voices = max_voices.max(inst.active_voices());
        for (l, r) in left.iter().zip(&right) {
            peak = peak.max(l.abs()).max(r.abs());
            out.push(*l);
            out.push(*r);
        }
        frame += block;
    }
    let render_s = render_started.elapsed().as_secs_f64();
    let realtime_x = (total as f64 / f64::from(RATE)) / render_s.max(1.0e-9);
    let rates: std::collections::BTreeSet<u32> = set.samples.iter().map(|s| s.rate).collect();
    if json {
        println!(
            "{{\"sfz\":{:?},\"regions\":{},\"samples\":{},\"missing\":{},\"memory_mb\":{:.1},\"load_ms\":{:.0},\"render_x_realtime\":{:.1},\"peak\":{:.3},\"max_voices\":{},\"unsupported\":{:?}}}",
            path.display().to_string(),
            set.zones.len(),
            set.samples.len(),
            set.missing.len(),
            set.memory_bytes as f64 / 1.0e6,
            load_ms,
            realtime_x,
            peak,
            max_voices,
            set.unsupported.keys().collect::<Vec<_>>(),
        );
    } else {
        println!("instrument   {}", path.display());
        println!("regions      {}", set.zones.len());
        println!("samples      {} (rates {:?})", set.samples.len(), rates);
        println!("missing      {}", set.missing.len());
        for missing in set.missing.iter().take(5) {
            println!("             {missing}");
        }
        println!(
            "memory       {:.1} MB decoded",
            set.memory_bytes as f64 / 1.0e6
        );
        println!("load         {load_ms:.0} ms");
        println!("render       {realtime_x:.0}x realtime, {max_voices} voices max, peak {peak:.3}");
        if set.unsupported.is_empty() {
            println!("unsupported  none");
        } else {
            println!("unsupported  {:?}", set.unsupported);
        }
        for note in &set.approximations {
            println!("approximate  {note}");
        }
    }
    if peak <= 1.0e-4 {
        eprintln!("FAILED: the test phrase was silent");
        std::process::exit(1);
    }
    if let Some(target) = render_to {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&target, spec).expect("create wav");
        for v in out {
            writer.write_sample(v).expect("write wav");
        }
        writer.finalize().expect("finish wav");
        println!("rendered     {}", target.display());
    }
}
