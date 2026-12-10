// SPDX-License-Identifier: GPL-3.0-or-later
//! SAMPLER: one sample played chromatically across the keyboard.
//!
//! 16 voices (or one legato voice with glide), cubic interpolation, a
//! start/end play region, an optional sustain loop with a short crossfade at
//! the loop seam, an ADSR envelope and a per-voice resonant low-pass filter.
//! The filter is a trapezoidal-integrated state-variable filter after Andrew
//! Simper's published "Linear Trapezoidal Integrated SVF" (Cytomic, 2013);
//! see THIRD_PARTY_NOTICES.md.
//!
//! Parameters live in [`SamplerShared`] atomics so knob edits reach running
//! voices without a graph rebuild; replacing the sample rebuilds the graph.
//! `render` and the MIDI entry points never allocate, lock, block or free.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use crate::{
    drum_rack::{BEND_RANGE_ST, ParamCells, pan_gains, read_interpolated, smoothing},
    graph::StereoFrame,
    instruments::Instrument,
};

/// Playing voices in poly mode.
pub const SAMPLER_VOICES: usize = 16;
/// Extra slots that hold stolen voices while they fade out.
const TAIL_SLOTS: usize = 4;
const SLOTS: usize = SAMPLER_VOICES + TAIL_SLOTS;
const CELLS: usize = 19;
const STEAL_FADE_S: f32 = 0.003;
const END_FADE_FRAMES: f64 = 96.0;
/// Longest loop-seam crossfade, in frames.
const MAX_LOOP_XFADE: f64 = 512.0;
const MIN_ATTACK_S: f32 = 0.001;
const MIN_RELEASE_S: f32 = 0.004;
const SILENT: f32 = 1.0e-4;
/// Mod-wheel vibrato: rate and depth at full wheel (semitones, peak).
const VIBRATO_HZ: f32 = 5.5;
const VIBRATO_ST: f32 = 0.5;

/// Playback settings as the audio thread uses them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerParams {
    pub root_note: u8,
    pub tune_st: f32,
    pub fine_ct: f32,
    pub start: f32,
    pub end: f32,
    pub loop_on: bool,
    pub loop_start: f32,
    pub loop_end: f32,
    pub attack_s: f32,
    pub decay_s: f32,
    pub sustain: f32,
    pub release_s: f32,
    pub cutoff_hz: f32,
    pub resonance: f32,
    pub velocity_sens: f32,
    pub mono: bool,
    pub glide_s: f32,
    pub gain: f32,
}

impl Default for SamplerParams {
    fn default() -> Self {
        Self::from_state(&daw_core::SamplerState::default())
    }
}

impl SamplerParams {
    pub fn from_state(state: &daw_core::SamplerState) -> Self {
        use daw_core::sampler_params::SamplerParam as P;
        let clamp = |parameter: P, value: f32| {
            let (min, max) = parameter.range();
            value.clamp(min, max)
        };
        let start = clamp(P::Start, state.start);
        let (gap, end_max) = P::End.range();
        let end = state.end.clamp(start + gap, end_max);
        Self {
            root_note: state.root_note.min(127),
            tune_st: clamp(P::Tune, state.tune_st),
            fine_ct: clamp(P::Fine, state.fine_ct),
            start,
            end,
            loop_on: state.loop_on,
            loop_start: clamp(P::LoopStart, state.loop_start),
            loop_end: clamp(P::LoopEnd, state.loop_end),
            attack_s: clamp(P::Attack, state.attack_s),
            decay_s: clamp(P::Decay, state.decay_s),
            sustain: clamp(P::Sustain, state.sustain),
            release_s: clamp(P::Release, state.release_s),
            cutoff_hz: clamp(P::Cutoff, state.cutoff_hz),
            resonance: clamp(P::Resonance, state.resonance),
            velocity_sens: clamp(P::Velocity, state.velocity_sens),
            mono: state.mono,
            glide_s: clamp(P::Glide, state.glide_s),
            gain: clamp(P::Gain, state.gain),
        }
    }

    fn to_cells(self) -> [f32; CELLS] {
        [
            f32::from(self.root_note),
            self.tune_st,
            self.fine_ct,
            self.start,
            self.end,
            if self.loop_on { 1.0 } else { 0.0 },
            self.loop_start,
            self.loop_end,
            self.attack_s,
            self.decay_s,
            self.sustain,
            self.release_s,
            self.cutoff_hz,
            self.resonance,
            self.velocity_sens,
            if self.mono { 1.0 } else { 0.0 },
            self.glide_s,
            self.gain,
            0.0,
        ]
    }

    fn from_cells(cells: &[f32; CELLS]) -> Self {
        Self {
            root_note: cells[0].clamp(0.0, 127.0) as u8,
            tune_st: cells[1],
            fine_ct: cells[2],
            start: cells[3],
            end: cells[4],
            loop_on: cells[5] >= 0.5,
            loop_start: cells[6],
            loop_end: cells[7],
            attack_s: cells[8],
            decay_s: cells[9],
            sustain: cells[10],
            release_s: cells[11],
            cutoff_hz: cells[12],
            resonance: cells[13],
            velocity_sens: cells[14],
            mono: cells[15] >= 0.5,
            glide_s: cells[16],
            gain: cells[17],
        }
    }
}

/// State shared between the UI and every sampler instance of one track.
/// The audio thread publishes the newest voice's play position (0..1 of the
/// sample, negative when idle) for the waveform playhead.
#[derive(Debug)]
pub struct SamplerShared {
    params: ParamCells<CELLS>,
    playhead: AtomicU32,
}

pub type SamplerHandle = Arc<SamplerShared>;

impl SamplerShared {
    pub fn new(params: SamplerParams) -> SamplerHandle {
        Arc::new(Self {
            params: ParamCells::new(params.to_cells()),
            playhead: AtomicU32::new((-1.0_f32).to_bits()),
        })
    }

    pub fn set_params(&self, params: SamplerParams) {
        self.params.store(&params.to_cells());
    }

    pub fn params(&self) -> SamplerParams {
        SamplerParams::from_cells(&self.params.load())
    }

    /// Position of the most recent sounding voice as a fraction of the
    /// sample, or `None` when nothing plays.
    pub fn playhead(&self) -> Option<f32> {
        let value = f32::from_bits(self.playhead.load(Ordering::Relaxed));
        (value >= 0.0).then_some(value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy, Debug, Default)]
struct Voice {
    active: bool,
    note: u8,
    /// Key is down.
    held: bool,
    /// Key released while the sustain pedal is down.
    pedal: bool,
    pos: f64,
    pitch: f32,
    target_pitch: f32,
    step: f64,
    amp: f32,
    env: f32,
    stage: Stage,
    fade: f32,
    fade_step: f32,
    age: u64,
    /// SVF integrator state per channel.
    ic: [[f32; 2]; 2],
}

impl Voice {
    fn fading(&self) -> bool {
        self.fade_step > 0.0
    }
}

/// Derived per-parameter-set values, recomputed only when parameters change.
#[derive(Clone, Copy, Debug, Default)]
struct Derived {
    region_start: f64,
    region_end: f64,
    loop_start: f64,
    loop_end: f64,
    looping: bool,
    xfade: f64,
    attack_step: f32,
    decay_coef: f32,
    release_coef: f32,
    glide_coef: f32,
    filter: bool,
    a1: f32,
    a2: f32,
    a3: f32,
}

/// The SAMPLER instrument.
pub struct SamplerInstrument {
    sample_rate: f32,
    sample: Option<Arc<[StereoFrame]>>,
    shared: SamplerHandle,
    seen_generation: u32,
    params: SamplerParams,
    overrides: [Option<f32>; CELLS],
    manual_cells: [f32; CELLS],
    derived: Derived,
    voices: [Voice; SLOTS],
    held: [u8; 16],
    held_len: usize,
    clock: u64,
    bend_st: f32,
    bend_target: f32,
    /// Pitch-wheel range in semitones, set through RPN 0.
    bend_range: f32,
    rpn: (u8, u8),
    /// Mod wheel (CC1) and channel pressure both deepen a vibrato.
    mod_wheel: f32,
    pressure: f32,
    vibrato_depth: f32,
    vibrato_phase: f32,
    sustain_pedal: bool,
    volume: f32,
    volume_target: f32,
    expression: f32,
    expression_target: f32,
    pan: f32,
    pan_target: f32,
    smooth: f32,
    steal_step: f32,
}

impl std::fmt::Debug for SamplerInstrument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SamplerInstrument")
            .field("frames", &self.sample.as_ref().map_or(0, |s| s.len()))
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}

impl SamplerInstrument {
    pub fn new(
        sample_rate: u32,
        sample: Option<Arc<[StereoFrame]>>,
        shared: SamplerHandle,
    ) -> Self {
        let rate = sample_rate.max(1) as f32;
        let mut sampler = Self {
            sample_rate: rate,
            sample,
            seen_generation: shared.params.generation(),
            params: shared.params(),
            overrides: [None; CELLS],
            manual_cells: shared.params.load(),
            shared,
            derived: Derived::default(),
            voices: [Voice::default(); SLOTS],
            held: [0; 16],
            held_len: 0,
            clock: 0,
            bend_st: 0.0,
            bend_target: 0.0,
            bend_range: BEND_RANGE_ST,
            rpn: (127, 127),
            mod_wheel: 0.0,
            pressure: 0.0,
            vibrato_depth: 0.0,
            vibrato_phase: 0.0,
            sustain_pedal: false,
            volume: 1.0,
            volume_target: 1.0,
            expression: 1.0,
            expression_target: 1.0,
            pan: 0.0,
            pan_target: 0.0,
            smooth: smoothing(rate, 0.005),
            steal_step: 1.0 / (STEAL_FADE_S * rate).max(1.0),
        };
        sampler.derive();
        sampler
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
    }

    fn derive(&mut self) {
        let p = self.params;
        let len = self.sample.as_ref().map_or(0, |s| s.len()) as f64;
        let rate = self.sample_rate;
        let region_start = (f64::from(p.start) * len).floor();
        let region_end = (f64::from(p.end) * len).clamp(region_start + 1.0, len.max(1.0));
        let loop_start = (f64::from(p.loop_start) * len).clamp(region_start, region_end);
        let loop_end = (f64::from(p.loop_end) * len).clamp(loop_start, region_end);
        let looping = p.loop_on && loop_end - loop_start >= 32.0;
        let xfade = if looping {
            MAX_LOOP_XFADE
                .min((loop_end - loop_start) * 0.5)
                .min(loop_start)
                .max(0.0)
                .floor()
        } else {
            0.0
        };
        let to_60db = |seconds: f32| (-(1000.0_f32.ln()) / (seconds * rate).max(1.0)).exp();
        let cutoff = p.cutoff_hz.clamp(20.0, rate * 0.45);
        let g = (std::f32::consts::PI * cutoff / rate).tan();
        let k = 2.0 - 1.96 * p.resonance;
        let a1 = 1.0 / (1.0 + g * (g + k));
        self.derived = Derived {
            region_start,
            region_end,
            loop_start,
            loop_end,
            looping,
            xfade,
            attack_step: 1.0 / (p.attack_s.max(MIN_ATTACK_S) * rate),
            decay_coef: to_60db(p.decay_s.max(0.001)),
            release_coef: to_60db(p.release_s.max(MIN_RELEASE_S)),
            glide_coef: if p.glide_s > 0.0 {
                smoothing(rate, p.glide_s / 4.0)
            } else {
                1.0
            },
            filter: p.cutoff_hz < 19_900.0 || p.resonance > 0.01,
            a1,
            a2: g * a1,
            a3: g * g * a1,
        };
        for voice in &mut self.voices {
            voice.step = Self::step_for(&self.params, voice.pitch, self.bend_st);
        }
    }

    fn apply_overrides(&mut self) {
        let mut cells = self.manual_cells;
        for (cell, value) in cells.iter_mut().zip(&self.overrides) {
            if let Some(value) = value {
                *cell = *value;
            }
        }
        let mut params = SamplerParams::from_cells(&cells);
        params.end = params.end.max(params.start + 0.001).min(1.0);
        if params != self.params {
            self.params = params;
            self.derive();
        }
    }

    fn refresh_params(&mut self) {
        let generation = self.shared.params.generation();
        if generation != self.seen_generation {
            self.seen_generation = generation;
            self.manual_cells = self.shared.params.load();
            self.apply_overrides();
        }
    }

    fn step_for(params: &SamplerParams, pitch: f32, bend_st: f32) -> f64 {
        let semitones =
            pitch - f32::from(params.root_note) + params.tune_st + params.fine_ct / 100.0 + bend_st;
        2.0_f64.powf(f64::from(semitones) / 12.0)
    }

    fn velocity_amp(&self, velocity: u8) -> f32 {
        let normal = f32::from(velocity.min(127)) / 127.0;
        1.0 - self.params.velocity_sens + self.params.velocity_sens * normal * normal
    }

    fn start_voice(&mut self, note: u8, velocity: u8) {
        if self.sample.is_none() {
            return;
        }
        let steal = self.steal_step;
        let mono = self.params.mono;
        let live = self
            .voices
            .iter()
            .filter(|voice| voice.active && !voice.fading())
            .count();
        let limit = if mono { 1 } else { SAMPLER_VOICES };
        if live >= limit
            && let Some(oldest) = self
                .voices
                .iter_mut()
                .filter(|voice| voice.active && !voice.fading())
                .min_by_key(|voice| voice.age)
        {
            oldest.fade_step = steal;
        }
        // A repeated key fades its previous voice so it never doubles up.
        for voice in &mut self.voices {
            if voice.active && voice.note == note && !voice.fading() {
                voice.fade_step = steal;
            }
        }
        let slot = self
            .voices
            .iter()
            .position(|voice| !voice.active)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.fade.total_cmp(&b.1.fade))
                    .map_or(0, |(index, _)| index)
            });
        let pitch = f32::from(note);
        let age = self.clock;
        self.clock += 1;
        self.voices[slot] = Voice {
            active: true,
            note,
            held: true,
            pedal: false,
            pos: self.derived.region_start,
            pitch,
            target_pitch: pitch,
            step: Self::step_for(&self.params, pitch, self.bend_st),
            amp: self.velocity_amp(velocity),
            env: 0.0,
            stage: Stage::Attack,
            fade: 1.0,
            fade_step: 0.0,
            age,
            ic: [[0.0; 2]; 2],
        };
    }

    fn legato_voice(&mut self) -> Option<&mut Voice> {
        self.voices
            .iter_mut()
            .filter(|voice| voice.active && !voice.fading() && voice.stage != Stage::Release)
            .max_by_key(|voice| voice.age)
    }

    fn push_held(&mut self, note: u8) {
        self.remove_held(note);
        if self.held_len == self.held.len() {
            self.held.copy_within(1.., 0);
            self.held_len -= 1;
        }
        self.held[self.held_len] = note;
        self.held_len += 1;
    }

    fn remove_held(&mut self, note: u8) {
        if let Some(index) = self.held[..self.held_len]
            .iter()
            .position(|held| *held == note)
        {
            self.held.copy_within(index + 1..self.held_len, index);
            self.held_len -= 1;
        }
    }

    fn release(voice: &mut Voice, pedal: bool) {
        voice.held = false;
        if pedal {
            voice.pedal = true;
        } else {
            voice.stage = Stage::Release;
        }
    }

    fn filter(derived: &Derived, ic: &mut [f32; 2], input: f32) -> f32 {
        let v3 = input - ic[1];
        let v1 = derived.a1 * ic[0] + derived.a2 * v3;
        let v2 = ic[1] + derived.a2 * ic[0] + derived.a3 * v3;
        ic[0] = 2.0 * v1 - ic[0];
        ic[1] = 2.0 * v2 - ic[1];
        v2
    }
}

impl Instrument for SamplerInstrument {
    #[cfg(test)]
    fn effective_native_parameter(&self, param: usize) -> Option<f32> {
        self.params.to_cells().get(param).copied()
    }
    fn set_native_automation_frame(&mut self, values: &[Option<f32>]) {
        self.overrides.fill(None);
        for (dst, value) in self.overrides.iter_mut().zip(values) {
            *dst = *value;
        }
        self.refresh_params();
        self.apply_overrides();
    }
    fn manual_native_parameter(&self, param: usize) -> Option<f32> {
        self.shared.params.load().get(param).copied()
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.refresh_params();
        let smooth = self.smooth;
        let Some(frames) = self.sample.as_deref() else {
            left.fill(0.0);
            right.fill(0.0);
            return;
        };
        let d = self.derived;
        let sustain = self.params.sustain;
        let gain = self.params.gain;
        let len = frames.len().max(1) as f32;
        let mut newest: Option<(u64, f64)> = None;
        for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
            self.volume += (self.volume_target - self.volume) * smooth;
            self.expression += (self.expression_target - self.expression) * smooth;
            self.pan += (self.pan_target - self.pan) * smooth;
            let bend_moving = (self.bend_target - self.bend_st).abs() > 1.0e-5;
            if bend_moving {
                self.bend_st += (self.bend_target - self.bend_st) * smooth;
            }
            let depth_target = self.mod_wheel.max(self.pressure);
            self.vibrato_depth += (depth_target - self.vibrato_depth) * smooth;
            let vibrato = if self.vibrato_depth > 1.0e-4 {
                self.vibrato_phase += VIBRATO_HZ * std::f32::consts::TAU / self.sample_rate;
                if self.vibrato_phase >= std::f32::consts::TAU {
                    self.vibrato_phase -= std::f32::consts::TAU;
                }
                let semitones = self.vibrato_phase.sin() * self.vibrato_depth * VIBRATO_ST;
                2.0_f64.powf(f64::from(semitones) / 12.0)
            } else {
                1.0
            };
            let mut l = 0.0_f32;
            let mut r = 0.0_f32;
            for voice in &mut self.voices {
                if !voice.active {
                    continue;
                }
                if (voice.target_pitch - voice.pitch).abs() > 1.0e-4 {
                    voice.pitch += (voice.target_pitch - voice.pitch) * d.glide_coef;
                    voice.step = Self::step_for(&self.params, voice.pitch, self.bend_st);
                } else if bend_moving {
                    voice.step = Self::step_for(&self.params, voice.pitch, self.bend_st);
                }
                let mut frame = read_interpolated(frames, voice.pos);
                if d.looping && d.xfade > 0.0 && voice.pos >= d.loop_end - d.xfade {
                    // Blend towards the audio just before the loop start so
                    // the wrap lands on the same waveform.
                    let w = ((voice.pos - (d.loop_end - d.xfade)) / d.xfade) as f32;
                    let other = read_interpolated(frames, voice.pos - (d.loop_end - d.loop_start));
                    frame.left += (other.left - frame.left) * w;
                    frame.right += (other.right - frame.right) * w;
                }
                let mut level = voice.env * voice.amp * voice.fade;
                if !d.looping {
                    level *= ((d.region_end - voice.pos) / END_FADE_FRAMES).clamp(0.0, 1.0) as f32;
                }
                let (mut sl, mut sr) = (frame.left * level, frame.right * level);
                if d.filter {
                    sl = Self::filter(&d, &mut voice.ic[0], sl);
                    sr = Self::filter(&d, &mut voice.ic[1], sr);
                }
                l += sl;
                r += sr;
                match voice.stage {
                    Stage::Attack => {
                        voice.env += d.attack_step;
                        if voice.env >= 1.0 {
                            voice.env = 1.0;
                            voice.stage = Stage::Decay;
                        }
                    }
                    Stage::Decay => {
                        voice.env = sustain + (voice.env - sustain) * d.decay_coef;
                        if (voice.env - sustain).abs() < 1.0e-4 {
                            voice.env = sustain;
                            voice.stage = Stage::Sustain;
                        }
                    }
                    Stage::Sustain => voice.env = sustain,
                    Stage::Release => voice.env *= d.release_coef,
                }
                if voice.fading() {
                    voice.fade -= voice.fade_step;
                }
                voice.pos += voice.step * vibrato;
                if d.looping && voice.pos >= d.loop_end {
                    voice.pos -= d.loop_end - d.loop_start;
                }
                let ended = !d.looping && voice.pos >= d.region_end;
                let silent = voice.fade <= 0.0
                    || (voice.env < SILENT
                        && (voice.stage == Stage::Release
                            || (voice.stage == Stage::Sustain && sustain < SILENT)));
                if ended || silent {
                    voice.active = false;
                } else if newest.is_none_or(|(age, _)| voice.age > age) {
                    newest = Some((voice.age, voice.pos));
                }
            }
            let level = gain * self.volume * self.expression;
            let (pan_l, pan_r) = pan_gains(self.pan);
            *out_l = l * level * pan_l;
            *out_r = r * level * pan_r;
        }
        let playhead = newest.map_or(-1.0, |(_, pos)| (pos as f32 / len).clamp(0.0, 1.0));
        self.shared
            .playhead
            .store(playhead.to_bits(), Ordering::Relaxed);
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        if velocity == 0 {
            self.note_off(note);
            return;
        }
        self.refresh_params();
        let note = note.min(127);
        if self.params.mono {
            let had_held = self.held_len > 0;
            self.push_held(note);
            let glide = self.params.glide_s > 0.0;
            let (params, bend) = (self.params, self.bend_st);
            if had_held && let Some(voice) = self.legato_voice() {
                // Legato: keep the envelope, move the pitch.
                voice.note = note;
                voice.target_pitch = f32::from(note);
                voice.held = true;
                voice.pedal = false;
                if !glide {
                    voice.pitch = voice.target_pitch;
                }
                voice.step = Self::step_for(&params, voice.pitch, bend);
                return;
            }
            // Fresh phrase: glide from the last pitch if a voice still rings.
            let from = self
                .voices
                .iter()
                .filter(|voice| voice.active)
                .max_by_key(|voice| voice.age)
                .map(|voice| voice.pitch);
            self.start_voice(note, velocity);
            if glide
                && let Some(from) = from
                && let Some(voice) = self
                    .voices
                    .iter_mut()
                    .filter(|v| v.active)
                    .max_by_key(|v| v.age)
            {
                voice.pitch = from;
            }
        } else {
            self.start_voice(note, velocity);
        }
    }

    fn note_off(&mut self, note: u8) {
        let note = note.min(127);
        let pedal = self.sustain_pedal;
        let (params, bend) = (self.params, self.bend_st);
        if self.params.mono {
            self.remove_held(note);
            let back = (self.held_len > 0).then(|| self.held[self.held_len - 1]);
            if let Some(voice) = self.legato_voice()
                && voice.note == note
            {
                match back {
                    Some(previous) => {
                        voice.note = previous;
                        voice.target_pitch = f32::from(previous);
                        if params.glide_s <= 0.0 {
                            voice.pitch = voice.target_pitch;
                        }
                        voice.step = Self::step_for(&params, voice.pitch, bend);
                    }
                    None => Self::release(voice, pedal),
                }
            }
            return;
        }
        for voice in &mut self.voices {
            if voice.active && voice.held && voice.note == note {
                Self::release(voice, pedal);
            }
        }
    }

    fn pitch_bend(&mut self, value: u16) {
        self.bend_target = (f32::from(value.min(16_383)) - 8192.0) / 8192.0 * self.bend_range;
    }

    fn channel_pressure(&mut self, value: u8) {
        self.pressure = f32::from(value.min(127)) / 127.0;
    }

    fn control_change(&mut self, controller: u8, value: u8) {
        let normal = f32::from(value.min(127)) / 127.0;
        match controller {
            1 => self.mod_wheel = normal,
            101 => self.rpn.0 = value,
            100 => self.rpn.1 = value,
            6 if self.rpn == (0, 0) => self.bend_range = f32::from(value.min(48)),
            7 => self.volume_target = normal * normal,
            10 => self.pan_target = (f32::from(value.min(127)) - 64.0) / 63.0,
            11 => self.expression_target = normal * normal,
            64 => {
                self.sustain_pedal = value >= 64;
                if !self.sustain_pedal {
                    for voice in &mut self.voices {
                        if voice.pedal {
                            voice.pedal = false;
                            voice.stage = Stage::Release;
                        }
                    }
                }
            }
            121 => {
                self.volume_target = 1.0;
                self.expression_target = 1.0;
                self.pan_target = 0.0;
                self.bend_target = 0.0;
                self.mod_wheel = 0.0;
                self.pressure = 0.0;
            }
            120 | 123 => self.all_notes_off(),
            _ => {}
        }
    }

    fn program_change(&mut self, _program: u8) {}

    fn all_notes_off(&mut self) {
        let steal = self.steal_step;
        for voice in &mut self.voices {
            if voice.active {
                voice.held = false;
                voice.pedal = false;
                voice.stage = Stage::Release;
                if !voice.fading() {
                    voice.fade_step = steal * 0.5;
                }
            }
        }
        self.held_len = 0;
        self.sustain_pedal = false;
    }

    fn reset(&mut self) {
        self.voices = [Voice::default(); SLOTS];
        self.held_len = 0;
        self.sustain_pedal = false;
        self.bend_st = 0.0;
        self.bend_target = 0.0;
        self.mod_wheel = 0.0;
        self.pressure = 0.0;
        self.vibrato_depth = 0.0;
        self.vibrato_phase = 0.0;
        self.volume = 1.0;
        self.volume_target = 1.0;
        self.expression = 1.0;
        self.expression_target = 1.0;
        self.pan = 0.0;
        self.pan_target = 0.0;
        for voice in &mut self.voices {
            voice.step = 1.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_contract_indices_address_the_existing_atomic_cells() {
        use daw_core::sampler_params::SamplerParam as P;
        let state = daw_core::SamplerState {
            root_note: 63,
            tune_st: -4.0,
            fine_ct: 23.0,
            start: 0.1,
            end: 0.9,
            loop_on: true,
            loop_start: 0.2,
            loop_end: 0.8,
            attack_s: 0.12,
            decay_s: 0.4,
            sustain: 0.6,
            release_s: 0.7,
            cutoff_hz: 1234.0,
            resonance: 0.3,
            velocity_sens: 0.4,
            mono: true,
            glide_s: 0.5,
            gain: 1.2,
            ..Default::default()
        };
        let cells = SamplerParams::from_state(&state).to_cells();
        for (param, value) in [
            (P::RootNote, 63.0),
            (P::Tune, -4.0),
            (P::Fine, 23.0),
            (P::Start, 0.1),
            (P::End, 0.9),
            (P::LoopOn, 1.0),
            (P::LoopStart, 0.2),
            (P::LoopEnd, 0.8),
            (P::Attack, 0.12),
            (P::Decay, 0.4),
            (P::Sustain, 0.6),
            (P::Release, 0.7),
            (P::Cutoff, 1234.0),
            (P::Resonance, 0.3),
            (P::Velocity, 0.4),
            (P::Mono, 1.0),
            (P::Glide, 0.5),
            (P::Gain, 1.2),
        ] {
            assert_eq!(cells[param as usize], value, "{param:?}");
        }
    }

    const RATE: u32 = 48_000;

    fn ramp(len: usize) -> Arc<[StereoFrame]> {
        (0..len)
            .map(|i| {
                let v = (i as f32 * 0.01).sin() * 0.5;
                StereoFrame { left: v, right: v }
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn sampler(state: daw_core::SamplerState, len: usize) -> SamplerInstrument {
        SamplerInstrument::new(
            RATE,
            Some(ramp(len)),
            SamplerShared::new(SamplerParams::from_state(&state)),
        )
    }

    fn newest_pos(s: &SamplerInstrument) -> f64 {
        s.voices
            .iter()
            .filter(|v| v.active)
            .max_by_key(|v| v.age)
            .map_or(-1.0, |v| v.pos)
    }

    fn render(s: &mut SamplerInstrument, frames: usize) -> (f32, f32) {
        let mut l = vec![0.0; frames];
        let mut r = vec![0.0; frames];
        s.render(&mut l, &mut r);
        let peak = l.iter().fold(0.0_f32, |p, v| p.max(v.abs()));
        let max_step = l
            .windows(2)
            .fold(0.0_f32, |p, w| p.max((w[1] - w[0]).abs()));
        (peak, max_step)
    }

    #[test]
    fn rpn_bend_range_full_wheel_bends_an_octave_and_mod_wheel_adds_vibrato() {
        let mut s = sampler(daw_core::SamplerState::default(), RATE as usize);
        for (cc, value) in daw_core::pitch_bend_range_rpn(12) {
            s.control_change(cc, value);
        }
        s.note_on(60, 127);
        s.pitch_bend(16_383);
        render(&mut s, 4_800); // let the 5 ms bend smoother settle
        let before = newest_pos(&s);
        render(&mut s, 1_000);
        let rate = newest_pos(&s) - before;
        assert!(
            (rate - 2_000.0).abs() < 2.0,
            "full bend at ±12 st doubles the rate: {rate}"
        );
        // Centre again, then the mod wheel: the playback rate now wobbles.
        s.pitch_bend(8192);
        render(&mut s, 4_800);
        let mut steady = Vec::new();
        for _ in 0..40 {
            let p = newest_pos(&s);
            render(&mut s, 240);
            steady.push(newest_pos(&s) - p);
        }
        assert!(
            steady.iter().all(|d| (d - 240.0).abs() < 0.01),
            "no vibrato at rest"
        );
        s.control_change(1, 127);
        render(&mut s, 4_800);
        let mut moving = Vec::new();
        for _ in 0..40 {
            let p = newest_pos(&s);
            render(&mut s, 240);
            moving.push(newest_pos(&s) - p);
        }
        let spread = moving.iter().cloned().fold(f64::MIN, f64::max)
            - moving.iter().cloned().fold(f64::MAX, f64::min);
        assert!(spread > 5.0, "mod wheel vibrato moves the pitch: {spread}");
        // Aftertouch deepens the same vibrato.
        s.control_change(1, 0);
        s.channel_pressure(127);
        render(&mut s, 4_800);
        let p = newest_pos(&s);
        render(&mut s, 2_400);
        assert!(newest_pos(&s) > p);
    }

    #[test]
    fn root_note_plays_at_unity_and_an_octave_up_doubles_the_rate() {
        let mut s = sampler(daw_core::SamplerState::default(), RATE as usize);
        s.note_on(60, 127);
        render(&mut s, 1_000);
        assert!((newest_pos(&s) - 1_000.0).abs() < 1.0e-6);
        s.all_notes_off();
        s.reset();
        s.note_on(72, 127);
        render(&mut s, 1_000);
        assert!((newest_pos(&s) - 2_000.0).abs() < 1.0e-6);
        let mut tuned = sampler(
            daw_core::SamplerState {
                tune_st: -12.0,
                ..Default::default()
            },
            RATE as usize,
        );
        tuned.note_on(60, 127);
        render(&mut tuned, 1_000);
        assert!((newest_pos(&tuned) - 500.0).abs() < 1.0e-6);
    }

    #[test]
    fn a_loop_holds_while_the_key_is_down_and_release_ends_the_voice() {
        let state = daw_core::SamplerState {
            loop_on: true,
            loop_start: 0.5,
            loop_end: 0.75,
            release_s: 0.05,
            ..Default::default()
        };
        let mut s = sampler(state, 4_800);
        s.note_on(60, 127);
        // Three seconds is far past the 0.1 s sample.
        for _ in 0..30 {
            let (peak, step) = render(&mut s, 4_800);
            assert!(peak > 0.1, "loop keeps sounding");
            assert!(step < 0.05, "no click at the loop seam ({step})");
        }
        assert_eq!(s.active_voices(), 1);
        let pos = newest_pos(&s);
        assert!((2_400.0..3_600.0).contains(&pos), "{pos}");
        s.note_off(60);
        render(&mut s, RATE as usize / 2);
        assert_eq!(s.active_voices(), 0);
        // Without a loop the voice ends with the sample even while held.
        let mut once = sampler(daw_core::SamplerState::default(), 4_800);
        once.note_on(60, 127);
        render(&mut once, 6_000);
        assert_eq!(once.active_voices(), 0);
    }

    #[test]
    fn start_marker_offsets_playback_and_velocity_sensitivity_scales_level() {
        let mut s = sampler(
            daw_core::SamplerState {
                start: 0.5,
                velocity_sens: 1.0,
                ..Default::default()
            },
            10_000,
        );
        s.note_on(60, 127);
        render(&mut s, 10);
        assert!((newest_pos(&s) - 5_010.0).abs() < 1.0e-6);
        let (loud, _) = render(&mut s, 2_000);
        s.reset();
        s.note_on(60, 64);
        render(&mut s, 10);
        let (soft, _) = render(&mut s, 2_000);
        assert!(soft < loud * 0.4, "{soft} vs {loud}");
    }

    #[test]
    fn low_pass_filter_darkens_and_parameter_store_updates_live() {
        let noise: Arc<[StereoFrame]> = (0..RATE as usize)
            .map(|i| {
                let v = if i % 2 == 0 { 0.5 } else { -0.5 };
                StereoFrame { left: v, right: v }
            })
            .collect::<Vec<_>>()
            .into();
        let handle = SamplerShared::new(SamplerParams::default());
        let mut s = SamplerInstrument::new(RATE, Some(noise), handle.clone());
        s.note_on(60, 127);
        render(&mut s, 200);
        let (open, _) = render(&mut s, 2_000);
        let closed = SamplerParams {
            cutoff_hz: 300.0,
            ..SamplerParams::default()
        };
        handle.set_params(closed);
        render(&mut s, 2_000);
        let (dark, _) = render(&mut s, 2_000);
        assert!(dark < open * 0.1, "{dark} vs {open}");
        assert!(handle.playhead().is_some());
    }

    #[test]
    fn mono_mode_is_legato_with_one_voice() {
        let mut s = sampler(
            daw_core::SamplerState {
                mono: true,
                ..Default::default()
            },
            RATE as usize,
        );
        s.note_on(60, 100);
        render(&mut s, 100);
        s.note_on(67, 100);
        render(&mut s, 100);
        assert_eq!(s.active_voices(), 1);
        s.note_off(67);
        render(&mut s, 10);
        let voice = s.voices.iter().find(|v| v.active).unwrap();
        assert_eq!(voice.note, 60, "falls back to the held key");
        assert_ne!(voice.stage, Stage::Release);
        s.note_off(60);
        render(&mut s, RATE as usize);
        assert_eq!(s.active_voices(), 0);
    }

    #[test]
    fn sixteen_voice_polyphony_with_sustain_pedal() {
        let mut s = sampler(
            daw_core::SamplerState {
                loop_on: true,
                loop_start: 0.0,
                ..Default::default()
            },
            RATE as usize,
        );
        s.control_change(64, 127);
        for note in 40..60 {
            s.note_on(note, 100);
            s.note_off(note);
        }
        render(&mut s, 1_000);
        assert_eq!(s.active_voices(), SAMPLER_VOICES);
        s.control_change(64, 0);
        render(&mut s, RATE as usize);
        assert_eq!(s.active_voices(), 0);
    }
}
