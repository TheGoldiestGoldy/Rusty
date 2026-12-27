// SPDX-License-Identifier: GPL-3.0-or-later
use super::dynamics370::{deess::*, gate::*, glue::*, multiband::*, transient::*};
use super::*;
use daw_core::params::{ParamTaper, effect_params};

#[derive(Debug)]
enum Kernel {
    Gate(Gate),
    Transient(Transient),
    Glue(Glue),
    Multiband(Box<Multiband>),
    DeEss(Box<DeEss>),
}

#[derive(Debug)]
pub(super) struct Dynamics {
    pub(super) kind: BuiltinEffectKind,
    kernel: Kernel,
    rate: u32,
    glide: u32,
    controls: [AutomatedLinear; EFFECT_PARAM_COUNT],
    pub(super) key: Option<KeyPath>,
    // Monitor the key at the same compensated position as the program.
    monitor: Vec<StereoFrame>,
    cursor: usize,
}

fn multiband(v: &Values) -> MultibandControls {
    MultibandControls {
        crossover_low_hz: v[P::MbCross1.index()],
        crossover_high_hz: v[P::MbCross2.index()],
        bands: std::array::from_fn(|band| {
            let i = P::MbLowAbove.index() + band * 6;
            BandControls {
                above_threshold_db: v[i],
                above_ratio: v[i + 1],
                below_threshold_db: v[i + 2],
                below_ratio: v[i + 3],
                gain_db: v[i + 4],
                solo: v[i + 5] >= 0.5,
            }
        }),
        attack_ms: v[P::Attack.index()],
        release_ms: v[P::Release.index()],
        output_db: v[P::MbOutput.index()],
    }
}
fn deess(v: &Values) -> DeEssControls {
    DeEssControls {
        frequency_hz: v[P::DeEssFreq.index()],
        threshold_db: v[P::Threshold.index()],
        range_db: v[P::DeEssRange.index()],
        listen: v[P::KeyListen.index()] >= 0.5,
    }
}

impl Dynamics {
    pub(super) fn new(spec: &BuiltinEffect, rate: u32, slot: usize, v: &Values) -> Self {
        let kind = spec.kind;
        let kernel = match kind {
            BuiltinEffectKind::Gate => Kernel::Gate(Gate::new(rate, spec.dynamics.gate_lookahead)),
            BuiltinEffectKind::Transient => Kernel::Transient(Transient::new(rate)),
            BuiltinEffectKind::Glue => Kernel::Glue(Glue::new(rate)),
            BuiltinEffectKind::Multiband => {
                Kernel::Multiband(Box::new(Multiband::new(rate, &multiband(v))))
            }
            BuiltinEffectKind::DeEss => Kernel::DeEss(Box::new(DeEss::new(rate, &deess(v)))),
            _ => unreachable!(),
        };
        let key = spec
            .sidechain
            .as_ref()
            .filter(|_| kind == BuiltinEffectKind::Gate)
            .map(|config| KeyPath::new(slot, config, rate));
        let delay = match &kernel {
            Kernel::Gate(g) if key.is_some() => g.latency(),
            _ => 0,
        };
        Self {
            kind,
            kernel,
            key,
            rate,
            glide: glide_frames(GLIDE_S, rate),
            controls: v.map(AutomatedLinear::new),
            monitor: vec![StereoFrame::ZERO; delay],
            cursor: 0,
        }
    }

    #[cfg(test)]
    pub(super) fn automation_value(&self, index: u16) -> f32 {
        if let Some(key) = &self.key {
            match index {
                16 => return 20.0 * key.gain.current().log10(),
                17 => return key.hpf_param.current(),
                18 => return key.listen_param.current(),
                _ => {}
            }
        }
        self.controls[index as usize].current()
    }

    pub(super) fn latency(&self) -> usize {
        match &self.kernel {
            Kernel::Gate(g) => g.latency(),
            _ => 0,
        }
    }
    pub(super) fn tag(&self) -> u8 {
        match self.kernel {
            Kernel::Gate(_) => 17,
            Kernel::Transient(_) => 18,
            Kernel::Glue(_) => 19,
            Kernel::Multiband(_) => 20,
            Kernel::DeEss(_) => 21,
        }
    }
    pub(super) fn metered(&self) -> bool {
        matches!(
            self.kernel,
            Kernel::Gate(_) | Kernel::Glue(_) | Kernel::DeEss(_)
        )
    }
    pub(super) fn current_reduction_db(&self) -> f32 {
        match &self.kernel {
            Kernel::Glue(glue) => glue.reduction_db(),
            Kernel::DeEss(deess) => deess.reduction_db(),
            Kernel::Multiband(bands) => bands
                .band_gain_db()
                .into_iter()
                .enumerate()
                .map(|(band, gain)| {
                    let makeup = self.controls[P::MbLowAbove.index() + band * 6 + 4].current();
                    (makeup - gain).max(0.0)
                })
                .fold(0.0, f32::max),
            _ => 0.0,
        }
    }

    pub(super) fn reduction(&mut self) -> f32 {
        match &mut self.kernel {
            Kernel::Gate(g) => g.take_reduction_db(),
            Kernel::Glue(g) => g.take_reduction_db(),
            Kernel::DeEss(d) => d.take_reduction_db(),
            _ => 0.,
        }
    }

    pub(super) fn retarget(&mut self, v: &Values) {
        for info in daw_core::params::effect_param_infos(self.kind) {
            let i = usize::from(info.index);
            let frames = if info.taper == ParamTaper::Stepped
                || matches!(info.index, 13 | 14 | 58 | 59 | 60)
            {
                0
            } else {
                self.glide
            };
            self.controls[i].set_manual(v[i], frames);
        }
        if let Some(key) = &mut self.key {
            key.retarget(v, self.rate, self.glide);
        }
    }

    pub(super) fn automate(
        &mut self,
        info: daw_core::params::DeviceParamInfo,
        value: f32,
        frames: u32,
    ) {
        let frames = if info.taper == ParamTaper::Stepped {
            0
        } else {
            frames
        };
        if let Some(key) = &mut self.key {
            match info.index {
                16 => return key.gain.automate(key_gain(value), frames),
                17 => return key.hpf_param.automate(value, frames),
                18 => return key.listen_param.automate(value, 0),
                _ => {}
            }
        }
        self.controls[usize::from(info.index)].automate(value, frames);
    }
    pub(super) fn clear(&mut self) {
        for info in daw_core::params::effect_param_infos(self.kind) {
            self.controls[usize::from(info.index)].clear(if info.taper == ParamTaper::Stepped {
                0
            } else {
                self.glide
            });
        }
        if let Some(key) = &mut self.key {
            key.gain.clear(self.glide);
            key.hpf_param.clear(self.glide);
            key.listen_param.clear(0);
        }
    }

    pub(super) fn process(&mut self, input: StereoFrame, keys: &KeyInputs) -> StereoFrame {
        let x = [input.left, input.right];
        let mut v = [0.; EFFECT_PARAM_COUNT];
        for &(i, ..) in effect_params(self.kind) {
            v[i as usize] = self.controls[i as usize].next();
        }
        let [left, right] = match &mut self.kernel {
            Kernel::Gate(g) => {
                let c = GateControls {
                    threshold_db: v[11],
                    range_db: v[P::GateRange.index()],
                    attack_ms: v[13],
                    hold_ms: v[P::GateHold.index()],
                    release_ms: v[14],
                    hysteresis_db: v[P::GateHysteresis.index()],
                    mix: v[8],
                };
                if let Some(k) = &mut self.key {
                    k.advance_controls(self.rate);
                    let connected = keys.is_connected(k.slot);
                    let (mut heard, level) = k.condition(if connected {
                        keys.frames[k.slot]
                    } else {
                        StereoFrame::ZERO
                    });
                    if !self.monitor.is_empty() {
                        std::mem::swap(&mut self.monitor[self.cursor], &mut heard);
                        self.cursor = (self.cursor + 1) % self.monitor.len();
                    }
                    if connected {
                        let out = g.process_keyed(x, level, &c);
                        if k.listen {
                            return heard;
                        }
                        out
                    } else {
                        g.process(x, &c)
                    }
                } else {
                    g.process(x, &c)
                }
            }
            Kernel::Transient(t) => t.process(
                x,
                &TransientControls {
                    attack: v[P::TransientAttack.index()],
                    sustain: v[P::TransientSustain.index()],
                },
            ),
            Kernel::Glue(g) => g.process(
                x,
                &GlueControls {
                    threshold_db: v[11],
                    ratio: v[12],
                    attack_ms: v[13],
                    release_ms: v[14],
                    makeup_db: v[15],
                    range_db: v[P::GlueRange.index()],
                    clip: v[P::GlueClip.index()] >= 0.5,
                    mix: v[8],
                },
            ),
            Kernel::Multiband(m) => m.process(x, &multiband(&v)),
            Kernel::DeEss(d) => d.process(x, &deess(&v)),
        };
        StereoFrame { left, right }
    }
    pub(super) fn reset(&mut self) {
        if let Some(k) = &mut self.key {
            k.reset();
        }
        self.monitor.fill(StereoFrame::ZERO);
        self.cursor = 0;
        match &mut self.kernel {
            Kernel::Gate(g) => g.reset(),
            Kernel::Transient(t) => t.reset(),
            Kernel::Glue(g) => g.reset(),
            Kernel::Multiband(m) => m.reset(),
            Kernel::DeEss(d) => d.reset(),
        }
    }
    pub(super) fn copy_state_from(&mut self, old: &Self) -> bool {
        if self.rate != old.rate || self.monitor.len() != old.monitor.len() {
            return false;
        }
        match (&mut self.kernel, &old.kernel) {
            (Kernel::Gate(a), Kernel::Gate(b)) => {
                if !a.copy_state_from(b) {
                    return false;
                }
            }
            (Kernel::Transient(a), Kernel::Transient(b)) => *a = *b,
            (Kernel::Glue(a), Kernel::Glue(b)) => *a = *b,
            (Kernel::Multiband(a), Kernel::Multiband(b)) => **a = **b,
            (Kernel::DeEss(a), Kernel::DeEss(b)) => **a = **b,
            _ => return false,
        }
        for (c, o) in self.controls.iter_mut().zip(&old.controls) {
            c.copy_manual_from(o);
        }
        if let (Some(k), Some(o)) = (&mut self.key, &old.key) {
            k.copy_state_from(o);
        }
        self.monitor.copy_from_slice(&old.monitor);
        self.cursor = old.cursor;
        true
    }
}
