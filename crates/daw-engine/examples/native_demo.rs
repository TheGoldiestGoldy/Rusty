// SPDX-License-Identifier: GPL-3.0-or-later
//! Render short audition WAVs of the built-in instruments and drum kits.
//!
//! `cargo run -p daw-engine --example native_demo -- OUT_DIR`
//!
//! Writes one 16-bit stereo 48 kHz file per device (a chord progression on
//! three presets) and one per factory drum kit (a two-bar beat). Nothing
//! touches an audio device.
//!
//! `cargo run -p daw-engine --example native_demo -- OUT_DIR --one-shots`
//! instead writes every factory drum voice as its own one-shot WAV, named
//! `<kit>/<voice>.wav` (used by the web tour's playable pads).

use std::{fs, io::Write, path::Path};

use daw_engine::{
    NativeKind, NativeParamStore, StereoFrame, build_native_instrument,
    drum_synth::{factory_kits, render_factory_voice},
};

const RATE: u32 = 48_000;

fn main() -> std::io::Result<()> {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "native-demo".into());
    let out = Path::new(&out);
    fs::create_dir_all(out)?;
    if std::env::args().any(|arg| arg == "--one-shots") {
        for kit in factory_kits() {
            let dir = out.join(slug(kit.name));
            fs::create_dir_all(&dir)?;
            for &(voice, _) in kit.voices {
                let frames = render_factory_voice(kit.name, voice, RATE).unwrap_or_default();
                let name = dir.join(format!("{}.wav", slug(voice)));
                write_wav(&name, &frames)?;
                println!("{}", name.display());
            }
        }
        return Ok(());
    }
    for kind in NativeKind::ALL {
        let mut frames = Vec::new();
        for preset in kind.presets().iter().take(3) {
            frames.extend(play_chords(kind, preset.values));
        }
        let name = out.join(format!("{}.wav", kind.code().to_lowercase()));
        let peak = write_wav(&name, &frames)?;
        println!("{}  raw peak {peak:.2}", name.display());
    }
    for kit in factory_kits() {
        let frames = play_beat(kit.name);
        let name = out.join(format!("{}.wav", kit.name.to_lowercase().replace(' ', "-")));
        let peak = write_wav(&name, &frames)?;
        println!("{}  raw peak {peak:.2}", name.display());
    }
    Ok(())
}

/// Four chords (C, Am, F, G), one second each, then a release tail.
fn play_chords(kind: NativeKind, values: &[f32]) -> Vec<StereoFrame> {
    let store = NativeParamStore::new(values);
    let mut device = build_native_instrument(kind, RATE, store);
    let chords: [[u8; 4]; 4] = [
        [48, 60, 64, 67],
        [45, 57, 60, 64],
        [41, 57, 60, 65],
        [43, 55, 59, 62],
    ];
    let mut out = Vec::new();
    let mut left = vec![0.0_f32; RATE as usize];
    let mut right = vec![0.0_f32; RATE as usize];
    for chord in chords {
        for note in chord {
            device.note_on(note, 96);
        }
        device.render(
            &mut left[..RATE as usize * 3 / 4],
            &mut right[..RATE as usize * 3 / 4],
        );
        push(
            &mut out,
            &left[..RATE as usize * 3 / 4],
            &right[..RATE as usize * 3 / 4],
        );
        for note in chord {
            device.note_off(note);
        }
        device.render(
            &mut left[..RATE as usize / 4],
            &mut right[..RATE as usize / 4],
        );
        push(
            &mut out,
            &left[..RATE as usize / 4],
            &right[..RATE as usize / 4],
        );
    }
    device.render(&mut left, &mut right);
    push(&mut out, &left, &right);
    out
}

/// Two bars at 100 BPM of a simple sixteenth-note groove.
fn play_beat(kit: &str) -> Vec<StereoFrame> {
    let step = (RATE as f32 * 60.0 / 100.0 / 4.0) as usize;
    let pattern: &[(&str, &[usize])] = &[
        ("Kick", &[0, 6, 10, 16, 22, 26]),
        ("Snare", &[4, 12, 20, 28]),
        (
            "Closed Hat",
            &[0, 2, 4, 6, 8, 10, 12, 16, 18, 20, 22, 24, 26],
        ),
        ("Open Hat", &[14, 30]),
        ("Clap", &[28]),
        ("Low Tom", &[29]),
        ("Mid Tom", &[30]),
        ("Crash", &[0]),
    ];
    let mut out = vec![
        StereoFrame {
            left: 0.0,
            right: 0.0
        };
        step * 34
    ];
    for (voice, steps) in pattern {
        let Some(hit) = render_factory_voice(kit, voice, RATE) else {
            continue;
        };
        for &at in *steps {
            for (offset, frame) in hit.iter().enumerate() {
                if let Some(slot) = out.get_mut(at * step + offset) {
                    slot.left += frame.left * 0.6;
                    slot.right += frame.right * 0.6;
                }
            }
        }
    }
    out
}

fn push(out: &mut Vec<StereoFrame>, left: &[f32], right: &[f32]) {
    out.extend(
        left.iter()
            .zip(right)
            .map(|(&left, &right)| StereoFrame { left, right }),
    );
}

/// Writes the file and returns the peak before the safety trim.
fn write_wav(path: &Path, frames: &[StereoFrame]) -> std::io::Result<f32> {
    let peak = frames
        .iter()
        .fold(0.0_f32, |p, f| p.max(f.left.abs()).max(f.right.abs()));
    let gain = if peak > 0.89 { 0.89 / peak } else { 1.0 };
    let data_len = (frames.len() * 4) as u32;
    let mut file = fs::File::create(path)?;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + data_len).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16_u32.to_le_bytes())?;
    file.write_all(&1_u16.to_le_bytes())?;
    file.write_all(&2_u16.to_le_bytes())?;
    file.write_all(&RATE.to_le_bytes())?;
    file.write_all(&(RATE * 4).to_le_bytes())?;
    file.write_all(&4_u16.to_le_bytes())?;
    file.write_all(&16_u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_len.to_le_bytes())?;
    let mut bytes = Vec::with_capacity(frames.len() * 4);
    for frame in frames {
        for sample in [frame.left, frame.right] {
            let value = (sample * gain).clamp(-1.0, 1.0) * i16::MAX as f32;
            bytes.extend_from_slice(&(value as i16).to_le_bytes());
        }
    }
    file.write_all(&bytes)?;
    Ok(peak)
}

fn slug(name: &str) -> String {
    name.to_lowercase().replace(' ', "-")
}
