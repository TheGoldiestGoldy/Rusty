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
            assert!(native_samples::tines(zone, layer).len() > 44100);
        }
    }
    assert!(std::ptr::eq(
        native_samples::tines(14, 3),
        native_samples::tines(14, 4)
    ));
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

#[test]
fn tines_zero_width_includes_spring_and_loud_chords_have_headroom() {
    let mut p = PRESETS[3].values.to_vec();
    p[WIDTH] = 0.;
    p[SPRING] = 1.;
    let mut t = Tines::new(48000., NativeParamStore::new(&p));
    for note in 30..62 {
        t.note_on(note, 127);
    }
    let pcm = render(&mut t, 16000);
    assert_eq!(pcm[..16000], pcm[16000..]);
    let peak = peak(&pcm) * super::super::NativeKind::Tines.output_trim();
    assert!(peak > 0.1 && peak < 1.);
}

#[test]
fn tines_song_export_includes_instrument_tail_through_automation() {
    use crate::instruments::AutomatedInstrument;
    use crate::native::{NativeKind, build_native_instrument};
    use crate::{GraphBuilder, NodeSpec, Source};
    let mut builder = GraphBuilder::new(48000);
    builder.add_node(NodeSpec::master(100));
    let mut node = NodeSpec::midi(1);
    let kind = NativeKind::Tines;
    let sound = &PRESETS[5];
    let spec = daw_core::BuiltinInstrument::native(kind.bank(), sound.name, sound.values.to_vec());
    let piano = build_native_instrument(kind, 48000, NativeParamStore::new(sound.values));
    node.source = Source::SoundFont {
        instrument: AutomatedInstrument::wrap(&spec, piano),
    };
    builder.add_node(node).route(1, 100, 1.);
    assert_eq!(
        builder.build().unwrap().native_spatial_tail_frames(),
        192000
    );
}

/// Two channels of `render` as frames, so steps can be measured.
fn worst_step(pcm: &[f32]) -> f32 {
    pcm.chunks(pcm.len() / 2)
        .flat_map(|side| side.windows(2).map(|w| (w[1] - w[0]).abs()))
        .fold(0., f32::max)
}

#[test]
fn tines_crossfades_stay_between_their_layers() {
    // Neighbouring recordings range from unrelated to nearly in phase. One
    // fixed gain law swells for some pairs or dips for others.
    let level = |key, velocity| {
        let mut t = instrument(0);
        t.note_on(key, velocity);
        let pcm = render(&mut t, 9600);
        let touch = (f32::from(velocity) / 127.).powf(1.5);
        (pcm.iter().map(|x| x * x).sum::<f32>() / 19200.).sqrt() / touch
    };
    for key in ROOTS {
        for (soft, middle, hard) in [(25, 42, 60), (61, 72, 84), (85, 94, 103), (104, 111, 119)] {
            let (a, mixed, b) = (level(key, soft), level(key, middle), level(key, hard));
            let swell = 20. * (mixed / a.max(b)).log10();
            assert!(swell < 1., "key {key} velocity {middle} swells {swell} dB");
            let dip = 20. * (mixed / a.min(b)).log10();
            assert!(dip > -1., "key {key} velocity {middle} dips {dip} dB");
        }
    }
}

#[test]
fn tines_repeated_note_with_pedal_keeps_its_level_and_frees_voices() {
    let mut t = instrument(0);
    t.control_change(64, 127);
    let mut first = 0.;
    for hit in 0..24 {
        t.note_on(60, 90);
        let level = peak(&render(&mut t, 4000));
        t.note_off(60);
        render(&mut t, 2000);
        if hit == 0 {
            first = level;
        }
        let change = 20. * (level / first).log10();
        assert!(change.abs() < 2.5, "hit {hit} changed by {change} dB");
        assert!(t.voices.iter().flatten().count() <= 2);
    }
}

#[test]
fn tines_volume_and_sound_off_do_not_step() {
    let ringing = || {
        let mut t = instrument(3);
        for key in [48, 55, 60, 64] {
            t.note_on(key, 110);
        }
        render(&mut t, 24000);
        t
    };
    let steady = worst_step(&render(&mut ringing(), 4800));
    type Gesture = (&'static str, fn(&mut Tines));
    let actions: [Gesture; 3] = [
        ("volume", |t| t.control_change(7, 20)),
        ("wheel", |t| t.control_change(1, 127)),
        ("sound off", |t| t.control_change(120, 0)),
    ];
    for (name, act) in actions {
        let mut t = ringing();
        let before = render(&mut t, 1);
        act(&mut t);
        let after = render(&mut t, 4800);
        let mut joined = vec![before[0]];
        joined.extend(&after[..4800]);
        joined.push(before[1]);
        joined.extend(&after[4800..]);
        let step = worst_step(&joined);
        assert!(step < 1.5 * steady, "{name} steps {step}, playing {steady}");
    }
}

#[test]
fn tines_all_sound_off_silences_held_notes_and_the_spring() {
    let mut t = instrument(5);
    t.control_change(64, 127);
    for key in [48, 55, 60, 64] {
        t.note_on(key, 110);
    }
    render(&mut t, 24000);
    t.control_change(120, 0);
    render(&mut t, 4800);
    assert!(peak(&render(&mut t, 48000)) < 1e-4);
    t.note_on(60, 100);
    assert!(peak(&render(&mut t, 4800)) > 0.01);
}

#[test]
fn tines_stop_leaves_nothing_to_resume_at_the_next_play() {
    let mut t = instrument(5);
    for key in [48, 55, 60, 64] {
        t.note_on(key, 110);
    }
    render(&mut t, 24000);
    // What the graph does on Stop and Seek.
    t.all_notes_off();
    t.reset_performance();
    assert_eq!(peak(&render(&mut t, 48000)), 0.);
}

#[test]
fn tines_seek_keeps_the_players_volume() {
    let mut t = instrument(0);
    t.control_change(7, 0);
    t.all_notes_off();
    t.reset_performance();
    t.note_on(60, 100);
    assert_eq!(peak(&render(&mut t, 4800)), 0.);
    t.reset();
    t.note_on(60, 100);
    assert!(peak(&render(&mut t, 4800)) > 0.01);
}

#[test]
fn tines_sound_off_while_silent_keeps_the_next_notes_spring() {
    let strike = |t: &mut Tines| {
        t.note_on(60, 100);
        render(t, 24000)
    };
    let mut silenced = instrument(5);
    silenced.control_change(120, 0);
    assert_eq!(strike(&mut silenced), strike(&mut instrument(5)));
}

#[test]
fn tines_held_notes_stay_out_of_subnormals() {
    let mut t = instrument(0);
    t.note_on(29, 110);
    render(&mut t, 48000 * 9);
    let voice = t.voices.iter().flatten().next().expect("still held");
    assert_eq!(voice.attack, 0.);
    assert!(voice.low.iter().all(|x| *x == 0. || x.is_normal()));
}

#[test]
fn tines_follows_the_tracks_bend_range() {
    let mut t = instrument(0);
    t.pitch_bend(16383);
    assert!((t.action.bend - 2f64.powf(2. / 12.)).abs() < 1e-3);
    for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
        t.control_change(controller, value);
    }
    assert!((t.action.bend - 2.).abs() < 1e-3);
    // Stop rests the wheel and keeps the configured range.
    t.reset_performance();
    assert_eq!(t.action.bend, 1.);
    t.pitch_bend(0);
    assert!((t.action.bend - 0.5).abs() < 1e-3);
}

#[test]
fn tines_first_note_uses_the_volume_already_set() {
    let mut t = instrument(0);
    t.control_change(7, 0);
    t.note_on(60, 127);
    assert_eq!(peak(&render(&mut t, 4800)), 0.);
}

#[test]
fn tines_filters_reach_exact_zero_instead_of_subnormals() {
    let mut t = instrument(4);
    for key in 30..70 {
        t.note_on(key, 100);
        render(&mut t, 64);
    }
    t.program_change(0);
    t.all_notes_off();
    render(&mut t, 48000 * 5);
    assert_eq!(t.smooth[DRIVE], 0.);
    assert_eq!(t.residual, [0.; 2]);
    for amp in &t.amp {
        assert_eq!([amp.low, amp.mid, amp.high, amp.dc], [0.; 4]);
    }
}
