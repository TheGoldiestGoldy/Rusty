// SPDX-License-Identifier: GPL-3.0-or-later
//! Non-invasive Linux audio diagnostic. Silent by default.
//! Usage:
//!   cargo run -p daw-engine --bin daw-audio-probe
//!   cargo run -p daw-engine --bin daw-audio-probe -- --silent 44100
//!   cargo run -p daw-engine --bin daw-audio-probe -- --tone 48000 pulse
//!   cargo run -p daw-engine --bin daw-audio-probe -- --silent 48000 alsa alsa:plughw:CARD=PCH,DEV=0 256
use std::{
    env,
    sync::{Arc, atomic::Ordering},
    thread,
    time::{Duration, Instant},
};

use daw_engine::{
    AudioDriver, DriverConfig, EngineCommand, GraphBuilder, NodeSpec, Source, StereoFrame,
    driver::{Backend, enumerate_device_names},
};

fn lr_test_frames(sample_rate: u32) -> Arc<[StereoFrame]> {
    let frames = sample_rate as usize * 2;
    (0..frames)
        .map(|frame| {
            let phase = std::f32::consts::TAU * 440.0 * frame as f32 / sample_rate as f32;
            let sample = 0.3 * phase.sin();
            if frame < frames / 2 {
                StereoFrame {
                    left: sample,
                    right: 0.0,
                }
            } else {
                StereoFrame {
                    left: 0.0,
                    right: sample,
                }
            }
        })
        .collect::<Vec<_>>()
        .into()
}

fn lr_test_has_stereo_output(channels: u16) -> bool {
    channels >= 2
}

fn main() {
    let args = env::args().collect::<Vec<_>>();
    if args.len() == 1 {
        println!("Available outputs (CPAL):");
        for (backend, name) in enumerate_device_names() {
            println!("  {backend}: {name}");
        }
        println!(
            "Device enumeration only; use --silent [sample-rate] to validate an actual stream."
        );
        return;
    }
    let lr_test = args[1] == "--lr-test";
    let tone = match args[1].as_str() {
        "--silent" => false,
        "--tone" | "--lr-test" => true,
        other => {
            eprintln!("Unknown mode {other}. Use --silent, --tone or --lr-test.");
            std::process::exit(2);
        }
    };
    let sample_rate = args.get(2).map_or(Ok(44_100), |rate| rate.parse::<u32>());
    let sample_rate = sample_rate.unwrap_or_else(|_| {
        eprintln!("Invalid sample rate");
        std::process::exit(2);
    });
    let backend_preference = match args.get(3).map(String::as_str).unwrap_or("alsa") {
        "pulse" | "pulseaudio" => Backend::PulseAudio,
        "alsa" => Backend::Alsa,
        "jack" => Backend::Jack,
        other => {
            eprintln!("Unknown backend {other}; use pulse, alsa or jack.");
            std::process::exit(2);
        }
    };
    let mut builder = GraphBuilder::new(sample_rate);
    if tone {
        let source = if lr_test {
            Source::Samples {
                frames: lr_test_frames(sample_rate),
                start_frame: 0,
            }
        } else {
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            }
        };
        builder
            .add_node(NodeSpec::audio(1, source))
            .route(1, 999, 1.0);
    }
    builder.add_node(NodeSpec::master(999));
    let graph = builder.build().expect("valid probe graph");
    let config = DriverConfig {
        sample_rate,
        backend_preference,
        device_id: args.get(4).map(|id| {
            id.parse().unwrap_or_else(|err| {
                eprintln!("Invalid device id {id}: {err}");
                std::process::exit(2);
            })
        }),
        buffer_frames: args
            .get(5)
            .and_then(|frames| frames.parse().ok())
            .unwrap_or_else(|| DriverConfig::default().buffer_frames),
        ..DriverConfig::default()
    };
    let mut driver = AudioDriver::start(graph, &config).unwrap_or_else(|err| {
        eprintln!("Unable to open a stream: {err}");
        std::process::exit(1);
    });
    println!("Selected backend: {}", driver.info().backend);
    println!("Selected device: {}", driver.info().device);
    if driver
        .info()
        .device
        .to_ascii_lowercase()
        .contains("digital stereo")
        || driver.info().device.to_ascii_lowercase().contains("iec958")
    {
        eprintln!(
            "ROUTING WARNING: Current output is digital S/PDIF (IEC958), not analog headphones/monitors."
        );
        eprintln!(
            "If listening through the AIR 192|6 headphone/analog outputs, select its Analog Stereo Duplex profile in your sound settings first."
        );
        eprintln!(
            "The DAW will not change your system profile while other audio apps may be using it."
        );
    }
    println!("Sample rate: {} Hz", driver.info().sample_rate);
    println!("Channels: {}", driver.info().channels);
    println!("RT scheduling: {}", driver.info().rt_scheduling);
    println!(
        "Output route: backend={} device={} device_id={} channels={}",
        driver.info().backend,
        driver.info().device,
        driver.info().device_id,
        driver.info().channels,
    );
    println!(
        "Buffer facts: requested={:?} selection={:?} backend={:?}",
        driver.info().requested_fixed_buffer_frames,
        driver.info().buffer_selection,
        driver.info().negotiated_buffer_frames,
    );
    if lr_test && !lr_test_has_stereo_output(driver.info().channels) {
        eprintln!("FAIL: mono output; L/R output test unavailable");
        driver.stop();
        std::process::exit(1);
    }
    let telemetry = driver.controller().telemetry().clone();
    driver
        .controller()
        .immediate(EngineCommand::Play)
        .expect("queue command");
    let mut generated_left = 0.0_f32;
    let mut generated_right = 0.0_f32;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        generated_left = generated_left.max(f32::from_bits(
            telemetry.output_peak_left_bits.load(Ordering::Relaxed),
        ));
        generated_right = generated_right.max(f32::from_bits(
            telemetry.output_peak_right_bits.load(Ordering::Relaxed),
        ));
        thread::sleep(Duration::from_millis(10));
    }
    driver.stop();
    let callbacks = telemetry.callbacks.load(Ordering::Relaxed);
    let rendered = telemetry.rendered_frames.load(Ordering::Relaxed);
    let peak = f32::from_bits(telemetry.output_peak_bits.load(Ordering::Relaxed));
    println!(
        "Callbacks: {callbacks}, rendered output frames: {rendered}, nominal buffer time: {:.2}s",
        rendered as f64 / sample_rate as f64
    );
    println!(
        "Peak generated output: {:.6} ({:.1} dBFS)",
        peak,
        if peak > 0.0 {
            20.0 * peak.log10()
        } else {
            f32::NEG_INFINITY
        }
    );
    let callback_min = telemetry.health.callback_frames_min.load(Ordering::Relaxed);
    let callback_max = telemetry.health.callback_frames_max.load(Ordering::Relaxed);
    println!("Callback frames: {}..={}", callback_min, callback_max,);
    println!("Output buffer time can exceed wall-clock time due to PulseAudio prebuffering.");
    println!("XRuns: not instrumented; callback count alone does not prove glitch-free audio.");
    if callbacks == 0 || rendered == 0 {
        eprintln!("FAIL: backend never invoked our render callback");
        std::process::exit(1);
    }
    if tone && peak <= 0.0 {
        eprintln!("FAIL: callback ran but no nonzero tone samples were generated");
        std::process::exit(1);
    }
    if tone {
        println!("PASS: tone samples generated; audible speaker routing is not confirmed");
    } else {
        println!("PASS: native silent stream callback ran successfully");
    }
    if lr_test {
        println!("L/R generated peaks: left {generated_left:.6}, right {generated_right:.6}");
        println!(
            "L/R guarantee: generated callback peaks only; this does not inspect \
             speaker routing or a server monitor."
        );
        if generated_left <= 0.01 || generated_right <= 0.01 {
            eprintln!("FAIL: low-level L/R test did not generate both separated channels");
            std::process::exit(1);
        }
        println!(
            "PASS: separated left then right test signal generated; stop completed; \
             speaker routing is not confirmed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lr_test_signal_has_exclusive_left_and_right_halves() {
        let frames = lr_test_frames(48_000);
        assert!(frames[..48_000].iter().any(|frame| frame.left.abs() > 0.01));
        assert!(frames[..48_000].iter().all(|frame| frame.right == 0.0));
        assert!(
            frames[48_000..]
                .iter()
                .any(|frame| frame.right.abs() > 0.01)
        );
        assert!(frames[48_000..].iter().all(|frame| frame.left == 0.0));
    }

    #[test]
    fn lr_test_rejects_mono_output() {
        assert!(!lr_test_has_stereo_output(1));
        assert!(lr_test_has_stereo_output(2));
    }
}
