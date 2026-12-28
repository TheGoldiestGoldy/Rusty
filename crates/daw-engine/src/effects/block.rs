// SPDX-License-Identifier: GPL-3.0-or-later
//! Effect stages shared by per-frame and block rendering. Units see the
//! same frame positions, key inputs and automation in either order.

use super::{
    EffectRack, EffectUnit, KeyInputs, RackTimeline, RackUnit, StereoFrame, compressor_reduction_db,
};

pub(crate) enum BlockKeys<'a> {
    Constant(&'a KeyInputs),
    PerFrame(&'a [KeyInputs]),
}

impl BlockKeys<'_> {
    #[inline]
    fn at(&self, frame: usize) -> &KeyInputs {
        match self {
            Self::Constant(keys) => keys,
            Self::PerFrame(keys) => &keys[frame],
        }
    }
}

impl EffectRack {
    /// The pre-insert signal and the processed signal, with one DSP pass.
    #[inline]
    pub(crate) fn process_tapped(
        &mut self,
        input: StereoFrame,
        keys: &KeyInputs,
    ) -> (StereoFrame, StereoFrame) {
        let position = self.position;
        self.position = position.wrapping_add(1);
        let timeline = self.modulation_timeline.as_deref();
        let (pre_fx, inserts) = if self.input_instrument_latency.is_some()
            && let Some((instrument, inserts)) = self.units.split_first_mut()
        {
            (instrument.unit.process(input, position, timeline), inserts)
        } else {
            (input, self.units.as_mut_slice())
        };
        let output = inserts.iter_mut().fold(pre_fx, |frame, unit| {
            unit.process_insert(frame, position, timeline, keys)
        });
        (pre_fx, output)
    }

    /// Process a span without changing the order of samples within any unit.
    pub(crate) fn process_span(
        &mut self,
        audio: &mut [StereoFrame],
        pre_fx: &mut [StereoFrame],
        keys: BlockKeys<'_>,
    ) {
        // Preserve the pacing of IPC among live inserts in the same rack.
        if audio.len() == 1 || self.input_instrument_latency.is_some() || self.has_live() {
            for (offset, (dry, frame)) in pre_fx.iter_mut().zip(audio).enumerate() {
                (*dry, *frame) = self.process_tapped(*frame, keys.at(offset));
            }
            return;
        }
        let position = self.position;
        self.position = position.wrapping_add(audio.len() as u64);
        let timeline = self.modulation_timeline.as_deref();
        pre_fx.copy_from_slice(audio);
        if self.units.is_empty() {
            return;
        }
        let mut silent = audio.iter().all(|frame| *frame == StereoFrame::ZERO);
        for unit in &mut self.units {
            if silent && unit.keeps_silent() {
                continue;
            }
            unit.process_span(audio, position, timeline, &keys);
            // After a unit that can generate a tail, do not assume silence.
            silent = false;
        }
    }
}

impl RackUnit {
    /// A zero span would neither produce audio nor advance interesting state.
    fn keeps_silent(&self) -> bool {
        if !self.curves.is_empty()
            || self.offline_reduction.is_some()
            || self.analysis_tap.is_some()
        {
            return false;
        }
        match &self.unit {
            EffectUnit::Eq8(eq) => {
                !eq.moving
                    && eq
                        .bands
                        .iter()
                        .all(|band| band.z1 == [0.0; 2] && band.z2 == [0.0; 2])
            }
            EffectUnit::Compressor(comp) => {
                comp.key.is_none()
                    && comp.reduction_db == 0.0
                    && !comp.threshold_db.moving()
                    && !comp.ratio.moving()
                    && !comp.attack_ms.moving()
                    && !comp.release_ms.moving()
                    && !comp.makeup.moving()
                    && comp.attack_ms.current() == comp.attack_last
                    && comp.release_ms.current() == comp.release_last
                    && compressor_reduction_db(
                        -120.0,
                        comp.threshold_db.current(),
                        comp.ratio.current(),
                    ) == 0.0
            }
            _ => false,
        }
    }

    #[inline]
    fn process_insert(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
        keys: &KeyInputs,
    ) -> StereoFrame {
        self.advance_curves();
        let rendered = self.unit.process_with_keys(frame, position, timeline, keys);
        if let Some(trace) = &mut self.offline_reduction {
            trace.push(self.unit.reduction_db());
        }
        if let Some(tap) = &mut self.analysis_tap {
            tap.capture(rendered);
        }
        rendered
    }

    fn process_span(
        &mut self,
        audio: &mut [StereoFrame],
        position: u64,
        timeline: Option<&RackTimeline>,
        keys: &BlockKeys<'_>,
    ) {
        // Bypass per-frame dispatch for the EQ and dynamics on many tracks.
        // A unit with automation curves or observers must keep those steps.
        if self.curves.is_empty() && self.offline_reduction.is_none() && self.analysis_tap.is_none()
        {
            match &mut self.unit {
                EffectUnit::Eq8(eq) => {
                    audio
                        .iter_mut()
                        .for_each(|frame| *frame = eq.process(*frame));
                    return;
                }
                EffectUnit::Compressor(comp) => {
                    for (offset, frame) in audio.iter_mut().enumerate() {
                        *frame = comp.process_keyed(*frame, keys.at(offset));
                    }
                    return;
                }
                EffectUnit::Dynamics(dynamics) => {
                    for (offset, frame) in audio.iter_mut().enumerate() {
                        *frame = dynamics.process(*frame, keys.at(offset));
                    }
                    return;
                }
                _ => {}
            }
        }
        for (offset, frame) in audio.iter_mut().enumerate() {
            *frame = self.process_insert(
                *frame,
                position.wrapping_add(offset as u64),
                timeline,
                keys.at(offset),
            );
        }
    }
}

impl EffectUnit {
    #[inline]
    fn process_with_keys(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
        keys: &KeyInputs,
    ) -> StereoFrame {
        match self {
            Self::Dynamics(d) => d.process(frame, keys),
            Self::Compressor(comp) => comp.process_keyed(frame, keys),
            // Supply a new key even when the route was dropped. Replaying a
            // previous key would keep ducking after its source went silent.
            Self::Live(plugin) if plugin.has_sidechain() => {
                let slot = plugin.sidechain_slot();
                let key = if keys.is_connected(slot) {
                    keys.frames[slot]
                } else {
                    StereoFrame::ZERO
                };
                plugin.process_with_key(frame, key)
            }
            other => other.process(frame, position, timeline),
        }
    }
}
