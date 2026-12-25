// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn note(start: i64, pitch: u8, velocity: u8) -> MidiNote {
    MidiNote {
        expression: None,
        step: Default::default(),
        pitch,
        velocity,
        muted: false,
        start: MusicalTime::from_ticks(start),
        duration: MusicalTime::from_ticks(PPQ),
    }
}

fn piano_labels(width: f32) -> Vec<String> {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    let clip = studio
        .project
        .tracks
        .iter()
        .flat_map(|track| track.all_clips())
        .find(|clip| matches!(clip.kind, ClipKind::Midi(_)))
        .cloned()
        .expect("the starter project has a MIDI clip");
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.piano_editor(ui, &clip));
        },
    );
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn narrow_piano_lane_header_moves_tools_behind_a_local_menu() {
    let labels = piano_labels(1000.0);
    assert!(
        labels.iter().any(|label| label == "LANE TOOLS"),
        "1280-class editor width offers the local tools menu"
    );
    assert!(
        !labels.iter().any(|label| label == "SET"),
        "the rejected inline row would clip here"
    );
}

#[test]
fn wide_piano_lane_header_keeps_every_tool_inline() {
    let labels = piano_labels(1400.0);
    for tool in ["SET", "-10%", "+10%", "RAND", "RAMP", "COMP", "EXP"] {
        assert!(
            labels.iter().any(|label| label == tool),
            "{tool} missing: {labels:?}"
        );
    }
    assert!(!labels.iter().any(|label| label == "LANE TOOLS"));
}

#[test]
fn velocity_tools_keep_every_action_available() {
    let ctx = eg_test_context();
    install_midnight_ember_theme(&ctx);
    let mut studio = Studio::with_sample_rate(44_100);
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 600.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_max_width(260.0);
                studio.velocity_tools(ui, &BTreeMap::new());
            });
        },
    );
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    for tool in ["SET", "-10%", "+10%", "RAND", "RAMP", "COMP", "EXP"] {
        assert!(
            labels.iter().any(|label| label == tool),
            "{tool} missing: {labels:?}"
        );
    }
}

#[test]
fn relative_move_keeps_differences_and_clamps_each_note() {
    let base = [(0, 100), (1, 60), (2, 120)];
    assert_eq!(
        velocities_offset(&base, 10.0),
        vec![(0, 110), (1, 70), (2, 127)]
    );
    assert_eq!(
        velocities_offset(&base, -70.0),
        vec![(0, 30), (1, 1), (2, 50)]
    );
    // Clamping is per gesture from the base, so dragging back restores.
    assert_eq!(velocities_offset(&base, 0.0), base.to_vec());
}

#[test]
fn scale_is_proportional_and_percent_steps_are_ten_percent() {
    let base = [(0, 100), (1, 50)];
    assert_eq!(velocities_scaled(&base, 0.5), vec![(0, 50), (1, 25)]);
    assert_eq!(velocities_scaled(&base, 1.1), vec![(0, 110), (1, 55)]);
    assert_eq!(velocities_scaled(&base, 0.9), vec![(0, 90), (1, 45)]);
    assert_eq!(velocities_scaled(&base, 3.0), vec![(0, 127), (1, 127)]);
    assert_eq!(velocities_scaled(&base, 0.0), vec![(0, 1), (1, 1)]);
}

#[test]
fn ramp_runs_first_to_last_in_time() {
    let notes = [(3, 3 * PPQ), (0, 0), (1, PPQ), (2, 2 * PPQ)];
    let ramp: BTreeMap<usize, u8> = velocities_ramp(&notes, 30, 120).into_iter().collect();
    assert_eq!(ramp[&0], 30);
    assert_eq!(ramp[&1], 60);
    assert_eq!(ramp[&2], 90);
    assert_eq!(ramp[&3], 120);
    // A chord (all on one tick) takes the first value.
    assert!(
        velocities_ramp(&[(0, 5), (1, 5)], 40, 90)
            .iter()
            .all(|v| v.1 == 40)
    );
}

#[test]
fn randomize_stays_in_range_and_is_seeded() {
    let indices: Vec<usize> = (0..200).collect();
    let a = velocities_random(&indices, 40, 90, 7);
    assert!(a.iter().all(|v| (40..=90).contains(&v.1)));
    assert_eq!(
        a,
        velocities_random(&indices, 90, 40, 7),
        "bounds in any order"
    );
    assert_ne!(a, velocities_random(&indices, 40, 90, 8));
    let distinct: BTreeSet<u8> = a.iter().map(|v| v.1).collect();
    assert!(distinct.len() > 30, "should spread over the range");
    assert!(
        velocities_random(&indices, 64, 64, 1)
            .iter()
            .all(|v| v.1 == 64)
    );
}

#[test]
fn compress_and_expand_pivot_on_the_average() {
    let base = [(0, 40), (1, 80), (2, 120)];
    assert_eq!(
        velocities_contrast(&base, 0.5),
        vec![(0, 60), (1, 80), (2, 100)]
    );
    assert_eq!(
        velocities_contrast(&base, 1.5),
        vec![(0, 20), (1, 80), (2, 127)]
    );
    assert!(velocities_contrast::<usize>(&[], 0.5).is_empty());
}

#[test]
fn chord_stems_spread_apart_and_hit_test_picks_each() {
    let notes = [
        note(0, 60, 100),
        note(0, 64, 40),
        note(0, 67, 80),
        note(PPQ, 60, 90),
    ];
    let x_of = |tick: i64| 100.0 + tick as f32 / PPQ as f32 * 80.0;
    let stems = velocity_stems(notes.iter().enumerate(), x_of);
    assert_eq!(stems.len(), 4);
    let chord: Vec<f32> = stems.iter().filter(|s| s.tick == 0).map(|s| s.x).collect();
    assert_eq!(chord, vec![96.0, 100.0, 104.0], "lowest pitch on the left");
    let none = BTreeSet::new();
    let head = |i: usize| 200.0 - f32::from(notes[i].velocity);
    for stem in &stems {
        let pos = Pos2::new(stem.x, head(stem.index));
        assert_eq!(stem_at(&stems, pos, 6.0, head, &none), Some(stem.index));
    }
    // Between beats: nothing.
    assert_eq!(
        stem_at(&stems, Pos2::new(140.0, 150.0), 6.0, head, &none),
        None
    );
    // A note selected in the grid wins a tie inside the chord.
    let selected: BTreeSet<usize> = [2].into_iter().collect();
    assert_eq!(
        stem_at(&stems, Pos2::new(102.0, 140.0), 6.0, head, &selected),
        Some(2)
    );
    let first: BTreeSet<usize> = [1].into_iter().collect();
    assert_eq!(
        stem_at(&stems, Pos2::new(102.0, 140.0), 6.0, head, &first),
        Some(1)
    );
    // Muted notes have no stem.
    let mut muted = notes;
    muted[3].muted = true;
    assert_eq!(velocity_stems(muted.iter().enumerate(), x_of).len(), 3);
}

#[test]
fn sweep_interpolates_between_samples_so_fast_drags_paint_every_note() {
    let notes: Vec<MidiNote> = (0..8).map(|i| note(i * PPQ / 2, 60, 64)).collect();
    let stems = velocity_stems(notes.iter().enumerate(), |t| t as f32 / PPQ as f32 * 40.0);
    // Lane from y=0 (127) to y=127 (0): velocity = 127 - y.
    let vel = |y: f32| note_tools::clamp_velocity(127.0 - y);
    let painted = sweep_velocities(&stems, Pos2::new(0.0, 117.0), Pos2::new(140.0, 47.0), vel);
    assert_eq!(painted.len(), 8);
    assert_eq!(painted[0], (0, 10));
    assert_eq!(painted[7], (7, 80));
    assert!(painted.windows(2).all(|w| w[0].1 < w[1].1), "a crescendo");
    // A click paints only the note under it.
    assert_eq!(
        sweep_velocities(&stems, Pos2::new(40.0, 27.0), Pos2::new(40.0, 27.0), vel),
        vec![(2, 100)]
    );
}

#[test]
fn controller_point_hit_test_uses_both_axes() {
    let mut lane = ControllerLane::new(ControllerTarget::Cc(1));
    lane.set_point(0, 0.0, false);
    lane.set_point(PPQ, 1.0, false);
    let x_of = |t: i64| t as f32 / PPQ as f32 * 100.0;
    let y_of = |v: f32| 100.0 - v * 100.0;
    assert_eq!(
        cc_point_at(&lane, Pos2::new(1.0, 99.0), 6.0, x_of, y_of),
        Some(0)
    );
    assert_eq!(
        cc_point_at(&lane, Pos2::new(99.0, 2.0), 6.0, x_of, y_of),
        Some(1)
    );
    assert_eq!(
        cc_point_at(&lane, Pos2::new(50.0, 50.0), 6.0, x_of, y_of),
        None
    );
    assert_eq!(
        cc_point_at(&lane, Pos2::new(1.0, 40.0), 6.0, x_of, y_of),
        None
    );
}

#[test]
fn arrangement_schedules_note_pressure_on_its_recorded_channel() {
    use daw_core::model::{NoteExpression, NoteExpressionPoint};
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let (track_id, clip_id) = studio
        .project
        .tracks
        .iter()
        .find_map(|track| {
            track
                .clips
                .iter()
                .find(|clip| matches!(clip.kind, ClipKind::Midi(_)))
                .map(|clip| (track.id, clip.id))
        })
        .unwrap();
    let clip = studio
        .project
        .track_mut(track_id)
        .unwrap()
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    let ClipKind::Midi(midi) = &mut clip.kind else {
        panic!("expected MIDI clip")
    };
    midi.notes = vec![MidiNote {
        expression: Some(NoteExpression {
            channel: Some(3),
            pressure: vec![
                NoteExpressionPoint { tick: 0, value: 55 },
                NoteExpressionPoint {
                    tick: PPQ / 2,
                    value: 80,
                },
            ],
            ..Default::default()
        }),
        step: Default::default(),
        pitch: 60,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ),
        velocity: 100,
        muted: false,
    }];
    let node = Studio::track_midi_node(track_id).unwrap();
    let events = studio.compiled_midi_events();
    let relevant: Vec<_> = events
        .iter()
        .filter_map(|(_, command)| match command {
            EngineCommand::LiveMidi {
                node: event_node,
                channel: 3,
                message,
            } if *event_node == node => Some(*message),
            _ => None,
        })
        .collect();
    assert_eq!(relevant.first(), Some(&LiveMidiMessage::PitchBend(8192)));
    assert_eq!(
        relevant.get(1),
        Some(&LiveMidiMessage::ControlChange(74, 64))
    );
    assert_eq!(relevant.get(2), Some(&LiveMidiMessage::NoteOn(60, 100)));
    assert_eq!(
        relevant.get(3),
        Some(&LiveMidiMessage::PolyPressure(60, 55))
    );
    assert!(relevant.contains(&LiveMidiMessage::PolyPressure(60, 80)));
    assert!(
        relevant.len() > 6,
        "continuous pressure is sampled between breakpoints"
    );
    assert_eq!(relevant.last(), Some(&LiveMidiMessage::NoteOff(60)));
}

#[test]
fn arrangement_schedules_unswung_controllers_and_resets_bend_at_clip_end() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.view = View::Arrangement;
    let (track_id, clip_id) = studio
        .project
        .tracks
        .iter()
        .find_map(|t| {
            t.clips
                .iter()
                .find(|c| matches!(c.kind, ClipKind::Midi(_)))
                .map(|c| (t.id, c.id))
        })
        .unwrap();
    let mut clip_end = 0;
    for clip in studio.project.track_mut(track_id).unwrap().clips.iter_mut() {
        if clip.id == clip_id
            && let ClipKind::Midi(midi) = &mut clip.kind
        {
            let lane = midi.controller_mut(ControllerTarget::PitchBend);
            lane.set_point(0, 0.5, false);
            lane.set_point(PPQ, 1.0, false);
            midi.controller_mut(ControllerTarget::Cc(1))
                .set_point(0, 0.0, true);
            midi.controller_mut(ControllerTarget::Cc(1))
                .set_point(PPQ / 4, 0.5, true);
            clip.groove = Some(daw_core::ClipGroove {
                template: daw_core::GrooveTemplate::Swing16,
                amount_percent: 100.0,
                seed: 0,
            });
            clip_end = clip.start.ticks() + clip.duration.ticks();
        }
    }
    let node = Studio::track_midi_node(track_id).unwrap();
    let events = studio.compiled_midi_events();
    let bends: Vec<(u64, u16)> = events
        .iter()
        .filter_map(|(f, c)| match c {
            EngineCommand::LiveMidi {
                node: n,
                message: LiveMidiMessage::PitchBend(v),
                ..
            } if *n == node => Some((*f, *v)),
            _ => None,
        })
        .collect();
    assert!(bends.len() > 10, "linear ramp is densified");
    assert!(bends.windows(2).all(|w| w[0].0 <= w[1].0));
    let end_frame = studio.tick_to_frame(clip_end);
    assert_eq!(
        *bends.last().unwrap(),
        (end_frame, 8192),
        "bend returns to centre"
    );
    // CC sits on the straight 1/16 even though the clip swings.
    let start = studio
        .project
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .find(|c| c.id == clip_id)
        .unwrap()
        .start
        .ticks();
    let modw = events
        .iter()
        .find_map(|(f, c)| match c {
            EngineCommand::LiveMidi {
                node: n,
                message: LiveMidiMessage::ControlChange(1, 64),
                ..
            } if *n == node => Some(*f),
            _ => None,
        })
        .unwrap();
    assert_eq!(modw, studio.tick_to_frame(start + PPQ / 4));
}

#[test]
fn a_new_project_drops_the_lane_gesture_and_keeps_the_lane_settings() {
    let mut lanes = PianoLaneState {
        lane: PianoLane::Controller(ControllerTarget::Cc(1)),
        height: 200.0,
        draw: true,
        gesture: None,
        preview_refused: true,
        refused_notes: Vec::new(),
        cc_custom: 11,
        vel_set: 64,
        vel_random: (10, 20),
        vel_seed: 9,
    };
    lanes.set_gesture(
        7,
        LaneGesture::Controller {
            lane: ControllerLane::new(ControllerTarget::Cc(1)),
            mode: CcGesture::Paint { last: (0, 0.5) },
        },
    );
    lanes.reset_for_project();
    assert!(lanes.gesture().is_none());
    assert!(!lanes.preview_refused);
    assert_eq!(lanes.lane, PianoLane::Controller(ControllerTarget::Cc(1)));
    assert_eq!(lanes.height(), 200.0);
    assert!(lanes.draw);
    assert_eq!(lanes.cc_custom, 11);
    assert_eq!(lanes.vel_set, 64);
    assert_eq!(lanes.vel_random, (10, 20));
    assert_eq!(lanes.vel_seed, 9);
}
