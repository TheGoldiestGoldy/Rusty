// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline LV2 clip render (launch 300). Runs in the isolated worker process
//! with the same instance, ports and 128-frame blocks as live playback, but
//! without deadlines, so the file is deterministic.
use crate::lv2_host::{LV2_BLOCK, Lv2Instance, World};
use crate::{MAX_RENDER_FRAMES, RATE};
use daw_engine::live_plugin::{LiveMidiEvent, PluginTransport};
use std::path::Path;

/// The instance first, then the world that owns its loaded library: tuple
/// fields drop in order, and the library must outlive `cleanup()`.
fn open(bundle: &Path, uri: &str, instrument: bool) -> Result<(Lv2Instance, World), String> {
    let world = World::load_bundle(bundle)?;
    let plugin = world.find(uri)?;
    let info = world.describe(plugin);
    if info.instrument != instrument {
        return Err(if instrument {
            format!("LV2 plug-in {uri} is an effect, not an instrument")
        } else {
            format!("LV2 plug-in {uri} is an instrument, not an audio effect")
        });
    }
    let instance = Lv2Instance::new(plugin, &info, RATE, instrument, None)?;
    Ok((instance, world))
}

fn transport(frame: u64, bpm: f64) -> PluginTransport {
    let seconds = frame as f64 / f64::from(RATE);
    let beats = seconds * bpm / 60.0;
    PluginTransport {
        flags: 1,
        tempo: bpm,
        song_pos_beats: beats,
        song_pos_seconds: seconds,
        bar_start_beats: (beats / 4.0).floor() * 4.0,
        project_frame: frame,
        bar_number: (beats / 4.0).floor() as i32,
        ..PluginTransport::default()
    }
}

struct Sink {
    wav: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    peak: f32,
}

impl Sink {
    fn create(out: &Path) -> Result<Self, String> {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        Ok(Self {
            wav: hound::WavWriter::create(out, spec)
                .map_err(|e| format!("Create LV2 render WAV: {e}"))?,
            peak: 0.0,
        })
    }

    fn write(&mut self, left: &[f32], right: &[f32]) -> Result<(), String> {
        for (&l, &r) in left.iter().zip(right) {
            if !l.is_finite() || !r.is_finite() {
                return Err("LV2 output contains nonfinite samples".into());
            }
            self.peak = self.peak.max(l.abs()).max(r.abs());
            self.wav
                .write_sample(l.clamp(-1.0, 1.0))
                .and_then(|()| self.wav.write_sample(r.clamp(-1.0, 1.0)))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn finish(self, label: &str, total: u64) -> Result<(), String> {
        self.wav.finalize().map_err(|e| e.to_string())?;
        println!(
            "LV2 {label}: {total} frames @ {RATE} Hz, peak {:.5}",
            self.peak
        );
        if self.peak < 0.000_001 {
            return Err(format!("LV2 {label} produced silence; file not imported"));
        }
        Ok(())
    }
}

pub fn render_effect(
    bundle: &Path,
    input: &Path,
    out: &Path,
    uri: &str,
    bpm: f64,
) -> Result<(), String> {
    let source = daw_engine::decode_to_source(input, RATE, 0)
        .map_err(|e| format!("Decode LV2 input: {e}"))?;
    let daw_engine::Source::Samples { frames, .. } = source else {
        return Err("LV2 requires a decoded stereo WAV input".into());
    };
    if frames.is_empty() || frames.len() as u64 > MAX_RENDER_FRAMES {
        return Err("LV2 render is limited to ten minutes".into());
    }
    // One binding: locals drop in reverse order, a tuple drops front to back.
    let mut rig = open(bundle, uri, false)?;
    let mut sink = Sink::create(out)?;
    let total = frames.len() + RATE as usize; // one second of effect tail
    let mut left = [0.0_f32; LV2_BLOCK];
    let mut right = [0.0_f32; LV2_BLOCK];
    let mut cursor = 0;
    while cursor < total {
        for index in 0..LV2_BLOCK {
            let frame = frames.get(cursor + index);
            left[index] = frame.map_or(0.0, |f| f.left);
            right[index] = frame.map_or(0.0, |f| f.right);
        }
        rig.0.finish_work();
        let (out_l, out_r) =
            rig.0
                .process(&left, &right, transport(cursor as u64, bpm), &[], &[])?;
        let n = LV2_BLOCK.min(total - cursor);
        sink.write(&out_l[..n], &out_r[..n])?;
        cursor += n;
    }
    sink.finish("effect", total as u64)
}

#[derive(Debug, serde::Deserialize)]
struct NoteEvent {
    frame: u64,
    note: u8,
    velocity: u8,
    on: bool,
}

#[derive(Debug, serde::Deserialize)]
struct MidiRequest {
    length_frames: u64,
    bpm: f64,
    events: Vec<NoteEvent>,
}

pub fn render_midi(bundle: &Path, request: &Path, out: &Path, uri: &str) -> Result<(), String> {
    let raw = std::fs::read(request).map_err(|e| e.to_string())?;
    let mut request: MidiRequest =
        serde_json::from_slice(&raw).map_err(|e| format!("LV2 MIDI request: {e}"))?;
    if request.length_frames == 0
        || request.length_frames > MAX_RENDER_FRAMES
        || request.events.len() > 50_000
        || !(20.0..=300.0).contains(&request.bpm)
    {
        return Err("Invalid MIDI length, note count or tempo for LV2".into());
    }
    request.events.sort_by_key(|e| (e.frame, e.on));
    let mut rig = open(bundle, uri, true)?;
    let mut sink = Sink::create(out)?;
    let total = request.length_frames.saturating_add(u64::from(RATE));
    let silence = [0.0_f32; LV2_BLOCK];
    let (mut frame, mut next) = (0_u64, 0_usize);
    while frame < total {
        let mut midi = Vec::new();
        while let Some(event) = request.events.get(next) {
            if event.frame >= frame + LV2_BLOCK as u64 {
                break;
            }
            next += 1;
            if event.frame < frame || event.note > 127 || event.velocity > 127 {
                continue;
            }
            midi.push(LiveMidiEvent {
                offset: (event.frame - frame) as u8,
                note: event.note,
                velocity: event.velocity,
                channel: 0,
                kind: u8::from(event.on),
            });
        }
        rig.0.finish_work();
        let (out_l, out_r) = rig.0.process(
            &silence,
            &silence,
            transport(frame, request.bpm),
            &midi,
            &[],
        )?;
        let n = (total - frame).min(LV2_BLOCK as u64) as usize;
        sink.write(&out_l[..n], &out_r[..n])?;
        frame += n as u64;
    }
    sink.finish("instrument", total)
}
