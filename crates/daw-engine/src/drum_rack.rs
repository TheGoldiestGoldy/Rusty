// SPDX-License-Identifier: GPL-3.0-or-later
//! DRUM RACK: four banks of one-shot sample pads rendered on the audio thread.
//!
//! Each pad holds an immutable sample buffer (`Arc<[StereoFrame]>`) decoded or
//! synthesized off the audio thread at the project sample rate. Pad gain, pan,
//! tune, decay, choke group and mute live in a [`DrumRackShared`] block of
//! relaxed atomics, so knob edits reach running voices without a graph
//! rebuild. Swapping a pad's sample rebuilds the graph.
//!
//! Realtime rules: `render` and the MIDI entry points never allocate, lock,
//! block or free. Voices are a fixed array; when a pad already plays four
//! voices the oldest one fades out over a few milliseconds instead of being
//! cut, and choke groups fade their victims the same way.

use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use crate::{graph::StereoFrame, instruments::Instrument};

/// Pads in the legacy constructor and in each bank.
pub const PADS: usize = daw_core::DRUM_PADS;
const TOTAL_PADS: usize = daw_core::drum_rack::DRUM_TOTAL_PADS;
const LAYERS: usize = daw_core::drum_rack::DRUM_LAYERS;
use daw_core::drum_rack::{DrumBank, DrumLayerMode};
/// Voices one pad may play at once before the oldest is stolen.
pub const VOICES_PER_PAD: usize = 4;
/// Slots per pad: the live voices plus one for a fading, stolen voice.
const SLOTS_PER_PAD: usize = VOICES_PER_PAD + 1;
const PAD_FIELDS: usize = daw_core::rack_params::DrumField::COUNT;
const CELLS: usize = TOTAL_PADS * PAD_FIELDS;
/// Fade used when a voice is stolen, choked or muted (seconds).
const STEAL_FADE_S: f32 = 0.003;
const CHOKE_FADE_S: f32 = 0.006;
/// Short fade over the last samples of a buffer so truncated one-shots never
/// end on a step.
const END_FADE_FRAMES: f64 = 96.0;
/// Level below which a decaying voice is silent (-80 dB).
const SILENT: f32 = 1.0e-4;
/// Pitch-bend range in semitones for every pad.
pub const BEND_RANGE_ST: f32 = 2.0;

/// UI-to-audio parameter cells: relaxed `f32` atomics plus a generation
/// counter. The audio thread compares the generation once per render call
/// and reloads every value only when it changed. A torn read during a
/// concurrent store is corrected on the next call because the generation
/// moves again.
#[derive(Debug)]
pub struct ParamCells<const N: usize> {
    values: [AtomicU32; N],
    generation: AtomicU32,
}

impl<const N: usize> ParamCells<N> {
    pub fn new(values: [f32; N]) -> Self {
        Self {
            values: core::array::from_fn(|index| AtomicU32::new(values[index].to_bits())),
            generation: AtomicU32::new(1),
        }
    }

    pub fn store(&self, values: &[f32; N]) {
        for (cell, value) in self.values.iter().zip(values) {
            cell.store(value.to_bits(), Ordering::Relaxed);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn load(&self) -> [f32; N] {
        core::array::from_fn(|index| f32::from_bits(self.values[index].load(Ordering::Relaxed)))
    }
}

/// Playback settings of one pad, as the audio thread uses them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumPadParams {
    pub note: u8,
    /// Linear gain, 0..=2.
    pub gain: f32,
    /// -1 (left) ..= 1 (right).
    pub pan: f32,
    /// Semitones, -24..=24.
    pub tune_st: f32,
    /// Seconds to -60 dB; 0 plays the whole sample.
    pub decay_s: f32,
    /// Choke group 1..=8, or 0 for none.
    pub choke: u8,
    pub muted: bool,
}

impl DrumPadParams {
    pub fn from_pad(pad: &daw_core::DrumPad) -> Self {
        Self {
            note: pad.note.min(127),
            gain: pad.gain.clamp(0.0, 2.0),
            pan: pad.pan.clamp(-1.0, 1.0),
            tune_st: pad.tune_st.clamp(-24.0, 24.0),
            decay_s: pad.decay_s.clamp(0.0, 10.0),
            choke: pad.choke.unwrap_or(0).min(8),
            muted: pad.muted,
        }
    }
}

/// Live control values for all banks. Bank A parameter indices are unchanged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumRackParams {
    pub pads: [DrumPadParams; TOTAL_PADS],
}

impl Default for DrumRackParams {
    fn default() -> Self {
        Self::from_state(&daw_core::DrumRackState::default())
    }
}

impl DrumRackParams {
    pub fn from_state(state: &daw_core::DrumRackState) -> Self {
        Self {
            pads: core::array::from_fn(|index| {
                let bank = DrumBank::ALL[index / PADS];
                let slot = index % PADS;
                let note = daw_core::DRUM_FIRST_NOTE + index as u8;
                let mut value = DrumPadParams::from_pad(
                    state
                        .pad(bank, slot)
                        .unwrap_or(&daw_core::DrumPad::empty(note)),
                );
                if bank != DrumBank::A {
                    value.note = note;
                }
                value
            }),
        }
    }

    fn to_cells(self) -> [f32; CELLS] {
        let mut cells = [0.0; CELLS];
        for (index, pad) in self.pads.iter().enumerate() {
            let base = index * PAD_FIELDS;
            use daw_core::rack_params::DrumField as F;
            cells[base + F::Note as usize] = f32::from(pad.note);
            cells[base + F::Gain as usize] = pad.gain;
            cells[base + F::Pan as usize] = pad.pan;
            cells[base + F::Tune as usize] = pad.tune_st;
            cells[base + F::Decay as usize] = pad.decay_s;
            cells[base + F::Choke as usize] = f32::from(pad.choke);
            cells[base + F::Muted as usize] = if pad.muted { 1.0 } else { 0.0 };
        }
        cells
    }

    fn from_cells(cells: &[f32; CELLS]) -> Self {
        Self {
            pads: core::array::from_fn(|index| {
                let base = index * PAD_FIELDS;
                use daw_core::rack_params::DrumField as F;
                DrumPadParams {
                    note: cells[base + F::Note as usize].clamp(0.0, 127.0) as u8,
                    gain: cells[base + F::Gain as usize],
                    pan: cells[base + F::Pan as usize],
                    tune_st: cells[base + F::Tune as usize],
                    decay_s: cells[base + F::Decay as usize],
                    choke: cells[base + F::Choke as usize].clamp(0.0, 8.0) as u8,
                    muted: cells[base + F::Muted as usize] >= 0.5,
                }
            }),
        }
    }
}

/// State shared between the UI and every rack instance of one track: pad
/// parameters going in, per-pad hit counters (for the pad LEDs) coming out.
#[derive(Debug)]
pub struct DrumRackShared {
    params: ParamCells<CELLS>,
    hits: [AtomicU32; TOTAL_PADS],
}

pub type DrumRackHandle = Arc<DrumRackShared>;

impl DrumRackShared {
    pub fn new(params: DrumRackParams) -> DrumRackHandle {
        crate::process::shared(|| {
            Arc::new(Self {
                params: ParamCells::new(params.to_cells()),
                hits: core::array::from_fn(|_| AtomicU32::new(0)),
            })
        })
    }

    pub fn set_params(&self, params: DrumRackParams) {
        self.params.store(&params.to_cells());
    }

    pub fn params(&self) -> DrumRackParams {
        DrumRackParams::from_cells(&self.params.load())
    }

    /// How many times `pad` has been triggered. The UI lights a pad's LED
    /// when this changes.
    pub fn hits(&self, pad: usize) -> u32 {
        self.hits
            .get(pad)
            .map_or(0, |count| count.load(Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PadVoice {
    active: bool,
    pad: u8,
    positions: [f64; LAYERS],
    layer_mask: u8,
    velocity: f32,
    env: f32,
    /// 1 while playing; ramps to 0 when stolen, choked or muted.
    fade: f32,
    fade_step: f32,
    age: u64,
}

impl PadVoice {
    fn fading(&self) -> bool {
        self.fade_step > 0.0
    }

    fn start_fade(&mut self, step: f32) {
        if self.active && !self.fading() {
            self.fade_step = step;
        }
    }
}

/// Four-point, third-order Hermite interpolation.
#[inline]
pub(crate) fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * t + c2) * t + c1) * t + x0
}

/// Read `frames` at a fractional position; outside the buffer is silence.
#[inline]
pub(crate) fn read_interpolated(frames: &[StereoFrame], pos: f64) -> StereoFrame {
    let index = pos.floor();
    let t = (pos - index) as f32;
    let index = index as isize;
    let at = |offset: isize| {
        let i = index + offset;
        if i < 0 || i as usize >= frames.len() {
            StereoFrame::ZERO
        } else {
            frames[i as usize]
        }
    };
    let (a, b, c, d) = (at(-1), at(0), at(1), at(2));
    StereoFrame {
        left: hermite(a.left, b.left, c.left, d.left, t),
        right: hermite(a.right, b.right, c.right, d.right, t),
    }
}

/// One-pole smoother coefficient for a time constant in seconds.
pub(crate) fn smoothing(sample_rate: f32, seconds: f32) -> f32 {
    1.0 - (-1.0 / (seconds * sample_rate).max(1.0)).exp()
}

/// Balance pan law: unity at centre, the far side falls to silence.
pub(crate) fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
}

/// Prepare the playable span on the control thread. Fades follow playback
/// direction and overlap multiplicatively when the span is shorter than both.
pub fn prepare_drum_sample(
    frames: Arc<[StereoFrame]>,
    pad: &daw_core::DrumPad,
    start: u64,
    rate: u32,
) -> Arc<[StereoFrame]> {
    if !pad.has_sample_edits() {
        return frames;
    }
    let _shared = crate::process::shared_scope();
    let frames = &frames[start.min(frames.len() as u64) as usize..];
    let len = frames.len();
    let [fade_in, fade_out] = pad.fade_frames(rate, len);
    let curve = daw_core::CrossfadeCurve::Linear;
    (0..len)
        .map(|index| {
            let from_end = len - 1 - index;
            let source = if pad.reversed { from_end } else { index };
            let gain_in = crate::graph::fade_shape(index as u64, 0, fade_in as u64, curve, false);
            let gain_out =
                crate::graph::fade_shape(from_end as u64, 0, fade_out as u64, curve, false);
            frames[source].scaled(gain_in * gain_out)
        })
        .collect()
}

#[test]
fn pad_sample_edits_reverse_the_playable_span_before_applying_fades() {
    let source: Arc<[StereoFrame]> = (1..=7)
        .map(|value| StereoFrame {
            left: value as f32,
            right: -value as f32,
        })
        .collect();
    let mut pad = daw_core::DrumPad::empty(36);
    assert!(Arc::ptr_eq(
        &source,
        &prepare_drum_sample(Arc::clone(&source), &pad, 0, 1000)
    ));
    pad.reversed = true;
    pad.fade_in_ms = 2;
    pad.fade_out_ms = 2;
    let edited = prepare_drum_sample(Arc::clone(&source), &pad, 2, 1000);
    assert_eq!(
        edited.iter().map(|frame| frame.left).collect::<Vec<_>>(),
        [0.0, 3.0, 5.0, 2.0, 0.0]
    );
    assert!(edited.iter().all(|frame| frame.left == -frame.right));
    assert!(prepare_drum_sample(source, &pad, u64::MAX, 1000).is_empty());
}

/// A prepared layer. Audio may be absent while the control thread loads it.
pub struct DrumLayerAudio {
    frames: Option<Arc<[StereoFrame]>>,
    gain: f32,
    rate: f64,
    start: f64,
    velocity: std::ops::RangeInclusive<u8>,
}

impl DrumLayerAudio {
    pub fn new(
        frames: Option<Arc<[StereoFrame]>>,
        gain: f32,
        tune_st: f32,
        start: u64,
        velocity: std::ops::RangeInclusive<u8>,
    ) -> Self {
        Self {
            frames,
            gain: if gain.is_finite() {
                gain.clamp(0.0, 2.0)
            } else {
                1.0
            },
            rate: if tune_st.is_finite() {
                2.0_f64.powf(f64::from(tune_st.clamp(-24.0, 24.0)) / 12.0)
            } else {
                1.0
            },
            start: start as f64,
            velocity,
        }
    }

    fn playable(&self) -> bool {
        self.frames
            .as_ref()
            .is_some_and(|frames| self.start < frames.len() as f64)
    }
}

#[derive(Default)]
pub struct DrumPadAudio {
    pub mode: DrumLayerMode,
    pub layers: [Option<DrumLayerAudio>; LAYERS],
}

impl DrumPadAudio {
    pub fn single(frames: Option<Arc<[StereoFrame]>>) -> Self {
        Self {
            mode: DrumLayerMode::Stack,
            layers: [
                frames.map(|frames| DrumLayerAudio::new(Some(frames), 1.0, 0.0, 0, 1..=127)),
                None,
                None,
                None,
            ],
        }
    }

    fn selection(&self, velocity: u8) -> (u8, [f64; LAYERS]) {
        let mut mask = 0;
        let mut positions = [0.0; LAYERS];
        for (index, layer) in self.layers.iter().enumerate() {
            let Some(layer) = layer else { continue };
            if self.mode == DrumLayerMode::VelocitySplit && !layer.velocity.contains(&velocity) {
                continue;
            }
            if layer.playable() {
                mask |= 1 << index;
                positions[index] = layer.start;
            }
            if self.mode == DrumLayerMode::VelocitySplit {
                break;
            }
        }
        (mask, positions)
    }
}

/// The DRUM RACK instrument. Build it on the control thread with
/// [`DrumRackInstrument::new`]; render it on the audio thread.
pub struct DrumRackInstrument {
    sample_rate: f32,
    samples: [DrumPadAudio; TOTAL_PADS],
    shared: DrumRackHandle,
    seen_generation: u32,
    params: DrumRackParams,
    overrides: [Option<f32>; CELLS],
    manual_cells: [f32; CELLS],
    note_map: [u8; 128],
    pad_left: [f32; TOTAL_PADS],
    pad_right: [f32; TOTAL_PADS],
    pad_rate: [f64; TOTAL_PADS],
    pad_decay: [f32; TOTAL_PADS],
    routed: u64,
    pad_outputs: [StereoFrame; TOTAL_PADS],
    voices: Box<[PadVoice]>,
    active: usize,
    clock: u64,
    bend: f64,
    bend_target: f64,
    /// Pitch-wheel range in semitones, set through RPN 0.
    bend_range: f64,
    rpn: (u8, u8),
    volume: f32,
    volume_target: f32,
    expression: f32,
    expression_target: f32,
    pan: f32,
    pan_target: f32,
    smooth: f32,
    steal_step: f32,
    choke_step: f32,
}

impl std::fmt::Debug for DrumRackInstrument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrumRackInstrument")
            .field(
                "loaded_pads",
                &self
                    .samples
                    .iter()
                    .filter(|pad| pad.layers.iter().flatten().any(DrumLayerAudio::playable))
                    .count(),
            )
            .field("active_voices", &self.active)
            .finish_non_exhaustive()
    }
}

impl DrumRackInstrument {
    /// `samples[i]` is pad `i`'s buffer at `sample_rate`, or `None` when the
    /// pad is empty, still loading or its file is missing.
    pub fn new(
        sample_rate: u32,
        samples: [Option<Arc<[StereoFrame]>>; PADS],
        shared: DrumRackHandle,
    ) -> Self {
        let mut legacy = samples.into_iter();
        Self::with_layers(
            sample_rate,
            std::array::from_fn(|_| DrumPadAudio::single(legacy.next().flatten())),
            shared,
        )
    }

    pub fn with_layers(
        sample_rate: u32,
        samples: [DrumPadAudio; TOTAL_PADS],
        shared: DrumRackHandle,
    ) -> Self {
        // Allocate voices only through the last occupied pad. A legacy rack
        // keeps the bounded 16-pad render loop rather than scanning 64 pads.
        let pad_count = samples
            .iter()
            .rposition(|pad| pad.layers.iter().any(Option::is_some))
            .map_or(PADS, |last| (last + 1).max(PADS));
        let rate = sample_rate.max(1) as f32;
        let mut rack = Self {
            sample_rate: rate,
            samples,
            seen_generation: shared.params.generation(),
            params: shared.params(),
            overrides: [None; CELLS],
            manual_cells: shared.params.load(),
            shared,
            note_map: [u8::MAX; 128],
            pad_left: [1.0; TOTAL_PADS],
            pad_right: [1.0; TOTAL_PADS],
            pad_rate: [1.0; TOTAL_PADS],
            pad_decay: [1.0; TOTAL_PADS],
            routed: 0,
            pad_outputs: [StereoFrame::ZERO; TOTAL_PADS],
            voices: vec![PadVoice::default(); pad_count * SLOTS_PER_PAD].into_boxed_slice(),
            active: 0,
            clock: 0,
            bend: 1.0,
            bend_target: 1.0,
            bend_range: f64::from(BEND_RANGE_ST),
            rpn: (127, 127),
            volume: 1.0,
            volume_target: 1.0,
            expression: 1.0,
            expression_target: 1.0,
            pan: 0.0,
            pan_target: 0.0,
            smooth: smoothing(rate, 0.005),
            steal_step: 1.0 / (STEAL_FADE_S * rate).max(1.0),
            choke_step: 1.0 / (CHOKE_FADE_S * rate).max(1.0),
        };
        rack.apply_params();
        rack
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
    }

    pub fn params(&self) -> &DrumRackParams {
        &self.params
    }

    fn apply_params(&mut self) {
        self.note_map = [u8::MAX; 128];
        // Earlier pads win when two pads share a note.
        for (index, pad) in self.params.pads.iter().enumerate().rev() {
            self.note_map[usize::from(pad.note.min(127))] = index as u8;
        }
        for (index, pad) in self.params.pads.iter().enumerate() {
            let (left, right) = pan_gains(pad.pan);
            self.pad_left[index] = left * pad.gain;
            self.pad_right[index] = right * pad.gain;
            self.pad_rate[index] = 2.0_f64.powf(f64::from(pad.tune_st) / 12.0);
            self.pad_decay[index] = if pad.decay_s > 0.0 {
                // -60 dB after decay_s seconds.
                (-(1000.0_f32.ln()) / (pad.decay_s * self.sample_rate)).exp()
            } else {
                1.0
            };
        }
    }

    fn apply_overrides(&mut self) {
        let mut cells = self.manual_cells;
        for (cell, value) in cells.iter_mut().zip(&self.overrides) {
            if let Some(value) = value {
                *cell = *value;
            }
        }
        let params = DrumRackParams::from_cells(&cells);
        if params != self.params {
            self.params = params;
            self.apply_params();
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

    /// Trigger pad `pad` at MIDI velocity `velocity`.
    pub fn trigger(&mut self, pad: usize, velocity: u8) {
        if pad >= self.voices.len() / SLOTS_PER_PAD || velocity == 0 {
            return;
        }
        self.refresh_params();
        let params = self.params.pads[pad];
        let (layer_mask, positions) = self.samples[pad].selection(velocity.min(127));
        if params.muted || layer_mask == 0 {
            return;
        }
        if params.choke != 0 {
            let step = self.choke_step;
            for other in 0..self.voices.len() / SLOTS_PER_PAD {
                if other != pad && self.params.pads[other].choke == params.choke {
                    for voice in
                        &mut self.voices[other * SLOTS_PER_PAD..(other + 1) * SLOTS_PER_PAD]
                    {
                        voice.start_fade(step);
                    }
                }
            }
        }
        let steal_step = self.steal_step;
        let age = self.clock;
        self.clock += 1;
        let slots = &mut self.voices[pad * SLOTS_PER_PAD..(pad + 1) * SLOTS_PER_PAD];
        let live = slots
            .iter()
            .filter(|voice| voice.active && !voice.fading())
            .count();
        if live >= VOICES_PER_PAD
            && let Some(oldest) = slots
                .iter_mut()
                .filter(|voice| voice.active && !voice.fading())
                .min_by_key(|voice| voice.age)
        {
            oldest.start_fade(steal_step);
        }
        let slot = match slots.iter().position(|voice| !voice.active) {
            Some(free) => free,
            // Every slot is busy: replace the quietest fading voice.
            None => slots
                .iter()
                .enumerate()
                .filter(|(_, voice)| voice.fading())
                .min_by(|a, b| a.1.fade.total_cmp(&b.1.fade))
                .map_or(0, |(index, _)| index),
        };
        slots[slot] = PadVoice {
            active: true,
            pad: pad as u8,
            positions,
            layer_mask,
            velocity: f32::from(velocity.min(127)) / 127.0,
            env: 1.0,
            fade: 1.0,
            fade_step: 0.0,
            age,
        };
        self.active = self.voices.iter().filter(|voice| voice.active).count();
        if let Some(count) = self.shared.hits.get(pad) {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn fade_all(&mut self) {
        let step = self.choke_step;
        for voice in &mut self.voices {
            voice.start_fade(step);
        }
    }
}

impl Instrument for DrumRackInstrument {
    fn configure_drum_pad_outputs(&mut self, mask: u64) -> bool {
        self.routed = mask;
        true
    }

    fn drum_pad_output(&self, pad: u8) -> StereoFrame {
        self.pad_outputs
            .get(usize::from(pad))
            .copied()
            .unwrap_or(StereoFrame::ZERO)
    }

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
        for (out_l, out_r) in left.iter_mut().zip(right.iter_mut()) {
            self.volume += (self.volume_target - self.volume) * smooth;
            self.expression += (self.expression_target - self.expression) * smooth;
            self.pan += (self.pan_target - self.pan) * smooth;
            self.bend += (self.bend_target - self.bend) * f64::from(smooth);
            let mut routed = self.routed;
            while routed != 0 {
                let pad = routed.trailing_zeros() as usize;
                self.pad_outputs[pad] = StereoFrame::ZERO;
                routed &= routed - 1;
            }
            if self.active == 0 {
                *out_l = 0.0;
                *out_r = 0.0;
                continue;
            }
            let mut l = 0.0_f32;
            let mut r = 0.0_f32;
            let mut still_active = 0;
            for voice in &mut self.voices {
                if !voice.active {
                    continue;
                }
                let pad = usize::from(voice.pad);
                if self.params.pads[pad].muted {
                    voice.start_fade(self.choke_step);
                }
                let mut mask = voice.layer_mask;
                while mask != 0 {
                    let index = mask.trailing_zeros() as usize;
                    let flag = 1 << index;
                    mask &= !flag;
                    let Some(layer) = &self.samples[pad].layers[index] else {
                        voice.layer_mask &= !flag;
                        continue;
                    };
                    let Some(frames) = layer.frames.as_deref() else {
                        voice.layer_mask &= !flag;
                        continue;
                    };
                    let pos = &mut voice.positions[index];
                    let remaining = frames.len() as f64 - *pos;
                    if remaining <= 0.0 {
                        voice.layer_mask &= !flag;
                        continue;
                    }
                    let frame = read_interpolated(frames, *pos);
                    let end_fade = (remaining / END_FADE_FRAMES).min(1.0) as f32;
                    let gain = voice.velocity * voice.env * voice.fade * end_fade * layer.gain;
                    let left = frame.left * gain * self.pad_left[pad];
                    let right = frame.right * gain * self.pad_right[pad];
                    if self.routed & (1_u64 << pad) == 0 {
                        l += left;
                        r += right;
                    } else {
                        self.pad_outputs[pad].left += left;
                        self.pad_outputs[pad].right += right;
                    }
                    *pos += self.pad_rate[pad] * self.bend * layer.rate;
                }
                voice.env *= self.pad_decay[pad];
                if voice.fading() {
                    voice.fade -= voice.fade_step;
                }
                if voice.layer_mask == 0 || voice.env < SILENT || voice.fade <= 0.0 {
                    voice.active = false;
                } else {
                    still_active += 1;
                }
            }
            self.active = still_active;
            let level = self.volume * self.expression;
            let (pan_l, pan_r) = pan_gains(self.pan);
            let mut routed = self.routed;
            while routed != 0 {
                let pad = routed.trailing_zeros() as usize;
                self.pad_outputs[pad].left = self.pad_outputs[pad].left * level * pan_l;
                self.pad_outputs[pad].right = self.pad_outputs[pad].right * level * pan_r;
                routed &= routed - 1;
            }
            *out_l = l * level * pan_l;
            *out_r = r * level * pan_r;
        }
    }

    fn note_on(&mut self, note: u8, velocity: u8) {
        if velocity == 0 {
            return;
        }
        self.refresh_params();
        let pad = self.note_map[usize::from(note.min(127))];
        if pad != u8::MAX {
            self.trigger(usize::from(pad), velocity);
        }
    }

    /// Pads are one-shots: releasing a key never cuts the sample.
    fn note_off(&mut self, _note: u8) {}

    fn pitch_bend(&mut self, value: u16) {
        let semitones = (f64::from(value.min(16_383)) - 8192.0) / 8192.0 * self.bend_range;
        self.bend_target = 2.0_f64.powf(semitones / 12.0);
    }

    fn control_change(&mut self, controller: u8, value: u8) {
        let normal = f32::from(value.min(127)) / 127.0;
        match controller {
            101 => self.rpn.0 = value,
            100 => self.rpn.1 = value,
            6 if self.rpn == (0, 0) => self.bend_range = f64::from(value.min(48)),
            7 => self.volume_target = normal * normal,
            10 => self.pan_target = (f32::from(value.min(127)) - 64.0) / 63.0,
            11 => self.expression_target = normal * normal,
            121 => {
                self.volume_target = 1.0;
                self.expression_target = 1.0;
                self.pan_target = 0.0;
                self.bend_target = 1.0;
            }
            120 | 123 => self.fade_all(),
            _ => {}
        }
    }

    fn program_change(&mut self, _program: u8) {}

    fn all_notes_off(&mut self) {
        self.fade_all();
    }

    fn reset(&mut self) {
        self.voices.fill(PadVoice::default());
        self.active = 0;
        self.volume_target = 1.0;
        self.expression_target = 1.0;
        self.pan_target = 0.0;
        self.bend_target = 1.0;
        self.volume = 1.0;
        self.expression = 1.0;
        self.pan = 0.0;
        self.bend = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drum_contract_indices_address_each_pads_existing_cells() {
        use daw_core::rack_params::DrumField as F;
        let mut rack = DrumRackParams::default();
        let pad = 7;
        rack.pads[pad] = DrumPadParams {
            note: 49,
            gain: 1.2,
            pan: -0.5,
            tune_st: 3.0,
            decay_s: 0.4,
            choke: 2,
            muted: true,
        };
        let cells = rack.to_cells();
        for (field, value) in [
            (F::Note, 49.0),
            (F::Gain, 1.2),
            (F::Pan, -0.5),
            (F::Tune, 3.0),
            (F::Decay, 0.4),
            (F::Choke, 2.0),
            (F::Muted, 1.0),
        ] {
            assert_eq!(cells[usize::from(field.index(pad).unwrap())], value);
        }
        assert_eq!(DrumRackParams::from_cells(&cells), rack);
    }

    const RATE: u32 = 48_000;

    fn click(len: usize) -> Arc<[StereoFrame]> {
        (0..len)
            .map(|_| StereoFrame {
                left: 0.5,
                right: 0.5,
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn rack_with(
        samples: [Option<Arc<[StereoFrame]>>; PADS],
        params: DrumRackParams,
    ) -> (DrumRackInstrument, DrumRackHandle) {
        let handle = DrumRackShared::new(params);
        (
            DrumRackInstrument::new(RATE, samples, handle.clone()),
            handle,
        )
    }

    /// Render until silent; returns (frames rendered while audible, peak).
    fn render_len(rack: &mut DrumRackInstrument, limit: usize) -> (usize, f32) {
        let mut l = [0.0; 64];
        let mut r = [0.0; 64];
        let mut audible = 0;
        let mut peak = 0.0_f32;
        let mut rendered = 0;
        while rendered < limit {
            rack.render(&mut l, &mut r);
            for (a, b) in l.iter().zip(&r) {
                rendered += 1;
                let level = a.abs().max(b.abs());
                peak = peak.max(level);
                if level > 1.0e-3 {
                    audible = rendered;
                }
            }
        }
        (audible, peak)
    }

    #[test]
    fn bank_d_layer_stack_and_velocity_split_use_the_selected_samples() {
        let frames = click(128);
        let make_rack = |mode| {
            let mut pads = std::array::from_fn(|_| DrumPadAudio::default());
            pads[63] = DrumPadAudio {
                mode,
                layers: [
                    Some(DrumLayerAudio::new(
                        Some(frames.clone()),
                        0.25,
                        0.0,
                        0,
                        1..=79,
                    )),
                    Some(DrumLayerAudio::new(
                        Some(frames.clone()),
                        0.75,
                        12.0,
                        64,
                        80..=127,
                    )),
                    None,
                    None,
                ],
            };
            let shared = DrumRackShared::new(DrumRackParams::default());
            (
                DrumRackInstrument::with_layers(RATE, pads, shared.clone()),
                shared,
            )
        };
        let single_frame = |rack: &mut DrumRackInstrument| {
            let mut left = [0.0];
            let mut right = [0.0];
            rack.render(&mut left, &mut right);
            assert_eq!(left, right);
            left[0]
        };

        let (mut split, hits) = make_rack(DrumLayerMode::VelocitySplit);
        split.note_on(36, 100);
        assert_eq!(single_frame(&mut split), 0.0);
        split.note_on(99, 100);
        let split_sample = single_frame(&mut split);
        assert!(split_sample > 0.0);
        assert_eq!(hits.hits(63), 1);
        assert_eq!(hits.hits(0), 0);
        assert_eq!(
            split.voices[63 * SLOTS_PER_PAD].positions,
            [0.0, 66.0, 0.0, 0.0]
        );

        let (mut stack, _) = make_rack(DrumLayerMode::Stack);
        stack.note_on(99, 100);
        assert!(single_frame(&mut stack) > split_sample);
    }

    #[test]
    fn notes_36_to_51_map_to_pads_in_order_and_hits_are_counted() {
        let samples = core::array::from_fn(|_| Some(click(1_000)));
        let (mut rack, handle) = rack_with(samples, DrumRackParams::default());
        rack.note_on(36, 100);
        rack.note_on(51, 100);
        rack.note_on(52, 100);
        assert_eq!(handle.hits(0), 1);
        assert_eq!(handle.hits(15), 1);
        assert_eq!((1..15).map(|pad| handle.hits(pad)).sum::<u32>(), 0);
        assert_eq!(rack.active_voices(), 2);
    }

    #[test]
    fn a_choke_group_fades_the_other_pad_quickly() {
        let mut params = DrumRackParams::default();
        params.pads[0].choke = 1;
        params.pads[1].choke = 1;
        let mut samples: [Option<Arc<[StereoFrame]>>; PADS] = Default::default();
        samples[0] = Some(click(RATE as usize));
        samples[1] = Some(click(RATE as usize));
        let (mut rack, _) = rack_with(samples, params);
        rack.note_on(36, 127);
        let mut l = [0.0; 128];
        let mut r = [0.0; 128];
        rack.render(&mut l, &mut r);
        rack.note_on(37, 127);
        // 6 ms later only the choking pad still plays.
        for _ in 0..4 {
            rack.render(&mut l, &mut r);
        }
        let voices: Vec<u8> = rack
            .voices
            .iter()
            .filter(|voice| voice.active)
            .map(|voice| voice.pad)
            .collect();
        assert_eq!(voices, vec![1]);
        // The fade is a ramp, not a step: consecutive samples stay close.
        let samples: [Option<Arc<[StereoFrame]>>; PADS] =
            core::array::from_fn(|_| Some(click(RATE as usize)));
        let (mut rack, _) = rack_with(samples, params);
        rack.note_on(36, 127);
        rack.render(&mut l, &mut r);
        let mut previous = l[127];
        rack.note_on(37, 127);
        let mut one = [0.0; 1];
        let mut two = [0.0; 1];
        for _ in 0..400 {
            rack.render(&mut one, &mut two);
            assert!(
                (one[0] - previous).abs() < 0.6,
                "step {previous} -> {}",
                one[0]
            );
            previous = one[0];
        }
    }

    #[test]
    fn tune_changes_playback_length() {
        let mut samples: [Option<Arc<[StereoFrame]>>; PADS] = Default::default();
        samples[0] = Some(click(4_800));
        let (mut rack, handle) = rack_with(samples.clone(), DrumRackParams::default());
        rack.note_on(36, 127);
        let (normal, _) = render_len(&mut rack, 20_000);
        let mut up = DrumRackParams::default();
        up.pads[0].tune_st = 12.0;
        handle.set_params(up);
        rack.note_on(36, 127);
        let (octave_up, _) = render_len(&mut rack, 20_000);
        assert!((normal as i64 - 4_800).abs() < 64, "{normal}");
        assert!((octave_up as i64 - 2_400).abs() < 64, "{octave_up}");
    }

    #[test]
    fn decay_shortens_a_long_sample_and_velocity_scales_level() {
        let mut samples: [Option<Arc<[StereoFrame]>>; PADS] = Default::default();
        samples[0] = Some(click(RATE as usize * 2));
        let mut params = DrumRackParams::default();
        params.pads[0].decay_s = 0.1;
        let (mut rack, _) = rack_with(samples.clone(), params);
        rack.note_on(36, 127);
        let (decayed, loud) = render_len(&mut rack, RATE as usize * 3);
        // -60 dB at 100 ms; the 1e-3 audibility floor is reached near 0.1 s.
        assert!(decayed < RATE as usize / 8, "{decayed}");
        rack.note_on(36, 64);
        let (_, soft) = render_len(&mut rack, RATE as usize / 2);
        assert!((soft / loud - 64.0 / 127.0).abs() < 0.02, "{soft} / {loud}");
    }

    #[test]
    fn four_voices_per_pad_then_the_oldest_fades() {
        let samples = core::array::from_fn(|_| Some(click(RATE as usize)));
        let (mut rack, _) = rack_with(samples, DrumRackParams::default());
        for _ in 0..6 {
            rack.note_on(36, 100);
            let mut l = [0.0; 400];
            let mut r = [0.0; 400];
            rack.render(&mut l, &mut r);
        }
        let live = rack
            .voices
            .iter()
            .filter(|voice| voice.active && !voice.fading())
            .count();
        assert_eq!(live, VOICES_PER_PAD);
    }

    #[test]
    fn muted_and_empty_pads_are_silent_and_cc7_scales() {
        let mut samples: [Option<Arc<[StereoFrame]>>; PADS] = Default::default();
        samples[0] = Some(click(4_000));
        let mut params = DrumRackParams::default();
        params.pads[0].muted = true;
        let (mut rack, handle) = rack_with(samples, params);
        rack.note_on(36, 127);
        rack.note_on(37, 127);
        assert_eq!(rack.active_voices(), 0);
        handle.set_params(DrumRackParams::default());
        rack.control_change(7, 0);
        let mut l = [0.0; 4_000];
        let mut r = [0.0; 4_000];
        rack.render(&mut l, &mut r);
        rack.note_on(36, 127);
        rack.render(&mut l, &mut r);
        assert!(l.iter().all(|sample| sample.abs() < 1.0e-3));
    }

    #[test]
    fn pitch_bend_raises_every_pad() {
        let mut samples: [Option<Arc<[StereoFrame]>>; PADS] = Default::default();
        samples[0] = Some(click(4_800));
        let (mut rack, _) = rack_with(samples, DrumRackParams::default());
        rack.pitch_bend(16_383);
        // Let the bend smoother settle.
        let mut l = [0.0; 2_000];
        let mut r = [0.0; 2_000];
        rack.render(&mut l, &mut r);
        rack.note_on(36, 127);
        let (bent, _) = render_len(&mut rack, 20_000);
        let expected = 4_800.0 / 2.0_f64.powf(2.0 / 12.0);
        assert!(
            (bent as f64 - expected).abs() < 64.0,
            "{bent} vs {expected}"
        );
    }

    #[test]
    fn hermite_passes_through_samples() {
        assert_eq!(hermite(0.0, 1.0, 2.0, 3.0, 0.0), 1.0);
        assert!((hermite(0.0, 1.0, 2.0, 3.0, 0.5) - 1.5).abs() < 1.0e-6);
    }
}
