// SPDX-License-Identifier: GPL-3.0-or-later
//! FM-1: Rust port of mda DX10, a two-operator FM synth.
//!
//! Original C++ (c) 2008 Paul Kellett, JUCE edition (c) 2021-2025 Matthijs
//! Hollemans, both MIT licensed; see THIRD_PARTY_NOTICES.md. Factory patches
//! are upstream's.
//!
//! One sine modulator (a recursive oscillator) phase-modulates a carrier that
//! is waveshaped by the "waveform" control. Both operators have their own
//! envelopes; a slow LFO adds vibrato.

// Upstream's rounded constants (6.283, 0.7071, ...) are kept on purpose so
// the port sounds the same as the original.
#![allow(clippy::approx_constant)]

use super::{NativeParamHandle, ParamFeed};
use crate::instruments::Instrument;
use daw_core::native_params::dx10::ratio;
use daw_core::native_params::presets::DX10_PRESETS;

const NVOICES: usize = 8;
const SILENCE: f32 = 0.0003;
const SUSTAIN: i32 = 128;

#[derive(Clone, Copy, Default)]
struct Voice {
    note: i32,
    car: f32,
    dcar: f32,
    dmod: f32,
    mod0: f32,
    mod1: f32,
    env: f32,
    cenv: f32,
    catt: f32,
    cdec: f32,
    menv: f32,
    mlev: f32,
    mdec: f32,
}

pub(super) struct MdaDx10 {
    feed: ParamFeed,
    inverse_sample_rate: f32,
    voices: [Voice; NVOICES],
    sustain: bool,
    volume: f32,
    mod_wheel: f32,
    pitch_bend: f32,
    lfo_step: i32,
    lfo0: f32,
    lfo1: f32,
    modulation_amount: f32,
    cull_countdown: u32,
    // Derived parameters.
    tune: f32,
    fine_tune: f32,
    ratio: f32,
    velocity_sensitivity: f32,
    vibrato: f32,
    attack: f32,
    decay: f32,
    release: f32,
    mod_initial_level: f32,
    mod_decay: f32,
    mod_sustain: f32,
    mod_release: f32,
    richness: f32,
    mod_mix: f32,
    lfo_inc: f32,
}

impl std::fmt::Debug for MdaDx10 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdaDx10").finish_non_exhaustive()
    }
}

impl MdaDx10 {
    pub(super) fn new(sample_rate: f32, store: NativeParamHandle) -> Self {
        let mut synth = Self {
            feed: ParamFeed::new(store),
            inverse_sample_rate: 1.0 / sample_rate,
            voices: [Voice {
                cdec: 0.99,
                ..Voice::default()
            }; NVOICES],
            sustain: false,
            volume: 0.0035,
            mod_wheel: 0.0,
            pitch_bend: 1.0,
            lfo_step: 0,
            lfo0: 0.0,
            lfo1: 1.0,
            modulation_amount: 0.0,
            cull_countdown: 64,
            tune: 0.0,
            fine_tune: 0.0,
            ratio: 1.0,
            velocity_sensitivity: 0.0,
            vibrato: 0.0,
            attack: 1.0,
            decay: 1.0,
            release: 0.99,
            mod_initial_level: 0.0,
            mod_decay: 0.0,
            mod_sustain: 0.0,
            mod_release: 0.0,
            richness: 0.0,
            mod_mix: 0.0,
            lfo_inc: 0.0,
        };
        synth.update();
        synth
    }

    fn update(&mut self) {
        let p = self.feed.values;
        let inverse = self.inverse_sample_rate;
        self.tune = 8.175_799 * inverse * 2.0_f32.powf((p[11] * 6.9).floor() - 2.0);
        self.fine_tune = p[12] + p[12] - 1.0;
        self.ratio = core::f32::consts::FRAC_PI_2 * ratio(p[3], p[4]);
        self.velocity_sensitivity = p[9];
        self.vibrato = 0.001 * p[10] * p[10];
        self.attack = 1.0 - (-inverse * (8.0 - 8.0 * p[0]).exp()).exp();
        self.decay = if p[1] > 0.98 {
            1.0
        } else {
            (-inverse * (5.0 - 8.0 * p[1]).exp()).exp()
        };
        self.release = (-inverse * (5.0 - 5.0 * p[2]).exp()).exp();
        self.mod_initial_level = 0.0002 * p[5] * p[5];
        self.mod_decay = 1.0 - (-inverse * (6.0 - 7.0 * p[6]).exp()).exp();
        self.mod_sustain = 0.0002 * p[7] * p[7];
        self.mod_release = 1.0 - (-inverse * (5.0 - 8.0 * p[8]).exp()).exp();
        self.richness = 0.50 - 3.0 * p[13] * p[13];
        self.mod_mix = 0.25 * p[14] * p[14];
        self.lfo_inc = 628.3 * inverse * 25.0 * p[15] * p[15];
    }

    fn start_note(&mut self, note: i32, velocity: i32) {
        let mut quietest = 1.0;
        let mut vl = 0;
        for (index, voice) in self.voices.iter().enumerate() {
            if voice.env < quietest {
                quietest = voice.env;
                vl = index;
            }
        }
        let mut p = (0.057_762_265 * (note as f32 + self.fine_tune)).exp();
        let dcar = self.tune * self.pitch_bend * p;
        p = p.min(50.0);
        p *= 64.0 + self.velocity_sensitivity * (velocity - 64) as f32;
        let dmod = self.ratio * dcar;
        let waveform = self.feed.values[13];
        self.voices[vl] = Voice {
            note,
            car: 0.0,
            dcar,
            dmod: 2.0 * dmod.cos(),
            mod0: 0.0,
            mod1: dmod.sin(),
            env: (1.5 - waveform) * self.volume * (velocity + 10) as f32,
            cenv: 0.0,
            catt: self.attack,
            cdec: self.decay,
            menv: self.mod_initial_level * p,
            mlev: self.mod_sustain * p,
            mdec: self.mod_decay,
        };
    }

    fn release_note(&mut self, note: i32) {
        for voice in &mut self.voices {
            if voice.note == note {
                if self.sustain {
                    voice.note = SUSTAIN;
                } else {
                    voice.cdec = self.release;
                    voice.env = voice.cenv;
                    voice.catt = 1.0;
                    voice.mlev = 0.0;
                    voice.mdec = self.mod_release;
                }
            }
        }
    }

    fn cull(&mut self) {
        for voice in &mut self.voices {
            if voice.env < SILENCE {
                voice.env = 0.0;
                voice.cenv = 0.0;
            }
            if voice.menv < SILENCE {
                voice.menv = 0.0;
                voice.mlev = 0.0;
            }
        }
    }
}

impl super::NativeDevice for MdaDx10 {
    fn steady_frames(&self) -> usize {
        self.feed.frames_to_poll().min(self.cull_countdown as usize)
    }
}

impl Instrument for MdaDx10 {
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.values.get(param).copied()
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        if self.feed.set_overrides(values) {
            self.update();
        }
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        self.feed.manual_parameter(param)
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.feed.tick(left.len()) {
            self.update();
        }
        for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
            self.lfo_step -= 1;
            if self.lfo_step < 0 {
                self.lfo0 += self.lfo_inc * self.lfo1;
                self.lfo1 -= self.lfo_inc * self.lfo0;
                self.modulation_amount = self.lfo1 * (self.mod_wheel + self.vibrato);
                self.lfo_step = 100;
            }
            let mut o = 0.0_f32;
            for voice in &mut self.voices {
                let e = voice.env;
                if e <= SILENCE {
                    continue;
                }
                voice.env = e * voice.cdec;
                voice.cenv += voice.catt * (e - voice.cenv);
                let y = voice.dmod * voice.mod0 - voice.mod1;
                voice.mod1 = voice.mod0;
                voice.mod0 = y;
                voice.menv += voice.mdec * (voice.mlev - voice.menv);
                let mut x = voice.car + voice.dcar + y * voice.menv + self.modulation_amount;
                // Wrap into -1..1 without unbounded loops on extreme input.
                if !(-1.0..=1.0).contains(&x) {
                    x = (x + 1.0).rem_euclid(2.0) - 1.0;
                }
                voice.car = x;
                let s = x + x * x * x * (self.richness * x * x - 1.0 - self.richness);
                o += voice.cenv * (self.mod_mix * voice.mod1 + s);
            }
            if !o.is_finite() {
                o = 0.0;
            }
            *out_l = o;
            *out_r = o;
        }
        let frames = u32::try_from(left.len()).unwrap_or(u32::MAX);
        if self.cull_countdown <= frames {
            self.cull_countdown = 64;
            self.cull();
        } else {
            self.cull_countdown -= frames;
        }
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        if velocity == 0 {
            self.release_note(i32::from(note & 0x7F));
        } else {
            self.start_note(i32::from(note & 0x7F), i32::from(velocity & 0x7F));
        }
    }

    fn note_off(&mut self, note: u8) {
        self.release_note(i32::from(note & 0x7F));
    }

    fn pitch_bend(&mut self, value: u16) {
        let bend = f32::from(value) - 8192.0;
        self.pitch_bend = if bend > 0.0 {
            1.0 + 0.000_014_951 * bend
        } else {
            1.0 + 0.000_013_318 * bend
        };
    }

    fn control_change(&mut self, controller: u8, value: u8) {
        let value = i32::from(value & 0x7F);
        match controller {
            0x01 => self.mod_wheel = 0.000_000_05 * (value * value) as f32,
            0x07 => self.volume = 0.000_000_35 * (value * value) as f32,
            0x40 => {
                self.sustain = value & 0x40 != 0;
                if !self.sustain {
                    self.release_note(SUSTAIN);
                }
            }
            c if c > 0x7A => self.all_notes_off(),
            _ => {}
        }
    }

    fn program_change(&mut self, program: u8) {
        if let Some(preset) = DX10_PRESETS.get(usize::from(program)) {
            self.feed.load_preset(preset);
            self.update();
        }
    }

    fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            voice.cdec = 0.99;
        }
        self.sustain = false;
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            *voice = Voice {
                cdec: 0.99,
                ..Voice::default()
            };
        }
        self.mod_wheel = 0.0;
        self.pitch_bend = 1.0;
        self.volume = 0.0035;
        self.sustain = false;
        self.lfo_step = 0;
        self.lfo0 = 0.0;
        self.lfo1 = 1.0;
        self.modulation_amount = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NativeKind, NativeParamStore, build_native_instrument};

    #[test]
    fn every_factory_patch_renders_finite_audio() {
        for preset in NativeKind::Fm.presets() {
            let store = NativeParamStore::new(preset.values);
            let mut synth = build_native_instrument(NativeKind::Fm, 48_000, store);
            synth.note_on(57, 110);
            let mut left = [0.0_f32; 128];
            let mut right = [0.0_f32; 128];
            let mut peak = 0.0_f32;
            for block in 0..300 {
                if block == 200 {
                    synth.note_off(57);
                }
                synth.render(&mut left, &mut right);
                for sample in left {
                    assert!(sample.is_finite(), "{}", preset.name);
                    peak = peak.max(sample.abs());
                }
            }
            assert!(peak > 0.001 && peak < 4.0, "{} peak {peak}", preset.name);
        }
    }
}
