// SPDX-License-Identifier: GPL-3.0-or-later
//! Writes the showcase project used for the README screenshots and GIFs.
//!
//! Every track uses Rusty's own built-in devices (DRUM RACK factory kit,
//! SYN-1, EPN-1, FM-1, PNO-1) and built-in effects, so the project opens on
//! any machine with no samples, SoundFonts or plug-ins installed.
//!
//!     cargo run -p daw-engine --example showcase_project -- showcase.rusty

use daw_core::drum_rack::{DRUM_RACK_BANK, DrumRackState, SampleRef};
use daw_core::groove::GrooveSettings;
use daw_core::instruments::{BuiltinInstrument, EPN1_BANK, FM1_BANK, PNO1_BANK, SYN1_BANK};
use daw_core::model::{
    ArrangementLoop, AutomationLane, AutomationPoint, AutomationTarget, BuiltinEffect,
    BuiltinEffectKind, Clip, ClipKind, MidiClip, MidiNote, Project, SidechainConfig, Track,
    TrackKind,
};
use daw_core::scales::{PitchClass, ScaleDefinition, ScaleMode};
use daw_core::time::{MusicalTime, PPQ, Tempo, TimeSignature};

const BAR: f64 = 4.0;

fn t(beats: f64) -> MusicalTime {
    MusicalTime::from_ticks((beats * PPQ as f64).round() as i64)
}

/// (beat within clip, pitch, length in beats, velocity)
type Note = (f64, u8, f64, u8);

fn midi_clip(id: u64, start_bar: f64, bars: f64, notes: &[Note]) -> Clip {
    Clip {
        id,
        start: t(start_bar * BAR),
        duration: t(bars * BAR),
        kind: ClipKind::Midi(MidiClip::new(
            notes
                .iter()
                .map(|&(beat, pitch, len, velocity)| MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch,
                    start: t(beat),
                    duration: t(len),
                    velocity,
                    muted: false,
                })
                .collect(),
        )),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    }
}

/// Repeat a one-bar pattern `bars` times.
fn repeat(pattern: &[Note], bars: usize) -> Vec<Note> {
    (0..bars)
        .flat_map(|bar| {
            pattern
                .iter()
                .map(move |&(beat, p, l, v)| (beat + bar as f64 * BAR, p, l, v))
        })
        .collect()
}

// A minor: Am7 - Fmaj7 - C - G, one chord per bar.
const ROOTS: [u8; 4] = [45, 41, 48, 43];
const CHORDS: [[u8; 4]; 4] = [
    [57, 60, 64, 67],
    [53, 57, 60, 64],
    [55, 60, 64, 67],
    [55, 59, 62, 67],
];

fn drums(full: bool, bars: usize) -> Vec<Note> {
    const KICK: u8 = 36;
    const CLAP: u8 = 39;
    const SNARE: u8 = 38;
    const CH: u8 = 42;
    const OH: u8 = 46;
    const SHAKER: u8 = 50;
    let mut bar: Vec<Note> = vec![(0.0, KICK, 0.25, 118), (2.5, KICK, 0.25, 96)];
    for step in 0..8 {
        let beat = step as f64 * 0.5;
        let velocity = if step % 2 == 0 { 92 } else { 64 };
        if step != 7 {
            bar.push((beat, CH, 0.25, velocity));
        }
    }
    bar.push((3.5, OH, 0.5, 80));
    if full {
        bar.extend([
            (2.0, KICK, 0.25, 110),
            (1.0, SNARE, 0.25, 104),
            (3.0, SNARE, 0.25, 108),
            (1.0, CLAP, 0.25, 86),
            (3.0, CLAP, 0.25, 90),
            (1.75, SHAKER, 0.25, 54),
            (3.75, SHAKER, 0.25, 60),
        ]);
    }
    repeat(&bar, bars)
}

fn bass(bars: usize) -> Vec<Note> {
    (0..bars)
        .flat_map(|bar| {
            let root = ROOTS[bar % 4] - 12;
            let o = bar as f64 * BAR;
            [
                (o, root, 0.75, 112),
                (o + 0.75, root, 0.25, 80),
                (o + 1.5, root + 12, 0.5, 96),
                (o + 2.5, root, 0.5, 104),
                (o + 3.0, root + 7, 0.5, 90),
                (o + 3.5, root + 10, 0.5, 84),
            ]
        })
        .collect()
}

fn keys(bars: usize) -> Vec<Note> {
    (0..bars)
        .flat_map(|bar| {
            let o = bar as f64 * BAR;
            let chord = CHORDS[bar % 4];
            chord.into_iter().enumerate().flat_map(move |(i, p)| {
                [
                    (o + i as f64 * 0.02, p, 1.4, 78 - i as u8 * 4),
                    (o + 1.5 + i as f64 * 0.02, p, 0.4, 62),
                    (o + 2.5 + i as f64 * 0.02, p, 1.4, 70),
                ]
            })
        })
        .collect()
}

fn pad(bars: usize) -> Vec<Note> {
    (0..bars)
        .flat_map(|bar| {
            let o = bar as f64 * BAR;
            CHORDS[bar % 4]
                .into_iter()
                .map(move |p| (o, p - 12, BAR - 0.1, 64))
        })
        .collect()
}

fn bells(bars: usize) -> Vec<Note> {
    // A four-bar melody, repeated.
    let phrase: [Note; 12] = [
        (0.0, 76, 0.5, 96),
        (0.5, 72, 0.5, 80),
        (1.5, 74, 1.0, 88),
        (4.0, 72, 0.5, 90),
        (4.5, 69, 1.0, 76),
        (6.0, 67, 1.5, 70),
        (8.0, 72, 0.5, 92),
        (8.5, 76, 0.5, 84),
        (9.5, 79, 1.5, 96),
        (12.0, 74, 0.5, 88),
        (12.5, 71, 1.0, 78),
        (14.0, 67, 1.75, 72),
    ];
    (0..bars.div_ceil(4))
        .flat_map(|rep| {
            phrase
                .iter()
                .map(move |&(b, p, l, v)| (b + rep as f64 * 16.0, p, l, v))
        })
        .filter(|n| n.0 < bars as f64 * BAR)
        .collect()
}

fn piano(bars: usize) -> Vec<Note> {
    // Sparse high answers on the last beat of every other bar.
    (0..bars)
        .filter(|bar| bar % 2 == 1)
        .flat_map(|bar| {
            let o = bar as f64 * BAR;
            let top = CHORDS[bar % 4][3] + 12;
            [(o + 3.0, top, 0.5, 70), (o + 3.5, top - 3, 0.5, 60)]
        })
        .collect()
}

fn native(bank: &str, preset: &str) -> BuiltinInstrument {
    BuiltinInstrument::new(bank, preset)
}

fn drum_rack(kit: &str) -> BuiltinInstrument {
    let mut rack = DrumRackState {
        kit: Some(kit.into()),
        ..Default::default()
    };
    let factory = daw_engine::drum_synth::factory_kits()
        .iter()
        .find(|k| k.name == kit)
        .expect("factory kit");
    for &(voice, note) in factory.voices {
        if let Some(index) = rack.pad_for_note(note) {
            rack.pads[index].sample = Some(SampleRef::Factory {
                kit: kit.into(),
                voice: voice.into(),
            });
            if daw_engine::drum_synth::factory_voice_is_hat(voice) {
                rack.pads[index].choke = Some(1);
            }
        }
    }
    let mut instrument = BuiltinInstrument::new(DRUM_RACK_BANK, kit);
    instrument.drum_rack = Some(rack);
    instrument
}

fn lane(target: AutomationTarget, points: &[(f64, f32)]) -> AutomationLane {
    let mut lane = AutomationLane::new(target);
    lane.points = points
        .iter()
        .map(|&(bar, value)| AutomationPoint {
            time: t(bar * BAR),
            value,
            segment: Default::default(),
        })
        .collect();
    lane
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "showcase.rusty".into());

    let mut project = Project::new("Ember Night", Tempo::from_bpm(112.0).unwrap());
    project.time_signature = TimeSignature {
        numerator: 4,
        denominator: 4,
    };
    project.global_scale = Some(ScaleDefinition::new(
        PitchClass::from_midi(57),
        ScaleMode::NaturalMinor,
    ));
    project.groove = GrooveSettings {
        swing_percent: 56.0,
        ..Default::default()
    };
    project.arrangement_loop = Some(ArrangementLoop {
        start: t(4.0 * BAR),
        end: t(12.0 * BAR),
        enabled: true,
    });

    let mut next = 100_u64;
    let mut id = || {
        next += 1;
        next
    };

    let mut drum = Track::new(1, "Drums", TrackKind::Midi);
    drum.instrument = Some(drum_rack("Boom Kit"));
    drum.volume = 0.5;
    drum.clips = vec![
        midi_clip(id(), 0.0, 4.0, &drums(false, 4)),
        midi_clip(id(), 4.0, 8.0, &drums(true, 8)),
        midi_clip(id(), 12.0, 4.0, &drums(true, 4)),
    ];
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.threshold_db = -16.0;
    comp.ratio = 4.0;
    comp.attack_ms = 8.0;
    comp.release_ms = 120.0;
    comp.makeup_db = 3.0;
    drum.effects = vec![comp];

    let mut bass_track = Track::new(2, "Bass", TrackKind::Midi);
    bass_track.instrument = Some(native(SYN1_BANK, "Analog Bass"));
    bass_track.volume = 0.4;
    bass_track.clips = vec![
        midi_clip(id(), 4.0, 8.0, &bass(8)),
        midi_clip(id(), 12.0, 4.0, &bass(4)),
    ];
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq8);
    eq.gains_db = [3.0, 2.0, 0.0, -3.0, -1.5, 0.0, 1.0, -2.0];
    bass_track.effects = vec![eq];

    let mut keys_track = Track::new(3, "Keys", TrackKind::Midi);
    keys_track.instrument = Some(native(EPN1_BANK, "Mellow"));
    keys_track.volume = 0.36;
    keys_track.pan = -0.18;
    keys_track.clips = vec![
        midi_clip(id(), 0.0, 8.0, &keys(8)),
        midi_clip(id(), 8.0, 8.0, &keys(8)),
    ];
    let mut verb = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
    verb.wet = 0.28;
    keys_track.effects = vec![BuiltinEffect::new(BuiltinEffectKind::Eq3), verb];

    let mut pad_track = Track::new(4, "Pad", TrackKind::Midi);
    pad_track.instrument = Some(native(SYN1_BANK, "Very Soft Pad"));
    pad_track.volume = 0.26;
    pad_track.clips = vec![
        midi_clip(id(), 0.0, 8.0, &pad(8)),
        midi_clip(id(), 12.0, 4.0, &pad(4)),
    ];
    // The pad ducks under the kick: COMP keyed from the Drums track.
    let mut duck = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    duck.threshold_db = -22.0;
    duck.ratio = 4.0;
    duck.attack_ms = 2.0;
    duck.release_ms = 180.0;
    duck.sidechain = Some(SidechainConfig {
        source_track: 1,
        hpf_hz: 0.0,
        listen: false,
        key_gain_db: 0.0,
    });
    pad_track.effects = vec![duck];
    pad_track.automation = vec![lane(
        AutomationTarget::Volume,
        &[
            (0.0, 0.05),
            (4.0, 0.45),
            (8.0, 0.3),
            (12.0, 0.2),
            (16.0, 0.5),
        ],
    )];

    let mut bells_track = Track::new(5, "Bells", TrackKind::Midi);
    bells_track.instrument = Some(native(FM1_BANK, "Soft Chimes"));
    bells_track.volume = 0.28;
    bells_track.clips = vec![midi_clip(id(), 8.0, 8.0, &bells(8))];
    let mut space = BuiltinEffect::new(BuiltinEffectKind::GuitarReverb);
    space.wet = 0.36;
    space.decay_s = 2.8;
    // A tempo-synced echo after the reverb, so the Channel shows a real chain.
    let mut echo = BuiltinEffect::new(BuiltinEffectKind::Delay);
    echo.wet = 0.3;
    bells_track.effects = vec![space, echo];
    bells_track.automation = vec![lane(
        AutomationTarget::Pan,
        &[
            (8.0, -0.6),
            (10.0, 0.6),
            (12.0, -0.6),
            (14.0, 0.6),
            (16.0, 0.0),
        ],
    )];

    let mut piano_track = Track::new(6, "Piano", TrackKind::Midi);
    piano_track.instrument = Some(native(PNO1_BANK, "Concert Piano"));
    piano_track.volume = 0.26;
    piano_track.pan = 0.22;
    piano_track.clips = vec![midi_clip(id(), 4.0, 12.0, &piano(12))];

    project.tracks = vec![
        drum,
        bass_track,
        keys_track,
        pad_track,
        bells_track,
        piano_track,
    ];
    project.session = None;
    project.prepare_session().expect("valid showcase project");

    let text = serde_json::to_string_pretty(&project).expect("serialize");
    std::fs::write(&path, text).expect("write project");
    eprintln!("wrote {path}");
}
