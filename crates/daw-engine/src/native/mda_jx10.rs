// SPDX-License-Identifier: GPL-3.0-or-later
//! SYN-1: Rust port of mda JX10, a two-oscillator analog-style poly synth.
//!
//! Original C++ (c) 2008 Paul Kellett, JUCE edition (c) 2021-2025 Matthijs
//! Hollemans, both MIT licensed; see THIRD_PARTY_NOTICES.md. Factory patches
//! are upstream's, including those credited [SA] and [ZF] in their names.
//!
//! The oscillators integrate band-limited sinc pulses into saw and pulse
//! waves; a resonant Chamberlin-style state-variable filter, two exponential
//! ADSR envelopes and an LFO (updated every 32 samples) complete the voice.

// Upstream's rounded constants (6.283, 0.7071, ...) are kept on purpose so
// the port sounds the same as the original.
#![allow(clippy::approx_constant)]

use core::f32::consts::{PI, TAU};

use super::{NativeParamHandle, ParamFeed};
use crate::instruments::Instrument;
use daw_core::native_params::presets::JX10_PRESETS;

const NVOICES: usize = 8;
const SILENCE: f32 = 0.0001;
const ANALOG: f32 = 0.002;
const LFO_MAX: i32 = 32;
const SUSTAIN: i32 = -1;

#[derive(Clone, Copy, Default)]
struct Voice {
    note: i32,
    channel: u8,
    member_pressure: u8,
    period: f32,
    target: f32,
    detune: f32,
    p1: f32,
    pmax1: f32,
    dp1: f32,
    sin01: f32,
    sin11: f32,
    sinx1: f32,
    dc1: f32,
    lev1: f32,
    p2: f32,
    pmax2: f32,
    dp2: f32,
    sin02: f32,
    sin12: f32,
    sinx2: f32,
    dc2: f32,
    lev2: f32,
    saw: f32,
    fc: f32,
    ff: f32,
    f0: f32,
    f1: f32,
    f2: f32,
    env: f32,
    envd: f32,
    envl: f32,
    fenv: f32,
    fenvd: f32,
    fenvl: f32,
}

pub(super) struct MdaJx10 {
    feed: ParamFeed,
    sample_rate: f32,
    inverse_sample_rate: f32,
    voices: [Voice; NVOICES],
    filter_zip: f32,
    lfo_step: i32,
    last_note: i32,
    noise_seed: u32,
    lfo: f32,
    fmod: f32,
    pwm: f32,
    vib: f32,
    cull_countdown: u32,
    // MIDI state.
    sustain: bool,
    member_sustain: [bool; 16],
    volume: f32,
    mod_wheel: f32,
    filter_ctl: f32,
    resonance_ctl: f32,
    pressure: f32,
    pitch_bend: f32,
    inverse_pitch_bend: f32,
    member_bend: [f32; 16],
    member_bend_raw: [u16; 16],
    member_bend_range: [f32; 16],
    member_rpn: [(u8, u8); 16],
    member_timbre: [f32; 16],
    member_pressure: [u8; 16],
    // Derived parameters.
    mode: i32,
    osc_mix: f32,
    detune: f32,
    tune: f32,
    glide_rate: f32,
    glide_bend: f32,
    filter_q: f32,
    filter_multiplier: f32,
    filter_lfo_depth: f32,
    filter_env_depth: f32,
    velocity_sensitivity: f32,
    ignore_velocity: bool,
    filter_attack: f32,
    filter_decay: f32,
    filter_sustain: f32,
    filter_release: f32,
    env_attack: f32,
    env_decay: f32,
    env_sustain: f32,
    env_release: f32,
    lfo_inc: f32,
    noise_mix: f32,
    volume_trim: f32,
    vibrato: f32,
    pwm_depth: f32,
}

impl std::fmt::Debug for MdaJx10 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdaJx10").finish_non_exhaustive()
    }
}

impl MdaJx10 {
    pub(super) fn new(sample_rate: f32, store: NativeParamHandle) -> Self {
        let voice = Voice {
            dp1: 1.0,
            dp2: 1.0,
            ..Voice::default()
        };
        let mut synth = Self {
            feed: ParamFeed::new(store),
            sample_rate,
            inverse_sample_rate: 1.0 / sample_rate,
            voices: [voice; NVOICES],
            filter_zip: 0.0,
            lfo_step: 0,
            last_note: 0,
            noise_seed: 22222,
            lfo: 0.0,
            fmod: 0.0,
            pwm: 1.0,
            vib: 1.0,
            cull_countdown: 64,
            sustain: false,
            member_sustain: [false; 16],
            volume: 0.0005,
            mod_wheel: 0.0,
            filter_ctl: 0.0,
            resonance_ctl: 1.0,
            pressure: 0.0,
            pitch_bend: 1.0,
            inverse_pitch_bend: 1.0,
            member_bend: [1.0; 16],
            member_bend_raw: [8192; 16],
            member_bend_range: [2.0; 16],
            member_rpn: [(127, 127); 16],
            member_timbre: [0.0; 16],
            member_pressure: [0; 16],
            mode: 0,
            osc_mix: 0.0,
            detune: 1.0,
            tune: 1.0,
            glide_rate: 1.0,
            glide_bend: 0.0,
            filter_q: 0.0,
            filter_multiplier: 0.0,
            filter_lfo_depth: 0.0,
            filter_env_depth: 0.0,
            velocity_sensitivity: 0.0,
            ignore_velocity: false,
            filter_attack: 0.0,
            filter_decay: 0.0,
            filter_sustain: 0.0,
            filter_release: 0.0,
            env_attack: 0.0,
            env_decay: 0.0,
            env_sustain: 0.0,
            env_release: 0.0,
            lfo_inc: 0.0,
            noise_mix: 0.0,
            volume_trim: 1.0,
            vibrato: 0.0,
            pwm_depth: 0.0,
        };
        synth.update();
        synth.update_lfo_targets();
        synth
    }

    fn update(&mut self) {
        let p = self.feed.values;
        self.osc_mix = p[0];
        let semi = (48.0 * p[1]).floor() - 24.0;
        let cent = 15.876 * p[2] - 7.938;
        let cent = 0.1 * (cent * cent * cent).floor();
        self.detune = 1.059_463_1_f32.powf(-semi - 0.01 * cent);
        self.mode = (7.9 * p[3]) as i32;
        let inverse_update_rate = self.inverse_sample_rate * LFO_MAX as f32;
        self.glide_rate = if p[4] < 0.02 {
            1.0
        } else {
            1.0 - (-inverse_update_rate * (6.0 - 7.0 * p[4]).exp()).exp()
        };
        let bend = 6.604 * p[5] - 3.302;
        self.glide_bend = bend * bend * bend;
        self.filter_multiplier = 8.0 * p[6] - 1.5;
        self.filter_q = (1.0 - p[7]) * (1.0 - p[7]);
        self.filter_env_depth = 12.0 * p[8] - 6.0;
        self.filter_lfo_depth = 2.5 * p[9] * p[9];
        if p[10] < 0.05 {
            self.velocity_sensitivity = 0.0;
            self.ignore_velocity = true;
        } else {
            self.velocity_sensitivity = 0.1 * p[10] - 0.05;
            self.ignore_velocity = false;
        }
        let coefficient = |rate: f32, value: f32| 1.0 - (-rate * (5.5 - 7.5 * value).exp()).exp();
        self.filter_attack = coefficient(inverse_update_rate, p[11]);
        self.filter_decay = coefficient(inverse_update_rate, p[12]);
        self.filter_sustain = p[13] * p[13];
        self.filter_release = coefficient(inverse_update_rate, p[14]);
        self.env_attack = coefficient(self.inverse_sample_rate, p[15]);
        self.env_decay = coefficient(self.inverse_sample_rate, p[16]);
        self.env_sustain = p[17];
        self.env_release = coefficient(self.inverse_sample_rate, p[18]);
        if p[18] < 0.01 {
            self.env_release = 0.1;
        }
        let lfo_rate = (7.0 * p[19] - 4.0).exp();
        self.lfo_inc = lfo_rate * inverse_update_rate * TAU;
        self.vibrato = 0.2 * (p[20] - 0.5) * (p[20] - 0.5);
        self.pwm_depth = self.vibrato;
        if p[20] < 0.5 {
            self.vibrato = 0.0;
        }
        self.noise_mix = p[21] * p[21];
        self.volume_trim = (3.2 - self.osc_mix - 1.5 * self.noise_mix) * (1.5 - 0.5 * p[7]);
        self.noise_mix *= 0.06;
        let tune = -23.376 - 2.0 * p[23] - 12.0 * (p[22] * 4.9).floor();
        self.tune = self.sample_rate * 1.059_463_1_f32.powf(tune);
    }

    fn update_lfo_targets(&mut self) {
        let sine = self.lfo.sin();
        self.fmod = self.filter_multiplier
            + self.filter_ctl
            + (self.filter_lfo_depth + self.pressure) * sine;
        self.pwm = 1.0 + sine * (self.mod_wheel + self.pwm_depth);
        self.vib = 1.0 + sine * (self.mod_wheel + self.vibrato);
    }

    fn half_period(&self, note: i32, voice: usize) -> f32 {
        let mut p = self.tune * (-0.057_762_265 * (note as f32 + ANALOG * voice as f32)).exp();
        while p < 3.0 || p * self.detune < 3.0 {
            p += p;
        }
        p
    }

    fn update_member_bend(&mut self, index: usize) {
        let delta = i32::from(self.member_bend_raw[index]) - 8192;
        let divisor = if delta >= 0 { 8191.0 } else { 8192.0 };
        let semitones = delta as f32 / divisor * self.member_bend_range[index];
        self.member_bend[index] = 2.0_f32.powf(-semitones / 12.0);
    }

    fn reset_member_expression(&mut self, channel: usize) {
        // Bend sensitivity is instrument configuration, not performance
        // state: keep it across CC121 and channel/global panic resets.
        self.member_bend_raw[channel] = 8192;
        self.member_bend[channel] = 1.0;
        self.member_timbre[channel] = 0.0;
        self.member_pressure[channel] = 0;
        self.member_rpn[channel] = (127, 127);
        for voice in &mut self.voices {
            if usize::from(voice.channel) == channel {
                voice.member_pressure = 0;
            }
        }
    }

    fn reset_master_expression(&mut self) {
        self.reset_member_expression(0);
        self.pitch_bend = 1.0;
        self.inverse_pitch_bend = 1.0;
        self.pressure = 0.0;
        self.mod_wheel = 0.0;
        if self.sustain {
            self.sustain = false;
            self.release_note(SUSTAIN, Some(0));
        }
        self.update_lfo_targets();
    }

    /// Channel-zero panic releases only master-channel voices and master
    /// sustain; independently owned member pedals and their sustained voices
    /// remain untouched.
    fn panic_master(&mut self) {
        self.sustain = false;
        for voice in &mut self.voices {
            if voice.channel == 0 {
                Self::release_voice(voice, self.env_release, self.filter_release);
            }
        }
    }

    fn start_note(&mut self, note: i32, velocity: i32, channel: u8) {
        let velocity = if self.ignore_velocity { 80 } else { velocity };
        let mut held = 0;
        let mut v = 0;
        if self.mode & 4 != 0 {
            if self.voices[0].note > 0 {
                for index in (1..NVOICES).rev() {
                    self.voices[index].note = self.voices[index - 1].note;
                    self.voices[index].channel = self.voices[index - 1].channel;
                }
                let p = self.half_period(note, 0);
                let voice = &mut self.voices[0];
                voice.target = p;
                if self.mode & 2 == 0 {
                    voice.period = p;
                }
                voice.fc = (self.velocity_sensitivity * (velocity - 64) as f32).exp() / p;
                voice.env += SILENCE + SILENCE;
                voice.note = note;
                voice.channel = channel;
                voice.member_pressure = self.member_pressure[usize::from(channel)];
                return;
            }
        } else {
            let mut quietest = 100.0;
            for (index, voice) in self.voices.iter().enumerate() {
                if voice.note > 0 {
                    held += 1;
                }
                if voice.env < quietest && voice.envl < 2.0 {
                    quietest = voice.env;
                    v = index;
                }
            }
        }
        let p = self.half_period(note, v);
        let mut note_distance = 0;
        if self.mode & 2 != 0 && (self.mode & 1 != 0 || held > 0) {
            note_distance = note - self.last_note;
        }
        let pwm_mode = self.feed.values[20] < 0.5;
        let level = self.volume_trim
            * self.volume
            * (0.004 * ((velocity + 64) * (velocity + 64)) as f32 - 8.0);
        let velocity_fc = (self.velocity_sensitivity * (velocity - 64) as f32).exp();
        let glide_period = p * 1.059_463_1_f32.powf(note_distance as f32 - self.glide_bend);
        let (detune, osc_mix, env_attack, filter_attack) = (
            self.detune,
            self.osc_mix,
            self.env_attack,
            self.filter_attack,
        );
        self.last_note = note;
        let voice = &mut self.voices[v];
        voice.target = p;
        voice.detune = detune;
        voice.period = glide_period.max(3.0);
        voice.note = note;
        voice.channel = channel;
        voice.member_pressure = self.member_pressure[usize::from(channel)];
        voice.fc = velocity_fc / p;
        voice.lev1 = level;
        voice.lev2 = level * osc_mix;
        if pwm_mode {
            // Phase-lock oscillator 2 to oscillator 1, inverted, for PWM.
            let start = if voice.dp1 > 0.0 {
                voice.dp2 = -voice.dp1;
                voice.pmax1 + voice.pmax1 - voice.p1
            } else {
                voice.dp2 = voice.dp1;
                voice.p1
            };
            voice.p2 = start + PI * voice.period;
            voice.pmax2 = voice.p2;
            voice.dc2 = 0.0;
            voice.sin02 = 0.0;
            voice.sin12 = 0.0;
            voice.sinx2 = 0.0;
        }
        voice.env += SILENCE + SILENCE;
        voice.envl = 2.0;
        voice.envd = env_attack;
        voice.fenvl = 2.0;
        voice.fenvd = filter_attack;
    }

    fn release_voice(voice: &mut Voice, env_release: f32, filter_release: f32) {
        voice.envl = 0.0;
        voice.envd = env_release;
        voice.fenvl = 0.0;
        voice.fenvd = filter_release;
        voice.note = 0;
    }

    fn release_note(&mut self, note: i32, channel: Option<u8>) {
        if self.mode & 4 != 0
            && self.voices[0].note == note
            && channel.is_none_or(|channel| self.voices[0].channel == channel)
        {
            let mut held = 0;
            for index in (1..NVOICES).rev() {
                if self.voices[index].note > 0 {
                    held = index;
                }
            }
            if held > 0 {
                let next = self.voices[held].note;
                let next_channel = self.voices[held].channel;
                self.voices[held].note = 0;
                let p = self.half_period(next, 0);
                let glide = self.mode & 2 != 0;
                let voice = &mut self.voices[0];
                voice.note = next;
                voice.channel = next_channel;
                voice.member_pressure = self.member_pressure[usize::from(next_channel)];
                voice.target = p;
                if !glide {
                    voice.period = p;
                }
                voice.fc = 1.0 / p;
            } else {
                Self::release_voice(&mut self.voices[0], self.env_release, self.filter_release);
            }
            return;
        }
        for index in 0..NVOICES {
            if self.voices[index].note == note
                && channel.is_none_or(|channel| self.voices[index].channel == channel)
            {
                let voice_channel = self.voices[index].channel;
                let sustained = if note == SUSTAIN {
                    false
                } else if voice_channel == 0 {
                    self.sustain
                } else {
                    self.member_sustain[usize::from(voice_channel)]
                };
                if sustained {
                    self.voices[index].note = SUSTAIN;
                } else {
                    Self::release_voice(
                        &mut self.voices[index],
                        self.env_release,
                        self.filter_release,
                    );
                }
            }
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn oscillator(
        p: &mut f32,
        dp: &mut f32,
        pmax: &mut f32,
        sin0: &mut f32,
        sin1: &mut f32,
        sinx: &mut f32,
        dc: &mut f32,
        lev: f32,
        new_period: f32,
    ) -> f32 {
        let mut x = *p + *dp;
        if x > 1.0 {
            if x > *pmax {
                x = *pmax + *pmax - x;
                *dp = -*dp;
            }
            *p = x;
            x = *sin0 * *sinx - *sin1;
            *sin1 = *sin0;
            *sin0 = x;
            x / *p
        } else {
            *dp = new_period;
            x = -x;
            *p = x;
            *pmax = (0.5 + *dp).floor() - 0.5;
            *dc = -0.5 * lev / *pmax;
            *pmax *= PI;
            *dp = *pmax / *dp;
            *sin0 = lev * x.sin();
            *sin1 = lev * (x - *dp).sin();
            *sinx = 2.0 * dp.cos();
            if x * x > 0.1 { *sin0 / x } else { lev }
        }
    }

    fn cull(&mut self) {
        for voice in &mut self.voices {
            if voice.env < SILENCE {
                voice.env = 0.0;
                voice.envl = 0.0;
                voice.f0 = 0.0;
                voice.f1 = 0.0;
                voice.f2 = 0.0;
                voice.ff = 0.0;
            }
        }
    }
}

impl super::NativeDevice for MdaJx10 {
    fn steady_frames(&self) -> usize {
        self.feed.frames_to_poll().min(self.cull_countdown as usize)
    }
}

impl Instrument for MdaJx10 {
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
        let fq = self.filter_q * self.resonance_ctl;
        let fx = 1.97 - 0.85 * fq;
        for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
            self.noise_seed = self
                .noise_seed
                .wrapping_mul(196_314_165)
                .wrapping_add(907_633_515);
            let noise = f32::from_bits((self.noise_seed & 0x7F_FFFF) + 0x4000_0000);
            let noise = self.noise_mix * (noise - 3.0);
            self.lfo_step -= 1;
            if self.lfo_step < 0 {
                self.lfo += self.lfo_inc;
                if self.lfo > PI {
                    self.lfo -= TAU;
                }
                self.update_lfo_targets();
                self.lfo_step = LFO_MAX;
            }
            let slow_tick = self.lfo_step == LFO_MAX;
            let (vib, pwm, pitch_bend, inverse_bend) =
                (self.vib, self.pwm, self.pitch_bend, self.inverse_pitch_bend);
            let mut o = 0.0_f32;
            for voice in &mut self.voices {
                if voice.env <= SILENCE {
                    continue;
                }
                let member_bend = self.member_bend[usize::from(voice.channel)];
                let period1 = voice.period * vib * pitch_bend * member_bend;
                let x1 = Self::oscillator(
                    &mut voice.p1,
                    &mut voice.dp1,
                    &mut voice.pmax1,
                    &mut voice.sin01,
                    &mut voice.sin11,
                    &mut voice.sinx1,
                    &mut voice.dc1,
                    voice.lev1,
                    period1,
                );
                let period2 = voice.period * voice.detune * pwm * pitch_bend * member_bend;
                let x2 = Self::oscillator(
                    &mut voice.p2,
                    &mut voice.dp2,
                    &mut voice.pmax2,
                    &mut voice.sin02,
                    &mut voice.sin12,
                    &mut voice.sinx2,
                    &mut voice.dc2,
                    voice.lev2,
                    period2,
                );
                voice.saw = voice.saw * 0.997 + voice.dc1 + x1 - voice.dc2 - x2;
                let x = voice.saw + noise;
                voice.env += voice.envd * (voice.envl - voice.env);
                if slow_tick {
                    if voice.env + voice.envl > 3.0 {
                        voice.envd = self.env_decay;
                        voice.envl = self.env_sustain;
                    }
                    voice.fenv += voice.fenvd * (voice.fenvl - voice.fenv);
                    if voice.fenv + voice.fenvl > 3.0 {
                        voice.fenvd = self.filter_decay;
                        voice.fenvl = self.filter_sustain;
                    }
                    self.filter_zip += 0.005 * (self.fmod - self.filter_zip);
                    let member_mod = self.member_timbre[usize::from(voice.channel)]
                        + 0.000_01 * f32::from(voice.member_pressure).powi(2) * self.lfo.sin();
                    let y = voice.fc
                        * (self.filter_zip + member_mod + self.filter_env_depth * voice.fenv).exp()
                        * inverse_bend
                        / member_bend;
                    voice.ff = y.max(0.005);
                    voice.period += self.glide_rate * (voice.target - voice.period);
                }
                if voice.ff > fx {
                    voice.ff = fx;
                }
                voice.f0 += voice.ff * voice.f1;
                voice.f1 -= voice.ff * (voice.f0 + fq * voice.f1 - x - voice.f2);
                voice.f1 -= 0.2 * voice.f1 * voice.f1 * voice.f1;
                voice.f2 = x;
                o += voice.env * voice.f0;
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
            self.release_note(i32::from(note & 0x7F), Some(0));
        } else {
            self.start_note(i32::from(note & 0x7F), i32::from(velocity & 0x7F), 0);
        }
    }

    fn note_off(&mut self, note: u8) {
        self.release_note(i32::from(note & 0x7F), Some(0));
    }

    fn pitch_bend(&mut self, value: u16) {
        self.inverse_pitch_bend = (0.000_014_102_f64 * (f64::from(value) - 8192.0)).exp() as f32;
        self.pitch_bend = 1.0 / self.inverse_pitch_bend;
    }

    fn control_change(&mut self, controller: u8, value: u8) {
        let value = i32::from(value & 0x7F);
        match controller {
            0x01 => self.mod_wheel = 0.000_005 * (value * value) as f32,
            0x02 | 0x4A => self.filter_ctl = 0.02 * value as f32,
            0x03 => self.filter_ctl = -0.03 * value as f32,
            0x07 => self.volume = 0.000_000_05 * (value * value) as f32,
            0x10 | 0x47 => self.resonance_ctl = 0.0065 * (154 - value) as f32,
            0x40 => {
                self.sustain = value & 0x40 != 0;
                if !self.sustain {
                    self.release_note(SUSTAIN, Some(0));
                }
            }
            0x79 => self.reset_master_expression(),
            c if c > 0x7A => self.all_notes_off(),
            _ => {}
        }
    }

    fn program_change(&mut self, program: u8) {
        if let Some(preset) = JX10_PRESETS.get(usize::from(program)) {
            self.feed.load_preset(preset);
            self.update();
        }
    }

    fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
        let channel = channel & 15;
        if channel == 0 {
            match command & 0xF0 {
                0x80 => self.note_off(data1),
                0x90 => self.note_on(data1, data2),
                0xA0 => {
                    for voice in &mut self.voices {
                        if voice.channel == 0 && voice.note == i32::from(data1 & 0x7F) {
                            voice.member_pressure = data2 & 0x7F;
                        }
                    }
                }
                0xB0 if data1 == 120 || data1 == 123 => self.panic_master(),
                0xB0 => self.control_change(data1, data2),
                0xC0 => self.program_change(data1),
                0xD0 => self.pressure = 0.000_01 * f32::from(data1 & 0x7F).powi(2),
                0xE0 => self.pitch_bend(u16::from(data1 & 0x7F) | (u16::from(data2 & 0x7F) << 7)),
                _ => {}
            }
            return;
        }
        let index = usize::from(channel);
        match command & 0xF0 {
            0x80 => self.release_note(i32::from(data1 & 0x7F), Some(channel)),
            0x90 if data2 == 0 => self.release_note(i32::from(data1 & 0x7F), Some(channel)),
            0x90 => self.start_note(i32::from(data1 & 0x7F), i32::from(data2 & 0x7F), channel),
            0xA0 => {
                for voice in &mut self.voices {
                    if voice.channel == channel && voice.note == i32::from(data1 & 0x7F) {
                        voice.member_pressure = data2 & 0x7F;
                    }
                }
            }
            0xD0 => {
                self.member_pressure[index] = data1 & 0x7F;
                for voice in &mut self.voices {
                    if voice.channel == channel && voice.note > 0 {
                        voice.member_pressure = data1 & 0x7F;
                    }
                }
            }
            0xB0 => match data1 {
                101 => self.member_rpn[index].0 = data2 & 0x7F,
                100 => self.member_rpn[index].1 = data2 & 0x7F,
                6 if self.member_rpn[index] == (0, 0) => {
                    self.member_bend_range[index] = f32::from(data2.min(48));
                    self.update_member_bend(index);
                }
                64 => {
                    self.member_sustain[index] = data2 & 0x40 != 0;
                    if !self.member_sustain[index] {
                        self.release_note(SUSTAIN, Some(channel));
                    }
                }
                74 => self.member_timbre[index] = (f32::from(data2 & 0x7F) - 64.0) * 0.02,
                121 => {
                    self.reset_member_expression(index);
                    self.member_sustain[index] = false;
                    self.release_note(SUSTAIN, Some(channel));
                }
                120 | 123 => {
                    self.reset_member_expression(index);
                    self.member_sustain[index] = false;
                    for voice in &mut self.voices {
                        if voice.channel == channel {
                            Self::release_voice(voice, self.env_release, self.filter_release);
                        }
                    }
                }
                _ => self.control_change(data1, data2),
            },
            0xC0 => self.program_change(data1),
            0xE0 => {
                self.member_bend_raw[index] =
                    u16::from(data1 & 0x7F) | (u16::from(data2 & 0x7F) << 7);
                self.update_member_bend(index);
            }
            _ => {}
        }
    }

    fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            voice.env = 0.0;
            voice.envd = 0.0;
            voice.envl = 0.0;
            voice.note = 0;
            voice.channel = 0;
            voice.member_pressure = 0;
        }
        self.sustain = false;
        self.member_sustain = [false; 16];
        // Stop/Seek must not leak member expression into later playback;
        // bend range is configuration and stays until re-authored.
        self.member_bend = [1.0; 16];
        self.member_bend_raw = [8192; 16];
        self.member_rpn = [(127, 127); 16];
        self.member_timbre = [0.0; 16];
        self.member_pressure = [0; 16];
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            *voice = Voice {
                dp1: 1.0,
                dp2: 1.0,
                ..Voice::default()
            };
        }
        self.volume = 0.0005;
        self.sustain = false;
        self.member_sustain = [false; 16];
        self.mod_wheel = 0.0;
        self.filter_ctl = 0.0;
        self.resonance_ctl = 1.0;
        self.pressure = 0.0;
        self.pitch_bend = 1.0;
        self.inverse_pitch_bend = 1.0;
        self.member_bend = [1.0; 16];
        self.member_bend_raw = [8192; 16];
        self.member_bend_range = [2.0; 16];
        self.member_rpn = [(127, 127); 16];
        self.member_timbre = [0.0; 16];
        self.member_pressure = [0; 16];
        self.lfo = 0.0;
        self.lfo_step = 0;
        self.filter_zip = 0.0;
        self.last_note = 0;
        self.noise_seed = 22222;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NativeKind, NativeParamStore, build_native_instrument};
    use crate::instruments::Instrument;

    #[test]
    fn every_factory_patch_renders_finite_audio() {
        for (index, preset) in NativeKind::Poly.presets().iter().enumerate() {
            let store = NativeParamStore::new(preset.values);
            let mut synth = build_native_instrument(NativeKind::Poly, 44_100, store);
            synth.note_on(48, 100);
            synth.note_on(55, 90);
            let mut left = [0.0_f32; 128];
            let mut right = [0.0_f32; 128];
            let mut peak = 0.0_f32;
            for block in 0..200 {
                if block == 150 {
                    synth.note_off(48);
                    synth.note_off(55);
                }
                synth.render(&mut left, &mut right);
                for sample in left {
                    assert!(sample.is_finite(), "patch {index} {}", preset.name);
                    peak = peak.max(sample.abs());
                }
            }
            assert!(peak < 8.0, "patch {} peak {peak}", preset.name);
        }
    }

    #[test]
    fn mpe_same_pitch_channels_and_key_pressure_are_isolated() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0; // Polyphonic mode.
        let store = NativeParamStore::new(&values);
        let mut synth = super::MdaJx10::new(44_100.0, store);
        synth.midi_message(1, 0x90, 60, 100);
        synth.midi_message(2, 0x90, 60, 100);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.note == 60 && voice.channel == 1)
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.note == 60 && voice.channel == 2)
        );
        synth.midi_message(1, 0xA0, 60, 90);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.note == 60 && voice.channel == 1 && voice.member_pressure == 90)
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.note == 60 && voice.channel == 2 && voice.member_pressure == 0)
        );
        synth.midi_message(1, 0xB0, 101, 0);
        synth.midi_message(1, 0xB0, 100, 0);
        synth.midi_message(1, 0xB0, 6, 12);
        synth.midi_message(1, 0xE0, 0, 96);
        synth.midi_message(2, 0xB0, 74, 100);
        assert!((synth.member_bend[1] - 2.0_f32.powf(-4096.0 / 8191.0)).abs() < 1e-5);
        assert_eq!(synth.member_bend[2], 1.0);
        assert_eq!(synth.member_timbre[1], 0.0);
        assert!(synth.member_timbre[2] > 0.0);
        let mut left = [0.0; 1024];
        let mut right = [0.0; 1024];
        synth.render(&mut left, &mut right);
        assert!(left.iter().all(|sample| sample.is_finite()));
        assert!(left.iter().any(|sample| sample.abs() > 0.000_001));
        synth.midi_message(1, 0x80, 60, 0);
        assert!(
            !synth
                .voices
                .iter()
                .any(|voice| voice.note == 60 && voice.channel == 1)
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.note == 60 && voice.channel == 2)
        );
    }

    #[test]
    fn member_pitch_pressure_and_timbre_change_only_the_target_voice() {
        fn render(change: Option<(u8, u8, u8, u8)>) -> Vec<f32> {
            let mut values = NativeKind::Poly.presets()[0].values.to_vec();
            values[3] = 0.0;
            let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
            synth.midi_message(1, 0x90, 60, 110);
            if let Some((channel, command, a, b)) = change {
                synth.midi_message(channel, command, a, b);
            }
            let mut left = vec![0.0; 4096];
            let mut right = vec![0.0; 4096];
            synth.render(&mut left, &mut right);
            left
        }
        let baseline = render(None);
        assert_eq!(baseline, render(Some((2, 0xA0, 60, 127))));
        for change in [(1, 0xE0, 0, 96), (1, 0xA0, 60, 127), (1, 0xB0, 74, 120)] {
            let changed = render(Some(change));
            let difference: f64 = baseline
                .iter()
                .zip(&changed)
                .map(|(a, b)| f64::from((a - b).abs()))
                .sum();
            assert!(
                difference > 0.000_1,
                "gesture {change:?} made no audible difference"
            );
        }
    }

    #[test]
    fn stop_reset_clears_member_expression_state() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        synth.midi_message(1, 0xE0, 0, 96);
        synth.midi_message(1, 0xB0, 74, 100);
        synth.midi_message(1, 0xD0, 90, 0);
        synth.midi_message(1, 0xA0, 60, 88);
        assert_ne!(synth.member_bend_raw[1], 8192);
        assert_ne!(synth.member_timbre[1], 0.0);
        assert_eq!(synth.member_pressure[1], 90);
        synth.all_notes_off();
        assert_eq!(synth.member_bend_raw[1], 8192);
        assert_eq!(synth.member_bend[1], 1.0);
        assert_eq!(synth.member_timbre[1], 0.0);
        assert_eq!(synth.member_pressure[1], 0);
        assert!(
            synth
                .voices
                .iter()
                .all(|voice| voice.note == 0 && voice.member_pressure == 0)
        );
    }

    #[test]
    fn member_resets_preserve_configured_bend_range_and_clear_snapshots() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            synth.midi_message(1, 0xB0, controller, value);
        }
        let half_up = 2.0_f32.powf(-4096.0 / 8191.0);
        let check_range = |synth: &super::MdaJx10, context: &str| {
            assert_eq!(synth.member_bend_range[1], 12.0, "{context}");
            assert!(
                (synth.member_bend[1] - half_up).abs() < 1e-5,
                "{context}: {}",
                synth.member_bend[1]
            );
        };
        synth.midi_message(1, 0xE0, 0, 96);
        check_range(&synth, "configured half-up bend");
        synth.midi_message(1, 0xB0, 74, 100);
        synth.midi_message(1, 0xD0, 90, 0);
        synth.midi_message(1, 0xB0, 121, 0);
        assert_eq!(synth.member_bend_raw[1], 8192, "CC121 neutral bend");
        assert_eq!(synth.member_bend[1], 1.0, "CC121 neutral bend ratio");
        assert_eq!(synth.member_timbre[1], 0.0, "CC121 neutral timbre");
        assert_eq!(synth.member_pressure[1], 0, "CC121 neutral pressure");
        assert_eq!(synth.member_bend_range[1], 12.0, "CC121 keeps range");
        synth.midi_message(1, 0xE0, 0, 96);
        check_range(&synth, "half-up after CC121");

        synth.midi_message(1, 0xB0, 74, 110);
        synth.midi_message(1, 0xD0, 80, 0);
        synth.midi_message(1, 0xB0, 120, 0);
        assert_eq!(synth.member_bend_raw[1], 8192, "ChannelPanic neutral bend");
        assert_eq!(synth.member_bend[1], 1.0, "ChannelPanic neutral bend ratio");
        assert_eq!(synth.member_timbre[1], 0.0, "ChannelPanic neutral timbre");
        assert_eq!(synth.member_pressure[1], 0, "ChannelPanic neutral pressure");
        assert_eq!(synth.member_bend_range[1], 12.0, "ChannelPanic keeps range");
        synth.midi_message(1, 0xE0, 0, 96);
        check_range(&synth, "half-up after ChannelPanic");

        synth.midi_message(1, 0xB0, 74, 100);
        synth.midi_message(1, 0xD0, 75, 0);
        synth.midi_message(1, 0xB0, 101, 0);
        synth.midi_message(1, 0xB0, 100, 0);
        synth.midi_message(1, 0xB0, 6, 12);
        synth.all_notes_off();
        assert_eq!(synth.member_bend_raw[1], 8192, "global Panic neutral bend");
        assert_eq!(synth.member_bend[1], 1.0, "global Panic neutral bend ratio");
        assert_eq!(synth.member_timbre[1], 0.0, "global Panic neutral timbre");
        assert_eq!(synth.member_pressure[1], 0, "global Panic neutral pressure");
        assert_eq!(synth.member_bend_range[1], 12.0, "global Panic keeps range");
        synth.midi_message(1, 0xE0, 0, 96);
        check_range(&synth, "half-up after global Panic");
    }

    #[test]
    fn ordinary_nonzero_channel_keeps_sustain_modulation_volume_and_program() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        synth.midi_message(2, 0xB0, 1, 100);
        assert!(synth.mod_wheel > 0.0, "mod wheel dropped on channel 2");
        synth.midi_message(2, 0xB0, 7, 127);
        let volume = 0.000_000_05_f32 * 127.0 * 127.0;
        assert!((synth.volume - volume).abs() < 1e-12, "volume dropped");
        synth.midi_message(2, 0xB0, 64, 127);
        assert!(
            synth.member_sustain[2] && !synth.sustain,
            "member sustain must stay off the master flag"
        );
        synth.midi_message(2, 0x90, 60, 100);
        synth.midi_message(2, 0x80, 60, 0);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN),
            "sustained note released immediately"
        );
        let before = synth.feed.values;
        synth.midi_message(2, 0xC0, 3, 0);
        assert_ne!(synth.feed.values, before, "program change dropped");
        let filter = synth.filter_ctl;
        synth.midi_message(2, 0xB0, 74, 100);
        assert_eq!(
            synth.filter_ctl, filter,
            "member CC74 changed global filter"
        );
        assert!(synth.member_timbre[2] > 0.0);
        assert_eq!(synth.member_timbre[1], 0.0);
    }

    #[test]
    fn independent_member_pedals_keep_native_voice_audio_and_reset_isolation() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        synth.midi_message(1, 0x90, 60, 110);
        synth.midi_message(2, 0x90, 64, 110);
        synth.midi_message(1, 0xB0, 64, 127);
        synth.midi_message(2, 0xB0, 64, 127);
        assert!(synth.member_sustain[1] && synth.member_sustain[2]);
        assert!(!synth.sustain);
        synth.midi_message(1, 0x80, 60, 0);
        synth.midi_message(2, 0x80, 64, 0);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 1 && voice.note == super::SUSTAIN)
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN)
        );
        let mut left = vec![0.0_f32; 2048];
        let mut right = vec![0.0_f32; 2048];
        synth.render(&mut left, &mut right);
        assert!(
            left.iter().any(|sample| sample.abs() > 0.000_001),
            "sustained member voices must still sound"
        );

        // Releasing member 1's pedal alone must not release member 2.
        synth.midi_message(1, 0xB0, 64, 0);
        assert!(!synth.member_sustain[1] && synth.member_sustain[2]);
        assert!(
            !synth
                .voices
                .iter()
                .any(|voice| voice.channel == 1 && voice.note == super::SUSTAIN)
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN),
            "member 1 pedal-up released member 2"
        );

        // Master pedal-up must not release independently sustained members.
        synth.midi_message(0, 0xB0, 64, 127);
        synth.midi_message(0, 0xB0, 64, 0);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN)
        );

        // Member 1 CC121 resets only its own state and pedal.
        synth.midi_message(2, 0x90, 67, 100);
        synth.midi_message(2, 0xB0, 64, 127);
        synth.midi_message(2, 0x80, 67, 0);
        synth.midi_message(1, 0xB0, 121, 0);
        assert!(!synth.member_sustain[1]);
        assert!(synth.member_sustain[2]);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN)
        );
        synth.midi_message(2, 0xB0, 121, 0);
        assert!(!synth.member_sustain[2]);
        assert!(
            !synth
                .voices
                .iter()
                .any(|voice| voice.note == super::SUSTAIN),
            "member CC121 must release its own sustained voices"
        );
        // Global panic clears every member pedal state.
        synth.midi_message(1, 0xB0, 64, 127);
        synth.midi_message(2, 0xB0, 64, 127);
        synth.all_notes_off();
        assert!(!synth.member_sustain[1] && !synth.member_sustain[2]);
    }

    #[test]
    fn master_channel_panic_releases_master_sustain_and_preserves_member_pedals() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        // Master-channel sustained note plus an independent member-2 note.
        synth.midi_message(0, 0x90, 48, 100);
        synth.midi_message(0, 0xB0, 64, 127);
        synth.midi_message(0, 0x80, 48, 0);
        assert!(synth.sustain);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 0 && voice.note == super::SUSTAIN)
        );
        synth.midi_message(2, 0x90, 60, 100);
        synth.midi_message(2, 0xB0, 64, 127);
        synth.midi_message(2, 0x80, 60, 0);
        assert!(synth.member_sustain[2]);
        for panic_cc in [120, 123] {
            synth.midi_message(0, 0xB0, 64, 127);
            synth.midi_message(0, 0x90, 48, 100);
            synth.midi_message(0, 0x80, 48, 0);
            assert!(synth.sustain);
            assert!(
                synth
                    .voices
                    .iter()
                    .any(|voice| voice.channel == 0 && voice.note == super::SUSTAIN)
            );
            synth.midi_message(0, 0xB0, panic_cc, 0);
            assert!(
                !synth.sustain,
                "master CC{panic_cc} must clear master sustain"
            );
            assert!(
                !synth
                    .voices
                    .iter()
                    .any(|voice| voice.channel == 0 && voice.note == super::SUSTAIN),
                "master CC{panic_cc} must release master-channel sustained voices"
            );
            assert!(
                synth.member_sustain[2]
                    && synth
                        .voices
                        .iter()
                        .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN),
                "master CC{panic_cc} disturbed independently sustained member 2"
            );
            assert!(!synth.member_sustain[1]);
            synth.midi_message(2, 0xB0, 64, 127);
            synth.midi_message(2, 0x90, 60, 100);
            synth.midi_message(2, 0x80, 60, 0);
            assert!(
                synth
                    .voices
                    .iter()
                    .any(|voice| voice.channel == 2 && voice.note == super::SUSTAIN)
            );
        }
        // Active master note is stopped by CC120 too.
        synth.midi_message(0, 0x90, 52, 110);
        synth.midi_message(0, 0xB0, 120, 0);
        assert!(
            !synth
                .voices
                .iter()
                .any(|voice| voice.channel == 0 && voice.note == 52)
        );
        assert!(synth.member_sustain[2]);
    }

    #[test]
    fn member_poly_pressure_reset_clears_only_the_target_channel() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        synth.midi_message(1, 0x90, 60, 100);
        synth.midi_message(2, 0x90, 60, 100);
        synth.midi_message(1, 0xA0, 60, 90);
        synth.midi_message(2, 0xA0, 60, 70);
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 1 && voice.member_pressure == 90)
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.member_pressure == 70)
        );
        synth.midi_message(1, 0xB0, 121, 0);
        assert_eq!(synth.member_pressure[1], 0);
        assert!(
            synth
                .voices
                .iter()
                .filter(|voice| voice.channel == 1 && voice.note == 60)
                .all(|voice| voice.member_pressure == 0)
        );
        assert_eq!(
            synth.member_pressure[2], 0,
            "only channel pressure state is tracked here"
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 2 && voice.note == 60 && voice.member_pressure == 70)
        );
    }

    #[test]
    fn member_bends_on_distinct_channels_stay_independent() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        let bend = |raw: u16| ((raw & 0x7F) as u8, ((raw >> 7) & 0x7F) as u8);
        let (lsb, msb) = bend(7000);
        synth.midi_message(1, 0xE0, lsb, msb);
        let (lsb, msb) = bend(13_000);
        synth.midi_message(2, 0xE0, lsb, msb);
        let expected = |raw: u16| {
            let delta = i32::from(raw) - 8192;
            let divisor = if delta >= 0 { 8191.0 } else { 8192.0 };
            let semitones = delta as f32 / divisor * 2.0;
            2.0_f32.powf(-semitones / 12.0)
        };
        assert!((synth.member_bend[1] - expected(7000)).abs() < 1e-5);
        assert!((synth.member_bend[2] - expected(13_000)).abs() < 1e-5);
        assert_ne!(synth.member_bend[1], synth.member_bend[2]);
    }

    #[test]
    fn master_cc121_resets_master_poly_pressure_and_keeps_member_state() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.0;
        let mut synth = super::MdaJx10::new(44_100.0, NativeParamStore::new(&values));
        synth.midi_message(0, 0x90, 60, 100);
        synth.midi_message(0, 0xA0, 60, 90);
        synth.midi_message(0, 0xB0, 1, 100);
        synth.midi_message(0, 0xD0, 80, 0);
        synth.midi_message(0, 0xE0, 0, 96);
        synth.midi_message(1, 0x90, 60, 100);
        synth.midi_message(1, 0xA0, 60, 70);
        assert!(synth.mod_wheel > 0.0);
        assert!(synth.pressure > 0.0);
        assert_ne!(synth.pitch_bend, 1.0);
        assert!(synth.voices.iter().any(|voice| {
            voice.channel == 0 && voice.note == 60 && voice.member_pressure == 90
        }));
        synth.midi_message(0, 0xB0, 121, 0);
        assert_eq!(synth.mod_wheel, 0.0, "master CC121 clears mod wheel");
        assert_eq!(synth.pressure, 0.0, "master CC121 clears channel pressure");
        assert_eq!(synth.pitch_bend, 1.0, "master CC121 centers pitch bend");
        assert!(
            synth
                .voices
                .iter()
                .filter(|voice| voice.channel == 0)
                .all(|voice| voice.member_pressure == 0),
            "master CC121 clears master-channel poly pressure"
        );
        assert!(
            synth
                .voices
                .iter()
                .any(|voice| voice.channel == 1 && voice.note == 60 && voice.member_pressure == 70),
            "master CC121 must not clear a member channel"
        );
    }

    #[test]
    fn mono_mode_retriggers_the_held_note_on_release() {
        let mut values = NativeKind::Poly.presets()[0].values.to_vec();
        values[3] = 0.6; // MONO
        let store = NativeParamStore::new(&values);
        let mut synth = super::MdaJx10::new(44_100.0, store);
        synth.note_on(60, 100);
        synth.note_on(64, 100);
        assert_eq!(synth.voices[0].note, 64);
        synth.note_off(64);
        assert_eq!(synth.voices[0].note, 60);
    }
}
