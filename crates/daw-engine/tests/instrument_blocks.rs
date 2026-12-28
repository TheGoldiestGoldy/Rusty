// SPDX-License-Identifier: GPL-3.0-or-later
//! An instrument sounds the same however long the slices it renders are.

use daw_engine::{
    Instrument, Lnf1Instrument, Lnf1ParamId, Lnf1ParamStore, Lnf1Params, NativeKind,
    NativeParamStore, SamplerInstrument, SamplerParams, SamplerShared, StereoFrame,
    build_native_instrument,
};

/// `(frame, note, velocity)`; velocity 0 releases.
const NOTES: [(usize, u8, u8); 6] = [
    (0, 60, 100),
    (10, 67, 80),
    (5_003, 60, 0),
    (9_000, 67, 0),
    (20_011, 48, 110),
    (20_500, 48, 0),
];

fn play(instrument: &mut dyn Instrument, slice: usize) -> Vec<u32> {
    const FRAMES: usize = 48_000;
    let mut out = Vec::with_capacity(FRAMES * 2);
    let (mut frame, mut next) = (0, 0);
    while frame < FRAMES {
        while let Some(&(at, note, velocity)) = NOTES.get(next)
            && at == frame
        {
            if velocity == 0 {
                instrument.note_off(note);
            } else {
                instrument.note_on(note, velocity);
            }
            next += 1;
        }
        // The engine cuts its blocks at events too.
        let event = NOTES.get(next).map_or(FRAMES, |note| note.0);
        let len = slice.min(event - frame);
        let (mut left, mut right) = (vec![0.0; len], vec![0.0; len]);
        instrument.render(&mut left, &mut right);
        out.extend(left.iter().chain(&right).map(|sample| sample.to_bits()));
        frame += len;
    }
    out
}

/// Interleaving depends on the slice length, so compare channel by channel.
fn channels(bits: &[u32], slice: usize) -> (Vec<u32>, Vec<u32>) {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut at, mut frame) = (0, 0);
    while at < bits.len() {
        let event = NOTES
            .iter()
            .map(|note| note.0)
            .find(|&event| event > frame)
            .unwrap_or(48_000);
        let len = slice.min(event - frame);
        left.extend_from_slice(&bits[at..at + len]);
        right.extend_from_slice(&bits[at + len..at + 2 * len]);
        at += 2 * len;
        frame += len;
    }
    (left, right)
}

/// Returns the left channel, as it sounds one frame at a time.
fn assert_same(what: &str, build: impl Fn() -> Box<dyn Instrument>) -> Vec<u32> {
    let reference = channels(&play(&mut *build(), 1), 1);
    assert!(reference.0.iter().any(|bits| f32::from_bits(*bits) != 0.0));
    for slice in [128, 100] {
        let got = channels(&play(&mut *build(), slice), slice);
        let first = reference.0.iter().zip(&got.0).position(|(a, b)| a != b);
        assert_eq!(first, None, "{what}: {slice}-frame slices, left");
        assert!(reference.1 == got.1, "{what}: {slice}-frame slices, right");
    }
    reference.0
}

#[test]
fn native_devices_do_not_depend_on_the_slice_length() {
    for kind in NativeKind::ALL {
        assert_same(&format!("{kind:?}"), || {
            let store = NativeParamStore::new(&kind.default_values());
            build_native_instrument(kind, 48_000, store)
        });
    }
}

#[test]
fn a_moving_lnf1_output_level_does_not_depend_on_the_slice_length() {
    assert_same("LNF-1", || {
        let store = Lnf1ParamStore::new(Lnf1Params::default());
        let instrument = Lnf1Instrument::with_param_store(48_000, store.clone());
        let mut params = Lnf1Params::default();
        params.set(Lnf1ParamId::OutputLevel, -20.0);
        store.set_params(params);
        Box::new(instrument)
    });
}

#[test]
fn notes_after_silent_gaps_match_in_both_samplers() {
    use daw_engine::multisample::{
        MultiSampleSet, MultiSamplerInstrument, MultiSamplerShared, ZoneSample,
    };
    let sampler = assert_same("sampler", || {
        let audio = vec![
            StereoFrame {
                left: 0.5,
                right: -0.5
            };
            1_000
        ];
        Box::new(SamplerInstrument::new(
            48_000,
            Some(audio.into()),
            SamplerShared::new(SamplerParams::default()),
        ))
    });
    // The region covers note 48, which follows the silence.
    let region = daw_core::sfz::parse_sfz("<region> sample=a.wav lokey=40 hikey=69", &mut |_| None)
        .unwrap()
        .regions
        .remove(0);
    let set = std::sync::Arc::new(MultiSampleSet::from_parts(
        "fixture",
        vec![(region, 0)],
        vec![ZoneSample {
            path: "a.wav".into(),
            data: vec![8_000; 1_000].into(),
            channels: 1,
            rate: 48_000,
            frames: 1_000,
            file_loop: None,
        }],
    ));
    let multisampler = assert_same("multisampler", || {
        Box::new(MultiSamplerInstrument::new(
            48_000,
            set.clone(),
            MultiSamplerShared::new(&Default::default()),
        ))
    });
    // Both rest before note 48 and play it.
    for left in [sampler, multisampler] {
        let sounds = |frames: std::ops::Range<usize>| {
            left[frames]
                .iter()
                .any(|sample| f32::from_bits(*sample) != 0.0)
        };
        assert!(!sounds(19_000..20_011) && sounds(20_011..20_500));
    }
}

#[test]
fn the_sampler_playhead_clears_when_its_last_voice_ends_inside_a_block() {
    let shared = SamplerShared::new(SamplerParams::default());
    let audio = vec![
        StereoFrame {
            left: 0.5,
            right: 0.5
        };
        300
    ];
    let mut sampler = SamplerInstrument::new(48_000, Some(audio.into()), shared.clone());
    sampler.note_on(60, 100);
    sampler.render(&mut [0.0; 128], &mut [0.0; 128]);
    assert!(shared.playhead().is_some());
    sampler.render(&mut [0.0; 512], &mut [0.0; 512]);
    assert_eq!(shared.playhead(), None);
}
