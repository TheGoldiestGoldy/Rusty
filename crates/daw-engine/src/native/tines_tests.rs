// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::native::NativeParamStore;

fn instrument(preset: usize) -> Tines {
    Tines::new(48000.0, NativeParamStore::new(PRESETS[preset].values))
}

fn render(t: &mut Tines, n: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    t.render(&mut l, &mut r);
    assert!(l.iter().chain(&r).all(|x| x.is_finite()));
    l.extend(r);
    l
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |p, x| p.max(x.abs()))
}

#[test]
fn tines_all_zones_have_full_pcm_and_reuse_high_notes() {
    for zone in 0..15 {
        for layer in 0..5 {
            assert!(sample(zone, layer).len() > 44100);
        }
    }
    assert!(std::ptr::eq(sample(14, 3), sample(14, 4)));
    for key in 21..=108 {
        for velocity in [1, 25, 60, 61, 84, 85, 103, 104, 119, 127] {
            let mut t = instrument(0);
            t.note_on(key, velocity);
            assert!(peak(&render(&mut t, 2048)) > 0.0, "{key} {velocity}");
        }
    }
}

#[test]
fn tines_pedal_release_retrigger_and_reset() {
    let mut t = instrument(0);
    t.control_change(64, 127);
    t.note_on(60, 115);
    t.note_off(60);
    render(&mut t, 48000);
    assert!(peak(&render(&mut t, 4096)) > 0.001);
    t.control_change(64, 0);
    render(&mut t, 48000);
    assert!(peak(&render(&mut t, 4096)) < 0.00001);
    for key in 0..100 {
        t.note_on(key, 100);
        render(&mut t, 16);
    }
    t.reset();
    assert_eq!(peak(&render(&mut t, 16000)), 0.0);
}

#[test]
fn tines_presets_and_every_control_change_audio() {
    let play = |values: &[f32]| {
        let mut t = Tines::new(44100.0, NativeParamStore::new(values));
        t.note_on(59, 95);
        let mut data = render(&mut t, 8000);
        t.note_off(59);
        data.extend(render(&mut t, 12000));
        data
    };
    let mut values = PRESETS[3].values.to_vec();
    let reference = play(&values);
    for i in 0..values.len() {
        let old = values[i];
        values[i] = if old < 0.5 { 1.0 } else { 0.0 };
        assert_ne!(reference, play(&values), "control {i}");
        values[i] = old;
    }
    for (i, preset) in PRESETS.iter().enumerate() {
        let mut t = instrument(0);
        t.program_change(i as u8);
        assert_eq!(&t.feed.values[..16], preset.values);
        for key in [48, 55, 60, 64] {
            t.note_on(key, 96);
        }
        let chord = peak(&render(&mut t, 24000)) * super::super::NativeKind::Tines.output_trim();
        println!("{} peak {chord}", preset.name);
        assert!((0.05..1.0).contains(&chord));
    }
}
