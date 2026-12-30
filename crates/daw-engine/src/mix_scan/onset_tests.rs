// SPDX-License-Identifier: GPL-3.0-or-later
use super::{attack_body, onsets};

#[test]
fn mix_mf02_onsets_need_a_6_db_rise_and_merge_within_60_ms() {
    // At 1 kHz a block is 5 frames. The hit at 80 merges into the one at 50.
    let mut samples = vec![0.0_f32; 400];
    for (frame, level) in [(50, 0.5), (80, 1.0), (150, 0.5)] {
        samples[frame * 2..(frame + 5) * 2].fill(level);
    }
    assert_eq!(onsets(&samples, 1_000), vec![50, 150]);
    let mut soft = vec![0.25_f32; 400];
    soft[200..].fill(0.4);
    assert!(onsets(&soft, 1_000).is_empty());
}

#[test]
fn mix_mf02_onsets_claim_nothing_from_unseen_faint_or_broken_audio() {
    // A hit in the first 40 ms has no history to rise over.
    let mut early = vec![0.0_f32; 400];
    early[20..30].fill(0.5);
    assert!(onsets(&early, 1_000).is_empty());
    let mut faint = vec![0.0_f32; 400];
    faint[100..110].fill(0.000_5);
    assert!(onsets(&faint, 1_000).is_empty());
    let mut broken = vec![0.0_f32; 400];
    broken[100..110].fill(f32::INFINITY);
    assert!(onsets(&broken, 1_000).is_empty());
}

#[test]
fn mix_mf02_attack_and_body_read_their_own_windows() {
    // At 1 kHz a frame is 1 ms. The hit at 50 has its attack in 50..65 and
    // its body in 70..150. Louder audio outside both must not count.
    let mut samples = vec![0.0_f32; 400];
    samples[100..130].fill(0.5);
    samples[130..140].fill(1.0);
    samples[140..300].fill(0.25);
    samples[300..].fill(1.0);
    let hit = attack_body(&samples, 1_000, 50).expect("whole hit");
    assert_eq!(hit.attack, 0.5);
    assert_eq!(hit.body, 0.25);
}

#[test]
fn mix_mf02_attack_and_body_refuse_a_cut_or_broken_hit() {
    // 150 frames hold exactly the 100 ms after frame 50.
    let mut samples = vec![0.5_f32; 300];
    assert!(attack_body(&samples, 1_000, 50).is_some());
    assert!(attack_body(&samples, 1_000, 51).is_none());
    assert!(attack_body(&samples, 1_000, usize::MAX).is_none());
    samples[240] = f32::NAN;
    assert!(attack_body(&samples, 1_000, 50).is_none());
}

#[test]
fn mix_mf02_onset_inside_a_step_lands_on_its_own_frame() {
    // The criterion is one frame, so a 5 ms step start is not close enough.
    let mut samples = vec![0.0_f32; 400];
    samples[52 * 2..62 * 2].fill(0.5);
    assert_eq!(onsets(&samples, 1_000), vec![52]);
    // One loud frame late in a step is too little to trigger over this bed.
    // The next step triggers, and the mark still goes to the first loud frame.
    let mut bedded = vec![0.25_f32; 400];
    bedded[54 * 2..64 * 2].fill(0.6);
    assert_eq!(onsets(&bedded, 1_000), vec![54]);
}

#[test]
fn mix_mf02_onset_detection_ignores_step_phase() {
    // +6.4 dB over a steady bed is a hit wherever it falls in a 5 ms step.
    for start in 50..55 {
        let mut samples = vec![0.25_f32; 400];
        samples[start * 2..].fill(0.52);
        assert_eq!(onsets(&samples, 1_000), vec![start], "start {start}");
    }
}

#[test]
fn mix_mf02_onset_claims_nothing_that_starts_before_40_ms() {
    // At 1 kHz frame 40 is the first with a full history behind it. A held hit
    // also checks that a refused start is not claimed again a few frames later.
    let hit = |start: usize| {
        let mut samples = vec![0.0_f32; 400];
        samples[start * 2..].fill(0.5);
        onsets(&samples, 1_000)
    };
    for start in 35..40 {
        assert!(hit(start).is_empty(), "start {start}");
    }
    assert_eq!(hit(40), vec![40]);
}

#[test]
fn mix_mf02_merged_sustain_stays_merged() {
    // The second rise starts 55 ms after the first and holds past 60 ms.
    let mut samples = vec![0.0_f32; 19_200 * 2];
    samples[4_800 * 2..5_040 * 2].fill(0.5);
    samples[7_440 * 2..14_400 * 2].fill(0.5);
    assert_eq!(onsets(&samples, 48_000), vec![4_800]);
}
