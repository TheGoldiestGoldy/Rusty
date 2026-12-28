// SPDX-License-Identifier: GPL-3.0-or-later
//! PNO-1: Rust port of mda Piano.
//!
//! Original C++ (c) 2008 Paul Kellett, JUCE edition (c) 2021-2025 Matthijs
//! Hollemans, both MIT licensed; see THIRD_PARTY_NOTICES.md. The sample table
//! in `assets/mda/piano.i16` is the upstream `mdaPianoData.h` converted to
//! little-endian 16-bit integers without other changes. Mono, 22050 Hz, 15
//! keygroups, each an attack portion followed by a loop.

// Upstream's rounded constants (6.283, 0.7071, ...) are kept on purpose so
// the port sounds the same as the original.
#![allow(clippy::approx_constant)]

use std::sync::OnceLock;

use super::{NativeParamHandle, ParamFeed};
use crate::instruments::Instrument;
use daw_core::native_params::piano::{PRESETS, polyphony};

const NVOICES: usize = 32;
const SILENCE: f32 = 0.0001;
const SUSTAIN: i32 = 128;

static PIANO_BYTES: &[u8] = include_bytes!("../../assets/mda/piano.i16");

pub(super) fn decode_table(bytes: &[u8]) -> Box<[i16]> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

fn waves() -> &'static [i16] {
    static TABLE: OnceLock<Box<[i16]>> = OnceLock::new();
    // The engine process reads it.
    TABLE.get_or_init(|| crate::process::shared(|| decode_table(PIANO_BYTES)))
}

#[derive(Clone, Copy)]
struct Keygroup {
    root: i32,
    high: i32,
    pos: i32,
    end: i32,
    loop_len: i32,
}

const fn kg(root: i32, high: i32, pos: i32, end: i32, loop_len: i32) -> Keygroup {
    Keygroup {
        root,
        high,
        pos,
        end,
        loop_len,
    }
}

const KEYGROUPS: [Keygroup; 15] = [
    kg(36, 37, 0, 36275, 14774),
    kg(40, 41, 36278, 83135, 16268),
    kg(43, 45, 83137, 146756, 33541),
    kg(48, 49, 146758, 204997, 21156),
    kg(52, 53, 204999, 244908, 17191),
    kg(55, 57, 244910, 290978, 23286),
    kg(60, 61, 290980, 342948, 18002),
    kg(64, 65, 342950, 391750, 19746),
    kg(67, 69, 391752, 436915, 22253),
    kg(72, 73, 436917, 468807, 8852),
    kg(76, 77, 468809, 492772, 9693),
    kg(79, 81, 492774, 532293, 10596),
    kg(84, 85, 532295, 560192, 6011),
    kg(88, 89, 560194, 574121, 3414),
    kg(93, 999, 574123, 586343, 2399),
];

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
    f0: f32,
    f1: f32,
    ff: f32,
    outl: f32,
    outr: f32,
}

pub(super) struct MdaPiano {
    feed: ParamFeed,
    waves: &'static [i16],
    inverse_sample_rate: f32,
    voices: [Voice; NVOICES],
    active: usize,
    sustain: bool,
    volume: f32,
    muff: f32,
    comb_delay: [f32; 256],
    delay_pos: usize,
    delay_max: usize,
    cull_countdown: u32,
    // Derived parameters.
    polyphony: usize,
    env_decay: f32,
    env_release: f32,
    muffling_filter: f32,
    muffling_velocity: f32,
    hardness_offset: i32,
    hardness_velocity: f32,
    velocity_sensitivity: f32,
    fine: f32,
    random: f32,
    stretch: f32,
    width: f32,
    trim: f32,
    comb: f32,
}

impl std::fmt::Debug for MdaPiano {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdaPiano")
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl MdaPiano {
    pub(super) fn new(sample_rate: f32, store: NativeParamHandle) -> Self {
        let mut piano = Self {
            feed: ParamFeed::new(store),
            waves: waves(),
            inverse_sample_rate: 1.0 / sample_rate,
            voices: [Voice {
                decay: 0.99,
                ..Voice::default()
            }; NVOICES],
            active: 0,
            sustain: false,
            volume: 0.2,
            muff: 160.0,
            comb_delay: [0.0; 256],
            delay_pos: 0,
            delay_max: if sample_rate > 64_000.0 { 0xFF } else { 0x7F },
            cull_countdown: 64,
            polyphony: 16,
            env_decay: 0.0,
            env_release: 0.0,
            muffling_filter: 0.0,
            muffling_velocity: 0.0,
            hardness_offset: 0,
            hardness_velocity: 0.0,
            velocity_sensitivity: 1.0,
            fine: 0.0,
            random: 0.0,
            stretch: 0.0,
            width: 0.0,
            trim: 1.0,
            comb: 0.0,
        };
        piano.update();
        piano
    }

    fn update(&mut self) {
        let p = &self.feed.values;
        self.env_decay = 2.0 * p[0];
        if self.env_decay < 1.0 {
            self.env_decay += 0.25 - 0.5 * p[0];
        }
        self.env_release = p[1];
        self.hardness_offset = (12.0 * p[2] - 6.0) as i32;
        self.hardness_velocity = 0.12 * p[3];
        self.muffling_filter = p[4];
        self.muffling_velocity = p[5] * p[5] * 5.0;
        self.velocity_sensitivity = 1.0 + p[6] + p[6];
        if p[6] < 0.25 {
            self.velocity_sensitivity -= 0.75 - 3.0 * p[6];
        }
        self.comb = p[7] * p[7];
        self.trim = 1.50 - 0.79 * self.comb;
        self.width = (0.04 * p[7]).min(0.03);
        self.polyphony = polyphony(p[8]);
        self.fine = p[9] - 0.5;
        self.random = 0.077 * p[10] * p[10];
        self.stretch = 0.000434 * (p[11] - 0.5);
    }

    fn start_note(&mut self, note: i32, velocity: i32) {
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
        if note > 60 {
            l += self.stretch * k as f32;
        }
        let mut s = self.hardness_offset;
        if velocity > 40 {
            s += (self.hardness_velocity * (velocity - 40) as f32) as i32;
        }
        let mut group = 0;
        while group < KEYGROUPS.len() - 1 && note > KEYGROUPS[group].high + s {
            group += 1;
        }
        let keygroup = KEYGROUPS[group];
        l += (note - keygroup.root) as f32;
        l = 22050.0 * self.inverse_sample_rate * (0.057_762_265 * l).exp();

        let mut f = 50.0
            + self.muffling_filter * self.muffling_filter * self.muff
            + self.muffling_velocity * (velocity - 64) as f32;
        f = f.max(55.0 + 0.25 * note as f32).min(210.0);

        let pan_note = note.clamp(12, 108);
        let w = self.width * (pan_note - 60) as f32;
        let gain = self.volume * self.trim;
        let decay_note = pan_note.max(44);
        let voice = &mut self.voices[vl];
        *voice = Voice {
            note,
            delta: (65536.0 * l) as i32,
            frac: 0,
            pos: keygroup.pos,
            end: keygroup.end,
            loop_len: keygroup.loop_len,
            env: (0.5 + self.velocity_sensitivity)
                * (0.0078 * velocity as f32).powf(self.velocity_sensitivity),
            decay: (-self.inverse_sample_rate
                * (-0.6 + 0.033 * decay_note as f32 - self.env_decay).exp())
            .exp(),
            f0: 0.0,
            f1: 0.0,
            ff: f * f * self.inverse_sample_rate,
            outl: gain * (1.0 - w),
            outr: gain * (1.0 + w),
        };
    }

    fn release_note(&mut self, note: i32) {
        let release = self.env_release;
        let inverse = self.inverse_sample_rate;
        for voice in &mut self.voices {
            if voice.note == note {
                if !self.sustain {
                    if note < 94 || note == SUSTAIN {
                        voice.decay =
                            (-inverse * (2.0 + 0.017 * note as f32 - 2.0 * release).exp()).exp();
                    }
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
    }
}

impl super::NativeDevice for MdaPiano {
    fn steady_frames(&self) -> usize {
        self.feed.frames_to_poll().min(self.cull_countdown as usize)
    }
}

impl Instrument for MdaPiano {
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
                let x = voice.env * i as f32 / 32768.0;
                voice.env *= voice.decay;
                voice.f0 += voice.ff * (x + voice.f1 - voice.f0);
                voice.f1 = x;
                l += voice.outl * voice.f0;
                r += voice.outr * voice.f0;
                if !(-2.0..=2.0).contains(&l) {
                    l = 0.0;
                }
                if !(-2.0..=2.0).contains(&r) {
                    r = 0.0;
                }
            }
            self.comb_delay[self.delay_pos] = l + r;
            self.delay_pos = (self.delay_pos + 1) & self.delay_max;
            let x = self.comb * self.comb_delay[self.delay_pos];
            *out_l = l + x;
            *out_r = r - x;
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
            0x01 | 0x43 => self.muff = 0.01 * ((127 - value) * (127 - value)) as f32,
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
        self.muff = 160.0;
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            voice.env = 0.0;
            voice.decay = 0.99;
        }
        self.active = 0;
        self.volume = 0.2;
        self.muff = 160.0;
        self.sustain = false;
        self.delay_pos = 0;
        self.comb_delay = [0.0; 256];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_table_matches_upstream_keygroups() {
        let table = waves();
        assert_eq!(table.len(), 586_349);
        for group in KEYGROUPS {
            assert!((group.end as usize) + 1 < table.len());
            assert!(group.loop_len < group.end - group.pos);
        }
        // First values of upstream mdaPianoData.h.
        assert_eq!(&table[..6], &[5, -7, 5, -6, 159, 163]);
    }
}
