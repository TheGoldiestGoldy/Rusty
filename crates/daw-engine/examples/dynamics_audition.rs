// SPDX-License-Identifier: GPL-3.0-or-later
//! Generate a self-contained four-bar listening project with native sources.
use daw_core::drum_rack::{DRUM_RACK_BANK, DrumRackState, SampleRef};
use daw_core::instruments::{BuiltinInstrument, FM1_BANK, SYN1_BANK};
use daw_core::{BuiltinEffectKind::*, *};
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

fn main() {
    let path = std::env::args_os().nth(1).expect("output .rusty path");
    let mut project = Project::new("After hours", Tempo::from_bpm(110.).unwrap());
    project.arrangement_loop = Some(ArrangementLoop {
        start: t(0.),
        end: t(16.),
        enabled: true,
    });
    let mut pad = Track::new(1, "Pad • gate", TrackKind::Midi);
    pad.instrument = Some(BuiltinInstrument::new(SYN1_BANK, "Very Soft Pad"));
    pad.volume = 0.32;
    let chord: Vec<_> = [48, 55, 63, 70]
        .into_iter()
        .map(|pitch| (0., pitch, 15.95, 96))
        .collect();
    pad.clips.push(midi_clip(11, 0., 4., &chord));
    let mut gate = BuiltinEffect::new(Gate);
    gate.threshold_db = -22.;
    gate.release_ms = 82.;
    gate.dynamics.gate_lookahead = 4.;
    gate.sidechain = Some(SidechainConfig::new(2));
    pad.effects.push(gate);
    let mut kick = Track::new(2, "Kick • key", TrackKind::Midi);
    kick.instrument = Some(drum_rack("Boom Kit"));
    kick.volume = 0.4;
    kick.group_id = Some(3);
    let hits: Vec<_> = (0..16).map(|beat| (beat as f64, 36, 0.2, 110)).collect();
    kick.clips.push(midi_clip(12, 0., 4., &hits));
    let mut drums = Track::new(3, "Drums • transient + glue", TrackKind::Group);
    let mut shaper = BuiltinEffect::new(Transient);
    shaper.dynamics.transient_attack = 0.48;
    shaper.dynamics.transient_sustain = -0.16;
    let mut bus = BuiltinEffect::new(Glue);
    bus.threshold_db = -24.;
    bus.wet = 0.65;
    drums.effects = vec![shaper, bus];
    let mut high = Track::new(4, "Chimes • multiband + de-ess", TrackKind::Midi);
    high.instrument = Some(BuiltinInstrument::new(FM1_BANK, "Soft Chimes"));
    high.volume = 0.19;
    let bells: Vec<_> = (0..16)
        .map(|beat| (beat as f64 + 0.5, [79, 82, 84, 75][beat % 4], 0.43, 90))
        .collect();
    high.clips.push(midi_clip(14, 0., 4., &bells));
    let mut bands = BuiltinEffect::new(Multiband);
    bands.dynamics.mb_high_above = -32.;
    bands.dynamics.mb_high_above_ratio = 3.;
    let mut ess = BuiltinEffect::new(DeEss);
    ess.dynamics.de_ess_freq = 3200.;
    ess.threshold_db = -38.;
    high.effects = vec![bands, ess];
    project.tracks = vec![pad, drums, kick, high];
    let bytes = project_to_json(&project, true).unwrap();
    let loaded = load_project_bytes(&bytes).unwrap();
    assert_eq!(loaded.project, project);
    std::fs::write(path, bytes).unwrap();
}
