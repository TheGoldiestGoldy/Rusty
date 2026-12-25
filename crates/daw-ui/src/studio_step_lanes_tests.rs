// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn note(pitch: u8) -> MidiNote {
    MidiNote {
        expression: None,
        step: Default::default(),
        pitch,
        start: MusicalTime::ZERO,
        duration: MusicalTime::from_ticks(PPQ / 4),
        velocity: 100,
        muted: false,
    }
}

fn shown(lanes: &mut StepLanes, pads: &[DrumPad], notes: &[MidiNote]) -> Vec<String> {
    let slots = lanes.update(1, DrumBank::A, pads, notes, false).to_vec();
    slots
        .into_iter()
        .map(|slot| pad_display_name(&pads[slot], slot))
        .collect()
}

const CLASSIC: [&str; 8] = [
    "Kick",
    "Snare",
    "Closed Hat",
    "Open Hat",
    "High Tom",
    "Low Tom",
    "Crash",
    "Ride",
];

#[test]
fn the_grid_starts_with_a_classic_eight_piece_kit_and_more_drums_go_below() {
    let pads = default_drum_rack().pads;
    let mut lanes = StepLanes::default();
    assert_eq!(shown(&mut lanes, &pads, &[]), CLASSIC);
    lanes.count = StepDrumCount(12);
    let twelve = shown(&mut lanes, &pads, &[]);
    assert_eq!(twelve[..8], CLASSIC);
    assert_eq!(twelve[8..], ["Clap", "Mid Tom", "Rim", "Pedal Hat"]);
    lanes.count = StepDrumCount::ALL_PADS;
    let all: BTreeSet<_> = shown(&mut lanes, &pads, &[]).into_iter().collect();
    assert_eq!(all.len(), DRUM_PADS);
}

#[test]
fn a_drum_with_steps_is_never_hidden_and_keeps_its_row_until_the_clip_changes() {
    let pads = default_drum_rack().pads;
    let mut lanes = StepLanes::default();
    let cowbell = [note(47)];
    let rows = shown(&mut lanes, &pads, &cowbell);
    assert_eq!(rows[..8], CLASSIC);
    assert_eq!(rows[8..], ["Cowbell"]);
    // A second drum goes below, so the first row does not move.
    let rows = shown(&mut lanes, &pads, &[note(39), note(47)]);
    assert_eq!(rows[8..], ["Cowbell", "Clap"]);
    // Clearing its last step leaves the row in place.
    assert_eq!(shown(&mut lanes, &pads, &[]).len(), 10);
    assert_eq!(lanes.update(2, DrumBank::A, &pads, &[], false).len(), 8);
    // Rows hold still during a gesture, even if a take adds a new drum.
    assert_eq!(lanes.update(2, DrumBank::A, &pads, &cowbell, true).len(), 8);
    assert_eq!(
        lanes.update(2, DrumBank::A, &pads, &cowbell, false).len(),
        9
    );
}

#[test]
fn own_samples_come_before_empty_pads_and_slices_keep_their_playing_order() {
    let mut pads = DrumRackState::default().pads;
    for slot in [1, 4] {
        pads[slot].sample = Some(SampleRef::File {
            path: format!("own-{slot}.wav").into(),
        });
    }
    let mut lanes = StepLanes::default();
    let rows = shown(&mut lanes, &pads, &[]);
    assert_eq!(rows[..3], ["own-1", "own-4", "pad 01"]);

    for (slot, pad) in pads.iter_mut().enumerate() {
        pad.sample = Some(SampleRef::File {
            path: "loop.wav".into(),
        });
        pad.region = Some(daw_core::PadRegion {
            start_frame: slot as u64 * 100,
            end_frame: slot as u64 * 100 + 100,
            rate: 48_000,
        });
    }
    let slots = lanes.update(1, DrumBank::A, &pads, &[], false);
    assert_eq!(slots, [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn a_kit_on_another_bank_shows_the_same_eight_drums() {
    let kit = default_drum_rack().pads;
    let mut lanes = StepLanes::default();
    let bank_a = lanes.update(1, DrumBank::A, &kit, &[], false).to_vec();
    assert_eq!(lanes.update(1, DrumBank::C, &kit, &[], false), bank_a);
}

#[test]
fn the_drum_count_is_remembered_and_a_damaged_setting_falls_back_to_eight() {
    let dir = std::env::temp_dir().join(format!("rusty-step-drums-{}", std::process::id()));
    let settings = AppSettings::load(Some(dir.clone()));
    assert_eq!(StepDrumCount::load(&settings), StepDrumCount(8));
    StepDrumCount(12).save(&settings).unwrap();
    assert_eq!(StepDrumCount::load(&settings), StepDrumCount(12));
    for damaged in ["0", "7", "999", "-4", "many", ""] {
        write_pref(Some(&dir), StepDrumCount::FILE, damaged).unwrap();
        assert_eq!(
            StepDrumCount::load(&settings),
            StepDrumCount(8),
            "{damaged}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}
