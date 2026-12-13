// SPDX-License-Identifier: GPL-3.0-or-later
//! Agent 370: print the measured values behind each kernel acceptance row
//! (the unit tests assert the limits; this reports the numbers). Same
//! stimuli as the tests in `crates/daw-engine/src/effects/dynamics370/`.

#[path = "../../crates/daw-engine/src/effects/dynamics370/mod.rs"]
#[allow(dead_code, unused_imports)]
mod dynamics370;

use dynamics370::common::{PeakHold, level_db};
use dynamics370::deess::{DeEss, DeEssControls};
use dynamics370::gate::{Gate, GateControls, MIN_RELEASE_MS};
use dynamics370::glue::{Glue, GlueControls, RATIOS, glue_reduction_db};
use dynamics370::multiband::{Multiband, MultibandControls};
use dynamics370::transient::{Transient, TransientControls};

const RATES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];

fn sine(freq: f32, rate: u32, i: usize, amp: f32) -> f32 {
    let phase = std::f64::consts::TAU * f64::from(freq) * i as f64 / f64::from(rate);
    (phase.sin() as f32) * amp
}

fn rms(samples: &[f32]) -> f32 {
    let sum: f64 = samples.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    (sum / samples.len().max(1) as f64).sqrt() as f32
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-12).log10()
}

fn tone(samples: &[f32], freq: f32, rate: u32) -> f32 {
    let n = samples.len();
    let (mut re, mut im, mut wsum) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (i, &x) in samples.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let p = std::f64::consts::TAU * f64::from(freq) * i as f64 / f64::from(rate);
        re += f64::from(x) * w * p.cos();
        im += f64::from(x) * w * p.sin();
        wsum += w;
    }
    (2.0 * (re * re + im * im).sqrt() / wsum) as f32
}

fn gate_release() {
    println!("\n## GATE release step (DC 0 dBFS carrier, key 1 kHz -6 dBFS off at 100 ms)");
    println!("| rate | release ms | max step | max step dBFS | final gain |");
    println!("| --- | --- | --- | --- | --- |");
    for rate in RATES {
        for release_ms in [MIN_RELEASE_MS, 150.0] {
            let mut gate = Gate::new(rate, 0.0);
            let c = GateControls {
                threshold_db: -30.0,
                hysteresis_db: 4.0,
                hold_ms: 10.0,
                release_ms,
                ..GateControls::default()
            };
            let key_on = (0.1 * rate as f32) as usize;
            let mut key = PeakHold::new(rate);
            let mut last: Option<f32> = None;
            let mut step = 0.0_f32;
            for i in 0..key_on + 3 * rate as usize {
                let k = if i < key_on {
                    sine(1000.0, rate, i, 0.5)
                } else {
                    0.0
                };
                let y = gate.process_keyed([1.0, 1.0], key.next(k.abs()), &c)[0];
                if i + 1 >= key_on {
                    if let Some(prev) = last {
                        step = step.max((y - prev).abs());
                    }
                    last = Some(y);
                }
            }
            println!(
                "| {rate} | {release_ms} | {step:.6} | {:.1} | {} |",
                db(step),
                gate.gain()
            );
        }
    }
}

fn multiband_flatness() {
    println!("\n## MULTIBAND unity reconstruction, worst |deviation| over 94 sine frequencies");
    println!("| rate | f1 / f2 Hz | worst dB |");
    println!("| --- | --- | --- |");
    for rate in RATES {
        for (f1, f2) in [(200.0_f32, 2500.0_f32), (40.0, 400.0), (1000.0, 16_000.0)] {
            let c = MultibandControls {
                crossover_low_hz: f1,
                crossover_high_hz: f2,
                ..MultibandControls::default()
            };
            let top = 0.45 * rate as f32;
            let mut freqs: Vec<f32> = (0..60)
                .map(|i| 20.0 * (top / 20.0).powf(i as f32 / 59.0))
                .collect();
            for centre in [f1, f2] {
                for k in -8..=8 {
                    freqs.push(centre * 2_f32.powf(k as f32 / 16.0));
                }
            }
            let mut worst = 0.0_f32;
            for freq in freqs {
                let mut device = Multiband::new(rate, &c);
                let settle = (rate as f32 * 0.25).max(8.0 * rate as f32 / freq) as usize;
                let span = (rate as f32 * 0.1).max(20.0 * rate as f32 / freq) as usize;
                let (mut inp, mut out) = (Vec::new(), Vec::new());
                for i in 0..settle + span {
                    let x = sine(freq, rate, i, 0.5);
                    let y = device.process([x, x], &c)[0];
                    if i >= settle {
                        inp.push(x);
                        out.push(y);
                    }
                }
                worst = worst.max((db(rms(&out)) - db(rms(&inp))).abs());
            }
            println!("| {rate} | {f1} / {f2} | {worst:.5} |");
        }
    }
}

fn transient_hits() {
    println!("\n## TRANSIENT on a 180 Hz hit every 250 ms over a 523 Hz pad (8th hit)");
    println!("| rate | control | onset 0-5 ms dB | tail 150-240 ms dB |");
    println!("| --- | --- | --- | --- |");
    for rate in RATES {
        let hit = |i: usize| {
            let period = rate as usize / 4;
            let t = (i % period) as f32 / rate as f32;
            sine(180.0, rate, i % period, 0.8) * (-t / 0.04).exp() + sine(523.0, rate, i, 0.05)
        };
        let render = |c: TransientControls| {
            let mut d = Transient::new(rate);
            (0..rate as usize * 2)
                .map(|i| d.process([hit(i), hit(i)], &c)[0])
                .collect::<Vec<f32>>()
        };
        let dry = render(TransientControls::default());
        let start = rate as usize / 4 * 7;
        let onset = start..start + rate as usize / 200;
        let tail = start + rate as usize * 15 / 100..start + rate as usize * 24 / 100;
        for (name, c) in [
            (
                "attack +100 %",
                TransientControls {
                    attack: 1.0,
                    sustain: 0.0,
                },
            ),
            (
                "attack -100 %",
                TransientControls {
                    attack: -1.0,
                    sustain: 0.0,
                },
            ),
            (
                "sustain +50 %",
                TransientControls {
                    attack: 0.0,
                    sustain: 0.5,
                },
            ),
        ] {
            let wet = render(c);
            println!(
                "| {rate} | {name} | {:+.2} | {:+.2} |",
                db(rms(&wet[onset.clone()])) - db(rms(&dry[onset.clone()])),
                db(rms(&wet[tail.clone()])) - db(rms(&dry[tail.clone()])),
            );
        }
    }
}

fn glue_curve() {
    println!("\n## GLUE steady 100 Hz sine at -6 dBFS peak, threshold -20 dB");
    println!("| rate | ratio | static dB | measured dB |");
    println!("| --- | --- | --- | --- |");
    for rate in RATES {
        for ratio in RATIOS {
            let c = GlueControls {
                threshold_db: -20.0,
                ratio,
                attack_ms: 10.0,
                release_ms: 50.0,
                ..GlueControls::default()
            };
            let mut glue = Glue::new(rate);
            for i in 0..rate as usize {
                let x = sine(100.0, rate, i, 0.5);
                glue.process([x, x], &c);
            }
            println!(
                "| {rate} | {ratio}:1 | {:.3} | {:.3} |",
                glue_reduction_db(level_db(0.5), -20.0, ratio, 24.0),
                glue.reduction_db()
            );
        }
    }
}

fn deess_split() {
    println!(
        "\n## DE-ESS 300 Hz at -12 dBFS + 7 kHz at -6 dBFS, split 4 kHz, threshold -30, range 24"
    );
    println!("| rate | reduction dB | 300 Hz change dB | 7 kHz change dB | listen 300 Hz dBFS |");
    println!("| --- | --- | --- | --- | --- |");
    for rate in RATES {
        let voice = |i: usize| sine(300.0, rate, i, 0.25) + sine(7000.0, rate, i, 0.5);
        let render = |listen: bool| {
            let c = DeEssControls {
                frequency_hz: 4000.0,
                threshold_db: -30.0,
                range_db: 24.0,
                listen,
            };
            let mut d = DeEss::new(rate, &c);
            let out: Vec<f32> = (0..rate as usize)
                .map(|i| d.process([voice(i), voice(i)], &c)[0])
                .collect();
            (out, d.reduction_db())
        };
        let (out, red) = render(false);
        let tail = &out[rate as usize / 2..];
        let (listen, _) = render(true);
        println!(
            "| {rate} | {red:.2} | {:+.3} | {:+.2} | {:.1} |",
            db(tone(tail, 300.0, rate)) - db(0.25),
            db(tone(tail, 7000.0, rate)) - db(0.5),
            db(tone(&listen[rate as usize / 2..], 300.0, rate)),
        );
    }
}

fn main() {
    gate_release();
    transient_hits();
    glue_curve();
    multiband_flatness();
    deess_split();
}
