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
const CELLS: usize = 28;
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
/// Starting value of the realtime random generator; `reset` restores it.
const RNG_SEED: u32 = 0x1234_5678;
/// Filter envelope opens at most five octaves at full amount.
const FILTER_ENV_OCT: f32 = 5.0;
/// LFO swing at full depth: two semitones or two octaves.
const LFO_PITCH_ST: f32 = 2.0;
const LFO_FILTER_OCT: f32 = 2.0;

/// The `index`-th set bit of a 256-bit round-robin position set (0-based),
/// counting from position 1. Returns 0 when the set is empty, which the
/// caller never selects because it only indexes `0..count`.
fn nth_position(positions: &[u64; 4], mut index: u32) -> u8 {
    for (word, bits) in positions.iter().enumerate() {
        let set = bits.count_ones();
        if index < set {
            let mut remaining = *bits;
            for _ in 0..index {
                remaining &= remaining - 1;
            }
            return (word as u8) * 64 + remaining.trailing_zeros() as u8;
        }
        index -= set;
    }
    0
}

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
    pub filter_type: daw_core::SamplerFilterType,
    pub filter_slope: daw_core::FilterSlope,
    pub filter_env_amount: f32,
    pub filter_env_attack_s: f32,
    pub filter_env_decay_s: f32,
    pub filter_env_sustain: f32,
    pub filter_env_release_s: f32,
    pub lfo_target: daw_core::LfoTarget,
    pub lfo_rate_hz: f32,
    pub lfo_depth: f32,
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
            filter_type: state.filter_type,
            filter_slope: state.filter_slope,
            filter_env_amount: clamp(P::FilterEnvAmount, state.filter_env_amount),
            filter_env_attack_s: clamp(P::FilterEnvAttack, state.filter_env_attack_s),
            filter_env_decay_s: clamp(P::FilterEnvDecay, state.filter_env_decay_s),
            filter_env_sustain: clamp(P::FilterEnvSustain, state.filter_env_sustain),
            filter_env_release_s: clamp(P::FilterEnvRelease, state.filter_env_release_s),
            lfo_target: state.lfo_target,
            lfo_rate_hz: clamp(P::LfoRate, state.lfo_rate_hz),
            lfo_depth: clamp(P::LfoDepth, state.lfo_depth),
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
            f32::from(self.filter_type as u8),
            f32::from(self.filter_slope as u8),
            self.filter_env_amount,
            self.filter_env_attack_s,
            self.filter_env_decay_s,
            self.filter_env_sustain,
            self.filter_env_release_s,
            f32::from(self.lfo_target as u8),
            self.lfo_rate_hz,
            self.lfo_depth,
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
            filter_type: daw_core::SamplerFilterType::from_index(cells[18] as u8),
            filter_slope: daw_core::FilterSlope::from_index(cells[19] as u8),
            filter_env_amount: cells[20],
            filter_env_attack_s: cells[21],
            filter_env_decay_s: cells[22],
            filter_env_sustain: cells[23],
            filter_env_release_s: cells[24],
            lfo_target: daw_core::LfoTarget::from_index(cells[25] as u8),
            lfo_rate_hz: cells[26],
            lfo_depth: cells[27],
        }
    }
}

/// One decoded zone, ready for playback. Built off the audio thread.
#[derive(Clone, Debug)]
pub struct SamplerZoneSample {
    pub frames: Arc<[StereoFrame]>,
    pub key_low: u8,
    pub key_high: u8,
    pub vel_low: u8,
    pub vel_high: u8,
    pub root_note: u8,
    pub gain: f32,
    pub tune_st: f32,
    pub group: u8,
    pub seq_position: u8,
    /// Play region inside `frames` as fractions; `None` uses the device
    /// start/end. Slices set this.
    pub region: Option<(f32, f32)>,
    /// Ignore note-off and play the region to its end.
    pub one_shot: bool,
}

/// Immutable zone map shared with the audio thread.
#[derive(Debug)]
pub struct SamplerZoneSet {
    pub zones: Vec<SamplerZoneSample>,
    pub round_robin: daw_core::RoundRobinMode,
    /// Seed of the random round robin; a saved performance renders the same.
    pub seed: u32,
    /// Non-empty groups, so note-on does not scan all 256.
    groups: Vec<u8>,
}

impl Default for SamplerZoneSet {
    fn default() -> Self {
        Self {
            zones: Vec::new(),
            round_robin: daw_core::RoundRobinMode::Cycle,
            seed: 0,
            groups: Vec::new(),
        }
    }
}

impl SamplerZoneSet {
    pub fn new(
        zones: Vec<SamplerZoneSample>,
        round_robin: daw_core::RoundRobinMode,
        seed: u32,
    ) -> Self {
        let _shared = crate::process::shared_scope();
        // Defence in depth for states built in memory: a zone whose inclusive
        // bounds are reversed can never answer a note, and a round-robin
        // position of zero is not reachable, so both are dropped here as well
        // as refused by `SamplerState::validate` on load and save.
        let mut kept = Vec::with_capacity(zones.len());
        kept.extend(zones.into_iter().filter(Self::usable));
        let zones = kept;
        let mut present = [false; 256];
        for zone in &zones {
            present[usize::from(zone.group)] = true;
        }
        let groups = (1..=255)
            .filter(|group| present[*group])
            .map(|group| group as u8)
            .collect();
        Self {
            zones,
            round_robin,
            seed,
            groups,
        }
    }

    /// Whether this zone can ever answer a note.
    fn usable(zone: &SamplerZoneSample) -> bool {
        if zone.key_low > zone.key_high || zone.vel_low > zone.vel_high {
            return false;
        }
        if zone.group != 0 && zone.seq_position == 0 {
            return false;
        }
        match zone.region {
            Some((start, end)) => {
                start.is_finite()
                    && end.is_finite()
                    && (0.0..1.0).contains(&start)
                    && (0.0..=1.0).contains(&end)
                    && end > start
            }
            None => true,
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
        crate::process::shared(|| {
            Arc::new(Self {
                params: ParamCells::new(params.to_cells()),
                playhead: AtomicU32::new((-1.0_f32).to_bits()),
            })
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
    /// SVF integrator state per channel (two stages for 24 dB).
    ic: [[f32; 4]; 2],
    /// Index into the instrument's zone set; `None` is the legacy single sample.
    zone: Option<u16>,
    /// Play region and loop of this voice's sample, in frames.
    region_end: f64,
    loop_start: f64,
    loop_end: f64,
    looping: bool,
    xfade: f64,
    /// Pitch mapping of this voice's zone.
    root_note: u8,
    zone_tune: f32,
    /// Play the region to its end even after note-off (slice one-shot).
    one_shot: bool,
    /// Second (filter) envelope and the LFO.
    fenv: f32,
    fstage: Stage,
    lfo_phase: f32,
    lfo_value: f32,
    lfo_pitch: f32,
    /// Control-rate counter for coefficient and LFO updates.
    mod_tick: u8,
    /// Per-voice filter coefficients (filter envelope and LFO move them).
    coeffs: FilterCoeffs,
}

impl Voice {
    fn fading(&self) -> bool {
        self.fade_step > 0.0
    }
}

/// One state-variable filter's coefficients and output choice.
#[derive(Clone, Copy, Debug, Default)]
struct FilterCoeffs {
    kind: daw_core::SamplerFilterType,
    slope: daw_core::FilterSlope,
    /// Damping, needed for the high-pass and notch outputs.
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
}

impl FilterCoeffs {
    fn new(
        kind: daw_core::SamplerFilterType,
        slope: daw_core::FilterSlope,
        cutoff_hz: f32,
        resonance: f32,
        rate: f32,
    ) -> Self {
        let cutoff = cutoff_hz.clamp(20.0, rate * 0.45);
        let g = (std::f32::consts::PI * cutoff / rate).tan();
        let k = 2.0 - 1.96 * resonance;
        let a1 = 1.0 / (1.0 + g * (g + k));
        Self {
            kind,
            slope,
            k,
            a1,
            a2: g * a1,
            a3: g * g * a1,
        }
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
    coeffs: FilterCoeffs,
    base_cutoff: f32,
    resonance: f32,
    filter_env_attack_step: f32,
    filter_env_decay_coef: f32,
    filter_env_release_coef: f32,
    lfo_step: f32,
}

/// The SAMPLER instrument.
pub struct SamplerInstrument {
    sample_rate: f32,
    sample: Option<Arc<[StereoFrame]>>,
    /// Editable zones; when present they replace the single sample mapping.
    zones: Option<Arc<SamplerZoneSet>>,
    /// Per-key round-robin counters.
    seq: [u32; 128],
    rng: u32,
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
    /// False proves there are no active voices to scan.
    sounding: bool,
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
            zones: None,
            seq: [0; 128],
            rng: RNG_SEED,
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
            sounding: false,
        };
        sampler.derive();
        sampler
    }

    /// Attach an editable zone map. The single sample stays as a fallback for
    /// the legacy path when the set is empty.
    pub fn with_zones(mut self, zones: Option<Arc<SamplerZoneSet>>) -> Self {
        self.zones = zones;
        self.rng = self.zone_seed();
        self
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
    }

    fn zone_seed(&self) -> u32 {
        self.zones.as_ref().map_or(
            RNG_SEED,
            |set| if set.seed == 0 { RNG_SEED } else { set.seed },
        )
    }

    /// xorshift32: deterministic, allocation-free.
    fn random(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng
    }

    /// Pitch step for one voice: zones map from their own root, the legacy
    /// voice from the device root.
    fn voice_step_for(params: &SamplerParams, voice: &Voice, bend_st: f32) -> f64 {
        let semitones = if voice.zone.is_some() {
            voice.pitch - f32::from(voice.root_note)
                + voice.zone_tune
                + params.tune_st
                + params.fine_ct / 100.0
                + bend_st
        } else {
            voice.pitch - f32::from(params.root_note)
                + params.tune_st
                + params.fine_ct / 100.0
                + bend_st
        };
        2.0_f64.powf(f64::from(semitones) / 12.0)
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
            filter: p.cutoff_hz < 19_900.0
                || p.resonance > 0.01
                || p.filter_type != daw_core::SamplerFilterType::Lowpass
                || p.filter_slope == daw_core::FilterSlope::TwentyFour,
            coeffs: FilterCoeffs::new(
                p.filter_type,
                p.filter_slope,
                p.cutoff_hz,
                p.resonance,
                rate,
            ),
            base_cutoff: p.cutoff_hz,
            resonance: p.resonance,
            filter_env_attack_step: 1.0 / (p.filter_env_attack_s.max(MIN_ATTACK_S) * rate),
            filter_env_decay_coef: to_60db(p.filter_env_decay_s.max(0.001)),
            filter_env_release_coef: to_60db(p.filter_env_release_s.max(MIN_RELEASE_S)),
            lfo_step: p.lfo_rate_hz.clamp(0.01, 20.0) / rate,
        };
        for voice in &mut self.voices {
            voice.step = Self::voice_step_for(&self.params, voice, self.bend_st);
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
            ic: [[0.0; 4]; 2],
            zone: None,
            region_end: 0.0,
            loop_start: 0.0,
            loop_end: 0.0,
            looping: false,
            xfade: 0.0,
            root_note: 0,
            zone_tune: 0.0,
            one_shot: false,
            fenv: 0.0,
            fstage: Stage::Attack,
            lfo_phase: 0.0,
            lfo_value: 0.0,
            lfo_pitch: 1.0,
            mod_tick: 0,
            coeffs: self.derived.coeffs,
        };
        self.sounding = true;
    }

    /// Start every zone matching `note`/`velocity`. Returns false when the
    /// instrument has no zone map, so the legacy path still runs.
    fn start_zone_voices(&mut self, note: u8, velocity: u8) -> bool {
        let Some(set) = self.zones.clone() else {
            return false;
        };
        // One chosen round-robin position per group, always taken from the
        // positions that answer this note and velocity, so a sparse group or
        // a layer limited to another key range cannot produce a silent hit.
        let mut positions = [0_u8; 256];
        let mut offered = [[0_u64; 4]; 256];
        for zone in &set.zones {
            if zone.group != 0
                && (zone.key_low..=zone.key_high).contains(&note)
                && (zone.vel_low..=zone.vel_high).contains(&velocity)
            {
                let position = usize::from(zone.seq_position);
                offered[usize::from(zone.group)][position / 64] |= 1 << (position % 64);
            }
        }
        for &group in &set.groups {
            let available = &offered[usize::from(group)];
            let count = available.iter().map(|word| word.count_ones()).sum::<u32>();
            if count != 0 {
                // Preserve RNG consumption even for a singleton group, in
                // ascending group order, as in the original implementation.
                let index = match set.round_robin {
                    daw_core::RoundRobinMode::Cycle => self.seq[usize::from(note)] % count,
                    daw_core::RoundRobinMode::Random => self.random() % count,
                };
                positions[usize::from(group)] = nth_position(available, index);
            }
        }
        let mut matched = [0_u16; 256];
        let mut count = 0;
        for (index, zone) in set.zones.iter().enumerate() {
            if note < zone.key_low || note > zone.key_high {
                continue;
            }
            if velocity < zone.vel_low || velocity > zone.vel_high {
                continue;
            }
            if zone.group != 0 && positions[usize::from(zone.group)] != zone.seq_position {
                continue;
            }
            if count == matched.len() {
                break;
            }
            matched[count] = index as u16;
            count += 1;
        }
        if count == 0 {
            return true;
        }
        // A repeated key fades its previous voices once, before the layers of
        // this note-on start, so layers never steal each other.
        let steal = self.steal_step;
        for voice in &mut self.voices {
            if voice.active && voice.note == note && !voice.fading() {
                voice.fade_step = steal;
            }
        }
        for &index in &matched[..count] {
            self.start_zone_voice(index, &set.zones[usize::from(index)], note, velocity);
        }
        self.seq[usize::from(note)] = self.seq[usize::from(note)].wrapping_add(1);
        true
    }

    fn start_zone_voice(&mut self, index: u16, zone: &SamplerZoneSample, note: u8, velocity: u8) {
        let steal = self.steal_step;
        let live = self
            .voices
            .iter()
            .filter(|voice| voice.active && !voice.fading())
            .count();
        if live >= SAMPLER_VOICES
            && let Some(oldest) = self
                .voices
                .iter_mut()
                .filter(|voice| voice.active && !voice.fading())
                .min_by_key(|voice| voice.age)
        {
            oldest.fade_step = steal;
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
        let p = self.params;
        let len = zone.frames.len() as f64;
        let (start_fraction, end_fraction) = zone.region.unwrap_or((p.start, p.end));
        let region_start = (f64::from(start_fraction) * len).floor();
        let region_end = (f64::from(end_fraction) * len).clamp(region_start + 1.0, len.max(1.0));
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
        let pitch = f32::from(note);
        let age = self.clock;
        self.clock += 1;
        let mut voice = Voice {
            active: true,
            note,
            held: true,
            pedal: false,
            pos: region_start,
            pitch,
            target_pitch: pitch,
            step: 1.0,
            amp: self.velocity_amp(velocity) * zone.gain,
            env: 0.0,
            stage: Stage::Attack,
            fade: 1.0,
            fade_step: 0.0,
            age,
            ic: [[0.0; 4]; 2],
            zone: Some(index),
            region_end,
            loop_start,
            loop_end,
            looping,
            xfade,
            root_note: zone.root_note,
            zone_tune: zone.tune_st,
            one_shot: zone.one_shot,
            fenv: 0.0,
            fstage: Stage::Attack,
            lfo_phase: 0.0,
            lfo_value: 0.0,
            lfo_pitch: 1.0,
            mod_tick: 0,
            coeffs: self.derived.coeffs,
        };
        voice.step = Self::voice_step_for(&p, &voice, self.bend_st);
        self.voices[slot] = voice;
        self.sounding = true;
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
        if voice.one_shot {
            return;
        }
        voice.held = false;
        if pedal {
            voice.pedal = true;
        } else {
            voice.stage = Stage::Release;
            voice.fstage = Stage::Release;
        }
    }

    fn filter_stage(coeffs: &FilterCoeffs, first: &mut f32, second: &mut f32, input: f32) -> f32 {
        let v3 = input - *second;
        let v1 = coeffs.a1 * *first + coeffs.a2 * v3;
        let v2 = *second + coeffs.a2 * *first + coeffs.a3 * v3;
        *first = 2.0 * v1 - *first;
        *second = 2.0 * v2 - *second;
        match coeffs.kind {
            daw_core::SamplerFilterType::Lowpass => v2,
            daw_core::SamplerFilterType::Bandpass => v1,
            daw_core::SamplerFilterType::Highpass => input - coeffs.k * v1 - v2,
            daw_core::SamplerFilterType::Notch => input - coeffs.k * v1,
        }
    }

    fn filter(coeffs: &FilterCoeffs, ic: &mut [f32; 4], input: f32) -> f32 {
        let (first, second) = ic.split_at_mut(2);
        let (first_0, first_1) = first.split_at_mut(1);
        let output = Self::filter_stage(coeffs, &mut first_0[0], &mut first_1[0], input);
        if coeffs.slope == daw_core::FilterSlope::TwentyFour {
            let (second_0, second_1) = second.split_at_mut(1);
            Self::filter_stage(coeffs, &mut second_0[0], &mut second_1[0], output)
        } else {
            output
        }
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
        if left.is_empty() {
            return;
        }
        let smooth = self.smooth;
        if self.sample.is_none() && self.zones.is_none() {
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        let frames: &[StereoFrame] = self.sample.as_deref().unwrap_or(&[]);
        let d = self.derived;
        let params = self.params;
        let sustain = params.sustain;
        let gain = params.gain;
        let lfo_target = params.lfo_target;
        let lfo_depth = params.lfo_depth;
        let filter_amount = params.filter_env_amount;
        let filter_sustain = params.filter_env_sustain;
        let lfo_on = lfo_target != daw_core::LfoTarget::Off;
        let filter_env_on = filter_amount > 0.0;
        let filter_modulated = filter_env_on || lfo_target == daw_core::LfoTarget::Filter;
        let mut newest: Option<(u64, f64, f32)> = None;
        for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
            newest = None;
            self.volume += (self.volume_target - self.volume) * smooth;
            self.expression += (self.expression_target - self.expression) * smooth;
            self.pan += (self.pan_target - self.pan) * smooth;
            let bend_moving = (self.bend_target - self.bend_st).abs() > 1.0e-5;
            if bend_moving {
                self.bend_st += (self.bend_target - self.bend_st) * smooth;
            }
            let depth_target = self.mod_wheel.max(self.pressure);
            self.vibrato_depth += (depth_target - self.vibrato_depth) * smooth;
            let wobbling = self.vibrato_depth > 1.0e-4;
            if wobbling {
                self.vibrato_phase += VIBRATO_HZ * std::f32::consts::TAU / self.sample_rate;
                if self.vibrato_phase >= std::f32::consts::TAU {
                    self.vibrato_phase -= std::f32::consts::TAU;
                }
            }
            if !self.sounding {
                *out_l = 0.0;
                *out_r = 0.0;
                continue;
            }
            let vibrato = if wobbling {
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
                    voice.step = Self::voice_step_for(&params, voice, self.bend_st);
                } else if bend_moving {
                    voice.step = Self::voice_step_for(&params, voice, self.bend_st);
                }
                // LFO phase advances every sample; its value and the filter
                // coefficients refresh every 8 samples (control rate).
                if lfo_on {
                    voice.lfo_phase += d.lfo_step;
                    if voice.lfo_phase >= 1.0 {
                        voice.lfo_phase -= 1.0;
                    }
                }
                if filter_env_on {
                    match voice.fstage {
                        Stage::Attack => {
                            voice.fenv += d.filter_env_attack_step;
                            if voice.fenv >= 1.0 {
                                voice.fenv = 1.0;
                                voice.fstage = Stage::Decay;
                            }
                        }
                        Stage::Decay => {
                            voice.fenv = filter_sustain
                                + (voice.fenv - filter_sustain) * d.filter_env_decay_coef;
                            if (voice.fenv - filter_sustain).abs() < 1.0e-4 {
                                voice.fenv = filter_sustain;
                                voice.fstage = Stage::Sustain;
                            }
                        }
                        Stage::Sustain => voice.fenv = filter_sustain,
                        Stage::Release => voice.fenv *= d.filter_env_release_coef,
                    }
                }
                if voice.mod_tick == 0 {
                    let lfo = (voice.lfo_phase * std::f32::consts::TAU).sin();
                    voice.lfo_value = lfo;
                    voice.lfo_pitch = if lfo_target == daw_core::LfoTarget::Pitch {
                        2.0_f32.powf(lfo_depth * lfo * LFO_PITCH_ST / 12.0)
                    } else {
                        1.0
                    };
                    if filter_modulated && d.filter {
                        let env = 2.0_f32.powf(filter_amount * voice.fenv * FILTER_ENV_OCT);
                        let sway = if lfo_target == daw_core::LfoTarget::Filter {
                            2.0_f32.powf(lfo_depth * lfo * LFO_FILTER_OCT)
                        } else {
                            1.0
                        };
                        let cutoff =
                            (d.base_cutoff * env * sway).clamp(20.0, self.sample_rate * 0.45);
                        voice.coeffs = FilterCoeffs::new(
                            d.coeffs.kind,
                            d.coeffs.slope,
                            cutoff,
                            d.resonance,
                            self.sample_rate,
                        );
                    }
                }
                voice.mod_tick = (voice.mod_tick + 1) & 7;
                let zone = voice.zone.and_then(|index| {
                    self.zones
                        .as_ref()
                        .and_then(|set| set.zones.get(usize::from(index)))
                });
                let frames = zone.map_or(frames, |zone| &zone.frames[..]);
                let (region_end, loop_start, loop_end, looping, xfade) = match zone {
                    Some(_) => (
                        voice.region_end,
                        voice.loop_start,
                        voice.loop_end,
                        voice.looping,
                        voice.xfade,
                    ),
                    None => (d.region_end, d.loop_start, d.loop_end, d.looping, d.xfade),
                };
                let mut frame = read_interpolated(frames, voice.pos);
                if looping && xfade > 0.0 && voice.pos >= loop_end - xfade {
                    // Blend towards the audio just before the loop start so
                    // the wrap lands on the same waveform.
                    let w = ((voice.pos - (loop_end - xfade)) / xfade) as f32;
                    let other = read_interpolated(frames, voice.pos - (loop_end - loop_start));
                    frame.left += (other.left - frame.left) * w;
                    frame.right += (other.right - frame.right) * w;
                }
                let mut level = voice.env * voice.amp * voice.fade;
                if lfo_target == daw_core::LfoTarget::Amp {
                    level *= 1.0 - lfo_depth * (0.5 - 0.5 * voice.lfo_value);
                }
                if !looping {
                    level *= ((region_end - voice.pos) / END_FADE_FRAMES).clamp(0.0, 1.0) as f32;
                }
                let (mut sl, mut sr) = (frame.left * level, frame.right * level);
                if d.filter {
                    let coeffs = if filter_modulated {
                        &voice.coeffs
                    } else {
                        &d.coeffs
                    };
                    sl = Self::filter(coeffs, &mut voice.ic[0], sl);
                    sr = Self::filter(coeffs, &mut voice.ic[1], sr);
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
                voice.pos += voice.step * vibrato * f64::from(voice.lfo_pitch);
                if looping && voice.pos >= loop_end {
                    voice.pos -= loop_end - loop_start;
                }
                let ended = !looping && voice.pos >= region_end;
                let silent = voice.fade <= 0.0
                    || (voice.env < SILENT
                        && (voice.stage == Stage::Release
                            || (voice.stage == Stage::Sustain && sustain < SILENT)));
                if ended || silent {
                    voice.active = false;
                } else if newest.is_none_or(|(age, _, _)| voice.age > age) {
                    newest = Some((voice.age, voice.pos, frames.len().max(1) as f32));
                }
            }
            let level = gain * self.volume * self.expression;
            let (pan_l, pan_r) = pan_gains(self.pan);
            *out_l = l * level * pan_l;
            *out_r = r * level * pan_r;
        }
        self.sounding = newest.is_some();
        let playhead = newest.map_or(-1.0, |(_, pos, len)| (pos as f32 / len).clamp(0.0, 1.0));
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
        if self.zones.is_some() {
            self.start_zone_voices(note, velocity);
            return;
        }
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
                voice.fstage = Stage::Release;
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
        self.sounding = false;
        self.seq = [0; 128];
        self.rng = self.zone_seed();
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

    fn reset_performance(&mut self) {
        // Stop/Seek must restart the round robin and its seeded RNG; the
        // voices are already released by `all_notes_off`.
        self.seq = [0; 128];
        self.rng = self.zone_seed();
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
            filter_type: daw_core::SamplerFilterType::Highpass,
            filter_slope: daw_core::FilterSlope::TwentyFour,
            filter_env_amount: 0.5,
            filter_env_attack_s: 0.05,
            filter_env_decay_s: 0.25,
            filter_env_sustain: 0.5,
            filter_env_release_s: 0.3,
            lfo_target: daw_core::LfoTarget::Filter,
            lfo_rate_hz: 2.5,
            lfo_depth: 0.6,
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
            (P::FilterType, 1.0),
            (P::FilterSlope, 1.0),
            (P::FilterEnvAmount, 0.5),
            (P::FilterEnvAttack, 0.05),
            (P::FilterEnvDecay, 0.25),
            (P::FilterEnvSustain, 0.5),
            (P::FilterEnvRelease, 0.3),
            (P::LfoTarget, 2.0),
            (P::LfoRate, 2.5),
            (P::LfoDepth, 0.6),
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

    fn tone_arc(len: usize, hz: f32) -> Arc<[StereoFrame]> {
        (0..len)
            .map(|i| {
                let value = (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.5;
                StereoFrame {
                    left: value,
                    right: value,
                }
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn peak_with(state: daw_core::SamplerState, sample: Arc<[StereoFrame]>) -> f32 {
        let mut s = SamplerInstrument::new(
            RATE,
            Some(sample),
            SamplerShared::new(SamplerParams::from_state(&state)),
        );
        s.note_on(60, 127);
        render(&mut s, 4_800).0
    }

    #[test]
    fn filter_types_keep_their_own_band() {
        use daw_core::SamplerFilterType as T;
        let low = tone_arc(9_600, 200.0);
        let high = tone_arc(9_600, 8_000.0);
        let base = |filter_type| daw_core::SamplerState {
            cutoff_hz: 1_000.0,
            filter_type,
            ..Default::default()
        };
        let lp_low = peak_with(base(T::Lowpass), low.clone());
        let lp_high = peak_with(base(T::Lowpass), high.clone());
        assert!(
            lp_low > lp_high * 4.0,
            "low-pass keeps 200 Hz: {lp_low} vs {lp_high}"
        );
        let hp_low = peak_with(base(T::Highpass), low.clone());
        let hp_high = peak_with(base(T::Highpass), high.clone());
        assert!(
            hp_high > hp_low * 4.0,
            "high-pass keeps 8 kHz: {hp_high} vs {hp_low}"
        );
        let band = peak_with(base(T::Bandpass), low);
        assert!(band < lp_low, "band-pass rejects the low tone: {band}");
        let notch = peak_with(base(T::Notch), high.clone());
        assert!(notch > 0.0);
        let twelve = peak_with(
            daw_core::SamplerState {
                cutoff_hz: 1_000.0,
                filter_slope: daw_core::FilterSlope::Twelve,
                ..Default::default()
            },
            high.clone(),
        );
        let twenty_four = peak_with(
            daw_core::SamplerState {
                cutoff_hz: 1_000.0,
                filter_slope: daw_core::FilterSlope::TwentyFour,
                ..Default::default()
            },
            high,
        );
        assert!(
            twenty_four < twelve * 0.5,
            "24 dB is steeper than 12 dB: {twenty_four} vs {twelve}"
        );
    }

    #[test]
    fn filter_envelope_opens_the_cutoff() {
        let state = daw_core::SamplerState {
            cutoff_hz: 500.0,
            filter_env_amount: 1.0,
            filter_env_attack_s: 0.01,
            filter_env_decay_s: 0.2,
            filter_env_sustain: 1.0,
            ..Default::default()
        };
        let mut s = SamplerInstrument::new(
            RATE,
            Some(tone_arc(9_600, 8_000.0)),
            SamplerShared::new(SamplerParams::from_state(&state)),
        );
        s.note_on(60, 127);
        let early = render(&mut s, 200).0;
        let late = render(&mut s, 4_800).0;
        assert!(
            late > early * 2.0,
            "the envelope opens the low-pass: {late} vs {early}"
        );
    }

    #[test]
    fn pitch_lfo_moves_the_playback_rate() {
        let state = daw_core::SamplerState {
            lfo_target: daw_core::LfoTarget::Pitch,
            lfo_rate_hz: 2.0,
            lfo_depth: 1.0,
            ..Default::default()
        };
        let mut s = SamplerInstrument::new(
            RATE,
            Some(ramp(48_000)),
            SamplerShared::new(SamplerParams::from_state(&state)),
        );
        s.note_on(60, 127);
        let mut rates = Vec::new();
        for _ in 0..40 {
            let before = newest_pos(&s);
            render(&mut s, 240);
            rates.push(newest_pos(&s) - before);
        }
        let spread = rates.iter().cloned().fold(f64::MIN, f64::max)
            - rates.iter().cloned().fold(f64::MAX, f64::min);
        assert!(spread > 5.0, "the pitch LFO moves the rate: {spread}");
    }

    #[test]
    fn amp_lfo_tremolos_the_level() {
        let state = daw_core::SamplerState {
            lfo_target: daw_core::LfoTarget::Amp,
            lfo_rate_hz: 4.0,
            lfo_depth: 1.0,
            ..Default::default()
        };
        let mut s = SamplerInstrument::new(
            RATE,
            Some(flat(48_000, 0.5)),
            SamplerShared::new(SamplerParams::from_state(&state)),
        );
        s.note_on(60, 127);
        let peaks: Vec<f32> = (0..20).map(|_| render(&mut s, 240).0).collect();
        let spread = peaks.iter().cloned().fold(f32::MIN, f32::max)
            - peaks.iter().cloned().fold(f32::MAX, f32::min);
        assert!(spread > 0.05, "the amp LFO tremolos the level: {spread}");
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

    fn flat(len: usize, value: f32) -> Arc<[StereoFrame]> {
        (0..len)
            .map(|_| StereoFrame {
                left: value,
                right: value,
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn zone(
        frames: Arc<[StereoFrame]>,
        key: (u8, u8),
        velocity: (u8, u8),
        round_robin: (u8, u8),
    ) -> SamplerZoneSample {
        SamplerZoneSample {
            frames,
            key_low: key.0,
            key_high: key.1,
            vel_low: velocity.0,
            vel_high: velocity.1,
            root_note: 60,
            gain: 1.0,
            tune_st: 0.0,
            group: round_robin.0,
            seq_position: round_robin.1,
            region: None,
            one_shot: false,
        }
    }

    fn zoned(
        zones: Vec<SamplerZoneSample>,
        mode: daw_core::RoundRobinMode,
        seed: u32,
    ) -> SamplerInstrument {
        SamplerInstrument::new(RATE, None, SamplerShared::new(SamplerParams::default()))
            .with_zones(Some(Arc::new(SamplerZoneSet::new(zones, mode, seed))))
    }

    fn newest_zone(s: &SamplerInstrument) -> Option<u16> {
        s.voices
            .iter()
            .filter(|voice| voice.active)
            .max_by_key(|voice| voice.age)
            .and_then(|voice| voice.zone)
    }

    #[test]
    fn dense_random_groups_keep_singleton_rng_sequence_during_note_bursts() {
        let sample = flat(128, 0.5);
        let zones = (1..=255)
            .map(|group| zone(sample.clone(), (60, 72), (1, 127), (group, 1)))
            .collect();
        let mut sampler = zoned(zones, daw_core::RoundRobinMode::Random, 7);
        let mut reference = zoned(Vec::new(), daw_core::RoundRobinMode::Random, 7);
        // The original implementation drew once for every matching group,
        // including singleton groups, on every note-on.
        for hit in 0..128 {
            sampler.note_on(60 + (hit % 13) as u8, 100);
            for _ in 0..255 {
                reference.random();
            }
            assert_eq!(sampler.rng, reference.rng, "hit {hit}");
        }
    }

    #[test]
    fn zones_pick_by_inclusive_key_and_velocity_boundaries() {
        let zones = vec![
            zone(flat(4_800, 0.5), (60, 60), (0, 63), (0, 1)),
            zone(flat(4_800, 0.25), (60, 60), (64, 127), (0, 1)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Cycle, 0);
        s.note_on(59, 100);
        assert_eq!(s.active_voices(), 0, "below the key range");
        s.note_on(61, 100);
        assert_eq!(s.active_voices(), 0, "above the key range");
        s.note_on(60, 63);
        assert_eq!(newest_zone(&s), Some(0), "top of the low velocity layer");
        s.all_notes_off();
        s.reset();
        s.note_on(60, 64);
        assert_eq!(
            newest_zone(&s),
            Some(1),
            "bottom of the high velocity layer"
        );
    }

    #[test]
    fn zone_round_robin_cycles_and_restarts_after_reset() {
        let zones = vec![
            zone(flat(4_800, 0.5), (60, 60), (0, 127), (1, 1)),
            zone(flat(4_800, 0.25), (60, 60), (0, 127), (1, 2)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Cycle, 0);
        s.note_on(60, 100);
        assert_eq!(newest_zone(&s), Some(0));
        s.all_notes_off();
        s.note_on(60, 100);
        assert_eq!(newest_zone(&s), Some(1));
        s.all_notes_off();
        s.note_on(60, 100);
        assert_eq!(newest_zone(&s), Some(0), "the cycle wraps");
        s.reset();
        s.note_on(60, 100);
        assert_eq!(newest_zone(&s), Some(0), "reset restarts the cycle");
    }

    fn slice_zone(
        frames: Arc<[StereoFrame]>,
        region: (f32, f32),
        one_shot: bool,
    ) -> SamplerZoneSample {
        SamplerZoneSample {
            frames,
            key_low: 36,
            key_high: 36,
            vel_low: 0,
            vel_high: 127,
            root_note: 36,
            gain: 1.0,
            tune_st: 0.0,
            group: 0,
            seq_position: 1,
            region: Some(region),
            one_shot,
        }
    }

    #[test]
    fn slice_playback_starts_and_ends_at_its_source_region() {
        let frames: Arc<[StereoFrame]> = (0..4_800)
            .map(|i| StereoFrame {
                left: i as f32,
                right: i as f32,
            })
            .collect::<Vec<_>>()
            .into();
        let mut s = zoned(
            vec![slice_zone(frames, (0.25, 0.5), false)],
            daw_core::RoundRobinMode::Cycle,
            0,
        );
        s.note_on(36, 127);
        render(&mut s, 100);
        assert!(
            (newest_pos(&s) - 1_300.0).abs() < 1.0e-6,
            "playback starts at 25% of the source"
        );
        // The slice ends at 50% even though the sample continues.
        render(&mut s, 1_200);
        assert_eq!(s.active_voices(), 0);
    }

    #[test]
    fn one_shot_slices_ignore_note_off_and_gate_slices_release() {
        let frames = flat(4_800, 0.5);
        let mut one = zoned(
            vec![slice_zone(frames.clone(), (0.0, 1.0), true)],
            daw_core::RoundRobinMode::Cycle,
            0,
        );
        one.note_on(36, 127);
        render(&mut one, 100);
        one.note_off(36);
        render(&mut one, 100);
        assert!(
            one.voices
                .iter()
                .any(|voice| voice.active && voice.stage != Stage::Release),
            "a one-shot keeps playing after the key is released"
        );
        let mut gate = zoned(
            vec![slice_zone(frames, (0.0, 1.0), false)],
            daw_core::RoundRobinMode::Cycle,
            0,
        );
        gate.note_on(36, 127);
        render(&mut gate, 100);
        gate.note_off(36);
        render(&mut gate, 10);
        assert!(
            gate.voices
                .iter()
                .filter(|voice| voice.active)
                .all(|voice| voice.stage == Stage::Release),
            "a gate slice releases with the key"
        );
    }

    #[test]
    fn seeded_zone_round_robin_renders_identically_after_reset() {
        let zones = vec![
            zone(flat(4_800, 0.5), (60, 60), (0, 127), (1, 1)),
            zone(flat(4_800, 0.25), (60, 60), (0, 127), (1, 2)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Random, 7);
        let pass = |s: &mut SamplerInstrument| {
            let mut audio = Vec::new();
            for _ in 0..8 {
                s.note_on(60, 100);
                let mut l = vec![0.0; 512];
                let mut r = vec![0.0; 512];
                s.render(&mut l, &mut r);
                audio.extend(l);
                s.all_notes_off();
                s.render(&mut [0.0; 64], &mut [0.0; 64]);
            }
            audio
        };
        let first = pass(&mut s);
        s.reset();
        let second = pass(&mut s);
        assert_eq!(first, second, "the same saved performance renders twice");
    }

    /// A deleted middle layer leaves positions {1, 3}. Cycling over the old
    /// 1..=max range stepped into the hole and played silence; every hit must
    /// now start a voice.
    #[test]
    fn sparse_round_robin_positions_never_play_a_silent_hit() {
        let zones = vec![
            zone(flat(4_800, 0.5), (60, 60), (0, 127), (1, 1)),
            zone(flat(4_800, 0.25), (60, 60), (0, 127), (1, 3)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Cycle, 0);
        let mut hits = Vec::new();
        for _ in 0..4 {
            s.all_notes_off();
            render(&mut s, 2_400);
            s.note_on(60, 100);
            assert_eq!(s.active_voices(), 1, "every hit starts a voice");
            hits.push(newest_zone(&s));
        }
        assert_eq!(
            hits,
            vec![Some(0), Some(1), Some(0), Some(1)],
            "the live positions cycle in order, skipping the hole"
        );
    }

    /// Overlapping key ranges in one group: a position whose zone only answers
    /// another key must never be selected for this key.
    #[test]
    fn round_robin_positions_follow_the_key_range_of_each_layer() {
        let zones = vec![
            zone(flat(4_800, 0.5), (60, 60), (0, 127), (1, 1)),
            zone(flat(4_800, 0.25), (62, 62), (0, 127), (1, 2)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Cycle, 0);
        for _ in 0..4 {
            s.all_notes_off();
            render(&mut s, 2_400);
            s.note_on(60, 100);
            assert_eq!(newest_zone(&s), Some(0), "only position 1 answers key 60");
            s.all_notes_off();
            render(&mut s, 2_400);
            s.note_on(62, 100);
            assert_eq!(newest_zone(&s), Some(1), "only position 2 answers key 62");
        }
    }

    /// The velocity boundary narrows a group the same way, and random mode
    /// never lands on a missing position.
    #[test]
    fn seeded_random_round_robin_skips_positions_outside_the_hit() {
        let zones = vec![
            zone(flat(4_800, 0.5), (60, 60), (0, 63), (1, 1)),
            zone(flat(4_800, 0.25), (60, 60), (64, 127), (1, 3)),
            zone(flat(4_800, 0.75), (60, 60), (64, 127), (1, 4)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Random, 11);
        for _ in 0..32 {
            s.all_notes_off();
            render(&mut s, 2_400);
            s.note_on(60, 127);
            let zone = newest_zone(&s);
            assert!(
                matches!(zone, Some(1) | Some(2)),
                "random only picks positions that answer this velocity: {zone:?}"
            );
        }
    }

    /// The engine boundary drops zones that can never match, even if a state
    /// reached it without project validation.
    #[test]
    fn zone_set_drops_ranges_that_can_never_match() {
        let zones = vec![
            zone(flat(4_800, 0.1), (65, 60), (0, 127), (0, 1)),
            zone(flat(4_800, 0.2), (60, 60), (0, 127), (1, 0)),
            zone(flat(4_800, 0.5), (60, 60), (0, 127), (0, 1)),
        ];
        let mut s = zoned(zones, daw_core::RoundRobinMode::Cycle, 0);
        assert_eq!(
            s.zones.as_ref().unwrap().zones.len(),
            1,
            "unmatched ranges and position zero are dropped"
        );
        s.note_on(60, 100);
        assert_eq!(newest_zone(&s), Some(0));
    }
}
