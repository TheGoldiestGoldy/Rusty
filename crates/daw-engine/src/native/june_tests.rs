// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::NativeParamStore;

fn instrument(values: &[f32]) -> June {
    June::new(48000.0, NativeParamStore::new(values))
}
fn audio(j: &mut June, n: usize) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![0.0; n];
    let mut r = l.clone();
    j.render(&mut l, &mut r);
    assert!(l.iter().chain(&r).all(|s| s.is_finite() && s.abs() <= 1.0));
    (l, r)
}
fn dry() -> Vec<f32> {
    let mut v = DEFAULT_VALUES.to_vec();
    for i in [RES, NOISE, SUB, PITCH, DRIFT, CHORUS, LFO, ENV, ATTACK] {
        v[i] = 0.0;
    }
    v[GATE] = 1.0;
    v[CUT] = 1.0;
    v
}
fn energy(x: &[f32]) -> f32 {
    x.iter().map(|x| x * x).sum()
}
fn pitch(x: &[f32]) -> f32 {
    let cycles = x.windows(2).filter(|s| s[0] <= 0.0 && s[1] > 0.0).count();
    cycles as f32 * 48000.0 / x.len() as f32
}
#[test]
fn divider_range_bend_and_sub_track_pitch() {
    for (r, sub, bend, expected) in [
        (0.0, false, 8192, 220.0),
        (0.5, false, 8192, 440.0),
        (1.0, false, 8192, 880.0),
        (0.5, true, 8192, 220.0),
        (0.5, false, 16383, 493.88),
    ] {
        let mut p = dry();
        p[RANGE] = r;
        p[SUB] = f32::from(sub);
        p[SAW] = f32::from(!sub);
        let mut j = instrument(&p);
        j.pitch_bend(bend);
        j.note_on(69, 100);
        let hz = pitch(&audio(&mut j, 26400).0[2400..]);
        assert!((hz - expected).abs() < 2.1, "{hz} vs {expected}");
    }
}
#[test]
fn six_keys_pedal_replacement_and_panic() {
    let mut j = instrument(DEFAULT_VALUES);
    for k in 60..=66 {
        j.note_on(k, 120);
    }
    assert_eq!(
        j.voices.each_ref().map(|v| v.note),
        [60, 61, 62, 63, 64, 65]
    );
}
#[test]
fn held_notes_recycle_and_panic_forgets_chorus() {
    let mut j = instrument(DEFAULT_VALUES);
    j.control_change(64, 127);
    for k in 60..=65 {
        j.note_on(k, 42);
        j.note_on(k, 0);
    }
    assert!(j.voices.iter().all(|v| v.held && !v.down));
    j.note_on(70, 80);
    j.control_change(64, 0);
    assert_eq!(j.voices.iter().filter(|v| v.held).count(), 1);
    assert!(energy(&audio(&mut j, 12000).0) > 0.1);
    j.control_change(120, 0);
    assert_eq!(audio(&mut j, 1024), (vec![0.0; 1024], vec![0.0; 1024]));
}
#[test]
fn velocity_invariant_and_repeatable_across_block_sizes() {
    let mut j = instrument(PRESETS[3].values);
    j.note_on(60, 12);
    let expected = audio(&mut j, 32000);
    j.reset_performance();
    j.note_on(60, 127);
    let mut actual = (vec![0.0; 32000], vec![0.0; 32000]);
    for (l, r) in actual.0.chunks_mut(31).zip(actual.1.chunks_mut(31)) {
        j.render(l, r);
    }
    assert!(actual == expected);
}
#[test]
fn high_pass_positions_and_chorus_stereo() {
    let result = |hp: usize, ch: usize, w: f32| {
        let mut p = dry();
        p[HP] = hp as f32 / 3.0;
        p[CHORUS] = ch as f32 / 2.0;
        p[WIDTH] = w;
        let mut j = instrument(&p);
        j.note_on(36, 80);
        audio(&mut j, 12000)
    };
    let levels = [0, 1, 2, 3].map(|i| energy(&result(i, 0, 1.0).0));
    assert!(levels.windows(2).all(|v| v[0] > v[1]), "{levels:?}");
    for (mode, w, mono) in [
        (0, 1.0, true),
        (1, 0.0, true),
        (1, 0.56, false),
        (2, 0.56, false),
    ] {
        let (l, r) = result(1, mode, w);
        assert_eq!(l == r, mono);
    }
    assert!(result(1, 1, 0.56) != result(1, 2, 0.56));
}
#[test]
fn empty_mix_silent_until_self_oscillation() {
    let mut p = dry();
    p[CUT] = 0.5;
    p[SAW] = 0.0;
    let mut j = instrument(&p);
    j.note_on(60, 90);
    assert_eq!(energy(&audio(&mut j, 12000).0), 0.0);
    p[RES] = 1.0;
    j = instrument(&p);
    j.note_on(60, 90);
    let l = audio(&mut j, 24000).0;
    assert!(energy(&l[12000..]) > 0.1);
    assert!((pitch(&l[12000..]) - cutoff(p[CUT])).abs() < 10.0);
}
#[test]
fn patches_finite_with_six_voices_and_extreme_sweeps() {
    for rate in [8000.0, 44100.0, 48000.0, 96000.0, 192000.0] {
        for preset in PRESETS {
            let mut j = June::new(rate, NativeParamStore::new(preset.values));
            for n in [0, 36, 60, 87, 104, 127] {
                j.note_on(n, 100);
            }
            for v in [None, Some(1.0), Some(0.0), None] {
                j.set_native_automation_frame(&[v; COUNT]);
                audio(&mut j, 1200);
            }
        }
    }
}
#[test]
fn program_and_final_automation_lane_leave_manual_store_intact() {
    let mut j = instrument(DEFAULT_VALUES);
    j.program_change(7);
    assert_eq!(j.manual_native_parameter(INVERT), Some(1.0));
    let mut overrides = [None; COUNT];
    overrides[INVERT] = Some(0.0);
    j.set_native_automation_frame(&overrides);
    assert_eq!(j.effective_native_parameter(INVERT), Some(0.0));
    j.set_native_automation_frame(&[]);
    assert_eq!(j.effective_native_parameter(INVERT), Some(1.0));
}

#[test]
fn hostile_mailbox_and_overrides_cannot_poison_voice_state() {
    let store = NativeParamStore::new(&[f32::NAN; COUNT]);
    let mut device = June::new(48000.0, store.clone());
    device.note_on(60, 100);
    audio(&mut device, 512);
    store.set_values(DEFAULT_VALUES);
    device.set_native_automation_frame(&[Some(f32::INFINITY); COUNT]);
    audio(&mut device, 512);
    device.set_native_automation_frame(&[]);
    assert!(energy(&audio(&mut device, 24000).0) > 0.1);
}

#[test]
fn switch_automation_below_midpoint_is_off_even_on_reset() {
    for index in [PULSE, SAW, SUB_ON] {
        let mut p = dry();
        p[SAW] = 0.0;
        p[SUB_ON] = 0.0;
        p[SUB] = 1.0;
        p[index] = 0.4;
        let mut j = instrument(&p);
        j.note_on(60, 100);
        assert_eq!(energy(&audio(&mut j, 4096).0), 0.0);
        let mut lanes = [None; COUNT];
        lanes[index] = Some(0.5);
        j.set_native_automation_frame(&lanes);
        assert!(energy(&audio(&mut j, 4096).0) > 0.1);
        lanes[index] = Some(0.4);
        j.set_native_automation_frame(&lanes);
        audio(&mut j, 4096);
        assert!(energy(&audio(&mut j, 1024).0) < 1e-10);
        j.reset_performance();
        j.note_on(60, 100);
        assert_eq!(energy(&audio(&mut j, 4096).0), 0.0);
    }
}

#[test]
fn recycled_voice_restarts_attack_without_resetting_clock() {
    let mut p = dry();
    p[GATE] = 0.0;
    p[ATTACK] = 0.40;
    p[SUSTAIN] = 1.0;
    for pedal in [false, true] {
        let mut j = instrument(&p);
        for note in 60..66 {
            j.note_on(note, 100);
        }
        audio(&mut j, 9601);
        assert!(j.voices[0].amp > 0.95);
        let phase = j.voices[0].phase;
        let key = if pedal {
            j.control_change(64, 127);
            j.note_off(60);
            72
        } else {
            60
        };
        j.note_on(key, 100);
        let v = &j.voices[0];
        assert_eq!(v.note, key);
        assert_eq!(v.phase, phase);
        assert_eq!((v.env, v.amp), (0.0, 0.0));
        audio(&mut j, 64);
        assert!(j.voices[0].rising && j.voices[0].amp < 0.1);
    }
}
