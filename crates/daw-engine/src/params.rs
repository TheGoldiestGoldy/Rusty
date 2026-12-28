// SPDX-License-Identifier: GPL-3.0-or-later
//! Lock-free live parameters for built-in effects.
//!
//! The UI owns one [`EffectParams`] per effect (keyed by track and the
//! effect's stable uid) and shares it with every DSP unit built for that
//! effect. A knob stores into the atomics and bumps the generation; the
//! audio thread compares the generation once per block and retargets its
//! smoothers only when it moved. No graph rebuild, no allocation, no lock.
//!
//! Same scheme as the DRUM RACK's `ParamCells`: relaxed `f32` cells plus a
//! release/acquire generation. A torn read during a concurrent store is
//! corrected on the next block because the generation moves again.

use std::sync::atomic::{AtomicU32, Ordering};

use daw_core::{BuiltinEffect, EFFECT_PARAM_COUNT};

/// One effect's parameters in the fixed `daw_core::EffectParam` layout.
#[derive(Debug)]
pub struct EffectParams {
    values: [AtomicU32; EFFECT_PARAM_COUNT],
    generation: AtomicU32,
}

impl EffectParams {
    pub fn new(values: &[f32; EFFECT_PARAM_COUNT]) -> Self {
        Self {
            values: core::array::from_fn(|index| AtomicU32::new(values[index].to_bits())),
            generation: AtomicU32::new(1),
        }
    }

    pub fn from_effect(effect: &BuiltinEffect) -> Self {
        Self::new(&effect.param_values())
    }

    /// Store one value (UI thread). Non-finite values are ignored.
    pub fn set(&self, index: usize, value: f32) {
        if let Some(cell) = self.values.get(index)
            && value.is_finite()
            && cell.swap(value.to_bits(), Ordering::Relaxed) != value.to_bits()
        {
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    /// Store every value; bumps the generation once if anything changed.
    /// Returns whether anything changed.
    pub fn store(&self, values: &[f32; EFFECT_PARAM_COUNT]) -> bool {
        let mut changed = false;
        for (cell, value) in self.values.iter().zip(values) {
            if value.is_finite() && cell.swap(value.to_bits(), Ordering::Relaxed) != value.to_bits()
            {
                changed = true;
            }
        }
        if changed {
            self.generation.fetch_add(1, Ordering::Release);
        }
        changed
    }

    /// Store an effect's current knob values.
    pub fn store_effect(&self, effect: &BuiltinEffect) -> bool {
        self.store(&effect.param_values())
    }

    #[inline]
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    #[inline]
    pub fn get(&self, index: usize) -> f32 {
        self.values
            .get(index)
            .map_or(0.0, |cell| f32::from_bits(cell.load(Ordering::Relaxed)))
    }

    #[inline]
    pub fn load(&self) -> [f32; EFFECT_PARAM_COUNT] {
        core::array::from_fn(|index| f32::from_bits(self.values[index].load(Ordering::Relaxed)))
    }
}

/// Per-sample linear glide to a target over a fixed number of frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Linear {
    pub value: f32,
    target: f32,
    step: f32,
    left: u32,
}

impl Linear {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            step: 0.0,
            left: 0,
        }
    }

    pub fn set_target(&mut self, target: f32, frames: u32) {
        if target == self.target {
            return;
        }
        self.target = target;
        if frames == 0 {
            self.value = target;
            self.left = 0;
            return;
        }
        self.left = frames;
        self.step = (target - self.value) / frames as f32;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.value = if self.left == 0 {
                self.target
            } else {
                self.value + self.step
            };
        }
        self.value
    }

    #[inline]
    pub fn moving(&self) -> bool {
        self.left > 0
    }
}

/// Graph-local segment ramp layered over a knob's existing manual glide.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AutomatedLinear {
    manual: Linear,
    automation: Option<Linear>,
}

impl AutomatedLinear {
    pub fn new(value: f32) -> Self {
        Self {
            manual: Linear::new(value),
            automation: None,
        }
    }

    pub fn set_manual(&mut self, value: f32, frames: u32) {
        self.manual.set_target(value, frames);
    }

    pub fn automate(&mut self, value: f32, frames: u32) {
        if frames == 0 {
            self.automation = Some(Linear::new(value));
        } else {
            self.automation
                .get_or_insert_with(|| Linear::new(self.manual.value))
                .set_target(value, frames);
        }
    }

    pub fn clear(&mut self, glide: u32) {
        if let Some(ramp) = self.automation.take() {
            let target = self.manual.target;
            self.manual = Linear::new(ramp.value);
            self.manual.set_target(target, glide);
        }
    }

    pub fn copy_manual_from(&mut self, other: &Self) {
        self.manual = other.manual;
    }

    pub fn current(&self) -> f32 {
        self.automation
            .as_ref()
            .map_or(self.manual.value, |ramp| ramp.value)
    }

    pub fn is_automated(&self) -> bool {
        self.automation.is_some()
    }

    /// True while either the manual glide or an automation ramp is in motion.
    pub fn moving(&self) -> bool {
        self.manual.moving() || self.automation.as_ref().is_some_and(|ramp| ramp.moving())
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        let manual = self.manual.next();
        self.automation.as_mut().map_or(manual, Linear::next)
    }
}

/// Per-sample exponential glide for a positive linear gain: equal dB steps,
/// so a sweep never jumps by more than `range_db / frames` per sample.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometric {
    pub value: f32,
    target: f32,
    factor: f32,
    left: u32,
}

impl Geometric {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            factor: 1.0,
            left: 0,
        }
    }

    pub fn set_target(&mut self, target: f32, frames: u32) {
        if target == self.target {
            return;
        }
        self.target = target;
        if frames == 0 || self.value <= 0.0 || target <= 0.0 {
            self.value = target;
            self.left = 0;
            return;
        }
        self.left = frames;
        self.factor = (target / self.value).powf(1.0 / frames as f32);
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.value = if self.left == 0 {
                self.target
            } else {
                self.value * self.factor
            };
        }
        self.value
    }
}

/// Preserve the original manual gain glide while automating in dB
/// (geometric amplitude). The overlay never writes the shared UI bank.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AutomatedGain {
    manual: GainGlide,
    automation: Option<Geometric>,
}
#[derive(Clone, Copy, Debug)]
enum GainGlide {
    Geometric(Geometric),
    Linear(Linear),
}
impl GainGlide {
    fn value(self) -> f32 {
        match self {
            Self::Geometric(r) => r.value,
            Self::Linear(r) => r.value,
        }
    }
    fn target(self) -> f32 {
        match self {
            Self::Geometric(r) => r.target,
            Self::Linear(r) => r.target,
        }
    }
    fn set_target(&mut self, value: f32, frames: u32) {
        match self {
            Self::Geometric(r) => r.set_target(value, frames),
            Self::Linear(r) => r.set_target(value, frames),
        }
    }
    fn reset(&mut self, value: f32) {
        *self = match self {
            Self::Geometric(_) => Self::Geometric(Geometric::new(value)),
            Self::Linear(_) => Self::Linear(Linear::new(value)),
        };
    }
    fn next(&mut self) -> f32 {
        match self {
            Self::Geometric(r) => r.next(),
            Self::Linear(r) => r.next(),
        }
    }
}
impl AutomatedGain {
    pub fn new(value: f32) -> Self {
        Self {
            manual: GainGlide::Geometric(Geometric::new(value)),
            automation: None,
        }
    }
    pub fn linear(value: f32) -> Self {
        Self {
            manual: GainGlide::Linear(Linear::new(value)),
            automation: None,
        }
    }
    pub fn set_manual(&mut self, value: f32, frames: u32) {
        self.manual.set_target(value, frames);
    }
    pub fn automate(&mut self, value: f32, frames: u32) {
        if frames == 0 {
            self.automation = Some(Geometric::new(value));
        } else {
            self.automation
                .get_or_insert_with(|| Geometric::new(self.manual.value()))
                .set_target(value, frames);
        }
    }
    pub fn clear(&mut self, frames: u32) {
        if let Some(ramp) = self.automation.take() {
            let target = self.manual.target();
            self.manual.reset(ramp.value);
            self.manual.set_target(target, frames);
        }
    }
    pub fn copy_manual_from(&mut self, other: &Self) {
        self.manual = other.manual;
    }
    pub fn moving(&self) -> bool {
        let manual_moving = match &self.manual {
            GainGlide::Geometric(ramp) => ramp.left != 0,
            GainGlide::Linear(ramp) => ramp.left != 0,
        };
        manual_moving || self.automation.as_ref().is_some_and(|ramp| ramp.left != 0)
    }

    #[cfg(test)]
    pub(crate) fn current(&self) -> f32 {
        self.automation
            .as_ref()
            .map_or_else(|| self.manual.value(), |ramp| ramp.value)
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        let manual = self.manual.next();
        self.automation.as_mut().map_or(manual, Geometric::next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_bump_the_generation_only_on_change() {
        let params = EffectParams::new(&[0.5; EFFECT_PARAM_COUNT]);
        let generation = params.generation();
        params.set(3, 0.5);
        assert_eq!(params.generation(), generation, "same value");
        params.set(3, 0.75);
        assert_eq!(params.generation(), generation + 1);
        assert_eq!(params.get(3), 0.75);
        params.set(3, f32::NAN);
        assert_eq!(params.get(3), 0.75, "NaN ignored");
        let mut values = params.load();
        assert!(!params.store(&values));
        values[0] = -3.0;
        assert!(params.store(&values));
        assert_eq!(params.generation(), generation + 2);
        params.set(EFFECT_PARAM_COUNT + 4, 1.0); // out of range: ignored
    }

    #[test]
    fn glides_land_exactly_on_target() {
        let mut linear = Linear::new(0.0);
        linear.set_target(1.0, 4);
        let steps: Vec<f32> = (0..6).map(|_| linear.next()).collect();
        assert_eq!(steps, vec![0.25, 0.5, 0.75, 1.0, 1.0, 1.0]);
        let mut gain = Geometric::new(1.0);
        gain.set_target(16.0, 4);
        let steps: Vec<f32> = (0..5).map(|_| gain.next()).collect();
        assert!((steps[0] - 2.0).abs() < 1e-5 && (steps[2] - 8.0).abs() < 1e-4);
        assert_eq!(steps[3], 16.0);
        assert_eq!(steps[4], 16.0);
    }
}
