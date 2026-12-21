// SPDX-License-Identifier: GPL-3.0-or-later
//! Projects for the engine stress harness, shared by `examples/stress.rs`
//! and `tests/stress_smoke.rs`. Built the way the app compiles a beat:
//! DRUM RACK, SAMPLER, native synth and audio-loop tracks, EQ8 + COMP on
//! every track, two reverb returns, and the bass compressor keyed from the
//! kick. Everything here runs on the control thread and may allocate.
#![allow(dead_code)]

use std::sync::Arc;

use daw_core::{
    BuiltinEffect, BuiltinEffectKind, Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ,
    SidechainConfig, TempoMap,
};
use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AudioGraph, AutomationCurve, AutomationParam,
    DrumRackInstrument, DrumRackParams, DrumRackShared, EngineCommand, GraphBuilder, LaneClip,
    NativeKind, NativeParamStore, NodeSpec, SamplerInstrument, SamplerParams, SamplerShared,
    Source, StereoFrame, TimedCommand, build_native_instrument,
    drum_rack::PADS,
    drum_synth::{factory_kits, render_factory_voice},
    effects::EffectRack,
    session::{SessionClock, SessionLane, SessionVoice},
};

pub const RATE: u32 = 48_000;
/// Frames per audio callback.
pub const BLOCK: usize = 128;
pub const MASTER: u32 = 900_000;
pub const VERB_A: u32 = 900_001;
pub const VERB_B: u32 = 900_002;
/// One 1/16 note at 120 BPM.
pub const SIXTEENTH: u64 = RATE as u64 / 8;
pub const BAR: u64 = SIXTEENTH * 16;
pub const LOOP_BARS: u64 = 8;
/// The Arrangement loop every scene plays: 8 bars, 16 s.
pub const LOOP_FRAMES: u64 = BAR * LOOP_BARS;
/// Tracks in one beat block; larger projects repeat the block.
pub const BLOCK_TRACKS: u32 = 16;

/// Sample data shared by every graph a run builds, so rebuilding a graph
/// (live swap) costs what the app pays for it: no decoding.
pub struct Assets {
    kits: Vec<[Option<Arc<[StereoFrame]>>; PADS]>,
    sampler: Vec<Arc<[StereoFrame]>>,
    loops: Vec<Arc<[StereoFrame]>>,
}

fn lcg(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 9) as f32 / (1 << 23) as f32 - 1.0
}

impl Assets {
    pub fn new() -> Self {
        let kits = factory_kits()
            .iter()
            .take(4)
            .map(|kit| {
                core::array::from_fn(|pad| {
                    let (voice, _) = kit.voices.get(pad)?;
                    render_factory_voice(kit.name, voice, RATE).map(Arc::from)
                })
            })
            .collect();
        // One-second plucked stabs with a few harmonics, root C4.
        let sampler = (0..4)
            .map(|variant| {
                let harmonics = 2 + variant;
                (0..RATE as usize)
                    .map(|i| {
                        let t = i as f32 / RATE as f32;
                        let env = (-t * (3.0 + variant as f32)).exp();
                        let v: f32 = (1..=harmonics)
                            .map(|h| {
                                (t * 261.63 * h as f32 * std::f32::consts::TAU).sin() / h as f32
                            })
                            .sum::<f32>()
                            * env
                            * 0.4;
                        StereoFrame {
                            left: v,
                            right: v * 0.9,
                        }
                    })
                    .collect()
            })
            .collect();
        // 8-bar loops: noise hits on the beat over a low tone.
        let loops = (0..4_u32)
            .map(|variant| {
                let mut seed = 0x1234_5678 ^ variant;
                (0..LOOP_FRAMES as usize)
                    .map(|i| {
                        let in_beat = (i as u64 % (SIXTEENTH * (2 + u64::from(variant)))) as f32;
                        let hit = (-in_beat / 900.0).exp() * lcg(&mut seed) * 0.5;
                        let t = i as f32 / RATE as f32;
                        let tone =
                            (t * (55.0 * (1 + variant) as f32) * std::f32::consts::TAU).sin() * 0.2;
                        StereoFrame {
                            left: hit + tone,
                            right: hit * 0.8 + tone,
                        }
                    })
                    .collect()
            })
            .collect();
        Self {
            kits,
            sampler,
            loops,
        }
    }
}

impl Default for Assets {
    fn default() -> Self {
        Self::new()
    }
}

/// What a track of a beat block plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Drums,
    Sampler,
    Synth,
    Audio,
}

pub fn role(track: u32) -> Role {
    match (track % BLOCK_TRACKS) / 4 {
        0 => Role::Drums,
        1 => Role::Sampler,
        2 => Role::Synth,
        _ => Role::Audio,
    }
}

/// Graph node id of track `track` (0-based).
pub fn node_id(track: u32) -> u32 {
    track + 1
}

/// The kick (first DRUM RACK) and bass (first synth) tracks of a block.
fn kick_of(track: u32) -> u32 {
    track - track % BLOCK_TRACKS
}

fn is_bass(track: u32) -> bool {
    track % BLOCK_TRACKS == 8
}

fn synth_kind(track: u32) -> NativeKind {
    [
        NativeKind::Poly,
        NativeKind::EPiano,
        NativeKind::Fm,
        NativeKind::Piano,
    ][(track % 4) as usize]
}

fn effect_specs(track: u32) -> Vec<BuiltinEffect> {
    let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq8);
    eq.gains_db = [2.0, -1.0, 0.5, 0.0, -2.0, 1.0, 0.0, 1.5];
    let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
    comp.threshold_db = -18.0;
    comp.ratio = 4.0;
    if is_bass(track) {
        comp.sidechain = Some(SidechainConfig::new(u64::from(node_id(kick_of(track)))));
    }
    vec![eq, comp]
}

fn source(track: u32, assets: &Assets) -> (NodeSpec, bool) {
    let id = node_id(track);
    let slot = (track % 4) as usize;
    match role(track) {
        Role::Drums => {
            let mut node = NodeSpec::midi(id);
            let kit = assets.kits[slot % assets.kits.len()].clone();
            let shared = DrumRackShared::new(DrumRackParams::default());
            node.source = Source::SoundFont {
                instrument: Box::new(DrumRackInstrument::new(RATE, kit, shared)),
            };
            (node, true)
        }
        Role::Sampler => {
            let mut node = NodeSpec::midi(id);
            let shared = SamplerShared::new(SamplerParams::default());
            let sample = Arc::clone(&assets.sampler[slot % assets.sampler.len()]);
            node.source = Source::SoundFont {
                instrument: Box::new(SamplerInstrument::new(RATE, Some(sample), shared)),
            };
            (node, true)
        }
        Role::Synth => {
            let mut node = NodeSpec::midi(id);
            let kind = synth_kind(track);
            let store = NativeParamStore::new(&kind.default_values());
            node.source = Source::SoundFont {
                instrument: build_native_instrument(kind, RATE, store),
            };
            (node, true)
        }
        Role::Audio => {
            let frames = Arc::clone(&assets.loops[slot % assets.loops.len()]);
            let clip = LaneClip {
                frames,
                start_frame: 0,
                end_frame: LOOP_FRAMES,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 64,
                fade_out_frames: 64,
                play: daw_engine::ClipPlayback::NORMAL,
                crossfade_frames: 0,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
            };
            (NodeSpec::audio(id, Source::clip_lane(vec![clip])), false)
        }
    }
}

fn track_gain(tracks: u32) -> f32 {
    0.6 / (tracks as f32).sqrt()
}

/// The mix: `tracks` tracks (a multiple of 16), two reverb returns and the
/// master, with `schedule` attached as the graph's sequencer.
pub fn beat_graph(
    tracks: u32,
    assets: &Assets,
    schedule: &ArrangementSchedule,
    revision: u64,
) -> AudioGraph {
    let mut builder = GraphBuilder::new(RATE);
    for track in 0..tracks {
        let (mut node, _) = source(track, assets);
        node.gain = track_gain(tracks);
        node.pan = ((track % 7) as f32 - 3.0) / 6.0;
        node.effects = EffectRack::prepare(&effect_specs(track), RATE);
        let id = node.id;
        builder.add_node(node);
        builder
            .route(id, MASTER, 1.0)
            .route(id, VERB_A, 0.15)
            .route(id, VERB_B, 0.08);
        if is_bass(track) {
            builder.sidechain_slot(node_id(kick_of(track)), id, 1);
        }
    }
    let mut verb_a = NodeSpec::returns(VERB_A);
    verb_a.effects =
        EffectRack::prepare(&[BuiltinEffect::new(BuiltinEffectKind::VocalReverb)], RATE);
    let mut verb_b = NodeSpec::returns(VERB_B);
    verb_b.effects =
        EffectRack::prepare(&[BuiltinEffect::new(BuiltinEffectKind::GuitarReverb)], RATE);
    builder
        .add_node(verb_a)
        .add_node(verb_b)
        .add_node(NodeSpec::master(MASTER))
        .route(VERB_A, MASTER, 0.5)
        .route(VERB_B, MASTER, 0.5);
    let mut graph = builder.build().expect("stress graph builds");
    graph.set_sequencer(ArrangementSequencer::new(schedule).with_revision(revision));
    graph
}

fn note(events: &mut Vec<TimedCommand>, node: u32, at: u64, length: u64, pitch: u8, vel: u8) {
    events.push((
        at,
        EngineCommand::NoteOn {
            node,
            note: pitch,
            velocity: vel,
        },
    ));
    events.push((
        (at + length).min(LOOP_FRAMES - 1),
        EngineCommand::NoteOff { node, note: pitch },
    ));
}

fn drum_events(events: &mut Vec<TimedCommand>, track: u32) {
    let id = node_id(track);
    let variant = track % 4;
    let mut seed = 0xBEA7_0000 ^ track;
    let hit = SIXTEENTH / 2;
    for bar in 0..LOOP_BARS {
        let fill = bar % 4 == 3;
        for step in 0..16_u64 {
            let at = bar * BAR + step * SIXTEENTH;
            if fill && step >= 12 {
                // 1/32 tom and snare roll into the next phrase.
                for half in 0..2 {
                    let pad = [41, 43, 45, 38][((step * 2 + half) % 4) as usize];
                    note(
                        events,
                        id,
                        at + half * hit,
                        hit / 2,
                        pad,
                        70 + (step * 6) as u8,
                    );
                }
                continue;
            }
            match variant {
                0 => {
                    if step % 4 == 0 || (bar % 2 == 1 && step == 10) {
                        note(events, id, at, hit, 36, 120);
                    }
                    if step == 4 || step == 12 {
                        note(events, id, at, hit, 38, 110);
                    }
                    note(events, id, at, hit / 2, 42, 60 + (step % 4 * 15) as u8);
                    if step == 14 {
                        note(events, id, at, hit, 46, 90);
                    }
                }
                _ => {
                    // Percussion layers: two or three pads per step.
                    for _ in 0..2 + (step % 2) {
                        let pad = 36 + ((lcg(&mut seed).abs() * 16.0) as u8).min(15);
                        let vel = 50 + (lcg(&mut seed).abs() * 70.0) as u8;
                        note(events, id, at, hit, pad, vel);
                    }
                }
            }
        }
    }
}

const SCALE: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];

fn pitch(root: u8, degree: usize) -> u8 {
    root + SCALE[degree % 7] + 12 * (degree / 7) as u8
}

fn melodic_events(events: &mut Vec<TimedCommand>, track: u32) {
    let id = node_id(track);
    let mut seed = 0x5EED_0000 ^ track;
    let slot = track % 4;
    match (role(track), slot) {
        (Role::Synth, 0) => {
            // Bass: 1/8 notes.
            for step in 0..LOOP_BARS * 8 {
                let degree = (lcg(&mut seed).abs() * 5.0) as usize;
                note(
                    events,
                    id,
                    step * SIXTEENTH * 2,
                    SIXTEENTH * 3 / 2,
                    pitch(36, degree),
                    100,
                );
            }
        }
        (Role::Synth, 2) => {
            // FM arpeggio on every 1/16.
            for step in 0..LOOP_BARS * 16 {
                let degree = (step % 8) as usize * 2 % 9;
                note(
                    events,
                    id,
                    step * SIXTEENTH,
                    SIXTEENTH,
                    pitch(60, degree),
                    85,
                );
            }
        }
        (Role::Synth, _) => {
            // Four-note chords every half bar, held.
            for half in 0..LOOP_BARS * 2 {
                let base = (half % 4) as usize;
                for voice in 0..4 {
                    note(
                        events,
                        id,
                        half * BAR / 2,
                        BAR / 2 - 200,
                        pitch(48, base + voice * 2),
                        80,
                    );
                }
            }
        }
        (Role::Sampler, _) => {
            // Stabs on 1/8 notes, two-note harmonies on even tracks.
            for step in 0..LOOP_BARS * 8 {
                let degree = (lcg(&mut seed).abs() * 7.0) as usize;
                let at = step * SIXTEENTH * 2;
                note(events, id, at, SIXTEENTH, pitch(60, degree), 96);
                if slot.is_multiple_of(2) {
                    note(events, id, at, SIXTEENTH, pitch(60, degree + 2), 80);
                }
            }
        }
        _ => {}
    }
}

/// Arrangement events of the whole loop for `tracks` tracks, plus
/// `automation_lanes` gain/pan curves (one ramp per 1/2 bar) over the loop.
pub fn beat_schedule(tracks: u32, automation_lanes: u32) -> ArrangementSchedule {
    let mut events = Vec::new();
    for track in 0..tracks {
        match role(track) {
            Role::Drums => drum_events(&mut events, track),
            Role::Sampler | Role::Synth => melodic_events(&mut events, track),
            Role::Audio => {}
        }
    }
    let curves = (0..automation_lanes)
        .map(|lane| {
            let track = lane % tracks;
            let pan = lane >= tracks;
            AutomationCurve {
                segments: Vec::new(),
                node: node_id(track),
                param: if pan {
                    AutomationParam::Pan
                } else {
                    AutomationParam::Gain
                },
                points: (0..=LOOP_BARS * 2)
                    .map(|i| {
                        let up = i % 2 == 0;
                        let value = match (pan, up) {
                            (true, true) => -0.5,
                            (true, false) => 0.5,
                            (false, true) => track_gain(tracks),
                            (false, false) => track_gain(tracks) * 0.4,
                        };
                        ((i * BAR / 2).min(LOOP_FRAMES - 1), value)
                    })
                    .collect(),
            }
        })
        .collect();
    ArrangementSchedule::new(events, curves)
}

/// Every command a scene sends before playing: the 8-bar loop and Play.
pub fn start_commands() -> [EngineCommand; 2] {
    [
        EngineCommand::SetArrangementLoop {
            start: 0,
            end: LOOP_FRAMES,
            enabled: true,
        },
        EngineCommand::Play,
    ]
}

/// The tracks that get live MIDI in `churn`: the native synths.
pub fn live_midi_targets(tracks: u32) -> Vec<u32> {
    (0..tracks)
        .filter(|&t| role(t) == Role::Synth)
        .map(node_id)
        .collect()
}

/// Session scene: `tracks` tracks with two clips each (MIDI clips on a
/// DRUM RACK or synth, audio clips looping), one Session lane node per
/// track as the app compiles Session view. Clip `track * 2` starts active.
pub fn session_graph(tracks: u32, assets: &Assets) -> AudioGraph {
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), RATE).expect("session clock"));
    let bar_ticks = PPQ * 4;
    let mut builder = GraphBuilder::new(RATE);
    for track in 0..tracks {
        let id = 10_000 + track;
        let midi = track % 2 == 0;
        let mut voices = Vec::new();
        for clip_index in 0..2_u32 {
            let clip_id = u64::from(track * 2 + clip_index);
            let notes: Vec<MidiNote> = (0..16)
                .map(|step| MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch: if track % 4 == 0 {
                        36 + ((step * 5 + clip_index as i64 * 3) % 16) as u8
                    } else {
                        pitch(48, (step as usize * 3 + clip_index as usize) % 10)
                    },
                    start: MusicalTime::from_ticks(step * PPQ / 4),
                    duration: MusicalTime::from_ticks(PPQ / 8),
                    velocity: 100,
                    muted: false,
                })
                .collect();
            let clip = Clip {
                id: clip_id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(bar_ticks),
                kind: ClipKind::Midi(MidiClip::new(if midi { notes } else { Vec::new() })),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            };
            let voice = SessionVoice::new(&clip);
            voices.push(if midi {
                voice
            } else {
                let frames = Arc::clone(&assets.loops[(track as usize) % assets.loops.len()]);
                voice.with_audio(Source::LoopedSamples {
                    frames,
                    start_frame: 0,
                    loop_frames: BAR,
                    source_offset_frames: 0,
                    gain: 1.0,
                    fade_in_frames: 32,
                    fade_out_frames: 32,
                    play: daw_engine::ClipPlayback::NORMAL,
                })
            });
        }
        let mut node = if midi {
            let (node, _) = if track % 4 == 0 {
                source(0, assets)
            } else {
                source(8 + (track / 2) % 4, assets)
            };
            node
        } else {
            NodeSpec::audio(id, Source::Silence)
        };
        node.id = id;
        node.session = Some(SessionLane::new(
            Arc::clone(&clock),
            track as usize,
            voices,
            Some((u64::from(track * 2), 0)),
        ));
        node.gain = track_gain(tracks);
        node.effects = EffectRack::prepare(&effect_specs(1), RATE);
        builder.add_node(node);
        builder.route(id, MASTER, 1.0);
    }
    builder.add_node(NodeSpec::master(MASTER));
    builder.build().expect("session graph builds")
}
