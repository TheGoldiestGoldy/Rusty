// SPDX-License-Identifier: GPL-3.0-or-later
//! EPN-1: Rust port of mda ePiano.
//!
//! Original C++ (c) 2008 Paul Kellett, JUCE edition (c) 2021-2025 Matthijs
//! Hollemans, both MIT licensed; see THIRD_PARTY_NOTICES.md. The sample table
//! in `assets/mda/epiano.i16` is the upstream `mdaEPianoData.h` converted to
//! little-endian 16-bit integers. Like upstream, the loop seams are
//! crossfaded once when the table is first decoded. Mono, 32000 Hz, 11 key
//! zones with three velocity layers each.

// Upstream's rounded constants (6.283, 0.7071, ...) are kept on purpose so
// the port sounds the same as the original.
#![allow(clippy::approx_constant)]

use std::sync::OnceLock;

use super::{NativeParamHandle, ParamFeed, mda_piano::decode_table};
use crate::instruments::Instrument;
use daw_core::native_params::epiano::{PRESETS, polyphony};

const NVOICES: usize = 32;
const SILENCE: f32 = 0.0001;
const SUSTAIN: i32 = 128;

static EPIANO_BYTES: &[u8] = include_bytes!("../../assets/mda/epiano.i16");

#[derive(Clone, Copy, Default)]
struct Keygroup {
    root: i32,
    high: i32,
    pos: i32,
    end: i32,
    loop_len: i32,
}

/// (root, high) for the zone start entries; velocity layers follow each.
const ZONES: [(usize, i32, i32); 11] = [
    (0, 36, 39),
    (3, 43, 45),
    (6, 48, 51),
    (9, 55, 57),
    (12, 60, 63),
    (15, 67, 69),
    (18, 72, 75),
    (21, 79, 81),
    (24, 84, 87),
    (27, 91, 93),
    (30, 96, 999),
];

/// (pos, end, loop) for each of the 33 sample slots, from upstream.
const SLOTS: [(i32, i32, i32); 33] = [
    (0, 8476, 4400),
    (8477, 16248, 4903),
    (16249, 34565, 6398),
    (34566, 41384, 3938),
    (41385, 45760, 1633),
    (45761, 65211, 5245),
    (65212, 72897, 2937),
    (72898, 78626, 2203),
    (78627, 100387, 6368),
    (100388, 116297, 10452),
    (116298, 127661, 5217),
    (127662, 144113, 3099),
    (144114, 152863, 4284),
    (152864, 173107, 3916),
    (173108, 192734, 2937),
    (192735, 204598, 4732),
    (204599, 218995, 4733),
    (218996, 233801, 2285),
    (233802, 248011, 4098),
    (248012, 265287, 4099),
    (265288, 282255, 3609),
    (282256, 293776, 2446),
    (293777, 312566, 6278),
    (312567, 330200, 2283),
    (330201, 348889, 2689),
    (348890, 365675, 4370),
    (365676, 383661, 5225),
    (383662, 393372, 2811),
    (383662, 393372, 2811),
    (393373, 406045, 4522),
    (406046, 414486, 2306),
    (406046, 414486, 2306),
    (414487, 422408, 2169),
];

fn keygroups() -> [Keygroup; 33] {
    let mut groups = [Keygroup::default(); 33];
    for (slot, (pos, end, loop_len)) in SLOTS.into_iter().enumerate() {
        groups[slot].pos = pos;
        groups[slot].end = end;
        groups[slot].loop_len = loop_len;
    }
    for (index, root, high) in ZONES {
        groups[index].root = root;
        groups[index].high = high;
    }
    groups
}

fn waves() -> &'static [i16] {
    static TABLE: OnceLock<Box<[i16]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        // The engine process reads it.
        let mut table = crate::process::shared(|| decode_table(EPIANO_BYTES));
        // Upstream crossfades the end of each loop into its start so the loop
        // point is seamless (first 28 slots).
        for (_, end, loop_len) in SLOTS.iter().take(28) {
            let mut p0 = *end as usize;
            let mut p1 = (*end - *loop_len) as usize;
            let mut xf = 1.0_f32;
            while xf > 0.0 {
                table[p0] = ((1.0 - xf) * f32::from(table[p0]) + xf * f32::from(table[p1])) as i16;
                p0 -= 1;
                p1 -= 1;
                xf -= 0.02;
            }
        }
        table
    })
}

#[derive(Clone, Copy, Default)]
struct Voice {
    note: i32,
    delta: i32,
    frac: i32,
    pos: i32,
    end: i32,
    loop_len: i32,
    env: f32,
    decay: f32,
    outl: f32,
    outr: f32,
}

pub(super) struct MdaEPiano {
    feed: ParamFeed,
    waves: &'static [i16],
    keygroups: [Keygroup; 33],
    inverse_sample_rate: f32,
    voices: [Voice; NVOICES],
    active: usize,
    sustain: bool,
    volume: f32,
    filt_l: f32,
    filt_r: f32,
    lfo0: f32,
    lfo1: f32,
    cull_countdown: u32,
    // Derived parameters.
    env_decay: f32,
    env_release: f32,
    hardness_offset: i32,
    treble_gain: f32,
    filt_coef: f32,
    modulation: f32,
    lmod: f32,
    rmod: f32,
    lfo_rate: f32,
    velocity_sensitivity: f32,
    width: f32,
    polyphony: usize,
    fine: f32,
    random: f32,
    overdrive: f32,
}

impl std::fmt::Debug for MdaEPiano {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdaEPiano")
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl MdaEPiano {
    pub(super) fn new(sample_rate: f32, store: NativeParamHandle) -> Self {
        let mut piano = Self {
            feed: ParamFeed::new(store),
            waves: waves(),
            keygroups: keygroups(),
            inverse_sample_rate: 1.0 / sample_rate,
            voices: [Voice {
                decay: 0.99,
                ..Voice::default()
            }; NVOICES],
            active: 0,
            sustain: false,
            volume: 0.2,
            filt_l: 0.0,
            filt_r: 0.0,
            lfo0: 0.0,
            lfo1: 1.0,
            cull_countdown: 64,
            env_decay: 0.5,
            env_release: 0.5,
            hardness_offset: 0,
            treble_gain: 0.0,
            filt_coef: 0.0,
            modulation: 0.5,
            lmod: 0.0,
            rmod: 0.0,
            lfo_rate: 0.0,
            velocity_sensitivity: 1.0,
            width: 0.0,
            polyphony: 16,
            fine: 0.0,
            random: 0.0,
            overdrive: 0.0,
        };
        piano.update();
        piano
    }

    fn update(&mut self) {
        let p = &self.feed.values;
        self.env_decay = p[0];
        self.env_release = p[1];
        self.hardness_offset = (12.0 * p[2] - 6.0) as i32;
        self.treble_gain = 4.0 * p[3] * p[3] - 1.0;
        let corner = if p[3] > 0.5 { 14_000.0 } else { 5_000.0 };
        self.filt_coef = 1.0 - (-self.inverse_sample_rate * corner).exp();
        self.modulation = p[4];
        self.lmod = p[4] + p[4] - 1.0;
        self.rmod = self.lmod;
        if p[4] < 0.5 {
            self.rmod = -self.rmod;
        }
        self.lfo_rate = 6.283 * self.inverse_sample_rate * (6.22 * p[5] - 2.61).exp();
        self.velocity_sensitivity = 1.0 + p[6] + p[6];
        if p[6] < 0.25 {
            self.velocity_sensitivity -= 0.75 - 3.0 * p[6];
        }
        self.width = 0.03 * p[7];
        self.polyphony = polyphony(p[8]);
        self.fine = p[9] - 0.5;
        self.random = 0.077 * p[10] * p[10];
        self.overdrive = 1.8 * p[11];
    }

    fn start_note(&mut self, note: i32, velocity: i32) {
        if self.active == 0 && self.modulation > 0.5 {
            self.lfo0 = -0.7071;
            self.lfo1 = 0.7071;
        }
        let vl = if self.active < self.polyphony {
            self.active += 1;
            self.active - 1
        } else {
            let mut quietest = 99.0;
            let mut index = 0;
            for (v, voice) in self.voices.iter().take(self.polyphony).enumerate() {
                if voice.env < quietest {
                    quietest = voice.env;
                    index = v;
                }
            }
            index
        };
        let k = (note - 60) * (note - 60);
        let r = self.random * ((k % 13) as f32 - 6.5);
        let mut l = self.fine + r;
        let s = self.hardness_offset;
        let mut group = 0;
        while group < 30 && note > self.keygroups[group].high + s {
            group += 3;
        }
        l += (note - self.keygroups[group].root) as f32;
        l = 32000.0 * self.inverse_sample_rate * (0.057_762_265 * l).exp();
        if velocity > 48 {
            group += 1;
        }
        if velocity > 80 {
            group += 1;
        }
        let slot = self.keygroups[group];
        let pan_note = note.clamp(12, 108);
        let w = self.width * (pan_note - 60) as f32;
        let mut env = (3.0 + 2.0 * self.velocity_sensitivity)
            * (0.0078 * velocity as f32).powf(self.velocity_sensitivity);
        if pan_note > 60 {
            env *= (0.01 * (60 - pan_note) as f32).exp();
        }
        let decay_note = pan_note.max(44);
        self.voices[vl] = Voice {
            note,
            delta: (65536.0 * l) as i32,
            frac: 0,
            pos: slot.pos,
            end: slot.end - 1,
            loop_len: slot.loop_len,
            env,
            decay: (-self.inverse_sample_rate
                * (-1.0 + 0.03 * decay_note as f32 - 2.0 * self.env_decay).exp())
            .exp(),
            outl: self.volume * (1.0 - w),
            outr: self.volume * (1.0 + w),
        };
    }

    fn release_note(&mut self, note: i32) {
        let release = self.env_release;
        let inverse = self.inverse_sample_rate;
        for voice in &mut self.voices {
            if voice.note == note {
                if !self.sustain {
                    voice.decay =
                        (-inverse * (6.0 + 0.01 * note as f32 - 5.0 * release).exp()).exp();
                } else {
                    voice.note = SUSTAIN;
                }
            }
        }
    }

    fn cull(&mut self) {
        let mut v = 0;
        while v < self.active {
            if self.voices[v].env < SILENCE {
                self.active -= 1;
                self.voices[v] = self.voices[self.active];
            } else {
                v += 1;
            }
        }
        if self.filt_l.abs() < 1.0e-10 {
            self.filt_l = 0.0;
        }
        if self.filt_r.abs() < 1.0e-10 {
            self.filt_r = 0.0;
        }
    }
}

impl super::NativeDevice for MdaEPiano {
    fn steady_frames(&self) -> usize {
        self.feed.frames_to_poll().min(self.cull_countdown as usize)
    }
}

impl Instrument for MdaEPiano {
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
        let waves = self.waves;
        let sample =
            |index: i32| -> i32 { i32::from(waves.get(index as usize).copied().unwrap_or(0)) };
        let overdrive = self.overdrive;
        for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
            let mut l = 0.0_f32;
            let mut r = 0.0_f32;
            for voice in self.voices.iter_mut().take(self.active) {
                voice.frac += voice.delta;
                voice.pos += voice.frac >> 16;
                voice.frac &= 0xFFFF;
                if voice.pos > voice.end {
                    voice.pos -= voice.loop_len;
                }
                let a = sample(voice.pos);
                let b = sample(voice.pos + 1);
                let i = a + ((voice.frac * (b - a)) >> 16);
                let mut x = voice.env * i as f32 / 32768.0;
                voice.env *= voice.decay;
                if x > 0.0 {
                    x -= overdrive * x * x;
                    if x < -voice.env {
                        x = -voice.env;
                    }
                }
                l += voice.outl * x;
                r += voice.outr * x;
                if !(-2.0..=2.0).contains(&l) {
                    l = 0.0;
                }
                if !(-2.0..=2.0).contains(&r) {
                    r = 0.0;
                }
            }
            self.filt_l += self.filt_coef * (l - self.filt_l);
            self.filt_r += self.filt_coef * (r - self.filt_r);
            l += self.treble_gain * (l - self.filt_l);
            r += self.treble_gain * (r - self.filt_r);
            self.lfo0 += self.lfo_rate * self.lfo1;
            self.lfo1 -= self.lfo_rate * self.lfo0;
            l += l * self.lmod * self.lfo1;
            r += r * self.rmod * self.lfo1;
            *out_l = l;
            *out_r = r;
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

    fn pitch_bend(&mut self, _value: u16) {}

    fn control_change(&mut self, controller: u8, value: u8) {
        let value = i32::from(value & 0x7F);
        match controller {
            0x01 => {
                let wheel = 0.0078 * value as f32;
                if wheel > 0.05 {
                    self.lmod = wheel;
                    self.rmod = if self.modulation < 0.5 { -wheel } else { wheel };
                }
            }
            0x07 => self.volume = 0.00002 * (value * value) as f32,
            0x40 | 0x42 => {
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
        if let Some(preset) = PRESETS.get(usize::from(program)) {
            self.feed.load_preset(preset);
            self.update();
        }
    }

    fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            voice.decay = 0.99;
        }
        self.sustain = false;
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            voice.env = 0.0;
            voice.decay = 0.99;
        }
        self.active = 0;
        self.volume = 0.2;
        self.sustain = false;
        self.filt_l = 0.0;
        self.filt_r = 0.0;
        self.lfo0 = 0.0;
        self.lfo1 = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_table_matches_upstream_layout() {
        let table = waves();
        assert_eq!(table.len(), 422_418);
        for (pos, end, loop_len) in SLOTS {
            assert!((end as usize) < table.len() && pos < end && loop_len < end - pos);
        }
    }

    #[test]
    fn velocity_layers_pick_different_samples() {
        let store = super::super::NativeParamStore::new(PRESETS[0].values);
        let mut piano = MdaEPiano::new(44_100.0, store);
        piano.note_on(60, 30);
        piano.note_on(64, 100);
        assert_ne!(piano.voices[0].pos, piano.voices[1].pos);
    }
}
