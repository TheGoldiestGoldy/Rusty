// SPDX-License-Identifier: GPL-3.0-or-later
//! Rusty's built-in native instruments.
//!
//! Four devices are faithful Rust ports of Paul Kellett's open-source mda
//! instruments (MIT licence, 2008), using Matthijs Hollemans' documented JUCE
//! edition (MIT, 2021-2025) as the reference for behaviour:
//!
//! | Device | Upstream     | What it is                                 |
//! | ------ | ------------ | ------------------------------------------ |
//! | PNO-1  | mda Piano    | sampled acoustic piano, 32 voices          |
//! | EPN-1  | mda EPiano   | sampled electric piano with tremolo/pan    |
//! | SYN-1  | mda JX10     | two-oscillator analog-style poly synth     |
//! | FM-1   | mda DX10     | two-operator FM synth                      |
//!
//! The DRUM RACK's factory kits are synthesized by [`drums`], an original
//! drum-voice engine written for Rusty.
//!
//! Every device follows the same contract as LNF-1: the UI owns normalized
//! 0..=1 parameter values, publishes them through a lock-free
//! [`NativeParamStore`], and the audio thread polls for a changed snapshot.
//! Rendering never allocates, locks or touches the filesystem. Sample tables
//! are decoded once, on first construction, outside the audio callback.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

use crate::instruments::Instrument;

pub mod drums;
mod june;
mod ladder;
mod mda_dx10;
mod mda_epiano;
mod mda_jx10;
mod mda_piano;
pub(crate) mod tines;

pub use drums::{DrumKitTone, DrumVoice, render_drum_voice};

/// Upper bound on parameters per device; sized for LDR-3, the largest bank.
pub const MAX_NATIVE_PARAMS: usize = daw_core::native_params::ladder::SPECS.len();

/// The built-in devices. The persisted `BuiltinInstrument::bank` marker is
/// [`NativeKind::bank`]; it is not a file path and never triggers SoundFont
/// discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeKind {
    Piano,
    EPiano,
    Poly,
    June,
    Fm,
    Tines,
    Ladder,
}

/// Where a device came from, for the panel's credit line and the licence
/// notices. `upstream` is `None` for Rusty-original devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeCredit {
    pub upstream: Option<&'static str>,
    pub authors: &'static str,
    pub licence: &'static str,
}

const MDA_AUTHORS: &str = "Paul Kellett (mda), JUCE edition by Matthijs Hollemans";

impl NativeKind {
    pub const ALL: [Self; 7] = [
        Self::Piano,
        Self::EPiano,
        Self::Poly,
        Self::Fm,
        Self::Tines,
        Self::June,
        Self::Ladder,
    ];

    pub const fn bank(self) -> &'static str {
        match self {
            Self::Piano => daw_core::PNO1_BANK,
            Self::EPiano => daw_core::EPN1_BANK,
            Self::Tines => daw_core::TINES73_BANK,
            Self::June => daw_core::JUNE6_BANK,
            Self::Poly => daw_core::SYN1_BANK,
            Self::Fm => daw_core::FM1_BANK,
            Self::Ladder => daw_core::LDR3_BANK,
        }
    }

    pub fn from_bank(bank: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.bank() == bank)
    }

    /// Short device name shown on the chassis.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Piano => "PNO-1",
            Self::EPiano => "EPN-1",
            Self::Tines => "Rusty Tines 73",
            Self::June => "JUNE-6",
            Self::Poly => "SYN-1",
            Self::Fm => "FM-1",
            Self::Ladder => "LDR-3",
        }
    }

    /// What the device is, in plain words.
    pub const fn role(self) -> &'static str {
        match self {
            Self::Piano => "Acoustic piano",
            Self::EPiano => "Electric piano",
            Self::Tines => "Stage piano",
            Self::June => "Six-voice polysynth",
            Self::Poly => "Analog poly synth",
            Self::Fm => "FM synth",
            Self::Ladder => "ladder synth",
        }
    }

    pub const fn voices(self) -> usize {
        match self {
            Self::Piano | Self::EPiano | Self::Tines => 32,
            Self::June => 6,
            Self::Poly | Self::Fm | Self::Ladder => 8,
        }
    }

    pub const fn credit(self) -> NativeCredit {
        match self {
            Self::Piano => NativeCredit {
                upstream: Some("mda Piano"),
                authors: MDA_AUTHORS,
                licence: "MIT",
            },
            Self::Tines => NativeCredit {
                upstream: Some("jRhodes3d"),
                authors: "Jeffrey Learman",
                licence: "CC BY 4.0",
            },
            Self::EPiano => NativeCredit {
                upstream: Some("mda ePiano"),
                authors: MDA_AUTHORS,
                licence: "MIT",
            },
            Self::June => NativeCredit {
                upstream: None,
                authors: "Rusty contributors",
                licence: "GPL-3.0-or-later",
            },
            Self::Poly => NativeCredit {
                upstream: Some("mda JX10"),
                authors: MDA_AUTHORS,
                licence: "MIT",
            },
            Self::Ladder => NativeCredit {
                upstream: Some("rusted-moog"),
                authors: "gpasquero",
                licence: "MIT",
            },
            Self::Fm => NativeCredit {
                upstream: Some("mda DX10"),
                authors: MDA_AUTHORS,
                licence: "MIT",
            },
        }
    }

    pub fn specs(self) -> &'static [NativeParamSpec] {
        match self {
            Self::Piano => daw_core::native_params::piano::SPECS,
            Self::EPiano => daw_core::native_params::epiano::SPECS,
            Self::Tines => daw_core::native_params::tines::SPECS,
            Self::June => daw_core::native_params::june::SPECS,
            Self::Poly => daw_core::native_params::jx10::SPECS,
            Self::Fm => daw_core::native_params::dx10::SPECS,
            Self::Ladder => daw_core::native_params::ladder::SPECS,
        }
    }

    pub fn presets(self) -> &'static [NativePreset] {
        match self {
            Self::Piano => daw_core::native_params::piano::PRESETS,
            Self::EPiano => daw_core::native_params::epiano::PRESETS,
            Self::Tines => daw_core::native_params::tines::PRESETS,
            Self::June => daw_core::native_params::june::PRESETS,
            Self::Poly => daw_core::native_params::presets::JX10_PRESETS,
            Self::Fm => daw_core::native_params::presets::DX10_PRESETS,
            Self::Ladder => daw_core::native_params::ladder::PRESETS,
        }
    }

    pub fn param_count(self) -> usize {
        self.specs().len()
    }

    /// Default values: the first factory preset.
    pub fn default_values(self) -> Vec<f32> {
        self.presets()[0].values.to_vec()
    }

    /// Bring stored values to exactly `param_count` entries in 0..=1. Older
    /// or hand-edited projects with too few values get defaults for the rest.
    pub fn sanitize(self, values: &[f32]) -> Vec<f32> {
        let defaults = self.presets()[0].values;
        (0..self.param_count())
            .map(|index| {
                values
                    .get(index)
                    .copied()
                    .filter(|value| value.is_finite())
                    .unwrap_or(defaults[index])
                    .clamp(0.0, 1.0)
            })
            .collect()
    }

    pub fn preset_index(self, name: &str) -> Option<usize> {
        self.presets()
            .iter()
            .position(|preset| preset.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Group parameters into display pages of up to eight knobs.
    pub fn pages(self) -> &'static [NativePage] {
        match self {
            Self::Piano => daw_core::native_params::piano::PAGES,
            Self::EPiano => daw_core::native_params::epiano::PAGES,
            Self::Tines => daw_core::native_params::tines::PAGES,
            Self::June => daw_core::native_params::june::PAGES,
            Self::Poly => daw_core::native_params::jx10::PAGES,
            Self::Fm => daw_core::native_params::dx10::PAGES,
            Self::Ladder => daw_core::native_params::ladder::PAGES,
        }
    }
}

pub use daw_core::native_params::{NativePage, NativeParamSpec, NativePreset, ParamFormatter};

/// Lock-free parameter mailbox shared by the UI and one or more device
/// instances (a track's monitor and its Session clip voices).
#[derive(Debug)]
pub struct NativeParamStore {
    scope_id: u32,
    values: [AtomicU32; MAX_NATIVE_PARAMS],
    changed: AtomicBool,
    ladder_meter: AtomicU32,
}

pub type NativeParamHandle = Arc<NativeParamStore>;

impl NativeParamStore {
    pub fn new(values: &[f32]) -> NativeParamHandle {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let store = crate::process::shared(|| {
            Arc::new(Self {
                values: core::array::from_fn(|_| AtomicU32::new(0)),
                changed: AtomicBool::new(false),
                ladder_meter: AtomicU32::new(0),
                scope_id: NEXT.fetch_add(1, Ordering::Relaxed),
            })
        });
        store.set_values(values);
        store
    }

    /// Process-local identity shared by the device's live render lanes.
    pub fn scope_id(&self) -> u32 {
        self.scope_id
    }

    /// Active voices and latest voice cutoff in Hz, from the most recent
    /// LDR-3 renderer using this mailbox. This is not a sum over Session clips.
    pub fn ladder_snapshot(&self) -> (usize, u32) {
        let v = self.ladder_meter.load(Ordering::Relaxed);
        ((v & 15) as usize, v >> 4)
    }

    pub fn set_values(&self, values: &[f32]) {
        for (slot, value) in self.values.iter().zip(values) {
            slot.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
        self.changed.store(true, Ordering::Release);
    }

    pub fn get(&self, index: usize) -> f32 {
        self.values
            .get(index)
            .map_or(0.0, |slot| f32::from_bits(slot.load(Ordering::Relaxed)))
    }

    /// Copy the values into `out` without allocating.
    pub fn read_into(&self, out: &mut [f32; MAX_NATIVE_PARAMS]) {
        for (dst, slot) in out.iter_mut().zip(&self.values) {
            *dst = f32::from_bits(slot.load(Ordering::Relaxed));
        }
    }

    /// Poll from the audio thread. Each instance keeps its own `seen` flag so
    /// several instances can share one store without stealing updates.
    fn poll(&self, generation: &mut u32, out: &mut [f32; MAX_NATIVE_PARAMS]) -> bool {
        if !self.changed.load(Ordering::Acquire) {
            return false;
        }
        // `changed` is never cleared: a cheap generation counter derived from
        // the value bits tells each instance whether anything moved.
        let mut hash = 0x811C_9DC5_u32;
        for slot in &self.values {
            hash = (hash ^ slot.load(Ordering::Relaxed)).wrapping_mul(0x0100_0193);
        }
        if hash == *generation {
            return false;
        }
        *generation = hash;
        self.read_into(out);
        true
    }
}

/// Parameter polling shared by the native devices. The renderer must split
/// calls at poll boundaries so that polling lands on the same samples.
#[derive(Debug)]
pub(crate) struct ParamFeed {
    store: NativeParamHandle,
    generation: u32,
    countdown: u32,
    pub(crate) values: [f32; MAX_NATIVE_PARAMS],
    manual: [f32; MAX_NATIVE_PARAMS],
    overrides: [Option<f32>; MAX_NATIVE_PARAMS],
}

const POLL_INTERVAL: u32 = 64;

impl ParamFeed {
    pub(crate) fn new(store: NativeParamHandle) -> Self {
        let mut values = [0.0; MAX_NATIVE_PARAMS];
        let mut generation = 0;
        store.poll(&mut generation, &mut values);
        store.read_into(&mut values);
        Self {
            store,
            generation,
            countdown: POLL_INTERVAL,
            values,
            manual: values,
            overrides: [None; MAX_NATIVE_PARAMS],
        }
    }

    /// Keep a pre-render poll on the same frame as in the one-sample path.
    fn frames_to_poll(&self) -> usize {
        (self.countdown as usize).saturating_sub(1).max(1)
    }

    /// Returns true when new values arrived and derived state must update.
    pub(crate) fn tick(&mut self, frames: usize) -> bool {
        let frames = u32::try_from(frames).unwrap_or(u32::MAX);
        if self.countdown > frames {
            self.countdown -= frames;
            return false;
        }
        self.countdown = POLL_INTERVAL;
        let changed = self.store.poll(&mut self.generation, &mut self.manual);
        if changed {
            self.merge_overrides();
        }
        changed
    }

    fn merge_overrides(&mut self) {
        for (i, dst) in self.values.iter_mut().enumerate() {
            *dst = self.overrides[i].unwrap_or(self.manual[i]);
        }
    }

    pub(crate) fn set_overrides(&mut self, values: &[Option<f32>]) -> bool {
        self.overrides.fill(None);
        for (dst, value) in self.overrides.iter_mut().zip(values) {
            *dst = *value;
        }
        self.store.poll(&mut self.generation, &mut self.manual);
        let previous = self.values;
        self.merge_overrides();
        previous != self.values
    }

    pub(crate) fn manual_parameter(&self, param: usize) -> Option<f32> {
        self.manual.get(param).copied()
    }

    /// Load a factory preset locally (MIDI program change). The UI-facing
    /// store is left unchanged; the next UI edit wins again.
    pub(crate) fn load_preset(&mut self, preset: &NativePreset) {
        for (dst, value) in self.manual.iter_mut().zip(preset.values) {
            *dst = *value;
        }
        self.merge_overrides();
    }
}

trait NativeDevice: Instrument {
    /// Longest bit-identical slice before a poll or voice-cull boundary.
    fn steady_frames(&self) -> usize {
        usize::MAX
    }
}

/// Build a device instance. Construction may allocate (sample tables are
/// decoded on first use); call it from the UI or graph-build thread only.
pub fn build_native_instrument(
    kind: NativeKind,
    sample_rate: u32,
    store: NativeParamHandle,
) -> Box<dyn Instrument> {
    let sample_rate = sample_rate.max(8_000) as f32;
    let inner: Box<dyn NativeDevice> = match kind {
        NativeKind::Piano => Box::new(mda_piano::MdaPiano::new(sample_rate, store)),
        NativeKind::Tines => Box::new(tines::Tines::new(sample_rate, store)),
        NativeKind::EPiano => Box::new(mda_epiano::MdaEPiano::new(sample_rate, store)),
        NativeKind::June => Box::new(june::June::new(sample_rate, store)),
        NativeKind::Poly => Box::new(mda_jx10::MdaJx10::new(sample_rate, store)),
        NativeKind::Ladder => Box::new(ladder::Ladder::new(sample_rate, store)),
        NativeKind::Fm => Box::new(mda_dx10::MdaDx10::new(sample_rate, store)),
    };
    Box::new(Trimmed {
        inner,
        gain: kind.output_trim(),
    })
}

impl NativeKind {
    /// Fixed output gain so the devices sit at similar loudness with
    /// headroom on a track at 100%. Upstream levels are left untouched
    /// inside the engines; four-note chords at velocity 96 peak near -6 dBFS.
    const fn output_trim(self) -> f32 {
        match self {
            Self::Piano => 0.32,
            Self::EPiano => 0.6,
            Self::Tines => 0.51,
            Self::June => 1.0,
            Self::Poly => 0.35,
            Self::Fm => 0.7,
            Self::Ladder => 0.65,
        }
    }
}

/// Applies a device's output trim.
#[derive(Debug)]
struct Trimmed {
    inner: Box<dyn NativeDevice>,
    gain: f32,
}

impl Instrument for Trimmed {
    fn release_tail_frames(&self) -> u64 {
        self.inner.release_tail_frames()
    }
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.inner.effective_native_parameter(param)
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        self.inner.set_native_automation_frame(values);
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        self.inner.manual_native_parameter(param)
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut done = 0;
        while done < left.len() {
            let end = done + self.inner.steady_frames().min(left.len() - done);
            self.inner
                .render(&mut left[done..end], &mut right[done..end]);
            done = end;
        }
        for sample in left.iter_mut().chain(right.iter_mut()) {
            *sample *= self.gain;
        }
    }
    fn note_on(&mut self, note: u8, velocity: u8) {
        self.inner.note_on(note, velocity);
    }
    fn note_off(&mut self, note: u8) {
        self.inner.note_off(note);
    }
    fn pitch_bend(&mut self, value: u16) {
        self.inner.pitch_bend(value);
    }
    fn control_change(&mut self, controller: u8, value: u8) {
        self.inner.control_change(controller, value);
    }
    fn program_change(&mut self, program: u8) {
        self.inner.program_change(program);
    }
    fn all_notes_off(&mut self) {
        self.inner.all_notes_off();
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn reset_performance(&mut self) {
        self.inner.reset_performance();
    }
    fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
        self.inner.midi_message(channel, command, data1, data2);
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Render `seconds` of audio for one note and return the stereo peak.
    pub(crate) fn render_note_peak(kind: NativeKind, note: u8, velocity: u8, seconds: f32) -> f32 {
        let store = NativeParamStore::new(&kind.default_values());
        let mut instrument = build_native_instrument(kind, 44_100, store);
        instrument.note_on(note, velocity);
        let mut peak = 0.0_f32;
        let mut left = [0.0_f32; 64];
        let mut right = [0.0_f32; 64];
        let blocks = (seconds * 44_100.0 / 64.0) as usize;
        for block in 0..blocks {
            if block == blocks / 2 {
                instrument.note_off(note);
            }
            instrument.render(&mut left, &mut right);
            for (l, r) in left.iter().zip(&right) {
                assert!(l.is_finite() && r.is_finite(), "{kind:?} produced NaN");
                peak = peak.max(l.abs()).max(r.abs());
            }
        }
        peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_device_has_consistent_specs_presets_and_pages() {
        for kind in NativeKind::ALL {
            let count = kind.param_count();
            assert!(count <= MAX_NATIVE_PARAMS, "{kind:?}");
            assert!(!kind.presets().is_empty(), "{kind:?} presets");
            for preset in kind.presets() {
                assert_eq!(preset.values.len(), count, "{kind:?} {}", preset.name);
                assert!(preset.values.iter().all(|v| (0.0..=1.0).contains(v)));
            }
            let mut seen = vec![false; count];
            for page in kind.pages() {
                assert!(page.params.len() <= 8, "{kind:?} page {}", page.label);
                for &index in page.params {
                    assert!(!seen[index], "{kind:?} param {index} on two pages");
                    seen[index] = true;
                }
            }
            assert!(
                seen.iter().all(|s| *s),
                "{kind:?} has a parameter on no page"
            );
            for spec in kind.specs() {
                assert!(spec.short.chars().count() <= 8, "{} short label", spec.name);
                let _ = (spec.format)(0.0);
                let _ = (spec.format)(1.0);
            }
            assert_eq!(NativeKind::from_bank(kind.bank()), Some(kind));
            let device = daw_core::native_device(kind.bank()).expect("registered in daw-core");
            assert_eq!(device.name, kind.code());
        }
    }

    #[test]
    fn sanitize_pads_short_lists_and_clamps() {
        let kind = NativeKind::Poly;
        let values = kind.sanitize(&[2.0, f32::NAN]);
        assert_eq!(values.len(), kind.param_count());
        assert_eq!(values[0], 1.0);
        assert_eq!(values[1], kind.presets()[0].values[1]);
    }

    #[test]
    fn every_device_sounds_and_stays_finite() {
        for kind in NativeKind::ALL {
            let peak = test_support::render_note_peak(kind, 60, 100, 1.0);
            assert!(peak > 0.01, "{kind:?} peak {peak}");
            assert!(peak < 4.0, "{kind:?} peak {peak}");
        }
    }

    /// Fundamental near A4: the lag with the highest normalized
    /// autocorrelation between 280 and 690 Hz, refined parabolically.
    fn estimate_hz(samples: &[f32], rate: f32) -> f32 {
        let corr = |lag: usize| {
            let (a, b) = (&samples[..samples.len() - lag], &samples[lag..]);
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let norm = (a.iter().map(|x| x * x).sum::<f32>()
                * b.iter().map(|y| y * y).sum::<f32>())
            .sqrt();
            dot / norm.max(1.0e-12)
        };
        let lags = (rate / 690.0) as usize..(rate / 280.0) as usize;
        let best = lags.max_by(|a, b| corr(*a).total_cmp(&corr(*b))).unwrap();
        let (l, c, r) = (corr(best - 1), corr(best), corr(best + 1));
        let shift = 0.5 * (l - r) / (l - 2.0 * c + r);
        rate / (best as f32 + shift)
    }

    #[test]
    fn every_device_plays_a4_at_440_hz() {
        for kind in NativeKind::ALL {
            let mut values = kind.default_values();
            if kind == NativeKind::June {
                use daw_core::native_params::june::*;
                for index in [PITCH, SUB, NOISE, DRIFT, CHORUS] {
                    values[index] = 0.0;
                }
            }
            if kind == NativeKind::Poly {
                values[0] = 0.0; // oscillator 1 only, so the period is unambiguous
                values[20] = 0.5; // no vibrato or PWM
            }
            if kind == NativeKind::Fm {
                values[10] = 0.0; // no vibrato
            }
            if matches!(kind, NativeKind::Piano | NativeKind::EPiano) {
                values[10] = 0.0; // no random detune
            }
            let store = NativeParamStore::new(&values);
            let mut device = build_native_instrument(kind, 48_000, store);
            device.note_on(69, 100);
            let mut left = vec![0.0_f32; 48_000 / 2];
            let mut right = vec![0.0_f32; 48_000 / 2];
            device.render(&mut left, &mut right);
            let window = &left[12_000..20_000];
            let hz = estimate_hz(window, 48_000.0);
            assert!((hz / 440.0 - 1.0).abs() < 0.01, "{kind:?} played {hz} Hz");
        }
    }

    #[test]
    fn shared_store_updates_reach_every_instance() {
        let store = NativeParamStore::new(&NativeKind::Piano.default_values());
        let mut a = ParamFeed::new(store.clone());
        let mut b = ParamFeed::new(store.clone());
        let mut values = NativeKind::Piano.default_values();
        values[0] = 0.123;
        store.set_values(&values);
        assert!(a.tick(POLL_INTERVAL as usize));
        assert!(b.tick(POLL_INTERVAL as usize));
        assert_eq!(a.values[0], 0.123);
        assert_eq!(b.values[0], 0.123);
        assert!(!a.tick(POLL_INTERVAL as usize));
    }
}
