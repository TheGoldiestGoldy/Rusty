// SPDX-License-Identifier: GPL-3.0-or-later
use daw_engine::{NativeKind, NativeParamStore, build_native_instrument};

fn kind() -> NativeKind {
    NativeKind::from_bank("rusty-ldr-3").expect("LDR-3 must be a native instrument")
}

#[test]
fn ladder_presets_render_at_host_rate_and_reset_cleanly() {
    let k = kind();
    assert_eq!(k.presets().len(), 38);
    assert_eq!(k.param_count(), 46);
    assert!(k.pages().iter().all(|page| page.params.len() <= 4));
    for rate in [8000, 44100, 48000, 96000, 192000] {
        for preset in k.presets() {
            let mut voice = build_native_instrument(k, rate, NativeParamStore::new(preset.values));
            voice.note_on(57, 114);
            let mut l = vec![0.0; rate as usize / 8];
            let mut r = l.clone();
            voice.render(&mut l, &mut r);
            assert!(
                l.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
                "{} {rate}",
                preset.name
            );
            assert!(
                l.iter().any(|s| s.abs() > 1e-6),
                "{} silent at {rate}",
                preset.name
            );
            assert_eq!(l, r);
            voice.reset();
            voice.render(&mut l, &mut r);
            assert!(l.iter().all(|&s| s == 0.0));
        }
    }
}

#[test]
fn ladder_single_frame_and_irregular_blocks_match() {
    let k = kind();
    let mut values = k.default_values();
    values[34] = 0.5;
    values[37] = 1.0;
    values[43] = 0.4;
    values[45] = 0.7;
    let render = |n: usize| {
        let mut v = build_native_instrument(k, 48000, NativeParamStore::new(&values));
        v.note_on(60, 110);
        v.note_on(69, 100);
        let mut samples = vec![0.; 48000];
        for chunk in samples.chunks_mut(n) {
            v.render(chunk, &mut [0.; 257][..chunk.len()]);
        }
        samples
    };
    let single = render(1);
    assert!(single.iter().any(|s| s.abs() > 0.01));
    assert_eq!(single, render(257));
}

#[test]
fn ladder_a4_and_lfo_are_timed_in_samples_at_each_host_rate() {
    let k = kind();
    for rate in [44100, 48000, 96000, 192000] {
        let mut v = k.default_values();
        v[4] = 0.; // sine
        v[32] = 0.;
        v[33] = 0.5; // 5 Hz
        v[34] = 0.5;
        let store = NativeParamStore::new(&v);
        let mut synth = build_native_instrument(k, rate, store.clone());
        synth.note_on(69, 100);
        let mut last = 0.;
        let mut rising = 0;
        let mut passes = 0;
        let mut above = false;
        for _ in 0..rate {
            let mut l = [0.];
            synth.render(&mut l, &mut [0.]);
            if l[0] > 0. && last <= 0. {
                rising += 1;
            }
            last = l[0];
            let (voices, hz) = store.ladder_snapshot();
            assert_eq!(voices, 1);
            let high = hz > 8100;
            if high && !above {
                passes += 1;
            }
            above = high;
        }
        assert!((439..=441).contains(&rising), "{rate} Hz, {rising} cycles");
        assert_eq!(passes, 5, "LFO at {rate} Hz");
    }
}

#[test]
fn ladder_sustain_latch_voice_limit_and_all_sound_off() {
    let k = kind();
    let mut v = k.default_values();
    v[27] = 0.;
    let store = NativeParamStore::new(&v);
    let mut synth = build_native_instrument(k, 48000, store.clone());
    let mut l = [0.; 2048];
    let mut r = [0.; 2048];
    synth.control_change(64, 127);
    for n in 40..56 {
        synth.note_on(n, 110);
        synth.note_off(n);
    }
    synth.render(&mut l, &mut r);
    assert_eq!(store.ladder_snapshot().0, 8);
    synth.control_change(64, 0);
    synth.render(&mut l, &mut r);
    assert_eq!(store.ladder_snapshot().0, 0);
    v[37] = 0.25;
    v[40] = 1.;
    v[41] = 1.;
    store.set_values(&v);
    synth.render(&mut l, &mut r);
    synth.note_on(60, 110);
    synth.note_off(60);
    for _ in 0..6 {
        synth.render(&mut l, &mut r);
    }
    assert!(l.iter().any(|s| s.abs() > 0.01));
    synth.control_change(120, 0);
    synth.render(&mut l, &mut r);
    assert!(l.iter().all(|&s| s == 0.));
    assert_eq!(store.ladder_snapshot(), (0, 0));
}

#[test]
fn ladder_restrike_and_steal_do_not_jump_to_zero() {
    let k = kind();
    let mut values = k.default_values();
    values[4] = 0.;
    for steal in [false, true] {
        let mut v = build_native_instrument(k, 48000, NativeParamStore::new(&values));
        v.note_on(69, 127);
        if steal {
            for n in 40..47 {
                v.note_on(n, 1);
            }
        }
        let mut l = [0.; 2048];
        v.render(&mut l, &mut [0.; 2048]);
        let mut prev = l[2047];
        for _ in 0..110 {
            if prev > 0.25 {
                break;
            }
            v.render(&mut l[..1], &mut [0.]);
            prev = l[0];
        }
        assert!(prev > 0.25);
        v.note_on(if steal { 79 } else { 69 }, 127);
        v.render(&mut l, &mut [0.; 2048]);
        assert!((l[0] - prev).abs() < 0.03, "{steal}: {prev} to {}", l[0]);
    }
}
