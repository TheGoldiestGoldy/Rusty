// SPDX-License-Identifier: GPL-3.0-or-later
//! State-preserving live swaps (marathon 05, part B): a structural edit on
//! one track keeps every other node's voices, tails and cursors.
use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use daw_core::CrossfadeCurve;
use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
use daw_engine::{
    ArrangementSchedule, ArrangementSequencer, AudioGraph, ClipPlayback, EngineCommand,
    GraphBuilder, LaneClip, NodeSpec, SamplerInstrument, SamplerParams, SamplerShared, Source,
    StereoFrame, create_engine, effects::EffectRack, engine::LIVE_SWAP_FADE_FRAMES,
};
use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const A: u32 = 1;
const B: u32 = 2;
const MASTER: u32 = 9;
const BLOCK: usize = 128;

/// What track A plays.
#[derive(Clone, Copy, PartialEq)]
enum Voice {
    /// The built-in sine synth: one note held from frame 0 to `release`.
    Sine { release: u64 },
    /// A SAMPLER instrument holding one long note.
    Sampler,
}

struct Song {
    voice: Voice,
    /// Effects on A, B; `None` removes B.
    a_fx: Vec<BuiltinEffect>,
    b_fx: Option<Vec<BuiltinEffect>>,
    /// B plays a tone (else it is a silent synth).
    b_tone: bool,
    /// A's source never carries over (a control for the tests).
    never_inherit: bool,
    sample: Arc<[StereoFrame]>,
    sampler: daw_engine::SamplerHandle,
}

impl Song {
    fn new(voice: Voice) -> Self {
        let sample: Arc<[StereoFrame]> = (0..96_000)
            .map(|i| {
                let v = (i as f32 * 0.031).sin() * 0.4;
                StereoFrame { left: v, right: v }
            })
            .collect::<Vec<_>>()
            .into();
        Self {
            voice,
            a_fx: Vec::new(),
            b_fx: Some(Vec::new()),
            b_tone: false,
            never_inherit: false,
            sample,
            sampler: SamplerShared::new(SamplerParams::default()),
        }
    }

    fn graph(&self) -> AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        let mut a = NodeSpec::midi(A);
        if self.voice == Voice::Sampler {
            a.source = Source::SoundFont {
                instrument: Box::new(SamplerInstrument::new(
                    48_000,
                    Some(Arc::clone(&self.sample)),
                    self.sampler.clone(),
                )),
            };
            // The compiler's key for "this SAMPLER with this sample".
            a.state_key = 77;
        }
        if self.never_inherit {
            a.state_key = daw_engine::graph::STATE_KEY_NEVER;
        }
        a.effects = EffectRack::prepare(&self.a_fx, 48_000);
        builder.add_node(a).route(A, MASTER, 1.0);
        if let Some(fx) = &self.b_fx {
            let mut b = if self.b_tone {
                NodeSpec::audio(
                    B,
                    Source::Tone {
                        frequency_hz: 330.0,
                        phase: 0.0,
                    },
                )
            } else {
                NodeSpec::midi(B)
            };
            b.effects = EffectRack::prepare(fx, 48_000);
            builder.add_node(b).route(B, MASTER, 1.0);
        }
        builder.add_node(NodeSpec::master(MASTER));
        let mut graph = builder.build().unwrap();
        let release = match self.voice {
            Voice::Sine { release } => release,
            Voice::Sampler => 10_000_000,
        };
        let schedule = ArrangementSchedule::new(
            vec![
                (
                    0,
                    EngineCommand::NoteOn {
                        node: A,
                        note: 57,
                        velocity: 100,
                    },
                ),
                (release, EngineCommand::NoteOff { node: A, note: 57 }),
            ],
            Vec::new(),
        );
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        graph
    }
}

/// Render `blocks` blocks; before block `swap_at`, send `edit` live.
fn render(start: AudioGraph, edit: Option<(usize, AudioGraph)>, blocks: usize) -> Vec<f32> {
    let (mut controller, mut engine) = create_engine(start);
    controller.immediate(EngineCommand::Play).unwrap();
    let mut edit = edit;
    let mut out = Vec::new();
    let mut block = [0.0_f32; BLOCK * 2];
    for index in 0..blocks {
        if edit.as_ref().is_some_and(|(at, _)| *at == index) {
            let (_, graph) = edit.take().unwrap();
            assert!(controller.replace_graph_live(graph, 1).is_ok());
        }
        engine.process_interleaved(&mut block, 2);
        out.extend(block.chunks(2).map(|frame| frame[0]));
    }
    controller.collect_retired();
    out
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

fn reverb() -> BuiltinEffect {
    let mut fx = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
    fx.decay_s = 4.0;
    fx.wet = 0.6;
    fx
}

#[test]
fn a_reverb_tail_on_a_survives_an_edit_on_b_bit_identically() {
    let mut song = Song::new(Voice::Sine { release: 4_000 });
    song.a_fx = vec![reverb()];
    let reference = render(song.graph(), None, 200);
    let before = song.graph();
    song.b_fx = Some(vec![BuiltinEffect::new(BuiltinEffectKind::Eq8)]);
    // Swap at frame 12,800: the note ended at 4,000, only the tail sounds.
    let edited = render(before, Some((100, song.graph())), 200);
    assert!(
        reference[12_800..13_000].iter().any(|x| x.abs() > 1e-4),
        "tail"
    );
    assert_eq!(edited, reference, "the tail is untouched by the edit on B");
}

#[test]
fn a_held_sampler_note_on_a_keeps_sounding_without_re_attack() {
    let song = Song::new(Voice::Sampler);
    let reference = render(song.graph(), None, 120);
    let mut edited_song = Song::new(Voice::Sampler);
    edited_song.sample = Arc::clone(&song.sample);
    edited_song.sampler = song.sampler.clone();
    edited_song.b_fx = Some(vec![BuiltinEffect::new(BuiltinEffectKind::Compressor)]);
    let edited = render(song.graph(), Some((60, edited_song.graph())), 120);
    assert!(reference[7_680..8_000].iter().any(|x| x.abs() > 0.05));
    assert_eq!(edited, reference, "no re-attack, no restart");
}

#[test]
fn adding_an_eq_on_a_keeps_its_synth_voice_and_its_reverb_tail() {
    let mut song = Song::new(Voice::Sine { release: 20_000 });
    song.a_fx = vec![reverb()];
    let reference = render(song.graph(), None, 300);
    let before = song.graph();
    // Insert a flat EQ in front of the reverb, keeping the reverb's uid.
    song.a_fx
        .insert(0, BuiltinEffect::new(BuiltinEffectKind::Eq8));
    let after = song.graph();
    let edited = render(before, Some((100, after)), 300);
    let kept = max_diff(&edited, &reference);
    assert!(kept < 1e-3, "voice and tail continue (diff {kept})");

    // Control: the same edit where A's source may not be taken over
    // re-strikes the note, which this comparison catches.
    song.never_inherit = true;
    let restarted = render(song_before(&song), Some((100, song.graph())), 300);
    let restart = max_diff(&restarted, &reference);
    let peak = reference.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
    assert!(
        restart > 100.0 * kept.max(1e-6),
        "a restart is audible ({restart} vs {kept}, peak {peak})"
    );
}

/// `song` as it was before the EQ was inserted.
fn song_before(song: &Song) -> AudioGraph {
    let mut before = Song::new(song.voice);
    before.a_fx = song.a_fx[1..].to_vec();
    before.graph()
}

#[test]
fn removing_a_track_fades_only_that_track() {
    let mut song = Song::new(Voice::Sine { release: 1_000_000 });
    song.b_tone = true;
    let before = song.graph();
    song.b_fx = None;
    let a_only = render(song.graph(), None, 100);
    let edited = render(before, Some((50, song.graph())), 100);
    let swap = 50 * BLOCK;
    let fade_end = swap + LIVE_SWAP_FADE_FRAMES as usize;
    assert_eq!(
        edited[fade_end..],
        a_only[fade_end..],
        "A untouched after the fade"
    );
    // During the fade only B's share moves, and it ends at zero smoothly.
    for frame in swap..fade_end {
        assert!((edited[frame] - a_only[frame]).abs() <= 1.0 + 1e-6);
    }
    let b_left = (edited[fade_end - 1] - a_only[fade_end - 1]).abs();
    assert!(b_left < 0.02, "B faded out ({b_left})");
}

/// Two clips of one recording on a track, the second at half volume. They
/// overlap from frame 12,800 to 25,600, and the second fades in over the last
/// `frames` of that. Every graph shares the recording, as in the app.
fn overlapping_clips(
    recording: &Arc<[StereoFrame]>,
    (frames, curve): (u64, CrossfadeCurve),
) -> AudioGraph {
    let clip = |start_frame, crossfade_frames, gain| LaneClip {
        frames: Arc::clone(recording),
        start_frame,
        end_frame: start_frame + 25_600,
        source_offset_frames: 0,
        gain,
        fade_in_frames: 0,
        fade_out_frames: 0,
        crossfade_frames,
        crossfade_curve: curve,
        play: ClipPlayback::NORMAL,
    };
    let mut builder = GraphBuilder::new(48_000);
    builder
        .add_node(NodeSpec::audio(
            A,
            Source::clip_lane(vec![clip(0, 0, 1.0), clip(12_800, frames, 0.5)]),
        ))
        .route(A, MASTER, 1.0);
    builder.add_node(NodeSpec::master(MASTER));
    builder.build().unwrap()
}

#[test]
fn a_crossfade_edit_during_playback_is_heard() {
    use CrossfadeCurve::{EqualPower, Linear};
    const WHOLE: u64 = u64::MAX;
    let steady = StereoFrame {
        left: 0.25,
        right: 0.25,
    };
    let recording: Arc<[StereoFrame]> = vec![steady; 25_600].into();
    let song = |crossfade| overlapping_clips(&recording, crossfade);
    for (before, after) in [
        ((WHOLE, EqualPower), (WHOLE, Linear)),
        ((WHOLE, Linear), (4_000, Linear)),
        ((4_000, EqualPower), (0, EqualPower)),
        ((0, EqualPower), (WHOLE, EqualPower)),
    ] {
        let expected = render(song(after), None, 200);
        let unedited = render(song(before), None, 200);
        // The edit lands in the middle of the overlap.
        let edited = render(song(before), Some((150, song(after))), 200);
        let heard = 150 * BLOCK + LIVE_SWAP_FADE_FRAMES as usize;
        assert!(
            max_diff(&unedited[heard..], &expected[heard..]) > 0.01,
            "{before:?} and {after:?} sound alike, so this proves nothing"
        );
        assert_eq!(
            max_diff(&edited[heard..], &expected[heard..]),
            0.0,
            "{before:?} is still heard after an edit to {after:?}"
        );
    }
}

#[test]
fn a_thousand_random_structural_edits_never_allocate_or_go_non_finite() {
    let mut seed = 0x2545_f491_u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below.max(1)
    };
    let kinds = [
        BuiltinEffectKind::Eq3,
        BuiltinEffectKind::Eq8,
        BuiltinEffectKind::VocalReverb,
        BuiltinEffectKind::GuitarReverb,
        BuiltinEffectKind::Compressor,
    ];
    let mut song = Song::new(Voice::Sine { release: 1_000_000 });
    let (mut controller, mut engine) = create_engine(song.graph());
    controller.immediate(EngineCommand::Play).unwrap();
    let mut block = vec![0.0_f32; 512 * 2];
    for edit in 0..1_000 {
        // Add, remove, reorder or bypass an effect, or add/remove track B.
        match random(5) {
            0 if song.a_fx.len() < 8 => song
                .a_fx
                .push(BuiltinEffect::new(kinds[random(5) as usize])),
            1 if !song.a_fx.is_empty() => {
                let at = random(song.a_fx.len() as u64) as usize;
                song.a_fx.remove(at);
            }
            2 if song.a_fx.len() > 1 => {
                let last = song.a_fx.len() - 1;
                song.a_fx.swap(0, last);
            }
            3 if !song.a_fx.is_empty() => {
                let at = random(song.a_fx.len() as u64) as usize;
                song.a_fx[at].enabled = !song.a_fx[at].enabled;
            }
            _ => {
                song.b_fx = if song.b_fx.is_some() {
                    None
                } else {
                    Some(Vec::new())
                };
                song.b_tone = edit % 3 == 0;
            }
        }
        let mut graph = song.graph();
        loop {
            match controller.replace_graph_live(graph, edit) {
                Ok(()) => break,
                Err(back) => {
                    graph = *back;
                    assert_no_alloc(|| engine.process_interleaved(&mut block[..256], 2));
                    controller.collect_retired();
                }
            }
        }
        let frames = 1 + random(511) as usize;
        assert_no_alloc(|| engine.process_interleaved(&mut block[..frames * 2], 2));
        assert!(block[..frames * 2].iter().all(|x| x.is_finite()));
        controller.collect_retired();
    }
}

/// Session (marathon 08): two Session tracks, one lane node each. Lane A
/// plays a held note; `b_clips` clips sit on lane B.
fn session_graph(b_clips: u64, a_never: bool) -> AudioGraph {
    use daw_core::{Clip, ClipKind, MidiClip, MidiNote, MusicalTime, PPQ, TempoMap};
    use daw_engine::session::{SessionClock, SessionLane, SessionVoice};
    let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
    let clip = |id: u64| Clip {
        id,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(8 * PPQ),
        kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 57,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(8 * PPQ),
            velocity: 100,
            muted: false,
        }])),
        scale_override: None,
        envelopes: Vec::new(),
        session_capture: None,
        take_id: None,
        groove: None,
        color: None,
    };
    let mut builder = GraphBuilder::new(48_000);
    // The UI resumes the playing clip from the playhead at every compile;
    // here, from 0. Only a carried-over lane keeps its real position.
    let mut a = NodeSpec::midi(A);
    a.session = Some(SessionLane::new(
        Arc::clone(&clock),
        0,
        vec![SessionVoice::new(&clip(10))],
        Some((10, 0)),
    ));
    if a_never {
        a.state_key = daw_engine::graph::STATE_KEY_NEVER;
    }
    let mut b = NodeSpec::midi(B);
    b.session = Some(SessionLane::new(
        clock,
        1,
        (0..b_clips)
            .map(|n| SessionVoice::new(&clip(20 + n)))
            .collect(),
        None,
    ));
    builder
        .add_node(a)
        .route(A, MASTER, 1.0)
        .add_node(b)
        .route(B, MASTER, 1.0)
        .add_node(NodeSpec::master(MASTER));
    builder.build().unwrap()
}

#[test]
fn adding_a_session_clip_on_b_keeps_the_clip_playing_on_a() {
    let reference = render(session_graph(1, false), None, 300);
    // Swap at frame 12,800, mid-note: B gains a clip, A is unchanged.
    let edited = render(
        session_graph(1, false),
        Some((100, session_graph(2, false))),
        300,
    );
    assert!(reference[12_800..13_000].iter().any(|x| x.abs() > 0.01));
    let kept = max_diff(&edited, &reference);
    assert!(
        kept < 1e-5,
        "A's voice and loop position continue (diff {kept})"
    );

    // Control: a lane that may not carry over restarts its clip.
    let restarted = render(
        session_graph(1, false),
        Some((100, session_graph(2, true))),
        300,
    );
    assert!(max_diff(&restarted, &reference) > 1e-3);
}
