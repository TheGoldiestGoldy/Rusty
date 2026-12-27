// SPDX-License-Identifier: GPL-3.0-or-later
//! Beat effects pack (marathon 06): DELAY, FILTER, SATURATOR, LIMITER and
//! BITCRUSH. Original DSP from textbook building blocks (one-pole filters,
//! a TPT state-variable filter, a windowed-sinc halfband, a sliding-minimum
//! lookahead limiter).
//!
//! Every unit is stereo, allocates only in `new` (on the control thread)
//! and reads its knobs from the effect's live parameter bank through
//! `retarget`, like the EQ/COMP/reverb units in `effects.rs`.

use daw_core::meter::{MeterTimeline, bar_ticks};
use daw_core::time::{PPQ, TempoMap, TempoTimeline};
use daw_core::{
    AutoPanMode, BuiltinEffectKind, DelaySync, EFFECT_PARAM_COUNT, EffectParam as P, FilterMode,
    LfoShape, LfoSync, ModShape, SatCurve, TimeSignature, choice_at,
};

use crate::graph::StereoFrame;
use crate::params::{AutomatedGain, AutomatedLinear, Linear};

type Values = [f32; EFFECT_PARAM_COUNT];

/// Glide time of a knob change (seconds), as in `effects.rs`.
const GLIDE_S: f32 = 0.02;
/// Crossfade between delay read heads when the time changes.
const DELAY_FADE_S: f32 = 0.02;
/// Slowest tempo the delay buffer covers for synced times.
const MIN_SYNC_BPM: f32 = 40.0;
/// LIMITER lookahead (also its reported latency).
pub const LIMITER_LOOKAHEAD_S: f32 = 0.0015;

/// Project tempo the tempo-synced units are built for. A tempo change
/// rebuilds the graph (structural).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RackTempo {
    pub bpm: f32,
    /// Quarter notes per bar (4 in 4/4, 3 in 6/8).
    pub quarters_per_bar: f32,
}

impl Default for RackTempo {
    fn default() -> Self {
        Self {
            bpm: 120.0,
            quarters_per_bar: 4.0,
        }
    }
}

impl RackTempo {
    fn bpm(self) -> f32 {
        if self.bpm.is_finite() {
            self.bpm.clamp(MIN_SYNC_BPM, 999.0)
        } else {
            120.0
        }
    }

    fn quarters_per_bar(self) -> f32 {
        if self.quarters_per_bar.is_finite() {
            self.quarters_per_bar.clamp(1.0, 16.0)
        } else {
            4.0
        }
    }

    /// Frames in `quarters` quarter notes at `rate`.
    fn frames(self, quarters: f32, rate: f32) -> f32 {
        quarters * 60.0 / self.bpm() * rate
    }
}

/// Project tempo and meter timelines prepared off the audio thread.
///
/// Synced LFOs read musical ticks from the same timeline as the transport,
/// so tempo steps, ramps and meter changes stay aligned in live playback,
/// seeking and offline exports. When no timeline is attached the units keep
/// the original opening-[`RackTempo`] clock.
#[derive(Clone, Debug)]
pub struct RackTimeline {
    tempo: TempoTimeline,
    meters: MeterTimeline,
}

impl RackTimeline {
    pub fn new(
        tempo_map: &TempoMap,
        sample_rate: u32,
        time_signature: TimeSignature,
        meter_changes: &[(u32, TimeSignature)],
    ) -> Result<Self, daw_core::TimeError> {
        Ok(Self {
            tempo: TempoTimeline::new(tempo_map, sample_rate)?,
            meters: MeterTimeline::new(time_signature, meter_changes),
        })
    }

    #[inline]
    fn lfo_phase(&self, position: u64, sync: LfoSync) -> Option<f64> {
        let mut tick = self.tempo.position_at_frame(position as f64).0;
        let rounded = tick.round() as i64;
        if self.tempo.frame_at_tick(rounded) == position {
            tick = rounded as f64;
        }
        match sync {
            LfoSync::Free => None,
            LfoSync::L16 | LfoSync::L8 | LfoSync::L4 | LfoSync::L2 => {
                let quarters = sync.quarters(4.0)? as f64;
                Some((tick / PPQ as f64 / quarters).rem_euclid(1.0))
            }
            LfoSync::Bar | LfoSync::Bars2 | LfoSync::Bars4 => {
                let meter_tick = tick.floor() as i64;
                let (bar, bar_start, meter) = self.meters.bar_at_tick(meter_tick);
                let bar_len = bar_ticks(meter).max(1) as f64;
                let bars = match sync {
                    LfoSync::Bar => 1.0,
                    LfoSync::Bars2 => 2.0,
                    LfoSync::Bars4 => 4.0,
                    _ => unreachable!(),
                };
                Some(((bar as f64 + (tick - bar_start as f64) / bar_len) / bars).rem_euclid(1.0))
            }
        }
    }
}

/// Phase of a synced LFO at `position`. Uses the project timeline when one is
/// attached and falls back to the opening [`RackTempo`] otherwise.
#[inline]
fn synced_lfo_phase(
    position: u64,
    sync: LfoSync,
    tempo: RackTempo,
    rate: f32,
    timeline: Option<&RackTimeline>,
) -> Option<f64> {
    let quarters = sync.quarters(tempo.quarters_per_bar())?;
    Some(match timeline {
        Some(timeline) => timeline.lfo_phase(position, sync).unwrap_or(0.0),
        None => {
            let period = f64::from(tempo.frames(quarters, rate)).max(1.0);
            (position as f64 / period).rem_euclid(1.0)
        }
    })
}

fn glide_frames(seconds: f32, rate: f32) -> u32 {
    (seconds * rate).round().max(1.0) as u32
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

fn db_amp(db: f32) -> f32 {
    10_f32.powf(db / 20.0)
}

/// One-pole low-pass coefficient for a cutoff in Hz.
fn one_pole(hz: f32, rate: f32) -> f32 {
    1.0 - (-std::f32::consts::TAU * hz / rate).exp()
}

// ---------------------------------------------------------------- DELAY

// A chorus owns one history for all of its continuously modulated read heads.
#[derive(Debug)]
pub(crate) struct Chorus {
    left: Vec<f32>,
    right: Vec<f32>,
    write: usize,
    phase: f32,
    rate: f32,
    tempo: RackTempo,
    knobs: [AutomatedLinear; 9],
    glide: u32,
}

impl Chorus {
    const SLOTS: [P; 9] = [
        P::LfoHz,
        P::LfoSync,
        P::LfoDepth,
        P::ChorusDelay,
        P::ChorusSpread,
        P::ChorusFeedback,
        P::ChorusVoices,
        P::ChorusEnsemble,
        P::Wet,
    ];

    pub fn new(values: &Values, sample_rate: u32, tempo: RackTempo) -> Self {
        let rate = sample_rate.max(1) as f32;
        // The modulation depth is 40% of the center delay at its maximum.
        let len = ((0.042 * rate).ceil() as usize + 3).next_power_of_two();
        let knobs = Self::SLOTS.map(|slot| {
            let info = daw_core::params::effect_param_info(
                daw_core::BuiltinEffectKind::Chorus,
                slot as u16,
            )
            .expect("every chorus control has effect metadata");
            AutomatedLinear::new(
                finite_or(values[slot.index()], info.default).clamp(info.min, info.max),
            )
        });
        Self {
            left: vec![0.0; len],
            right: vec![0.0; len],
            write: 0,
            phase: 0.0,
            rate,
            tempo,
            knobs,
            glide: glide_frames(GLIDE_S, rate),
        }
    }

    pub fn retarget(&mut self, values: &Values) {
        for (knob, slot) in self.knobs.iter_mut().zip(Self::SLOTS) {
            let info = daw_core::params::effect_param_info(
                daw_core::BuiltinEffectKind::Chorus,
                slot as u16,
            )
            .expect("every chorus control has effect metadata");
            let value = finite_or(values[slot.index()], info.default).clamp(info.min, info.max);
            let frames = if matches!(slot, P::LfoSync) {
                0
            } else {
                self.glide
            };
            knob.set_manual(value, frames);
        }
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        if let Some(index) = Self::SLOTS.iter().position(|slot| *slot as u16 == param) {
            self.knobs[index].automate(value, frames);
        }
    }

    pub fn clear_automation(&mut self) {
        for (knob, slot) in self.knobs.iter_mut().zip(Self::SLOTS) {
            knob.clear(if matches!(slot, P::LfoSync) {
                0
            } else {
                self.glide
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        self.knobs[Self::SLOTS
            .iter()
            .position(|slot| *slot as u16 == param)
            .unwrap()]
        .current()
    }

    #[cfg(test)]
    pub fn process(&mut self, frame: StereoFrame, position: u64) -> StereoFrame {
        self.process_at(frame, position, None)
    }

    pub(crate) fn process_at(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
    ) -> StereoFrame {
        let [
            hz,
            sync,
            depth,
            delay_ms,
            spread,
            feedback,
            voices,
            ensemble,
            mix,
        ] = self.knobs.each_mut().map(AutomatedLinear::next);
        let sync = choice_at(&LfoSync::ALL, sync);
        let phase = lfo_phase(
            &mut self.phase,
            sync,
            hz,
            self.tempo,
            self.rate,
            position,
            timeline,
        );
        let center = delay_ms * (0.001 * self.rate);
        let span = 0.4 * center * depth;
        let angle = std::f32::consts::TAU * phase;
        let mut wet_l = 0.0;
        let mut wet_r = 0.0;
        // Fractional voice counts during a glide crossfade the last tap.
        for voice in 0..4 {
            let weight = (voices - voice as f32).clamp(0.0, 1.0);
            if weight == 0.0 {
                break;
            }
            let angle = angle + voice as f32 * std::f32::consts::FRAC_PI_2;
            let lfo = |angle: f32| {
                angle.sin() * (1.0 - 0.2 * ensemble)
                    + (2.0 * angle + voice as f32).sin() * (0.2 * ensemble)
            };
            let delay_l = (center + span * lfo(angle)).max(1.0);
            let delay_r =
                (center + span * lfo(angle + spread * std::f32::consts::FRAC_PI_2)).max(1.0);
            let left = self.read(&self.left, delay_l);
            let right = self.read(&self.right, delay_r);
            wet_l += left * weight;
            wet_r += right * weight;
        }
        wet_l /= voices;
        wet_r /= voices;
        let store = |sample: f32| {
            if sample.is_finite() && sample.abs() >= 1e-20 {
                sample
            } else {
                0.0
            }
        };
        self.left[self.write] = store(frame.left + wet_l * feedback);
        self.right[self.write] = store(frame.right + wet_r * feedback);
        self.write = (self.write + 1) & (self.left.len() - 1);
        if mix == 0.0 {
            return frame;
        }
        StereoFrame {
            left: frame.left * (1.0 - mix) + wet_l * mix,
            right: frame.right * (1.0 - mix) + wet_r * mix,
        }
    }

    #[inline]
    fn read(&self, samples: &[f32], frames: f32) -> f32 {
        // This is DELAY's linear interpolation, with masking for the
        // pre-sized power-of-two chorus history.
        let mask = samples.len() - 1;
        let whole = frames as usize;
        let fraction = frames - whole as f32;
        let a = self.write.wrapping_sub(whole) & mask;
        let b = a.wrapping_sub(1) & mask;
        samples[a] + (samples[b] - samples[a]) * fraction
    }

    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
    }

    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.left.len() != other.left.len() || self.rate != other.rate {
            return false;
        }
        self.left.copy_from_slice(&other.left);
        self.right.copy_from_slice(&other.right);
        self.write = other.write;
        self.phase = other.phase;
        true
    }
}

// ------------------------------------------------- FLANGER, PHASER, AUTO PAN

/// A modulation device's knob value from the bank, clamped to its metadata.
fn metadata_value(kind: BuiltinEffectKind, slot: P, values: &Values) -> f32 {
    let info = daw_core::params::effect_param_info(kind, slot as u16)
        .expect("every modulation control has effect metadata");
    finite_or(values[slot.index()], info.default).clamp(info.min, info.max)
}

fn metadata_knobs<const N: usize>(
    kind: BuiltinEffectKind,
    slots: [P; N],
    values: &Values,
) -> [AutomatedLinear; N] {
    slots.map(|slot| AutomatedLinear::new(metadata_value(kind, slot, values)))
}

/// Discrete controls switch at once; continuous ones glide.
fn is_discrete(slot: P) -> bool {
    matches!(slot, P::LfoSync | P::ModShape | P::AutoPanMode)
}

fn retarget_knobs(
    kind: BuiltinEffectKind,
    knobs: &mut [AutomatedLinear],
    slots: &[P],
    values: &Values,
    glide: u32,
) {
    for (knob, slot) in knobs.iter_mut().zip(slots) {
        let frames = if is_discrete(*slot) { 0 } else { glide };
        knob.set_manual(metadata_value(kind, *slot, values), frames);
    }
}

fn automate_knob(knobs: &mut [AutomatedLinear], slots: &[P], param: u16, value: f32, frames: u32) {
    if let Some(index) = slots.iter().position(|slot| *slot as u16 == param) {
        knobs[index].automate(value, frames);
    }
}

fn clear_knobs(knobs: &mut [AutomatedLinear], slots: &[P], glide: u32) {
    for (knob, slot) in knobs.iter_mut().zip(slots) {
        knob.clear(if is_discrete(*slot) { 0 } else { glide });
    }
}

/// LFO phase (0..1) of this frame. Synced rates follow the song position so
/// block size, seeking and export cannot move the cycle; free rates advance
/// one sample per frame. Rate is converted to a per-frame step here, using
/// the prepared sample rate.
fn lfo_phase(
    free_phase: &mut f32,
    sync: LfoSync,
    hz: f32,
    tempo: RackTempo,
    rate: f32,
    position: u64,
    timeline: Option<&RackTimeline>,
) -> f32 {
    let phase = match synced_lfo_phase(position, sync, tempo, rate, timeline) {
        Some(phase) => phase as f32,
        None => *free_phase,
    };
    *free_phase = (phase + hz / rate).fract();
    phase
}

fn store_sample(sample: f32) -> f32 {
    if sample.is_finite() && sample.abs() >= 1e-20 {
        sample
    } else {
        0.0
    }
}

/// Through-zero reference delay of the dry path (ms). The wet sweep is
/// centred on it, so the reported latency is exactly this many frames.
pub const FLANGER_REFERENCE_MS: f32 = 5.05;

/// Whole frames the through-zero dry reference is delayed by at `rate`.
pub fn flanger_reference_frames(rate: u32) -> usize {
    (FLANGER_REFERENCE_MS * 0.001 * rate.max(1) as f32).round() as usize
}

/// Swept short delay with bipolar feedback. Normal mode sweeps the wet
/// delay between `delay·(1−depth)` and `delay` against the undelayed dry
/// signal. Through-zero mode delays the dry path by
/// [`FLANGER_REFERENCE_MS`] and sweeps the wet delay `±delay/2·depth`
/// around it, so the two cross; that reference is the reported latency.
#[derive(Debug)]
pub(crate) struct Flanger {
    left: Vec<f32>,
    right: Vec<f32>,
    dry_left: Vec<f32>,
    dry_right: Vec<f32>,
    write: usize,
    phase: f32,
    rate: f32,
    tempo: RackTempo,
    through_zero: bool,
    reference: usize,
    knobs: [AutomatedLinear; 6],
    glide: u32,
}

impl Flanger {
    const KIND: BuiltinEffectKind = BuiltinEffectKind::Flanger;
    const SLOTS: [P; 6] = [
        P::LfoHz,
        P::LfoSync,
        P::LfoDepth,
        P::FlangerDelay,
        P::FlangerFeedback,
        P::Wet,
    ];

    pub fn new(values: &Values, sample_rate: u32, tempo: RackTempo) -> Self {
        let rate = sample_rate.max(1) as f32;
        let reference = flanger_reference_frames(sample_rate);
        // Longest read: reference + 5 ms in through-zero mode, 10 ms otherwise.
        let len = ((0.0102 * rate).ceil() as usize + reference.max(1) + 4).next_power_of_two();
        Self {
            left: vec![0.0; len],
            right: vec![0.0; len],
            dry_left: vec![0.0; len],
            dry_right: vec![0.0; len],
            write: 0,
            phase: 0.0,
            rate,
            tempo,
            through_zero: finite_or(values[P::FlangerThroughZero.index()], 0.0) >= 0.5,
            reference,
            knobs: metadata_knobs(Self::KIND, Self::SLOTS, values),
            glide: glide_frames(GLIDE_S, rate),
        }
    }

    /// Frames of delay on the dry path (and so on the whole unit).
    pub fn latency(&self) -> usize {
        if self.through_zero { self.reference } else { 0 }
    }

    pub fn retarget(&mut self, values: &Values) {
        retarget_knobs(
            Self::KIND,
            &mut self.knobs,
            &Self::SLOTS,
            values,
            self.glide,
        );
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        automate_knob(&mut self.knobs, &Self::SLOTS, param, value, frames);
    }

    pub fn clear_automation(&mut self) {
        clear_knobs(&mut self.knobs, &Self::SLOTS, self.glide);
    }

    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        self.knobs[Self::SLOTS
            .iter()
            .position(|slot| *slot as u16 == param)
            .unwrap()]
        .current()
    }

    #[cfg(test)]
    pub fn process(&mut self, frame: StereoFrame, position: u64) -> StereoFrame {
        self.process_at(frame, position, None)
    }

    pub(crate) fn process_at(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
    ) -> StereoFrame {
        let [hz, sync, depth, delay_ms, feedback, mix] =
            self.knobs.each_mut().map(AutomatedLinear::next);
        let sync = choice_at(&LfoSync::ALL, sync);
        let phase = lfo_phase(
            &mut self.phase,
            sync,
            hz,
            self.tempo,
            self.rate,
            position,
            timeline,
        );
        let lfo = (std::f32::consts::TAU * phase).sin();
        let delay = delay_ms * (0.001 * self.rate);
        let longest = (self.left.len() - 2) as f32;
        let frames = if self.through_zero {
            self.reference as f32 + 0.5 * delay * depth * lfo
        } else {
            delay * (1.0 - depth * 0.5 * (1.0 + lfo))
        }
        .clamp(1.0, longest);
        let wet_l = read_masked(&self.left, self.write, frames);
        let wet_r = read_masked(&self.right, self.write, frames);
        let (dry_l, dry_r) = if self.through_zero {
            let at = self.write.wrapping_sub(self.reference) & (self.left.len() - 1);
            (self.dry_left[at], self.dry_right[at])
        } else {
            (frame.left, frame.right)
        };
        self.left[self.write] = store_sample(frame.left + wet_l * feedback);
        self.right[self.write] = store_sample(frame.right + wet_r * feedback);
        self.dry_left[self.write] = frame.left;
        self.dry_right[self.write] = frame.right;
        self.write = (self.write + 1) & (self.left.len() - 1);
        if mix == 0.0 {
            return StereoFrame {
                left: dry_l,
                right: dry_r,
            };
        }
        StereoFrame {
            left: dry_l * (1.0 - mix) + wet_l * mix,
            right: dry_r * (1.0 - mix) + wet_r * mix,
        }
    }

    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.dry_left.fill(0.0);
        self.dry_right.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
    }

    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.left.len() != other.left.len() || self.rate != other.rate {
            return false;
        }
        // Both modes write the wet ring and the dry reference ring on every
        // frame, so a live card, preset or A/B swap between normal and
        // through-zero can carry the complete signal history across the
        // graph crossfade instead of starting with an empty reference delay.
        self.left.copy_from_slice(&other.left);
        self.right.copy_from_slice(&other.right);
        self.dry_left.copy_from_slice(&other.dry_left);
        self.dry_right.copy_from_slice(&other.dry_right);
        self.write = other.write;
        self.phase = other.phase;
        true
    }
}

/// Linear-interpolated read `frames` behind `write` in a power-of-two ring
/// (the masked fractional delay qualified for the chorus and flanger).
#[inline]
fn read_masked(samples: &[f32], write: usize, frames: f32) -> f32 {
    let mask = samples.len() - 1;
    let whole = frames as usize;
    let fraction = frames - whole as f32;
    let a = write.wrapping_sub(whole) & mask;
    let b = a.wrapping_sub(1) & mask;
    samples[a] + (samples[b] - samples[a]) * fraction
}

/// Most phaser stages; every stage always runs so stage changes stay smooth.
pub const PHASER_MAX_STAGES: usize = 12;

/// First-order all-pass coefficient whose phase passes −90° at `hz`.
#[inline]
fn allpass_coefficient(hz: f32, rate: f32) -> f32 {
    let t = (std::f32::consts::PI * hz / rate).tan();
    (t - 1.0) / (t + 1.0)
}

/// Swept chain of first-order all-pass stages with feedback around the
/// chain. Equal-mix output has `stages / 2` notches.
#[derive(Debug)]
pub(crate) struct Phaser {
    /// All-pass state per stage, per channel.
    state: [[f32; PHASER_MAX_STAGES]; 2],
    /// Last chain output, fed back into its input.
    last: [f32; 2],
    phase: f32,
    rate: f32,
    nyquist_guard: f32,
    tempo: RackTempo,
    knobs: [AutomatedLinear; 8],
    glide: u32,
}

impl Phaser {
    const KIND: BuiltinEffectKind = BuiltinEffectKind::Phaser;
    const SLOTS: [P; 8] = [
        P::LfoHz,
        P::LfoSync,
        P::LfoDepth,
        P::PhaserCentre,
        P::PhaserFeedback,
        P::PhaserStages,
        P::PhaserStereo,
        P::Wet,
    ];
    /// Sweep span at full depth, in octaves either side of the centre.
    const OCTAVES: f32 = 3.0;

    pub fn new(values: &Values, sample_rate: u32, tempo: RackTempo) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            state: [[0.0; PHASER_MAX_STAGES]; 2],
            last: [0.0; 2],
            phase: 0.0,
            rate,
            nyquist_guard: 0.45 * rate,
            tempo,
            knobs: metadata_knobs(Self::KIND, Self::SLOTS, values),
            glide: glide_frames(GLIDE_S, rate),
        }
    }

    pub fn retarget(&mut self, values: &Values) {
        retarget_knobs(
            Self::KIND,
            &mut self.knobs,
            &Self::SLOTS,
            values,
            self.glide,
        );
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        automate_knob(&mut self.knobs, &Self::SLOTS, param, value, frames);
    }

    pub fn clear_automation(&mut self) {
        clear_knobs(&mut self.knobs, &Self::SLOTS, self.glide);
    }

    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        self.knobs[Self::SLOTS
            .iter()
            .position(|slot| *slot as u16 == param)
            .unwrap()]
        .current()
    }

    #[cfg(test)]
    pub fn process(&mut self, frame: StereoFrame, position: u64) -> StereoFrame {
        self.process_at(frame, position, None)
    }

    pub(crate) fn process_at(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
    ) -> StereoFrame {
        let [hz, sync, depth, centre, feedback, stages, stereo, mix] =
            self.knobs.each_mut().map(AutomatedLinear::next);
        let sync = choice_at(&LfoSync::ALL, sync);
        let phase = lfo_phase(
            &mut self.phase,
            sync,
            hz,
            self.tempo,
            self.rate,
            position,
            timeline,
        );
        let stages = stages.clamp(2.0, PHASER_MAX_STAGES as f32);
        let whole = stages as usize;
        let fraction = stages - whole as f32;
        let input = [frame.left, frame.right];
        let mut out = [0.0; 2];
        for channel in 0..2 {
            let offset = if channel == 1 { stereo / 360.0 } else { 0.0 };
            let lfo = (std::f32::consts::TAU * (phase + offset)).sin();
            let hz =
                (centre * (Self::OCTAVES * depth * lfo).exp2()).clamp(20.0, self.nyquist_guard);
            let a = allpass_coefficient(hz, self.rate);
            let mut x = input[channel] + feedback * self.last[channel];
            let mut at_whole = 0.0;
            let mut after = 0.0;
            for (stage, state) in self.state[channel].iter_mut().enumerate() {
                let y = a * x + *state;
                *state = store_sample(x - a * y);
                x = y;
                if stage + 1 == whole {
                    at_whole = y;
                } else if stage == whole {
                    after = y;
                }
            }
            // Fractional stage counts during a glide crossfade one stage.
            let tapped = if whole >= PHASER_MAX_STAGES {
                at_whole
            } else {
                at_whole + (after - at_whole) * fraction
            };
            self.last[channel] = store_sample(tapped);
            out[channel] = tapped;
        }
        if mix == 0.0 {
            return frame;
        }
        StereoFrame {
            left: frame.left * (1.0 - mix) + out[0] * mix,
            right: frame.right * (1.0 - mix) + out[1] * mix,
        }
    }

    pub fn reset(&mut self) {
        self.state = [[0.0; PHASER_MAX_STAGES]; 2];
        self.last = [0.0; 2];
        self.phase = 0.0;
    }

    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.rate != other.rate {
            return false;
        }
        self.state = other.state;
        self.last = other.last;
        self.phase = other.phase;
        true
    }
}

/// One cycle of `shape` at `phase` (0..1), in −1..=1. Every shape starts at
/// zero and rises, so the phase control means the same for all of them.
fn mod_shape(shape: ModShape, phase: f32) -> f32 {
    let p = phase.rem_euclid(1.0);
    match shape {
        ModShape::Sine => (std::f32::consts::TAU * p).sin(),
        ModShape::Triangle => {
            if p < 0.25 {
                4.0 * p
            } else if p < 0.75 {
                2.0 - 4.0 * p
            } else {
                4.0 * p - 4.0
            }
        }
        ModShape::Square => {
            if p < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        ModShape::Saw => 2.0 * (p + 0.5).fract() - 1.0,
    }
}

/// AUTO PAN / TREMOLO edge smoothing, so square and saw steps do not click.
const AUTO_PAN_SMOOTH_S: f32 = 0.002;

/// Level (tremolo) or balance (pan) modulation by sine, triangle, square or
/// saw. Depth 0 passes the input through unchanged. Pan uses a balance law:
/// the centre is unity and one side only ever turns down.
#[derive(Debug)]
pub(crate) struct AutoPan {
    gains: [f32; 2],
    smooth: f32,
    phase: f32,
    rate: f32,
    tempo: RackTempo,
    knobs: [AutomatedLinear; 6],
    glide: u32,
}

impl AutoPan {
    const KIND: BuiltinEffectKind = BuiltinEffectKind::AutoPan;
    const SLOTS: [P; 6] = [
        P::LfoHz,
        P::LfoSync,
        P::LfoDepth,
        P::ModShape,
        P::ModPhase,
        P::AutoPanMode,
    ];

    pub fn new(values: &Values, sample_rate: u32, tempo: RackTempo) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            gains: [1.0; 2],
            smooth: 1.0 - (-1.0 / (AUTO_PAN_SMOOTH_S * rate)).exp(),
            phase: 0.0,
            rate,
            tempo,
            knobs: metadata_knobs(Self::KIND, Self::SLOTS, values),
            glide: glide_frames(GLIDE_S, rate),
        }
    }

    pub fn retarget(&mut self, values: &Values) {
        retarget_knobs(
            Self::KIND,
            &mut self.knobs,
            &Self::SLOTS,
            values,
            self.glide,
        );
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        automate_knob(&mut self.knobs, &Self::SLOTS, param, value, frames);
    }

    pub fn clear_automation(&mut self) {
        clear_knobs(&mut self.knobs, &Self::SLOTS, self.glide);
    }

    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        self.knobs[Self::SLOTS
            .iter()
            .position(|slot| *slot as u16 == param)
            .unwrap()]
        .current()
    }

    /// Target gains for one LFO value.
    fn targets(mode: AutoPanMode, depth: f32, lfo: f32) -> [f32; 2] {
        match mode {
            AutoPanMode::Tremolo => {
                let gain = 1.0 - depth * 0.5 * (1.0 - lfo);
                [gain, gain]
            }
            AutoPanMode::Pan => {
                let pan = depth * lfo;
                [(1.0 - pan).min(1.0), (1.0 + pan).min(1.0)]
            }
        }
    }

    #[cfg(test)]
    pub fn process(&mut self, frame: StereoFrame, position: u64) -> StereoFrame {
        self.process_at(frame, position, None)
    }

    pub(crate) fn process_at(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
    ) -> StereoFrame {
        let [hz, sync, depth, shape, phase_deg, mode] =
            self.knobs.each_mut().map(AutomatedLinear::next);
        let sync = choice_at(&LfoSync::ALL, sync);
        let phase = lfo_phase(
            &mut self.phase,
            sync,
            hz,
            self.tempo,
            self.rate,
            position,
            timeline,
        );
        let lfo = mod_shape(choice_at(&ModShape::ALL, shape), phase + phase_deg / 360.0);
        let targets = Self::targets(choice_at(&AutoPanMode::ALL, mode), depth, lfo);
        for (gain, target) in self.gains.iter_mut().zip(targets) {
            let step = (target - *gain) * self.smooth;
            *gain = if step.abs() < 1e-7 {
                target
            } else {
                *gain + step
            };
        }
        StereoFrame {
            left: frame.left * self.gains[0],
            right: frame.right * self.gains[1],
        }
    }

    pub fn reset(&mut self) {
        self.gains = [1.0; 2];
        self.phase = 0.0;
    }

    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.rate != other.rate {
            return false;
        }
        self.gains = other.gains;
        self.phase = other.phase;
        true
    }
}

/// Stereo delay with tempo-synced or free time, filtered feedback and
/// ping-pong. Time changes crossfade two read heads over 20 ms.
#[derive(Debug)]
pub(crate) struct Delay {
    left: Vec<f32>,
    right: Vec<f32>,
    write: usize,
    rate: f32,
    tempo: RackTempo,
    /// Delay (frames) of the head being faded out, and of the one faded in.
    current: f32,
    next: f32,
    /// A time that arrived during a fade; it starts when the fade ends.
    pending: Option<f32>,
    fade: f32,
    fade_step: f32,
    fading: bool,
    feedback: AutomatedLinear,
    wet: AutomatedLinear,
    ping_pong: AutomatedLinear,
    delay_ms: AutomatedLinear,
    sync: AutomatedLinear,
    hp_log: AutomatedLinear,
    lp_log: AutomatedLinear,
    hp_last: f32,
    lp_last: f32,
    hp: f32,
    lp: f32,
    /// One-pole states: [hp low-pass L, R, lp L, R].
    state: [f32; 4],
    glide: u32,
}

impl Delay {
    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        match usize::from(param) {
            i if i == P::Feedback.index() => self.feedback.current(),
            i if i == P::Wet.index() => self.wet.current(),
            i if i == P::PingPong.index() => self.ping_pong.current().round(),
            i if i == P::DelayMs.index() => self.delay_ms.current(),
            i if i == P::DelaySync.index() => self.sync.current().round(),
            i if i == P::DelayHp.index() => self.hp_log.current().exp2(),
            i if i == P::DelayLp.index() => self.lp_log.current().exp2(),
            _ => panic!("missing test probe for {param}"),
        }
    }

    pub fn new(values: &Values, rate: u32, tempo: RackTempo) -> Self {
        let rate = rate.max(1) as f32;
        let longest_sync = RackTempo {
            bpm: MIN_SYNC_BPM,
            ..tempo
        }
        .frames(tempo.quarters_per_bar(), rate);
        let len = (2.0 * rate).max(longest_sync).ceil() as usize + 4;
        let mut delay = Self {
            left: vec![0.0; len],
            right: vec![0.0; len],
            write: 0,
            rate,
            tempo,
            current: 1.0,
            next: 1.0,
            pending: None,
            fade: 0.0,
            fade_step: 1.0 / (DELAY_FADE_S * rate).max(1.0),
            fading: false,
            feedback: AutomatedLinear::new(0.0),
            wet: AutomatedLinear::new(0.0),
            ping_pong: AutomatedLinear::new(0.0),
            delay_ms: AutomatedLinear::new(375.0),
            sync: AutomatedLinear::new(0.0),
            hp_log: AutomatedLinear::new(20.0_f32.log2()),
            lp_log: AutomatedLinear::new(20_000.0_f32.log2()),
            hp_last: f32::NAN,
            lp_last: f32::NAN,
            hp: 0.0,
            lp: 1.0,
            state: [0.0; 4],
            glide: glide_frames(GLIDE_S, rate),
        };
        delay.apply(values, 0);
        delay.current = delay.target_frames(values);
        delay.next = delay.current;
        delay
    }

    /// Delay time in frames the knobs ask for.
    fn target_frames(&self, values: &Values) -> f32 {
        self.frames_for(values[P::DelaySync.index()], values[P::DelayMs.index()])
    }

    fn frames_for(&self, sync: f32, ms: f32) -> f32 {
        let sync = choice_at(&DelaySync::ALL, sync);
        let frames = match sync.quarters(self.tempo.quarters_per_bar()) {
            Some(quarters) => self.tempo.frames(quarters, self.rate),
            None => finite_or(ms, 375.0).clamp(1.0, 2000.0) * 0.001 * self.rate,
        };
        frames.clamp(1.0, (self.left.len() - 2) as f32)
    }

    fn apply(&mut self, values: &Values, glide: u32) {
        self.feedback.set_manual(
            finite_or(values[P::Feedback.index()], 0.35).clamp(0.0, 0.95),
            glide,
        );
        self.wet.set_manual(
            finite_or(values[P::Wet.index()], 0.25).clamp(0.0, 1.0),
            glide,
        );
        self.ping_pong
            .set_manual(values[P::PingPong.index()].clamp(0.0, 1.0), 0);
        self.delay_ms.set_manual(
            finite_or(values[P::DelayMs.index()], 375.0).clamp(1.0, 2000.0),
            0,
        );
        self.sync
            .set_manual(values[P::DelaySync.index()].clamp(0.0, 10.0), 0);
        self.hp_log.set_manual(
            finite_or(values[P::DelayHp.index()], 20.0)
                .clamp(20.0, 2000.0)
                .log2(),
            0,
        );
        self.lp_log.set_manual(
            finite_or(values[P::DelayLp.index()], 20_000.0)
                .clamp(500.0, 20_000.0)
                .log2(),
            0,
        );
        self.update_filters(self.hp_log.current(), self.lp_log.current());
    }

    fn update_filters(&mut self, hp: f32, lp: f32) {
        let nyquist = self.rate * 0.45;
        if hp != self.hp_last {
            self.hp_last = hp;
            self.hp = one_pole(hp.exp2().min(nyquist), self.rate);
        }
        if lp != self.lp_last {
            self.lp_last = lp;
            let hz = lp.exp2();
            self.lp = if hz >= nyquist {
                1.0
            } else {
                one_pole(hz, self.rate)
            };
        }
    }

    fn request_time(&mut self, target: f32) {
        if self.fading {
            self.pending = (target != self.next).then_some(target);
        } else if target != self.current {
            self.start_fade(target);
        }
    }

    pub fn retarget(&mut self, values: &Values) {
        self.apply(values, self.glide);
        let target = self.frames_for(self.sync.current(), self.delay_ms.current());
        self.request_time(target);
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        match usize::from(param) {
            i if i == P::Feedback.index() => self.feedback.automate(value, frames),
            i if i == P::Wet.index() => self.wet.automate(value, frames),
            i if i == P::PingPong.index() => self.ping_pong.automate(value, frames),
            i if i == P::DelayMs.index() => self.delay_ms.automate(value, frames),
            i if i == P::DelaySync.index() => self.sync.automate(value, frames),
            i if i == P::DelayHp.index() => self.hp_log.automate(value.log2(), frames),
            i if i == P::DelayLp.index() => self.lp_log.automate(value.log2(), frames),
            _ => {}
        }
    }

    pub fn clear_automation(&mut self) {
        self.feedback.clear(self.glide);
        self.wet.clear(self.glide);
        self.ping_pong.clear(0);
        self.delay_ms.clear(self.glide);
        self.sync.clear(0);
        self.hp_log.clear(self.glide);
        self.lp_log.clear(self.glide);
        let target = self.frames_for(self.sync.current(), self.delay_ms.current());
        self.request_time(target);
    }

    fn start_fade(&mut self, target: f32) {
        self.next = target;
        self.fade = 0.0;
        self.fading = true;
    }

    #[inline]
    fn read(&self, frames: f32) -> (f32, f32) {
        let len = self.left.len();
        let whole = frames.floor();
        let fraction = frames - whole;
        let a = (self.write + len - whole as usize) % len;
        let b = (a + len - 1) % len;
        (
            self.left[a] + (self.left[b] - self.left[a]) * fraction,
            self.right[a] + (self.right[b] - self.right[a]) * fraction,
        )
    }

    #[inline]
    pub fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        if self.delay_ms.is_automated()
            || self.sync.is_automated()
            || self.delay_ms.moving()
            || self.sync.moving()
        {
            let sync = self.sync.next();
            let ms = self.delay_ms.next();
            self.request_time(self.frames_for(sync, ms));
        }
        let hp = self.hp_log.next();
        let lp = self.lp_log.next();
        self.update_filters(hp, lp);
        let ping_pong = self.ping_pong.next() >= 0.5;
        let (mut echo_l, mut echo_r) = self.read(self.current);
        if self.fading {
            let (next_l, next_r) = self.read(self.next);
            self.fade = (self.fade + self.fade_step).min(1.0);
            echo_l += (next_l - echo_l) * self.fade;
            echo_r += (next_r - echo_r) * self.fade;
            if self.fade >= 1.0 {
                self.current = self.next;
                self.fading = false;
                if let Some(target) = self.pending.take()
                    && target != self.current
                {
                    self.start_fade(target);
                }
            }
        }
        // Feedback path: one-pole high-pass then low-pass, per channel.
        let mut filter = |x: f32, channel: usize| {
            self.state[channel] += self.hp * (x - self.state[channel]);
            let high = x - self.state[channel];
            self.state[2 + channel] += self.lp * (high - self.state[2 + channel]);
            self.state[2 + channel]
        };
        let fb_l = filter(echo_l, 0);
        let fb_r = filter(echo_r, 1);
        for value in &mut self.state {
            if !value.is_finite() || value.abs() < 1e-20 {
                *value = 0.0;
            }
        }
        let feedback = self.feedback.next();
        let (write_l, write_r) = if ping_pong {
            (
                (frame.left + frame.right) * 0.5 + fb_r * feedback,
                fb_l * feedback,
            )
        } else {
            (frame.left + fb_l * feedback, frame.right + fb_r * feedback)
        };
        self.left[self.write] = if write_l.is_finite() { write_l } else { 0.0 };
        self.right[self.write] = if write_r.is_finite() { write_r } else { 0.0 };
        self.write = (self.write + 1) % self.left.len();
        let wet = self.wet.next();
        StereoFrame {
            left: frame.left * (1.0 - wet) + echo_l * wet,
            right: frame.right * (1.0 - wet) + echo_r * wet,
        }
    }

    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.state = [0.0; 4];
    }

    /// Continue `other` exactly; refuses a buffer of another size.
    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.left.len() != other.left.len() {
            return false;
        }
        self.left.copy_from_slice(&other.left);
        self.right.copy_from_slice(&other.right);
        self.write = other.write;
        self.current = other.current;
        self.next = other.next;
        self.pending = other.pending;
        self.fade = other.fade;
        self.fading = other.fading;
        self.feedback.copy_manual_from(&other.feedback);
        self.wet.copy_manual_from(&other.wet);
        self.delay_ms.copy_manual_from(&other.delay_ms);
        self.sync.copy_manual_from(&other.sync);
        self.ping_pong.copy_manual_from(&other.ping_pong);
        self.hp_log.copy_manual_from(&other.hp_log);
        self.lp_log.copy_manual_from(&other.lp_log);
        self.hp_last = f32::NAN;
        self.lp_last = f32::NAN;
        self.state = other.state;
        true
    }

    #[cfg(test)]
    pub fn delay_frames(&self) -> f32 {
        if self.fading { self.next } else { self.current }
    }
}

// ---------------------------------------------------------------- FILTER

/// Butterworth Q of a single 12 dB stage and of the two 24 dB stages.
const Q_12: f32 = std::f32::consts::FRAC_1_SQRT_2;
const Q_24_A: f32 = 0.541_196_1;
const Q_24_B: f32 = 1.306_563;
/// RESONANCE 100% divides the damping by this much (Q x 20).
const RESONANCE_SPAN: f32 = 0.95;
/// Cutoff smoothing time constant.
const CUTOFF_SMOOTH_S: f32 = 0.005;

/// Topology-preserving-transform state-variable filter stage (Zavalishin,
/// Simper). Unconditionally stable for any positive damping.
#[derive(Clone, Copy, Debug, Default)]
struct SvfStage {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl SvfStage {
    #[inline]
    fn run(&mut self, x: f32, channel: usize, g: f32, k: f32, mode: FilterMode) -> f32 {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let ic1 = self.ic1[channel];
        let ic2 = self.ic2[channel];
        let v3 = x - ic2;
        let v1 = a1 * ic1 + a2 * v3;
        let v2 = ic2 + a2 * ic1 + a3 * v3;
        let mut s1 = 2.0 * v1 - ic1;
        let mut s2 = 2.0 * v2 - ic2;
        if !s1.is_finite() || !s2.is_finite() {
            s1 = 0.0;
            s2 = 0.0;
        }
        self.ic1[channel] = if s1.abs() < 1e-20 { 0.0 } else { s1 };
        self.ic2[channel] = if s2.abs() < 1e-20 { 0.0 } else { s2 };
        match mode {
            FilterMode::LowPass => v2,
            FilterMode::HighPass => x - k * v1 - v2,
            FilterMode::BandPass => k * v1,
            FilterMode::Notch => x - k * v1,
        }
    }
}

/// Magnitude (linear) of the filter at `hz` without LFO or drive, for tests
/// and the UI: the bilinear-transformed analog prototype.
pub fn filter_response(
    mode: FilterMode,
    slope_24: bool,
    cutoff_hz: f32,
    resonance: f32,
    hz: f32,
    rate: u32,
) -> f32 {
    let rate = rate.max(1) as f32;
    let g = (std::f32::consts::PI * cutoff_hz.clamp(20.0, rate * 0.45) / rate).tan();
    // Digital frequency mapped onto the prewarped analog axis.
    let w = (std::f32::consts::PI * hz / rate).tan() / g;
    let stage = |k: f32| {
        let (re, im) = (1.0 - w * w, k * w);
        let den = (re * re + im * im).sqrt().max(1e-12);
        let num = match mode {
            FilterMode::LowPass => 1.0,
            FilterMode::HighPass => w * w,
            FilterMode::BandPass => k * w,
            FilterMode::Notch => (1.0 - w * w).abs(),
        };
        num / den
    };
    let (ka, kb) = dampings(slope_24, resonance);
    if slope_24 {
        stage(ka) * stage(kb)
    } else {
        stage(kb)
    }
}

/// Damping of the fixed first stage (24 dB only) and the resonant stage.
fn dampings(slope_24: bool, resonance: f32) -> (f32, f32) {
    let squeeze = 1.0 - RESONANCE_SPAN * resonance.clamp(0.0, 1.0);
    if slope_24 {
        (1.0 / Q_24_A, squeeze / Q_24_B)
    } else {
        (1.0 / Q_12, squeeze / Q_12)
    }
}

#[derive(Debug)]
pub(crate) struct Filter {
    rate: f32,
    tempo: RackTempo,
    mode: FilterMode,
    slope_24: bool,
    stages: [SvfStage; 2],
    /// log2 of the cutoff, smoothed per sample toward `log_target`.
    log_cutoff: f32,
    log_target: f32,
    /// Graph-local overlay; the base target keeps following the UI bank.
    cutoff_automation: Option<Linear>,
    smooth: f32,
    resonance: crate::params::AutomatedLinear,
    drive_db: AutomatedLinear,
    mode_param: AutomatedLinear,
    slope_param: AutomatedLinear,
    lfo_sync: LfoSync,
    lfo_sync_param: AutomatedLinear,
    lfo_hz_log: AutomatedLinear,
    lfo_depth: AutomatedLinear,
    lfo_shape: LfoShape,
    lfo_shape_param: AutomatedLinear,
    /// Free-running LFO phase, 0..1.
    phase: f64,
    glide: u32,
}

impl Filter {
    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        match usize::from(param) {
            i if i == P::Cutoff.index() => self
                .cutoff_automation
                .as_ref()
                .map_or(self.log_target, |r| r.value)
                .exp2(),
            i if i == P::Resonance.index() => self.resonance.current(),
            i if i == P::FilterDrive.index() => self.drive_db.current(),
            i if i == P::LfoHz.index() => self.lfo_hz_log.current().exp2(),
            i if i == P::LfoDepth.index() => self.lfo_depth.current(),
            i if i == P::FilterMode.index() => self.mode_param.current().round(),
            i if i == P::Slope24.index() => self.slope_param.current().round(),
            i if i == P::LfoSync.index() => self.lfo_sync_param.current().round(),
            i if i == P::LfoShape.index() => self.lfo_shape_param.current().round(),
            _ => panic!("missing test probe for {param}"),
        }
    }

    pub fn new(values: &Values, rate: u32, tempo: RackTempo) -> Self {
        let rate = rate.max(1) as f32;
        let mut filter = Self {
            rate,
            tempo,
            mode: FilterMode::LowPass,
            slope_24: true,
            stages: [SvfStage::default(); 2],
            log_cutoff: 0.0,
            log_target: 0.0,
            cutoff_automation: None,
            smooth: 1.0 - (-1.0 / (CUTOFF_SMOOTH_S * rate)).exp(),
            resonance: crate::params::AutomatedLinear::new(0.0),
            drive_db: AutomatedLinear::new(0.0),
            mode_param: AutomatedLinear::new(0.0),
            slope_param: AutomatedLinear::new(1.0),
            lfo_sync: LfoSync::Bar,
            lfo_sync_param: AutomatedLinear::new(0.0),
            lfo_hz_log: AutomatedLinear::new(0.0),
            lfo_depth: AutomatedLinear::new(0.0),
            lfo_shape: LfoShape::Sine,
            lfo_shape_param: AutomatedLinear::new(0.0),
            phase: 0.0,
            glide: glide_frames(GLIDE_S, rate),
        };
        filter.apply(values, 0);
        filter.log_cutoff = filter.log_target;
        filter
    }

    fn apply(&mut self, values: &Values, glide: u32) {
        self.mode_param.set_manual(values[P::FilterMode.index()], 0);
        self.slope_param.set_manual(values[P::Slope24.index()], 0);
        self.log_target = finite_or(values[P::Cutoff.index()], 20_000.0)
            .clamp(20.0, 20_000.0)
            .log2();
        self.resonance.set_manual(
            finite_or(values[P::Resonance.index()], 0.0).clamp(0.0, 1.0),
            glide,
        );
        self.drive_db.set_manual(
            finite_or(values[P::FilterDrive.index()], 0.0).clamp(0.0, 24.0),
            glide,
        );
        self.lfo_sync_param
            .set_manual(values[P::LfoSync.index()], 0);
        self.lfo_hz_log.set_manual(
            finite_or(values[P::LfoHz.index()], 1.0)
                .clamp(0.05, 20.0)
                .log2(),
            0,
        );
        self.lfo_depth.set_manual(
            finite_or(values[P::LfoDepth.index()], 0.0).clamp(0.0, 1.0),
            glide,
        );
        self.lfo_shape_param
            .set_manual(values[P::LfoShape.index()], 0);
    }

    fn advance_choices(&mut self) {
        self.mode = choice_at(&FilterMode::ALL, self.mode_param.next());
        let slope_24 = self.slope_param.next() >= 0.5;
        if slope_24 && !self.slope_24 {
            self.stages[1] = SvfStage::default();
        }
        self.slope_24 = slope_24;
        self.lfo_sync = choice_at(&LfoSync::ALL, self.lfo_sync_param.next());
        self.lfo_shape = choice_at(&LfoShape::ALL, self.lfo_shape_param.next());
    }

    pub fn retarget(&mut self, values: &Values) {
        self.apply(values, self.glide);
    }

    pub fn automate_cutoff(&mut self, normalized: f32, frames: u32) {
        if !normalized.is_finite() {
            return;
        }
        // The saved cutoff control has logarithmic taper (20 Hz–20 kHz).
        // Ramp in log space so normalized interpolation needs no per-frame log.
        let target = 20.0_f32.log2() + normalized.clamp(0.0, 1.0) * 1000.0_f32.log2();
        if frames == 0 {
            self.cutoff_automation = Some(Linear::new(target));
        } else {
            self.cutoff_automation
                .get_or_insert_with(|| Linear::new(self.log_target))
                .set_target(target, frames);
        }
    }

    pub fn automate_resonance(&mut self, value: f32, frames: u32) {
        self.resonance.automate(value, frames);
    }

    pub fn automate(&mut self, param: u16, normalized: f32, value: f32, frames: u32) {
        match usize::from(param) {
            i if i == P::Cutoff.index() => self.automate_cutoff(normalized, frames),
            i if i == P::Resonance.index() => self.automate_resonance(value, frames),
            i if i == P::FilterDrive.index() => self.drive_db.automate(value, frames),
            i if i == P::LfoHz.index() => self.lfo_hz_log.automate(value.log2(), frames),
            i if i == P::LfoDepth.index() => self.lfo_depth.automate(value, frames),
            i if i == P::FilterMode.index() => self.mode_param.automate(value, frames),
            i if i == P::Slope24.index() => self.slope_param.automate(value, frames),
            i if i == P::LfoSync.index() => self.lfo_sync_param.automate(value, frames),
            i if i == P::LfoShape.index() => self.lfo_shape_param.automate(value, frames),
            _ => {}
        }
    }

    pub fn clear_automation(&mut self) {
        self.cutoff_automation = None;
        self.resonance.clear(self.glide);
        self.drive_db.clear(self.glide);
        self.lfo_hz_log.clear(self.glide);
        self.lfo_depth.clear(self.glide);
        self.mode_param.clear(0);
        self.slope_param.clear(0);
        self.lfo_sync_param.clear(0);
        self.lfo_shape_param.clear(0);
    }

    /// LFO value in -1..=1 for this frame. Synced rates read the phase off
    /// the song position so every pass of a loop (and an export) is
    /// identical; free rates run on.
    #[inline]
    fn lfo(&mut self, position: u64, hz: f32, timeline: Option<&RackTimeline>) -> f32 {
        let phase = match synced_lfo_phase(position, self.lfo_sync, self.tempo, self.rate, timeline)
        {
            Some(phase) => phase,
            None => {
                let phase = self.phase;
                self.phase = (self.phase + f64::from(hz / self.rate)).fract();
                phase
            }
        } as f32;
        match self.lfo_shape {
            LfoShape::Sine => (std::f32::consts::TAU * phase).sin(),
            LfoShape::Triangle => 1.0 - 4.0 * (phase - 0.5).abs(),
            LfoShape::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
        }
    }

    #[inline]
    pub(crate) fn process_at(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
    ) -> StereoFrame {
        self.advance_choices();
        let hz = self.lfo_hz_log.next().exp2();
        let log_target = self
            .cutoff_automation
            .as_mut()
            .map_or(self.log_target, Linear::next);
        self.log_cutoff += (log_target - self.log_cutoff) * self.smooth;
        let depth = self.lfo_depth.next();
        let modulation = if depth > 0.0 {
            depth * 4.0 * self.lfo(position, hz, timeline)
        } else {
            if self.lfo_sync == LfoSync::Free {
                self.lfo(position, hz, timeline);
            }
            0.0
        };
        let cutoff = (self.log_cutoff + modulation)
            .exp2()
            .clamp(20.0, (self.rate * 0.45).min(20_000.0));
        let g = (std::f32::consts::PI * cutoff / self.rate).tan();
        let (ka, kb) = dampings(self.slope_24, self.resonance.next());
        let drive_db = self.drive_db.next();
        let drive = (drive_db / 3.0).min(1.0);
        let gain = db_amp(drive_db);
        let mut channel = |x: f32, c: usize| {
            let x = if drive > 0.0 {
                x + ((x * gain).tanh() - x) * drive
            } else {
                x
            };
            if self.slope_24 {
                let a = self.stages[0].run(x, c, g, ka, self.mode);
                self.stages[1].run(a, c, g, kb, self.mode)
            } else {
                self.stages[0].run(x, c, g, kb, self.mode)
            }
        };
        StereoFrame {
            left: channel(frame.left, 0),
            right: channel(frame.right, 1),
        }
    }

    pub fn reset(&mut self) {
        self.stages = [SvfStage::default(); 2];
        self.phase = 0.0;
    }

    pub fn copy_state_from(&mut self, other: &Self) {
        self.stages = other.stages;
        self.log_cutoff = other.log_cutoff;
        self.resonance.copy_manual_from(&other.resonance);
        self.drive_db.copy_manual_from(&other.drive_db);
        self.lfo_depth.copy_manual_from(&other.lfo_depth);
        self.lfo_hz_log.copy_manual_from(&other.lfo_hz_log);
        self.mode_param.copy_manual_from(&other.mode_param);
        self.slope_param.copy_manual_from(&other.slope_param);
        self.lfo_sync_param.copy_manual_from(&other.lfo_sync_param);
        self.lfo_shape_param
            .copy_manual_from(&other.lfo_shape_param);
        self.phase = other.phase;
    }
}

// ---------------------------------------------------------------- SATURATOR

/// Taps of the 2x halfband FIR (odd, centre tap at `HALFBAND_TAPS / 2`).
const HALFBAND_TAPS: usize = 23;
const HALFBAND_CENTRE: usize = HALFBAND_TAPS / 2;
/// Latency of up- plus down-sampling at the base rate.
pub const SATURATOR_LATENCY: usize = HALFBAND_CENTRE;
/// Tone tilt crossover.
const TILT_HZ: f32 = 800.0;
/// DC blocker corner after the (asymmetric) shaper.
const DC_HZ: f32 = 5.0;

/// Blackman-windowed sinc halfband (cutoff a quarter of the 2x rate),
/// normalized to unity DC gain.
fn halfband() -> [f32; HALFBAND_TAPS] {
    let mut taps = [0.0_f32; HALFBAND_TAPS];
    let n = (HALFBAND_TAPS - 1) as f64;
    for (k, tap) in taps.iter_mut().enumerate() {
        let t = k as f64 - HALFBAND_CENTRE as f64;
        let sinc = if t == 0.0 {
            1.0
        } else {
            let x = std::f64::consts::PI * t / 2.0;
            x.sin() / x
        };
        let phase = 2.0 * std::f64::consts::PI * k as f64 / n;
        let window = 0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos();
        *tap = (0.5 * sinc * window) as f32;
    }
    let sum: f32 = taps.iter().sum();
    for tap in &mut taps {
        *tap /= sum;
    }
    taps
}

#[inline]
fn shape(curve: SatCurve, x: f32) -> f32 {
    match curve {
        SatCurve::Soft => x.tanh(),
        SatCurve::Hard => x.clamp(-1.0, 1.0),
        SatCurve::Tape => {
            // Biased tanh: softer on one side (even harmonics), unity slope
            // at zero; the DC it makes is removed after the decimator.
            const BIAS: f32 = 0.2;
            const BIAS_TANH: f32 = 0.197_375_32;
            const SLOPE: f32 = 1.0 - BIAS_TANH * BIAS_TANH;
            ((x + BIAS).tanh() - BIAS_TANH) / SLOPE
        }
    }
}

#[derive(Debug)]
struct OversampleChannel {
    /// Base-rate input history, newest at `input_pos`.
    input: [f32; HALFBAND_TAPS],
    input_pos: usize,
    /// 2x-rate shaped history, newest at `shaped_pos`.
    shaped: [f32; HALFBAND_TAPS],
    shaped_pos: usize,
    /// Dry signal delayed by the oversampler's latency.
    dry: [f32; SATURATOR_LATENCY],
    dry_pos: usize,
    dc_x: f32,
    dc_y: f32,
    tilt: f32,
}

impl OversampleChannel {
    fn new() -> Self {
        Self {
            input: [0.0; HALFBAND_TAPS],
            input_pos: 0,
            shaped: [0.0; HALFBAND_TAPS],
            shaped_pos: 0,
            dry: [0.0; SATURATOR_LATENCY],
            dry_pos: 0,
            dc_x: 0.0,
            dc_y: 0.0,
            tilt: 0.0,
        }
    }

    #[inline]
    fn input_at(&self, age: usize) -> f32 {
        self.input[(self.input_pos + HALFBAND_TAPS - age) % HALFBAND_TAPS]
    }

    #[inline]
    fn push_shaped(&mut self, value: f32) {
        self.shaped_pos = (self.shaped_pos + 1) % HALFBAND_TAPS;
        self.shaped[self.shaped_pos] = value;
    }

    /// Upsample `x` 2x, shape both samples, decimate back. Returns the
    /// shaped sample and the dry sample, both `SATURATOR_LATENCY` late.
    #[inline]
    fn run(
        &mut self,
        x: f32,
        taps: &[f32; HALFBAND_TAPS],
        curve: SatCurve,
        drive: f32,
    ) -> (f32, f32) {
        self.input_pos = (self.input_pos + 1) % HALFBAND_TAPS;
        self.input[self.input_pos] = x;
        // Zero-stuffed input filtered by 2*h: the even phase uses the even
        // taps, the odd phase only the centre tap (halfband zeros).
        let mut even = 0.0;
        for k in (0..HALFBAND_TAPS).step_by(2) {
            even += taps[k] * self.input_at(k / 2);
        }
        let even = 2.0 * even;
        let odd = 2.0 * taps[HALFBAND_CENTRE] * self.input_at(HALFBAND_CENTRE / 2);
        self.push_shaped(shape(curve, even * drive));
        // Decimate on the even phase.
        let mut out = 0.0;
        for (k, tap) in taps.iter().enumerate() {
            if k % 2 == 0 || k == HALFBAND_CENTRE {
                out += tap * self.shaped[(self.shaped_pos + HALFBAND_TAPS - k) % HALFBAND_TAPS];
            }
        }
        self.push_shaped(shape(curve, odd * drive));
        self.dry_pos = (self.dry_pos + 1) % self.dry.len();
        let dry = self.dry[self.dry_pos];
        self.dry[self.dry_pos] = x;
        (out, dry)
    }
}

#[derive(Debug)]
pub(crate) struct Saturator {
    taps: [f32; HALFBAND_TAPS],
    channels: [OversampleChannel; 2],
    curve: AutomatedLinear,
    drive: AutomatedGain,
    low: AutomatedGain,
    high: AutomatedGain,
    output: AutomatedGain,
    wet: AutomatedLinear,
    dc: f32,
    tilt: f32,
    glide: u32,
}

impl Saturator {
    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        match usize::from(param) {
            i if i == P::SatDrive.index() => 20.0 * self.drive.current().log10(),
            i if i == P::SatTone.index() => 20.0 * self.high.current().log10(),
            i if i == P::SatOutput.index() => 20.0 * self.output.current().log10(),
            i if i == P::Wet.index() => self.wet.current(),
            i if i == P::SatCurve.index() => self.curve.current().round(),
            _ => panic!("missing test probe for {param}"),
        }
    }

    pub fn new(values: &Values, rate: u32) -> Self {
        let rate = rate.max(1) as f32;
        let mut saturator = Self {
            taps: halfband(),
            channels: [OversampleChannel::new(), OversampleChannel::new()],
            curve: AutomatedLinear::new(0.0),
            drive: AutomatedGain::new(1.0),
            low: AutomatedGain::new(1.0),
            high: AutomatedGain::new(1.0),
            output: AutomatedGain::new(1.0),
            wet: AutomatedLinear::new(1.0),
            dc: 1.0 - std::f32::consts::TAU * DC_HZ / rate,
            tilt: one_pole(TILT_HZ, rate),
            glide: glide_frames(GLIDE_S, rate),
        };
        saturator.apply(values, 0);
        saturator
    }

    fn apply(&mut self, values: &Values, glide: u32) {
        self.curve.set_manual(values[P::SatCurve.index()], 0);
        let drive = finite_or(values[P::SatDrive.index()], 6.0).clamp(0.0, 36.0);
        let tone = finite_or(values[P::SatTone.index()], 0.0).clamp(-6.0, 6.0);
        let output = finite_or(values[P::SatOutput.index()], 0.0).clamp(-24.0, 6.0);
        self.drive.set_manual(db_amp(drive), glide);
        self.low.set_manual(db_amp(-tone), glide);
        self.high.set_manual(db_amp(tone), glide);
        self.output.set_manual(db_amp(output), glide);
        self.wet.set_manual(
            finite_or(values[P::Wet.index()], 1.0).clamp(0.0, 1.0),
            glide,
        );
    }

    pub fn retarget(&mut self, values: &Values) {
        self.apply(values, self.glide);
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        match usize::from(param) {
            i if i == P::SatDrive.index() => self.drive.automate(db_amp(value), frames),
            i if i == P::SatTone.index() => {
                self.low.automate(db_amp(-value), frames);
                self.high.automate(db_amp(value), frames);
            }
            i if i == P::SatOutput.index() => self.output.automate(db_amp(value), frames),
            i if i == P::Wet.index() => self.wet.automate(value, frames),
            i if i == P::SatCurve.index() => self.curve.automate(value, frames),
            _ => {}
        }
    }

    pub fn clear_automation(&mut self) {
        self.drive.clear(self.glide);
        self.low.clear(self.glide);
        self.high.clear(self.glide);
        self.output.clear(self.glide);
        self.wet.clear(self.glide);
        self.curve.clear(0);
    }

    #[inline]
    pub fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        let drive = self.drive.next();
        let low = self.low.next();
        let high = self.high.next();
        let output = self.output.next();
        let wet = self.wet.next();
        let (curve, dc, tilt) = (
            choice_at(&SatCurve::ALL, self.curve.next()),
            self.dc,
            self.tilt,
        );
        let mut out = [0.0; 2];
        for (c, x) in [frame.left, frame.right].into_iter().enumerate() {
            let channel = &mut self.channels[c];
            let (shaped, dry) = channel.run(x, &self.taps, curve, drive);
            // DC blocker.
            let blocked = shaped - channel.dc_x + dc * channel.dc_y;
            channel.dc_x = shaped;
            channel.dc_y = if blocked.is_finite() && blocked.abs() > 1e-20 {
                blocked
            } else {
                0.0
            };
            // Tilt: lows one way, highs the other.
            channel.tilt += tilt * (channel.dc_y - channel.tilt);
            if !channel.tilt.is_finite() || channel.tilt.abs() < 1e-20 {
                channel.tilt = 0.0;
            }
            let toned = channel.tilt * low + (channel.dc_y - channel.tilt) * high;
            out[c] = dry * (1.0 - wet) + toned * output * wet;
        }
        StereoFrame {
            left: out[0],
            right: out[1],
        }
    }

    pub fn reset(&mut self) {
        self.channels = [OversampleChannel::new(), OversampleChannel::new()];
    }

    pub fn copy_state_from(&mut self, other: &Self) {
        for (channel, source) in self.channels.iter_mut().zip(&other.channels) {
            channel.input = source.input;
            channel.input_pos = source.input_pos;
            channel.shaped = source.shaped;
            channel.shaped_pos = source.shaped_pos;
            channel.dry = source.dry;
            channel.dry_pos = source.dry_pos;
            channel.dc_x = source.dc_x;
            channel.dc_y = source.dc_y;
            channel.tilt = source.tilt;
        }
        self.drive.copy_manual_from(&other.drive);
        self.low.copy_manual_from(&other.low);
        self.high.copy_manual_from(&other.high);
        self.output.copy_manual_from(&other.output);
        self.wet.copy_manual_from(&other.wet);
        self.curve.copy_manual_from(&other.curve);
    }
}

// ---------------------------------------------------------------- LIMITER

/// Lookahead in frames at `rate` (the latency the limiter reports).
pub fn limiter_lookahead(rate: u32) -> usize {
    ((LIMITER_LOOKAHEAD_S * rate as f32).round() as usize).max(1)
}

/// Brickwall lookahead limiter: per-frame gain needed to keep the louder
/// channel under the ceiling -> sliding minimum over the lookahead window ->
/// release follower (instant down, exponential up) -> moving average over
/// the same window, applied to the input delayed by the lookahead. The
/// average of values that are all at or below a peak's gain reaches that
/// gain exactly when the delayed peak arrives, so the gain ramps down
/// smoothly instead of clipping. A final clamp absorbs float rounding.
#[derive(Debug)]
pub(crate) struct Limiter {
    lookahead: usize,
    /// Delayed input, `lookahead + 1` frames.
    delay: Vec<StereoFrame>,
    delay_pos: usize,
    /// Monotonic deque of (frame, gain) for the sliding minimum.
    min_frames: Vec<u64>,
    min_gains: Vec<f32>,
    min_head: usize,
    min_len: usize,
    /// Moving-average window.
    average: Vec<f32>,
    average_pos: usize,
    sum: f64,
    held: f32,
    frame: u64,
    release: f32,
    release_ms: AutomatedLinear,
    release_last: f32,
    rate: f32,
    gain: AutomatedGain,
    ceiling: AutomatedGain,
    glide: u32,
    /// Lowest gain applied since the meter last read it.
    pub min_gain: f32,
}

impl Limiter {
    /// Current smoothed attenuation, independent of the resettable block peak.
    pub(crate) fn reduction_db(&self) -> f32 {
        let gain = (self.sum / self.average.len() as f64) as f32;
        -20.0 * gain.clamp(1e-6, 1.0).log10()
    }

    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        match usize::from(param) {
            i if i == P::LimiterGain.index() => 20.0 * self.gain.current().log10(),
            i if i == P::Ceiling.index() => 20.0 * self.ceiling.current().log10(),
            i if i == P::Release.index() => self.release_ms.current(),
            _ => panic!("missing test probe for {param}"),
        }
    }

    pub fn new(values: &Values, rate: u32) -> Self {
        let lookahead = limiter_lookahead(rate);
        let window = lookahead + 1;
        let rate = rate.max(1) as f32;
        let mut limiter = Self {
            lookahead,
            delay: vec![StereoFrame::ZERO; window],
            delay_pos: 0,
            min_frames: vec![0; window],
            min_gains: vec![1.0; window],
            min_head: 0,
            min_len: 0,
            average: vec![1.0; window],
            average_pos: 0,
            sum: window as f64,
            held: 1.0,
            frame: 0,
            release: 0.0,
            release_ms: AutomatedLinear::new(100.0),
            release_last: f32::NAN,
            rate,
            gain: AutomatedGain::new(1.0),
            ceiling: AutomatedGain::linear(1.0),
            glide: glide_frames(GLIDE_S, rate),
            min_gain: 1.0,
        };
        limiter.apply(values, 0);
        limiter
    }

    pub fn latency(&self) -> usize {
        self.lookahead
    }

    fn apply(&mut self, values: &Values, glide: u32) {
        let gain = finite_or(values[P::LimiterGain.index()], 0.0).clamp(0.0, 24.0);
        let ceiling = finite_or(values[P::Ceiling.index()], -0.3).clamp(-12.0, 0.0);
        let release_ms = finite_or(values[P::Release.index()], 100.0).clamp(10.0, 1000.0);
        self.gain.set_manual(db_amp(gain), glide);
        self.ceiling.set_manual(db_amp(ceiling), glide);
        self.release_ms.set_manual(release_ms, 0);
    }

    pub fn retarget(&mut self, values: &Values) {
        self.apply(values, self.glide);
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        match usize::from(param) {
            i if i == P::LimiterGain.index() => self.gain.automate(db_amp(value), frames),
            i if i == P::Ceiling.index() => self.ceiling.automate(db_amp(value), frames),
            i if i == P::Release.index() => self.release_ms.automate(value, frames),
            _ => {}
        }
    }

    pub fn clear_automation(&mut self) {
        self.gain.clear(self.glide);
        self.ceiling.clear(self.glide);
        self.release_ms.clear(self.glide);
    }

    #[inline]
    fn push_min(&mut self, gain: f32) -> f32 {
        let window = self.min_gains.len();
        // Drop larger-or-equal values from the back.
        while self.min_len > 0 {
            let back = (self.min_head + self.min_len - 1) % window;
            if self.min_gains[back] >= gain {
                self.min_len -= 1;
            } else {
                break;
            }
        }
        // Drop the front once it leaves the window.
        if self.min_len > 0 && self.min_frames[self.min_head] + window as u64 <= self.frame {
            self.min_head = (self.min_head + 1) % window;
            self.min_len -= 1;
        }
        let slot = (self.min_head + self.min_len) % window;
        self.min_frames[slot] = self.frame;
        self.min_gains[slot] = gain;
        self.min_len += 1;
        self.min_gains[self.min_head]
    }

    #[inline]
    pub fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        let ms = self.release_ms.next();
        if ms != self.release_last {
            self.release_last = ms;
            self.release = (-1.0 / (ms * 0.001 * self.rate)).exp();
        }
        let input = frame.scaled(self.gain.next());
        let ceiling = self.ceiling.next();
        let peak = input.left.abs().max(input.right.abs());
        let needed = if peak.is_finite() && peak > ceiling {
            ceiling / peak
        } else if peak.is_finite() {
            1.0
        } else {
            0.0
        };
        let minimum = self.push_min(needed);
        self.frame += 1;
        self.held = if minimum < self.held {
            minimum
        } else {
            minimum + (self.held - minimum) * self.release
        };
        self.sum += f64::from(self.held) - f64::from(self.average[self.average_pos]);
        self.average[self.average_pos] = self.held;
        self.average_pos = (self.average_pos + 1) % self.average.len();
        let gain = ((self.sum / self.average.len() as f64) as f32).clamp(0.0, 1.0);
        self.min_gain = self.min_gain.min(gain);
        // Delay line: write now, read the frame `lookahead` frames old.
        self.delay[self.delay_pos] = if input.left.is_finite() && input.right.is_finite() {
            input
        } else {
            StereoFrame::ZERO
        };
        self.delay_pos = (self.delay_pos + 1) % self.delay.len();
        let delayed = self.delay[self.delay_pos];
        StereoFrame {
            left: (delayed.left * gain).clamp(-ceiling, ceiling),
            right: (delayed.right * gain).clamp(-ceiling, ceiling),
        }
    }

    pub fn reset(&mut self) {
        self.delay.fill(StereoFrame::ZERO);
        self.min_len = 0;
        self.average.fill(1.0);
        self.sum = self.average.len() as f64;
        self.held = 1.0;
        self.min_gain = 1.0;
    }

    pub fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.delay.len() != other.delay.len() {
            return false;
        }
        self.delay.copy_from_slice(&other.delay);
        self.delay_pos = other.delay_pos;
        self.min_frames.copy_from_slice(&other.min_frames);
        self.min_gains.copy_from_slice(&other.min_gains);
        self.min_head = other.min_head;
        self.min_len = other.min_len;
        self.average.copy_from_slice(&other.average);
        self.average_pos = other.average_pos;
        self.sum = other.sum;
        self.held = other.held;
        self.frame = other.frame;
        self.gain.copy_manual_from(&other.gain);
        self.ceiling.copy_manual_from(&other.ceiling);
        self.release_ms.copy_manual_from(&other.release_ms);
        self.release_last = f32::NAN;
        self.min_gain = other.min_gain;
        true
    }
}

// ---------------------------------------------------------------- BITCRUSH

/// Bit-depth reduction (continuous bits, no dither) after sample-and-hold
/// downsampling.
#[derive(Debug)]
pub(crate) struct Bitcrusher {
    bits: AutomatedLinear,
    downsample: AutomatedLinear,
    wet: crate::params::AutomatedLinear,
    counter: f32,
    held: StereoFrame,
    glide: u32,
}

impl Bitcrusher {
    #[cfg(test)]
    pub(crate) fn automation_value(&self, param: u16) -> f32 {
        match usize::from(param) {
            i if i == P::Bits.index() => self.bits.current(),
            i if i == P::Downsample.index() => self.downsample.current(),
            i if i == P::Wet.index() => self.wet.current(),
            _ => panic!("missing test probe for {param}"),
        }
    }

    pub fn new(values: &Values, rate: u32) -> Self {
        let mut crusher = Self {
            bits: AutomatedLinear::new(8.0),
            downsample: AutomatedLinear::new(1.0),
            wet: crate::params::AutomatedLinear::new(1.0),
            counter: f32::MAX,
            held: StereoFrame::ZERO,
            glide: glide_frames(GLIDE_S, rate.max(1) as f32),
        };
        crusher.apply(values, 0);
        crusher
    }

    fn apply(&mut self, values: &Values, glide: u32) {
        self.bits.set_manual(
            finite_or(values[P::Bits.index()], 8.0).clamp(1.0, 16.0),
            glide,
        );
        self.downsample.set_manual(
            finite_or(values[P::Downsample.index()], 1.0).clamp(1.0, 50.0),
            0,
        );
        self.wet.set_manual(
            finite_or(values[P::Wet.index()], 1.0).clamp(0.0, 1.0),
            glide,
        );
    }

    pub fn retarget(&mut self, values: &Values) {
        self.apply(values, self.glide);
    }

    pub fn automate_wet(&mut self, value: f32, frames: u32) {
        self.wet.automate(value, frames);
    }

    pub fn automate(&mut self, param: u16, value: f32, frames: u32) {
        match usize::from(param) {
            i if i == P::Bits.index() => self.bits.automate(value, frames),
            i if i == P::Downsample.index() => self.downsample.automate(value, frames),
            i if i == P::Wet.index() => self.automate_wet(value, frames),
            _ => {}
        }
    }

    pub fn clear_automation(&mut self) {
        self.wet.clear(self.glide);
        self.bits.clear(self.glide);
        self.downsample.clear(self.glide);
    }

    #[inline]
    pub fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        let downsample = self.downsample.next();
        self.counter += 1.0;
        if self.counter >= downsample {
            self.counter -= downsample;
            if self.counter >= downsample {
                // After a reset (or a smaller factor): restart the grid.
                self.counter = 0.0;
            }
            self.held = frame;
        }
        let levels = (self.bits.next() - 1.0).exp2();
        let crush = |x: f32| (x * levels).round() / levels;
        let wet = self.wet.next();
        StereoFrame {
            left: frame.left + (crush(self.held.left) - frame.left) * wet,
            right: frame.right + (crush(self.held.right) - frame.right) * wet,
        }
    }

    pub fn reset(&mut self) {
        self.counter = f32::MAX;
        self.held = StereoFrame::ZERO;
    }

    pub fn copy_state_from(&mut self, other: &Self) {
        self.bits.copy_manual_from(&other.bits);
        self.downsample.copy_manual_from(&other.downsample);
        self.wet.copy_manual_from(&other.wet);
        self.counter = other.counter;
        self.held = other.held;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use daw_core::{BuiltinEffect, BuiltinEffectKind};

    use super::*;
    use crate::effects::EffectRack;
    use crate::params::EffectParams;

    const RATE: u32 = 48_000;

    fn spec(kind: BuiltinEffectKind) -> BuiltinEffect {
        BuiltinEffect::new(kind)
    }

    fn mono(x: f32) -> StereoFrame {
        StereoFrame { left: x, right: x }
    }

    fn sine(freq: f32, i: usize, amp: f32) -> f32 {
        amp * (std::f32::consts::TAU * freq * i as f32 / RATE as f32).sin()
    }

    /// Steady-state gain (dB) of `rack` for a sine at `freq`.
    fn sine_gain_db(rack: &mut EffectRack, freq: f32, amp: f32) -> f32 {
        let settle = RATE as usize / 4;
        let measure = RATE as usize / 4;
        let (mut input, mut output) = (0.0_f64, 0.0_f64);
        for i in 0..settle + measure {
            let x = sine(freq, i, amp);
            let y = rack.process(mono(x)).left;
            if i >= settle {
                input += f64::from(x * x);
                output += f64::from(y * y);
            }
        }
        (10.0 * (output / input).log10()) as f32
    }

    #[test]
    fn delay_echo_lands_on_the_synced_frame_at_120_bpm() {
        // Default 1/8 dotted at 120 BPM, 48 kHz: 0.75 * 0.5 s = 18000 frames.
        let mut delay = spec(BuiltinEffectKind::Delay);
        delay.beat.feedback = 0.0;
        delay.wet = 1.0;
        let mut rack = EffectRack::prepare_with_tempo(&[delay], RATE, RackTempo::default());
        let out: Vec<f32> = (0..20_000)
            .map(|i| rack.process(mono(if i == 0 { 1.0 } else { 0.0 })).left)
            .collect();
        let loudest = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap();
        assert_eq!(loudest.0, 18_000);
        assert!((loudest.1 - 1.0).abs() < 1e-6, "echo level {}", loudest.1);
        assert!(out[..18_000].iter().all(|x| x.abs() < 1e-9));

        // Quarter note at 90 BPM in a free-standing unit; repeats decay by
        // the feedback amount.
        let mut quarter = spec(BuiltinEffectKind::Delay);
        quarter.beat.delay_sync = daw_core::DelaySync::D4;
        quarter.beat.delay_hp_hz = 20.0;
        quarter.wet = 1.0;
        let tempo = RackTempo {
            bpm: 90.0,
            quarters_per_bar: 4.0,
        };
        let unit = Delay::new(&quarter.param_values(), RATE, tempo);
        assert_eq!(unit.delay_frames(), 32_000.0);
        let mut rack = EffectRack::prepare_with_tempo(&[quarter], RATE, tempo);
        let out: Vec<f32> = (0..64_010)
            .map(|i| rack.process(mono(if i == 0 { 1.0 } else { 0.0 })).left)
            .collect();
        assert!((out[32_000] - 1.0).abs() < 1e-6);
        let second = out[63_990..64_010].iter().map(|x| x.abs()).sum::<f32>();
        assert!((second - 0.35).abs() < 0.02, "second repeat {second}");
    }

    #[test]
    fn delay_ping_pong_alternates_channels_and_time_changes_glide() {
        let mut delay = spec(BuiltinEffectKind::Delay);
        delay.beat.delay_sync = daw_core::DelaySync::Free;
        delay.beat.delay_ms = 100.0;
        delay.beat.ping_pong = true;
        delay.beat.feedback = 0.5;
        delay.wet = 1.0;
        let (mut rack, params) = shared(&delay);
        let out: Vec<StereoFrame> = (0..10_000)
            .map(|i| rack.process(mono(if i == 0 { 1.0 } else { 0.0 })))
            .collect();
        assert!(out[4_800].left > 0.9 && out[4_800].right.abs() < 1e-6);
        assert!(out[9_600].right > 0.4 && out[9_600].left.abs() < 1e-6);

        // A steady tone through a time change: no sample-to-sample jump
        // larger than the tone itself makes.
        let mut steady = delay.clone();
        steady.beat.ping_pong = false;
        steady.beat.feedback = 0.0;
        let (mut rack, params2) = shared(&steady);
        drop(params);
        let mut previous = 0.0;
        let mut biggest = 0.0_f32;
        for i in 0..48_000 {
            if i == 24_000 {
                params2.set(daw_core::EffectParam::DelayMs.index(), 333.0);
                rack.begin_block();
            }
            let y = rack.process(mono(sine(110.0, i, 0.5))).left;
            if i > 5_000 {
                biggest = biggest.max((y - previous).abs());
            }
            previous = y;
        }
        // 110 Hz at 0.5 moves at most ~0.0072 per sample.
        assert!(biggest < 0.012, "click of {biggest}");
    }

    fn shared(effect: &BuiltinEffect) -> (EffectRack, Arc<EffectParams>) {
        let params = Arc::new(EffectParams::from_effect(effect));
        let handle = Arc::clone(&params);
        let rack = EffectRack::prepare_shared(std::slice::from_ref(effect), RATE, move |_, _| {
            Arc::clone(&handle)
        });
        (rack, params)
    }

    #[test]
    fn filter_minus_3_db_point_is_within_5_percent_of_cutoff() {
        for slope_24 in [false, true] {
            let mut filter = spec(BuiltinEffectKind::Filter);
            filter.beat.cutoff_hz = 1_000.0;
            filter.beat.slope_24 = slope_24;
            let mut below = EffectRack::prepare(std::slice::from_ref(&filter), RATE);
            let mut above = EffectRack::prepare(std::slice::from_ref(&filter), RATE);
            let mut at = EffectRack::prepare(std::slice::from_ref(&filter), RATE);
            let gain_below = sine_gain_db(&mut below, 950.0, 0.25);
            let gain_above = sine_gain_db(&mut above, 1_050.0, 0.25);
            let gain_at = sine_gain_db(&mut at, 1_000.0, 0.25);
            assert!(gain_below > -3.0, "{slope_24}: {gain_below} dB at 950 Hz");
            assert!(gain_above < -3.0, "{slope_24}: {gain_above} dB at 1050 Hz");
            assert!(
                (gain_at + 3.01).abs() < 0.2,
                "{slope_24}: {gain_at} dB at cutoff"
            );
            let drawn = 20.0
                * filter_response(FilterMode::LowPass, slope_24, 1_000.0, 0.0, 1_000.0, RATE)
                    .log10();
            assert!((drawn - gain_at).abs() < 0.2, "drawn {drawn} vs {gain_at}");
        }
        // High-pass removes lows; default LP at 20 kHz is transparent in band.
        let mut hp = spec(BuiltinEffectKind::Filter);
        hp.beat.filter_mode = FilterMode::HighPass;
        hp.beat.cutoff_hz = 2_000.0;
        assert!(sine_gain_db(&mut EffectRack::prepare(&[hp], RATE), 100.0, 0.25) < -40.0);
        let default = spec(BuiltinEffectKind::Filter);
        let gain = sine_gain_db(&mut EffectRack::prepare(&[default], RATE), 1_000.0, 0.25);
        assert!(gain.abs() < 0.05, "default filter {gain} dB");
    }

    #[test]
    fn filter_at_full_resonance_and_drive_stays_bounded() {
        let mut filter = spec(BuiltinEffectKind::Filter);
        filter.beat.resonance = 1.0;
        filter.beat.filter_drive_db = 24.0;
        filter.beat.cutoff_hz = 300.0;
        filter.beat.lfo_depth = 1.0;
        filter.beat.lfo_sync = daw_core::LfoSync::L16;
        filter.beat.lfo_shape = LfoShape::Square;
        for mode in FilterMode::ALL {
            filter.beat.filter_mode = mode;
            let mut rack = EffectRack::prepare(std::slice::from_ref(&filter), RATE);
            let mut peak = 0.0_f32;
            for i in 0..RATE as usize * 2 {
                // Noise-ish full-scale input.
                let x = ((i as f32 * 12.9898).sin() * 43_758.547).fract() * 2.0 - 1.0;
                let y = rack.process(mono(x));
                assert!(y.left.is_finite() && y.right.is_finite());
                peak = peak.max(y.left.abs());
            }
            assert!(peak < 40.0, "{mode:?} peaked at {peak}");
        }
    }

    #[test]
    fn synced_lfo_follows_the_song_position_not_the_render_history() {
        let mut filter = spec(BuiltinEffectKind::Filter);
        filter.beat.cutoff_hz = 800.0;
        filter.beat.lfo_depth = 0.5;
        filter.beat.lfo_sync = daw_core::LfoSync::L4;
        let render = |start: u64, frames: usize| {
            let mut rack = EffectRack::prepare(std::slice::from_ref(&filter), RATE);
            let mut out = Vec::new();
            let mut position = start;
            for chunk in 0..frames / 64 {
                rack.begin_block_at(position);
                for i in 0..64 {
                    let n = chunk * 64 + i;
                    out.push(rack.process(mono(sine(440.0, n, 0.3))).left);
                }
                position += 64;
            }
            out
        };
        // Same input, same song position: identical. The quarter note is
        // 24000 frames; starting a whole period later changes nothing.
        let a = render(0, 9_600);
        let b = render(24_000, 9_600);
        assert_eq!(a, b);
        // Half a period later the LFO is inverted: different output.
        let c = render(12_000, 9_600);
        assert_ne!(a, c);
    }

    #[test]
    fn saturator_at_zero_drive_is_unity_and_reports_its_latency() {
        let mut sat = spec(BuiltinEffectKind::Saturator);
        sat.beat.sat_drive_db = 0.0;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&sat), RATE);
        assert_eq!(rack.latency_samples(), SATURATOR_LATENCY);
        let gain = sine_gain_db(&mut rack, 1_000.0, 0.1);
        assert!(gain.abs() < 0.5, "soft 0 dB gain {gain}");
        // The wet impulse peaks exactly at the reported latency, aligned
        // with the delayed dry path (50% wet sums coherently).
        sat.wet = 0.5;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&sat), RATE);
        let out: Vec<f32> = (0..64)
            .map(|i| rack.process(mono(if i == 0 { 0.05 } else { 0.0 })).left)
            .collect();
        let peak = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        assert_eq!(peak, SATURATOR_LATENCY);
        // Hard curve with drive clips, tone and output change level.
        sat.wet = 1.0;
        sat.beat.sat_curve = SatCurve::Hard;
        sat.beat.sat_drive_db = 24.0;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&sat), RATE);
        let peak = (0..9_600)
            .map(|i| rack.process(mono(sine(100.0, i, 0.5))).left.abs())
            .fold(0.0, f32::max);
        assert!(peak < 1.2 && peak > 0.8, "hard clip peak {peak}");
        for curve in SatCurve::ALL {
            sat.beat.sat_curve = curve;
            sat.beat.sat_output_db = -12.0;
            let gain = sine_gain_db(
                &mut EffectRack::prepare(std::slice::from_ref(&sat), RATE),
                200.0,
                0.5,
            );
            assert!(gain < 0.0 && gain.is_finite(), "{curve:?} {gain}");
        }
    }

    #[test]
    fn limiter_holds_the_ceiling_with_24_db_of_full_scale_noise() {
        let mut limiter = spec(BuiltinEffectKind::Limiter);
        limiter.beat.limiter_gain_db = 24.0;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&limiter), RATE);
        assert_eq!(rack.latency_samples(), 72);
        assert!(rack.has_compressor(), "GR meter path");
        let ceiling = db_amp(-0.3);
        let mut seed = 0x1234_5678_u32;
        let mut loudest = 0.0_f32;
        for _ in 0..RATE as usize * 2 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let y = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
            let out = rack.process(StereoFrame { left: x, right: y });
            loudest = loudest.max(out.left.abs()).max(out.right.abs());
        }
        assert!(loudest <= ceiling, "{loudest} over {ceiling}");
        assert!(loudest > ceiling * 0.9);
        assert!(rack.take_gain_reduction_db() > 20.0);
        assert_eq!(rack.take_gain_reduction_db(), 0.0, "meter restarts");

        // Without the final clamp the gain ramp alone keeps a single
        // spike under the ceiling: check the ramp does the work.
        let mut unit = Limiter::new(&spec(BuiltinEffectKind::Limiter).param_values(), RATE);
        let mut out = Vec::new();
        for i in 0..400 {
            let x = if i == 200 { 4.0 } else { 0.1 };
            out.push(unit.process(mono(x)).left);
        }
        let spike = out[200 + 72];
        assert!((spike - ceiling).abs() < 1e-3, "spike out {spike}");
        // The ramp starts a lookahead early and is smooth (no step > 3 dB).
        assert!(out[200] < 0.1 && out[199] <= 0.1);
        // Quiet material passes untouched (after the lookahead delay).
        assert!((out[100] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn bitcrusher_at_16_bits_is_near_transparent_and_downsample_holds() {
        let mut crush = spec(BuiltinEffectKind::Bitcrusher);
        crush.beat.bits = 16.0;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&crush), RATE);
        let mut error = 0.0_f32;
        for i in 0..4_800 {
            let x = sine(997.0, i, 0.8);
            error = error.max((rack.process(mono(x)).left - x).abs());
        }
        assert!(error <= 1.0 / 32_768.0 + 1e-7, "error {error}");
        crush.beat.bits = 2.0;
        crush.beat.downsample = 4.0;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&crush), RATE);
        let out: Vec<f32> = (0..64)
            .map(|i| rack.process(mono(i as f32 / 64.0)).left)
            .collect();
        assert!(out.chunks(4).all(|c| c.iter().all(|x| *x == c[0])));
        assert!(out.iter().all(|x| [0.0, 0.5, 1.0].contains(x)), "{out:?}");
    }

    #[test]
    fn knobs_reach_every_new_unit_without_a_rebuild() {
        use daw_core::EffectParam as P;
        for (kind, index, value) in [
            (BuiltinEffectKind::Delay, P::Wet, 0.0),
            (BuiltinEffectKind::Filter, P::Cutoff, 100.0),
            (BuiltinEffectKind::Saturator, P::SatOutput, -24.0),
            (BuiltinEffectKind::Limiter, P::Ceiling, -12.0),
            (BuiltinEffectKind::Bitcrusher, P::Bits, 1.0),
        ] {
            let effect = spec(kind);
            let (mut rack, params) = shared(&effect);
            let level = |rack: &mut EffectRack| {
                let mut sum = 0.0;
                for i in 0..9_600 {
                    let y = rack.process(mono(sine(1_000.0, i, 0.9))).left;
                    if i > 4_800 {
                        sum += y * y;
                    }
                }
                sum
            };
            let before = level(&mut rack);
            params.set(index.index(), value);
            rack.begin_block();
            let after = level(&mut rack);
            assert!(
                (before - after).abs() > before * 0.05,
                "{kind:?}: {before} -> {after}"
            );
        }
    }
}

#[cfg(test)]
mod chorus_tests {
    use super::*;
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};

    #[test]
    fn chorus_manual_sync_changes_and_automation_release_switch_directly() {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Chorus);
        let mut chorus = Chorus::new(&effect.param_values(), 48_000, RackTempo::default());
        let sync = P::LfoSync as u16;
        effect.beat.chorus.sync = LfoSync::Bars4;
        chorus.retarget(&effect.param_values());
        assert_eq!(chorus.automation_value(sync), 7.0);
        chorus.automate(sync, 1.0, 0);
        assert_eq!(chorus.automation_value(sync), 1.0);
        chorus.clear_automation();
        assert_eq!(chorus.automation_value(sync), 7.0);
    }

    #[test]
    fn chorus_zero_mix_is_dry_and_wet_impulse_delay_is_effect_time() {
        for rate in [44_100, 48_000, 96_000] {
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::Chorus);
            effect.beat.chorus.delay_ms = 10.0;
            effect.beat.chorus.depth = 0.0;
            effect.beat.chorus.feedback = 0.0;
            effect.wet = 0.0;
            let mut dry = Chorus::new(&effect.param_values(), rate, RackTempo::default());
            effect.wet = 1.0;
            let mut wet = Chorus::new(&effect.param_values(), rate, RackTempo::default());
            for n in 0..u64::from(rate / 50) {
                let x = if n == 0 { 0.25 } else { 0.0 };
                let input = StereoFrame { left: x, right: -x };
                let dry = dry.process(input, n);
                let wet = wet.process(input, n);
                assert_eq!([dry.left, dry.right], [x, -x]);
                let expected = if n == u64::from(rate / 100) {
                    0.25
                } else {
                    0.0
                };
                assert!((wet.left - expected).abs() < 0.0001);
                assert!((wet.right + expected).abs() < 0.0001);
            }
            assert_eq!(
                crate::effects::EffectRack::prepare(&[effect], rate).latency_samples(),
                0
            );
        }
    }

    #[test]
    fn chorus_spread_splits_stereo_and_synced_phase_repeats() {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Chorus);
        effect.wet = 1.0;
        effect.beat.chorus.sync = LfoSync::L4;
        effect.beat.chorus.spread = 1.0;
        effect.beat.chorus.feedback = 0.0;
        effect.beat.chorus.ensemble = true;
        let mut original = Chorus::new(&effect.param_values(), 48_000, RackTempo::default());
        let mut later = Chorus::new(&effect.param_values(), 48_000, RackTempo::default());
        let mut separated = false;
        for n in 0..96_000 {
            let tone = (n as f32 * 0.075).sin() * 0.2;
            let input = StereoFrame {
                left: tone,
                right: tone,
            };
            let first = original.process(input, n);
            let second = later.process(input, n + 24_000);
            assert!((first.left - second.left).abs() < 0.00002);
            assert!((first.right - second.right).abs() < 0.00002);
            separated |= (first.left - first.right).abs() > 0.01;
        }
        assert!(separated, "chorus spread must separate a mono source");
    }
}

#[cfg(test)]
mod modulation_tests {
    use super::*;
    use crate::effects::EffectRack;
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};

    const RATES: [u32; 3] = [44_100, 48_000, 96_000];

    fn impulse(n: u64) -> StereoFrame {
        let x = if n == 0 { 0.5 } else { 0.0 };
        StereoFrame { left: x, right: -x }
    }

    /// Magnitude of a unit's impulse response at `hz` (direct DFT).
    fn magnitude(response: &[f32], hz: f32, rate: u32) -> f32 {
        let w = std::f64::consts::TAU * f64::from(hz) / f64::from(rate);
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (n, x) in response.iter().enumerate() {
            re += f64::from(*x) * (w * n as f64).cos();
            im -= f64::from(*x) * (w * n as f64).sin();
        }
        (re.hypot(im)) as f32
    }

    /// Local minima at least 20 dB below the response's peak, 20 Hz..0.45·rate.
    fn notches(response: &[f32], rate: u32) -> Vec<f32> {
        let points = 1200;
        let (lo, hi) = (20.0_f32, 0.45 * rate as f32);
        let freqs: Vec<f32> = (0..points)
            .map(|i| lo * (hi / lo).powf(i as f32 / (points - 1) as f32))
            .collect();
        let mags: Vec<f32> = freqs
            .iter()
            .map(|&f| magnitude(response, f, rate))
            .collect();
        let peak = mags.iter().copied().fold(0.0, f32::max);
        (1..points - 1)
            .filter(|&i| mags[i] < mags[i - 1] && mags[i] <= mags[i + 1] && mags[i] < 0.1 * peak)
            .map(|i| freqs[i])
            .collect()
    }

    #[test]
    fn modfx_zero_mix_dry_unity() {
        for rate in RATES {
            for kind in [BuiltinEffectKind::Flanger, BuiltinEffectKind::Phaser] {
                for through_zero in [false, true] {
                    let mut effect = BuiltinEffect::new(kind);
                    effect.wet = 0.0;
                    effect.beat.flanger.through_zero = through_zero;
                    effect.beat.flanger.depth = 1.0;
                    effect.beat.flanger.feedback = 0.95;
                    effect.beat.phaser.feedback = -0.95;
                    let mut rack = EffectRack::prepare(&[effect], rate);
                    let latency = rack.latency_samples();
                    let expected = if kind == BuiltinEffectKind::Flanger && through_zero {
                        flanger_reference_frames(rate)
                    } else {
                        0
                    };
                    assert_eq!(latency, expected, "{kind:?} {rate}");
                    let input: Vec<f32> = (0..rate / 10)
                        .map(|n| ((n as f32) * 0.031).sin() * 0.4)
                        .collect();
                    for (n, x) in input.iter().enumerate() {
                        let y = rack.process(StereoFrame {
                            left: *x,
                            right: -0.5 * x,
                        });
                        let delayed = n.checked_sub(latency).map_or(0.0, |at| input[at]);
                        assert_eq!(
                            [y.left, y.right],
                            [delayed, -0.5 * delayed],
                            "{kind:?} {rate}"
                        );
                    }
                }
            }
            let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
            for mode in daw_core::AutoPanMode::ALL {
                for shape in daw_core::ModShape::ALL {
                    pan.beat.auto_pan.depth = 0.0;
                    pan.beat.auto_pan.mode = mode;
                    pan.beat.auto_pan.shape = shape;
                    pan.beat.auto_pan.sync = LfoSync::Free;
                    pan.beat.auto_pan.rate_hz = 20.0;
                    let mut rack = EffectRack::prepare(std::slice::from_ref(&pan), rate);
                    assert_eq!(rack.latency_samples(), 0);
                    for n in 0..rate / 10 {
                        let x = (n as f32 * 0.017).sin() * 0.7;
                        let y = rack.process(StereoFrame {
                            left: x,
                            right: 0.25 * x,
                        });
                        assert_eq!([y.left, y.right], [x, 0.25 * x], "{mode:?} {shape:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn flanger_through_zero_latency_matches_impulse() {
        for rate in RATES {
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            effect.beat.flanger.through_zero = true;
            effect.beat.flanger.depth = 0.0;
            effect.beat.flanger.feedback = 0.0;
            for mix in [0.0, 0.5, 1.0] {
                effect.wet = mix;
                let mut rack = EffectRack::prepare(std::slice::from_ref(&effect), rate);
                let reported = rack.latency_samples();
                assert_eq!(reported, flanger_reference_frames(rate));
                let out: Vec<StereoFrame> = (0..reported as u64 * 3)
                    .map(|n| rack.process(impulse(n)))
                    .collect();
                let (peak_at, peak) = out
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.left.abs().total_cmp(&b.1.left.abs()))
                    .unwrap();
                assert_eq!(
                    peak_at, reported,
                    "measured impulse delay, rate {rate} mix {mix}"
                );
                // At the reference, wet and dry coincide: one clean impulse.
                assert!((peak.left - 0.5).abs() < 1e-6 && (peak.right + 0.5).abs() < 1e-6);
                let energy: f32 = out.iter().map(|f| f.left * f.left).sum();
                assert!((energy - 0.25).abs() < 1e-6, "no second arrival, mix {mix}");
            }
            // The sweep crosses the reference: the wet delay goes both sides.
            effect.wet = 1.0;
            effect.beat.flanger.depth = 1.0;
            effect.beat.flanger.delay_ms = 10.0;
            let mut flanger = Flanger::new(&effect.param_values(), rate, RackTempo::default());
            let reference = flanger.reference as f32;
            let (mut below, mut above) = (false, false);
            for n in 0..u64::from(rate) * 4 {
                flanger.process(StereoFrame::default(), n);
                let lfo = (std::f32::consts::TAU * flanger.phase).sin();
                let frames = reference + 0.5 * 0.01 * rate as f32 * lfo;
                below |= frames < reference - 1.0;
                above |= frames > reference + 1.0;
            }
            assert!(below && above);
            // Without through-zero nothing is delayed and nothing reported.
            effect.beat.flanger.through_zero = false;
            assert_eq!(EffectRack::prepare(&[effect], rate).latency_samples(), 0);
        }
    }

    #[test]
    fn flanger_delay_range_comb_notches_and_bounded_feedback() {
        for rate in RATES {
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            effect.beat.flanger.depth = 0.0;
            effect.beat.flanger.feedback = 0.0;
            effect.wet = 1.0;
            for delay_ms in [0.1, 1.0, 10.0] {
                effect.beat.flanger.delay_ms = delay_ms;
                let mut unit = Flanger::new(&effect.param_values(), rate, RackTempo::default());
                let out: Vec<f32> = (0..u64::from(rate / 50))
                    .map(|n| unit.process(impulse(n), n).left)
                    .collect();
                let centroid: f32 = out
                    .iter()
                    .enumerate()
                    .map(|(n, x)| n as f32 * x)
                    .sum::<f32>()
                    / out.iter().sum::<f32>();
                let expected = (delay_ms * 0.001 * rate as f32).max(1.0);
                assert!(
                    (centroid - expected).abs() < 0.01,
                    "{delay_ms} ms at {rate}: {centroid}"
                );
            }
            // Equal mix: a comb with notches at odd multiples of 1/(2·delay).
            effect.wet = 0.5;
            effect.beat.flanger.delay_ms = 2.0;
            let mut unit = Flanger::new(&effect.param_values(), rate, RackTempo::default());
            let response: Vec<f32> = (0..4096)
                .map(|n| unit.process(impulse(n), n).left * 2.0)
                .collect();
            let delay = 0.002 * rate as f32;
            for k in 0..3 {
                let notch = (k as f32 + 0.5) * rate as f32 / delay;
                let peak = k as f32 * rate as f32 / delay + 1.0;
                assert!(magnitude(&response, notch, rate) < 0.02, "notch {k}");
                assert!(magnitude(&response, peak, rate) > 0.9, "peak {k}");
            }
            // ±95% feedback at the extremes stays finite and bounded.
            for feedback in [-0.95, 0.95] {
                for delay_ms in [0.1, 10.0] {
                    for through_zero in [false, true] {
                        effect.wet = 1.0;
                        effect.beat.flanger.depth = 1.0;
                        effect.beat.flanger.rate_hz = 20.0;
                        effect.beat.flanger.feedback = feedback;
                        effect.beat.flanger.delay_ms = delay_ms;
                        effect.beat.flanger.through_zero = through_zero;
                        let mut unit =
                            Flanger::new(&effect.param_values(), rate, RackTempo::default());
                        let mut peak = 0.0_f32;
                        for n in 0..u64::from(rate) * 2 {
                            let x = (n as f32 * 0.05).sin() * 0.5;
                            let y = unit.process(StereoFrame { left: x, right: x }, n);
                            assert!(y.left.is_finite() && y.right.is_finite());
                            peak = peak.max(y.left.abs()).max(y.right.abs());
                        }
                        assert!(peak < 12.0, "{feedback} {delay_ms} {through_zero}: {peak}");
                    }
                }
            }
        }
    }

    fn phaser_response(stages: u8, centre: f32, feedback: f32, rate: u32) -> Vec<f32> {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        effect.beat.phaser.stages = stages;
        effect.beat.phaser.centre_hz = centre;
        effect.beat.phaser.depth = 0.0;
        effect.beat.phaser.feedback = feedback;
        effect.wet = 0.5;
        let mut unit = Phaser::new(&effect.param_values(), rate, RackTempo::default());
        (0..16_384)
            .map(|n| unit.process(impulse(n), n).left * 2.0)
            .collect()
    }

    #[test]
    fn phaser_stage_notches_and_sync_survive_block_splits() {
        for rate in RATES {
            for stages in [2_u8, 4, 6, 8, 10, 12] {
                let found = notches(&phaser_response(stages, 800.0, 0.0, rate), rate);
                assert_eq!(
                    found.len(),
                    usize::from(stages / 2),
                    "{stages} stages at {rate}: {found:?}"
                );
            }
            // Two stages place their single notch exactly at the centre.
            let response = phaser_response(2, 1000.0, 0.0, rate);
            let found = notches(&response, rate);
            assert!((found[0] / 1000.0 - 1.0).abs() < 0.02, "{found:?}");
            assert!(magnitude(&response, 1000.0, rate) < 0.01);
            assert!(magnitude(&response, 30.0, rate) > 0.95);
        }
        // A synced phaser, through the rack, is identical whatever the block
        // size: the cycle follows the song position.
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        effect.beat.phaser.sync = LfoSync::L4;
        effect.beat.phaser.depth = 1.0;
        effect.beat.phaser.feedback = 0.7;
        effect.beat.phaser.stages = 12;
        let render = |block: usize| {
            let mut rack = EffectRack::prepare_with_tempo(
                std::slice::from_ref(&effect),
                48_000,
                RackTempo::default(),
            );
            let mut out = Vec::with_capacity(96_000);
            let mut position = 12_345_u64;
            while out.len() < 96_000 {
                rack.begin_block_at(position);
                let block = block.min(96_000 - out.len());
                for _ in 0..block {
                    let n = out.len() as f32;
                    let x = (n * 0.13).sin() * 0.3 + (n * 0.0071).sin() * 0.2;
                    out.push(rack.process(StereoFrame { left: x, right: x }));
                }
                position += block as u64;
            }
            out
        };
        let whole = render(96_000);
        for block in [1, 63, 512] {
            let split = render(block);
            assert_eq!(split.len(), whole.len());
            let first = split.iter().zip(&whole).position(|(a, b)| a != b);
            assert_eq!(first, None, "{block}-frame blocks differ");
        }
        // The same song position gives the same sweep a beat later.
        let quarter = 24_000;
        let mut a = Phaser::new(&effect.param_values(), 48_000, RackTempo::default());
        let mut b = Phaser::new(&effect.param_values(), 48_000, RackTempo::default());
        for n in 0..10_000 {
            let x = (n as f32 * 0.21).sin() * 0.3;
            let first = a.process(StereoFrame { left: x, right: x }, n);
            let second = b.process(StereoFrame { left: x, right: x }, n + 4 * quarter);
            assert!((first.left - second.left).abs() < 1e-6);
        }
    }

    #[test]
    fn phaser_stereo_offset_feedback_bounds_and_stage_glides() {
        for rate in RATES {
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::Phaser);
            effect.wet = 1.0;
            for (stereo, split) in [(0.0, false), (180.0, true)] {
                effect.beat.phaser.stereo_deg = stereo;
                let mut unit = Phaser::new(&effect.param_values(), rate, RackTempo::default());
                let mut separated = false;
                for n in 0..u64::from(rate) {
                    let x = (n as f32 * 0.07).sin() * 0.3;
                    let y = unit.process(StereoFrame { left: x, right: x }, n);
                    separated |= (y.left - y.right).abs() > 1e-3;
                }
                assert_eq!(separated, split, "stereo {stereo}");
            }
            for feedback in [-0.95, 0.95] {
                effect.beat.phaser.feedback = feedback;
                effect.beat.phaser.depth = 1.0;
                effect.beat.phaser.rate_hz = 20.0;
                effect.beat.phaser.stages = 12;
                let mut unit = Phaser::new(&effect.param_values(), rate, RackTempo::default());
                let mut peak = 0.0_f32;
                for n in 0..u64::from(rate) * 2 {
                    let x = if n % 4_800 < 2_400 { 0.5 } else { -0.5 };
                    let y = unit.process(StereoFrame { left: x, right: x }, n);
                    assert!(y.left.is_finite() && y.right.is_finite());
                    peak = peak.max(y.left.abs());
                }
                assert!(peak < 25.0, "{feedback} at {rate}: {peak}");
            }
        }
        // Changing the stage count glides instead of jumping.
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        effect.wet = 1.0;
        effect.beat.phaser.depth = 0.0;
        effect.beat.phaser.feedback = 0.0;
        let mut unit = Phaser::new(&effect.param_values(), 48_000, RackTempo::default());
        let tone = |n: u64| (n as f32 * 0.02).sin() * 0.5;
        let mut previous = 0.0;
        for n in 0..9_600 {
            if n == 4_800 {
                effect.beat.phaser.stages = 12;
                unit.retarget(&effect.param_values());
            }
            let y = unit
                .process(
                    StereoFrame {
                        left: tone(n),
                        right: tone(n),
                    },
                    n,
                )
                .left;
            if n > 10 {
                assert!((y - previous).abs() < 0.05, "step at {n}");
            }
            previous = y;
        }
    }

    #[test]
    fn auto_pan_shapes_modes_phase_and_sync() {
        // Every shape starts at zero and rises, peaks at a quarter cycle.
        for shape in daw_core::ModShape::ALL {
            assert!(mod_shape(shape, 0.0).abs() < 1e-6 || shape == ModShape::Square);
            assert!(mod_shape(shape, 0.2) > 0.0, "{shape:?}");
            assert!(mod_shape(shape, 0.7) < 0.0, "{shape:?}");
            for i in 0..1000 {
                let v = mod_shape(shape, i as f32 / 1000.0);
                assert!((-1.0..=1.0).contains(&v));
            }
        }
        assert!((mod_shape(ModShape::Triangle, 0.25) - 1.0).abs() < 1e-6);
        assert!((mod_shape(ModShape::Saw, 0.499) - 0.998).abs() < 1e-3);
        assert_eq!(AutoPan::targets(AutoPanMode::Pan, 1.0, 1.0), [0.0, 1.0]);
        assert_eq!(AutoPan::targets(AutoPanMode::Pan, 1.0, -1.0), [1.0, 0.0]);
        assert_eq!(AutoPan::targets(AutoPanMode::Pan, 0.5, 0.0), [1.0, 1.0]);
        assert_eq!(
            AutoPan::targets(AutoPanMode::Tremolo, 1.0, -1.0),
            [0.0, 0.0]
        );
        assert_eq!(AutoPan::targets(AutoPanMode::Tremolo, 0.5, 1.0), [1.0, 1.0]);

        // Synced to quarters at 120 BPM: a quarter is 24 000 frames at 48 kHz.
        let gains_at = |mode: AutoPanMode, shape: ModShape, phase_deg: f32, frame: u64| {
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
            effect.beat.auto_pan.mode = mode;
            effect.beat.auto_pan.shape = shape;
            effect.beat.auto_pan.sync = LfoSync::L4;
            effect.beat.auto_pan.depth = 1.0;
            effect.beat.auto_pan.phase_deg = phase_deg;
            let mut unit = AutoPan::new(&effect.param_values(), 48_000, RackTempo::default());
            let start = frame.saturating_sub(2_000);
            let mut last = StereoFrame::default();
            for n in start..=frame {
                last = unit.process(
                    StereoFrame {
                        left: 1.0,
                        right: 1.0,
                    },
                    n,
                );
            }
            [last.left, last.right]
        };
        // A quarter of the way into the beat a sine pans fully right.
        let [l, r] = gains_at(AutoPanMode::Pan, ModShape::Sine, 0.0, 24_000 * 3 + 6_000);
        assert!(l < 0.01 && (r - 1.0).abs() < 1e-3, "{l} {r}");
        // 180° of phase moves the same moment fully left.
        let [l, r] = gains_at(AutoPanMode::Pan, ModShape::Sine, 180.0, 24_000 * 3 + 6_000);
        assert!((l - 1.0).abs() < 1e-3 && r < 0.01, "{l} {r}");
        // Tremolo keeps both channels equal and dips at three quarters.
        let [l, r] = gains_at(
            AutoPanMode::Tremolo,
            ModShape::Triangle,
            0.0,
            24_000 + 18_000,
        );
        assert!(l < 0.01 && (l - r).abs() < 1e-6, "{l} {r}");
        // A square chop is smoothed: no output step above 0.1 on a DC input.
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        effect.beat.auto_pan.mode = AutoPanMode::Tremolo;
        effect.beat.auto_pan.shape = ModShape::Square;
        effect.beat.auto_pan.depth = 1.0;
        effect.beat.auto_pan.sync = LfoSync::L16;
        let mut unit = AutoPan::new(&effect.param_values(), 48_000, RackTempo::default());
        let mut previous = 1.0;
        let (mut low, mut high) = (1.0_f32, 0.0_f32);
        for n in 0..48_000 {
            let y = unit
                .process(
                    StereoFrame {
                        left: 1.0,
                        right: 1.0,
                    },
                    n,
                )
                .left;
            assert!((y - previous).abs() < 0.02, "click at {n}");
            low = low.min(y);
            high = high.max(y);
            previous = y;
        }
        assert!(low < 0.01 && high > 0.99);
    }

    #[test]
    fn modulation_rate_changes_stay_continuous() {
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let mut effect = BuiltinEffect::new(kind);
            effect.beat.flanger.sync = LfoSync::Free;
            effect.beat.phaser.sync = LfoSync::Free;
            effect.beat.auto_pan.sync = LfoSync::Free;
            effect.beat.flanger.feedback = 0.0;
            effect.beat.phaser.feedback = 0.0;
            let bank = std::sync::Arc::new(crate::params::EffectParams::from_effect(&effect));
            let mut rack =
                EffectRack::prepare_shared(std::slice::from_ref(&effect), 48_000, |_, _| {
                    bank.clone()
                });
            let mut free = [0.0_f32; 2];
            let tone = |n: usize| (n as f32 * 0.01).sin() * 0.5;
            let mut previous = StereoFrame::default();
            for n in 0..48_000 {
                if n == 24_000 {
                    bank.set(P::LfoHz.index(), 20.0);
                }
                if n % 256 == 0 {
                    rack.begin_block_at(n as u64);
                }
                let y = rack.process(StereoFrame {
                    left: tone(n),
                    right: tone(n),
                });
                if n > 0 {
                    free[0] = free[0].max((y.left - previous.left).abs());
                    free[1] = free[1].max((y.right - previous.right).abs());
                }
                previous = y;
            }
            assert!(free[0] < 0.08 && free[1] < 0.08, "{kind:?}: {free:?}");
        }
    }

    #[test]
    fn phaser_odd_stage_counts_place_the_expected_number_of_notches() {
        // Every integer stage count 2..=12 is selectable. Even orders place
        // N/2 notches in the sweep; odd orders place (N-1)/2 below Nyquist
        // and their final cancellation at Nyquist itself.
        for stages in [3_u8, 5, 7, 9, 11] {
            let found = notches(&phaser_response(stages, 800.0, 0.0, 48_000), 48_000);
            assert_eq!(
                found.len(),
                usize::from(stages / 2),
                "{stages} stages: {found:?}"
            );
        }
    }

    #[test]
    fn modulation_synced_timing_survives_block_splits_for_every_device() {
        fn render(
            effect: &BuiltinEffect,
            block: usize,
            frames: usize,
            start: u64,
        ) -> Vec<StereoFrame> {
            let mut rack = EffectRack::prepare_with_tempo(
                std::slice::from_ref(effect),
                48_000,
                RackTempo::default(),
            );
            let mut out = Vec::with_capacity(frames);
            let mut done = 0;
            while done < frames {
                rack.begin_block_at(start + done as u64);
                let count = block.min(frames - done);
                for i in 0..count {
                    let k = (done + i) as f32;
                    let left = (k * 0.11).sin() * 0.3 + (k * 0.013).cos() * 0.2;
                    let right = -0.6 * left + (k * 0.05).sin() * 0.1;
                    out.push(rack.process(StereoFrame { left, right }));
                }
                done += count;
            }
            out
        }

        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.beat.flanger.sync = LfoSync::L4;
        flanger.beat.flanger.depth = 0.8;
        flanger.beat.flanger.delay_ms = 3.0;
        flanger.beat.flanger.feedback = 0.6;
        flanger.wet = 0.7;
        let mut through_zero = flanger.clone();
        through_zero.beat.flanger.through_zero = true;
        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser.beat.phaser.sync = LfoSync::L4;
        phaser.beat.phaser.stages = 9;
        phaser.beat.phaser.depth = 0.7;
        phaser.beat.phaser.feedback = 0.5;
        phaser.beat.phaser.stereo_deg = 120.0;
        phaser.wet = 0.6;
        let mut auto_pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        auto_pan.beat.auto_pan.sync = LfoSync::L4;
        auto_pan.beat.auto_pan.mode = AutoPanMode::Pan;
        auto_pan.beat.auto_pan.shape = ModShape::Triangle;
        auto_pan.beat.auto_pan.depth = 0.8;
        auto_pan.beat.auto_pan.phase_deg = 45.0;

        for (name, effect) in [
            ("flanger", flanger),
            ("flanger through-zero", through_zero),
            ("phaser", phaser),
            ("auto pan", auto_pan),
        ] {
            let start = 12_345_u64;
            let base = render(&effect, 4_000, 4_000, start);
            for block in [1, 63, 512] {
                assert_eq!(
                    render(&effect, block, 4_000, start),
                    base,
                    "{name}: {block}-frame blocks changed the render"
                );
            }
            // One quarter note at 120 BPM / 48 kHz is 24 000 frames: a
            // fresh rack at the next quarter must play the same sweep.
            let later = render(&effect, 512, 600, start + 24_000);
            let max_diff = base[..600]
                .iter()
                .zip(&later)
                .map(|(a, b)| (a.left - b.left).abs().max((a.right - b.right).abs()))
                .fold(0.0_f32, f32::max);
            assert!(
                max_diff < 1e-4,
                "{name}: phase periodicity drift {max_diff}"
            );
        }
    }

    #[test]
    fn modulation_out_of_range_and_non_finite_saved_values_clamp() {
        fn run(effect: &BuiltinEffect, frames: usize) -> Vec<StereoFrame> {
            let mut rack = EffectRack::prepare(std::slice::from_ref(effect), 48_000);
            (0..frames)
                .map(|n| {
                    let k = n as f32;
                    let x = (k * 0.09).sin() * 0.4;
                    rack.process(StereoFrame {
                        left: x,
                        right: -0.7 * x + (k * 0.031).cos() * 0.1,
                    })
                })
                .collect()
        }
        let frames = 4_800;

        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.beat.flanger.delay_ms = 1_000.0;
        flanger.beat.flanger.feedback = 12.0;
        flanger.beat.flanger.depth = 9.0;
        flanger.beat.flanger.rate_hz = -4.0;
        flanger.beat.flanger.through_zero = true;
        flanger.wet = 4.0;
        let mut flanger_clamped = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger_clamped.beat.flanger.delay_ms = 10.0;
        flanger_clamped.beat.flanger.feedback = 0.95;
        flanger_clamped.beat.flanger.depth = 1.0;
        flanger_clamped.beat.flanger.rate_hz = 0.05;
        flanger_clamped.beat.flanger.through_zero = true;
        flanger_clamped.wet = 1.0;
        let bad = run(&flanger, frames);
        assert!(
            bad.iter()
                .all(|f| f.left.is_finite() && f.right.is_finite())
        );
        assert_eq!(bad, run(&flanger_clamped, frames), "flanger bounds");

        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser.beat.phaser.stages = 255;
        phaser.beat.phaser.centre_hz = -900.0;
        phaser.beat.phaser.feedback = 40.0;
        phaser.beat.phaser.stereo_deg = 999.0;
        phaser.beat.phaser.depth = 50.0;
        phaser.beat.phaser.rate_hz = 0.0;
        phaser.wet = 2.0;
        let mut phaser_clamped = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser_clamped.beat.phaser.stages = 12;
        phaser_clamped.beat.phaser.centre_hz = 100.0;
        phaser_clamped.beat.phaser.feedback = 0.95;
        phaser_clamped.beat.phaser.stereo_deg = 180.0;
        phaser_clamped.beat.phaser.depth = 1.0;
        phaser_clamped.beat.phaser.rate_hz = 0.05;
        phaser_clamped.wet = 1.0;
        let bad = run(&phaser, frames);
        assert!(
            bad.iter()
                .all(|f| f.left.is_finite() && f.right.is_finite())
        );
        assert_eq!(bad, run(&phaser_clamped, frames), "phaser bounds");

        let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        pan.beat.auto_pan.mode = AutoPanMode::Pan;
        pan.beat.auto_pan.shape = ModShape::Saw;
        pan.beat.auto_pan.depth = 99.0;
        pan.beat.auto_pan.phase_deg = 999.0;
        pan.beat.auto_pan.rate_hz = 0.0;
        let mut pan_clamped = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        pan_clamped.beat.auto_pan.mode = AutoPanMode::Pan;
        pan_clamped.beat.auto_pan.shape = ModShape::Saw;
        pan_clamped.beat.auto_pan.depth = 1.0;
        pan_clamped.beat.auto_pan.phase_deg = 360.0;
        pan_clamped.beat.auto_pan.rate_hz = 0.05;
        let bad = run(&pan, frames);
        assert!(
            bad.iter()
                .all(|f| f.left.is_finite() && f.right.is_finite())
        );
        assert_eq!(bad, run(&pan_clamped, frames), "auto pan bounds");

        // Non-finite stored controls fall back to metadata defaults.
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let mut broken = BuiltinEffect::new(kind);
            broken.beat.flanger.delay_ms = f32::NAN;
            broken.beat.flanger.feedback = f32::INFINITY;
            broken.beat.flanger.depth = f32::NEG_INFINITY;
            broken.beat.flanger.rate_hz = f32::NAN;
            broken.beat.phaser.centre_hz = f32::NAN;
            broken.beat.phaser.feedback = f32::INFINITY;
            broken.beat.phaser.stereo_deg = f32::NAN;
            broken.beat.phaser.depth = f32::NAN;
            broken.beat.auto_pan.phase_deg = f32::NAN;
            broken.beat.auto_pan.depth = f32::INFINITY;
            broken.beat.auto_pan.rate_hz = f32::NAN;
            broken.wet = f32::NAN;
            let bad = run(&broken, 1_200);
            assert!(
                bad.iter()
                    .all(|f| f.left.is_finite() && f.right.is_finite()),
                "{kind:?}"
            );
            assert_eq!(
                bad,
                run(&BuiltinEffect::new(kind), 1_200),
                "{kind:?} non-finite values should match defaults"
            );
        }
    }

    #[test]
    fn modulation_channels_stay_independent_and_phaser_stereo_offsets_only_the_right() {
        let check = |mut effect: BuiltinEffect, name: &str| {
            effect.wet = 0.7;
            let mut rack = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
            let mut nonzero = false;
            for n in 0..4_800 {
                let x = ((n as f32) * 0.13).sin() * 0.35;
                let y = rack.process(StereoFrame {
                    left: x,
                    right: -0.5 * x,
                });
                nonzero |= y.left.abs() > 1e-5;
                assert!(
                    (y.right + 0.5 * y.left).abs() < 1e-5,
                    "{name}: channel bleed at {n}: {} {}",
                    y.left,
                    y.right
                );
            }
            assert!(nonzero, "{name}");
        };
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.beat.flanger.depth = 0.8;
        flanger.beat.flanger.feedback = 0.6;
        flanger.wet = 0.7;
        check(flanger, "flanger");
        let mut through_zero = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        through_zero.beat.flanger.depth = 0.8;
        through_zero.beat.flanger.feedback = 0.6;
        through_zero.beat.flanger.through_zero = true;
        check(through_zero, "flanger through-zero");
        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser.beat.phaser.stereo_deg = 0.0;
        phaser.beat.phaser.depth = 0.7;
        phaser.beat.phaser.feedback = 0.4;
        phaser.wet = 0.5;
        check(phaser, "phaser stereo 0");
        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser.beat.phaser.stereo_deg = 180.0;
        phaser.beat.phaser.depth = 0.7;
        phaser.wet = 0.8;
        let mut rack = EffectRack::prepare(&[phaser], 48_000);
        let mut separated = false;
        for n in 0..4_800 {
            let x = ((n as f32) * 0.07).sin() * 0.3;
            let y = rack.process(StereoFrame { left: x, right: x });
            separated |= (y.left - y.right).abs() > 1e-3;
        }
        assert!(separated, "phaser 180 degrees must separate a mono source");
    }
}

#[cfg(test)]
mod rack_timeline_tests {
    use super::*;
    use daw_core::time::{MusicalTime, TempoMap, TempoTimeline};

    fn expected_bar_phase(tick: f64, changes: &[(u32, TimeSignature)], sync: LfoSync) -> f64 {
        let mut bar = 0_u64;
        let mut start_tick = 0.0;
        let mut meter = TimeSignature::default();
        for &(change_bar, change_meter) in changes {
            let change_bar = u64::from(change_bar);
            let change_tick = start_tick + (change_bar - bar) as f64 * bar_ticks(meter) as f64;
            if tick < change_tick {
                break;
            }
            bar = change_bar;
            start_tick = change_tick;
            meter = change_meter;
        }

        let bar_len = bar_ticks(meter) as f64;
        let elapsed_bars = ((tick - start_tick) / bar_len).floor().max(0.0) as u64;
        bar += elapsed_bars;
        start_tick += elapsed_bars as f64 * bar_len;
        let within_bar = (tick - start_tick) / bar_len;
        let period_bars = match sync {
            LfoSync::Bar => 1.0,
            LfoSync::Bars2 => 2.0,
            LfoSync::Bars4 => 4.0,
            _ => unreachable!(),
        };
        ((bar as f64 + within_bar) / period_bars).rem_euclid(1.0)
    }

    #[test]
    fn rack_timeline_quarter_sync_tracks_tempo_steps_ramps_and_meter_changes() {
        const RATE: u32 = 48_000;
        let mut step_map = TempoMap::new(daw_core::Tempo::from_bpm(120.0).unwrap());
        step_map
            .insert(
                MusicalTime::from_ticks(480),
                daw_core::Tempo::from_bpm(60.0).unwrap(),
            )
            .unwrap();
        let mut ramp_map = TempoMap::new(daw_core::Tempo::from_bpm(120.0).unwrap());
        ramp_map
            .insert(
                MusicalTime::from_ticks(3_840),
                daw_core::Tempo::from_bpm(60.0).unwrap(),
            )
            .unwrap();
        assert!(ramp_map.set_ramp(MusicalTime::ZERO, true));
        let meter_map = TempoMap::new(daw_core::Tempo::from_bpm(120.0).unwrap());
        let meter_changes = [(1_u32, TimeSignature::new(3, 4).unwrap())];
        let cases: [(&TempoMap, &[(u32, TimeSignature)]); 3] = [
            (&step_map, &[]),
            (&ramp_map, &[]),
            (&meter_map, &meter_changes),
        ];
        for (map, changes) in cases {
            let timeline = RackTimeline::new(map, RATE, TimeSignature::default(), changes).unwrap();
            let tempo = TempoTimeline::new(map, RATE).unwrap();
            for position in [
                0_u64, 1_234, 24_000, 25_000, 48_000, 73_000, 119_999, 145_000,
            ] {
                assert_eq!(timeline.lfo_phase(position, LfoSync::Free), None);
                let (tick, _) = tempo.position_at_frame(position as f64);
                for sync in [LfoSync::L16, LfoSync::L8, LfoSync::L4, LfoSync::L2] {
                    let quarters = sync.quarters(4.0).unwrap() as f64;
                    let expected = (tick / PPQ as f64 / quarters).rem_euclid(1.0);
                    let actual = timeline.lfo_phase(position, sync).unwrap();
                    assert!(
                        (actual - expected).abs() < 1e-9,
                        "position {position} {sync:?}: expected {expected}, got {actual}"
                    );
                }
                for sync in [LfoSync::Bar, LfoSync::Bars2, LfoSync::Bars4] {
                    let expected = expected_bar_phase(tick, changes, sync);
                    let actual = timeline.lfo_phase(position, sync).unwrap();
                    assert!(
                        (actual - expected).abs() < 1e-9,
                        "position {position} {sync:?}: expected {expected}, got {actual}"
                    );
                }
            }
        }
    }

    #[test]
    fn equivalent_bar_and_quarter_syncs_agree_at_non_integral_frame_boundaries() {
        const RATE: u32 = 48_000;
        let map = TempoMap::new(daw_core::Tempo::from_bpm(110.0).unwrap());
        let meter = TimeSignature::new(1, 4).unwrap();
        let timeline = RackTimeline::new(&map, RATE, meter, &[]).unwrap();
        // 4 quarters at 110 BPM last 104727.27... frames; frame_at_tick maps
        // tick 3840 to frame 104727. The snapped tick must be shared by all
        // sync divisions, not only Bar/Bars.
        let boundary = (4.0 * 60.0 / 110.0 * RATE as f64).floor() as u64;
        assert_eq!(boundary, 104_727);
        let ticks_per_frame = 110.0 * PPQ as f64 / (60.0 * RATE as f64);
        let continuous_phase = |frame: u64, ticks_per_cycle: f64| {
            (frame as f64 * ticks_per_frame / ticks_per_cycle).rem_euclid(1.0)
        };
        for (frame, snapped) in [
            (boundary - 1, false),
            (boundary, true),
            (boundary + 1, false),
        ] {
            for (sync, ticks_per_cycle) in [
                (LfoSync::L16, 240.0),
                (LfoSync::L8, 480.0),
                (LfoSync::L4, 960.0),
                (LfoSync::L2, 1920.0),
                (LfoSync::Bar, 960.0),
                (LfoSync::Bars2, 1920.0),
                (LfoSync::Bars4, 3840.0),
            ] {
                let expected = if snapped {
                    0.0
                } else {
                    continuous_phase(frame, ticks_per_cycle)
                };
                let actual = timeline.lfo_phase(frame, sync).unwrap();
                assert!(
                    (actual - expected).abs() < 1e-12,
                    "frame {frame} {sync:?}: expected {expected}, got {actual}"
                );
            }
            let bar = timeline.lfo_phase(frame, LfoSync::Bar).unwrap();
            let quarter = timeline.lfo_phase(frame, LfoSync::L4).unwrap();
            assert!(
                (bar - quarter).abs() < 1e-12,
                "frame {frame}: Bar {bar} != L4 {quarter}"
            );
            let bars2 = timeline.lfo_phase(frame, LfoSync::Bars2).unwrap();
            let half = timeline.lfo_phase(frame, LfoSync::L2).unwrap();
            assert!(
                (bars2 - half).abs() < 1e-12,
                "frame {frame}: Bars2 {bars2} != L2 {half}"
            );
        }
    }

    #[test]
    fn rack_timeline_bar_divisions_use_actual_bar_start_and_boundaries() {
        let map = TempoMap::new(daw_core::Tempo::from_bpm(120.0).unwrap());
        let changes = [(1_u32, TimeSignature::new(3, 4).unwrap())];
        let changed = RackTimeline::new(&map, 48_000, TimeSignature::default(), &changes).unwrap();
        for (frame, sync, expected) in [
            (24_000, LfoSync::Bar, 0.25),
            (24_000, LfoSync::Bars2, 0.125),
            (24_000, LfoSync::Bars4, 0.0625),
            (72_000, LfoSync::Bar, 0.75),
            (72_000, LfoSync::Bars2, 0.375),
            (72_000, LfoSync::Bars4, 0.1875),
            (114_000, LfoSync::Bar, 0.25),
            (114_000, LfoSync::Bars2, 0.625),
            (114_000, LfoSync::Bars4, 0.3125),
            (150_000, LfoSync::Bar, 0.75),
            (150_000, LfoSync::Bars2, 0.875),
            (150_000, LfoSync::Bars4, 0.4375),
            (6_000, LfoSync::Bar, 0.0625),
            (6_000, LfoSync::Bars2, 0.03125),
            (6_000, LfoSync::Bars4, 0.015625),
            (0, LfoSync::Bar, 0.0),
            (0, LfoSync::Bars2, 0.0),
            (0, LfoSync::Bars4, 0.0),
            (96_000, LfoSync::Bar, 0.0),
            (96_000, LfoSync::Bars2, 0.5),
            (96_000, LfoSync::Bars4, 0.25),
            (168_000, LfoSync::Bar, 0.0),
            (168_000, LfoSync::Bars2, 0.0),
            (168_000, LfoSync::Bars4, 0.5),
            (95_999, LfoSync::Bar, 3_839.96 / 3_840.0),
            (95_999, LfoSync::Bars2, 3_839.96 / 3_840.0 / 2.0),
            (95_999, LfoSync::Bars4, 3_839.96 / 3_840.0 / 4.0),
        ] {
            let actual = changed.lfo_phase(frame, sync).unwrap();
            assert!(
                (actual - expected).abs() < 1e-9,
                "changed meter frame {frame} {sync:?}: expected {expected}, got {actual}"
            );
        }
        let fixed = RackTimeline::new(&map, 48_000, TimeSignature::default(), &[]).unwrap();
        for (frame, sync, expected) in [
            (24_000, LfoSync::Bar, 0.25),
            (24_000, LfoSync::Bars2, 0.125),
            (24_000, LfoSync::Bars4, 0.0625),
            (72_000, LfoSync::Bar, 0.75),
            (72_000, LfoSync::Bars2, 0.375),
            (72_000, LfoSync::Bars4, 0.1875),
            (96_000, LfoSync::Bar, 0.0),
            (96_000, LfoSync::Bars2, 0.5),
            (96_000, LfoSync::Bars4, 0.25),
            (168_000, LfoSync::Bar, 0.75),
            (168_000, LfoSync::Bars2, 0.875),
            (168_000, LfoSync::Bars4, 0.4375),
        ] {
            let actual = fixed.lfo_phase(frame, sync).unwrap();
            assert!(
                (actual - expected).abs() < 1e-9,
                "fixed meter frame {frame} {sync:?}: expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn rack_timeline_falls_back_to_opening_tempo_when_absent() {
        let opening = RackTempo {
            bpm: 120.0,
            quarters_per_bar: 4.0,
        };
        // L4 at 120 bpm: one quarter = 0.5 s = 24_000 frames.
        // 36_000 frames is 1.5 periods, so the expected phase is 0.5.
        let phase = synced_lfo_phase(36_000, LfoSync::L4, opening, 48_000.0, None).unwrap();
        assert!((phase - 0.5).abs() < 1e-9, "got {phase}");
    }
}
