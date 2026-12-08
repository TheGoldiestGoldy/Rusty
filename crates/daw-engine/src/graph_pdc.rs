// SPDX-License-Identifier: GPL-3.0-or-later
//! Timing-only pass for graphs containing isolated live inserts. Each stream
//! has an arrival measured from the render clock, even across a project seek
//! or loop. Delayed DSP propagates the arrival of the sample it is emitting.
use super::{MAX_DELAY_SAMPLES, NodeSpec, RouteTap};
use crate::live_plugin::LIVE_BLOCK;

/// Additional realtime history over the graph's declared latency. If a
/// plug-in outgrows this reservation, export rejects it and playback uses
/// the retained history without reallocating on the audio thread.
pub(crate) const EXTRA_HISTORY: usize = LIVE_BLOCK * 64;

pub(crate) fn history_capacity(initial: usize) -> usize {
    (initial + EXTRA_HISTORY).min(MAX_DELAY_SAMPLES)
}

pub(super) struct Stage {
    unit: Option<usize>,
    delay: usize,
    /// Arrival at this stage's input at each of its recent frames. The
    /// absolute ring clock and a fill count make resets constant-time.
    input: Box<[u32]>,
    seen: usize,
    first_input: Option<usize>,
    declared_bias: usize,
    worker_key: u64,
}

impl Stage {
    fn new(unit: Option<usize>, delay: usize, upstream_varies: bool, input: usize) -> Self {
        let capacity = if upstream_varies {
            if unit.is_some() {
                history_capacity(delay)
            } else {
                delay
            }
        } else {
            0
        };
        Self {
            unit,
            delay,
            input: vec![0; capacity].into(),
            seen: 0,
            first_input: Some(input),
            declared_bias: 0,
            worker_key: 0,
        }
    }

    fn arrive(&mut self, clock: usize, input: usize, exceeded: &mut bool) -> usize {
        let capacity = self.input.len();
        if capacity == 0 {
            return input + self.delay;
        }
        let write = clock % capacity;
        let first = *self.first_input.get_or_insert(input);
        let output = if self.delay == 0 {
            input
        } else if self.delay > self.seen {
            first
        } else if self.delay <= capacity {
            self.input[(clock - self.delay) % capacity] as usize
        } else {
            input
        };
        *exceeded |= self.delay > capacity;
        self.input[write] = input as u32;
        self.seen = (self.seen + 1).min(capacity);
        output + self.delay
    }
}

/// For a variable-latency tap, keep the newest render time of each arriving
/// project-relative sample. A compensating route may fetch an older phase
/// than its source currently emits. A missing phase has no corresponding PCM.
pub(super) struct TapTimeline {
    pub(super) arrival: usize,
    clock_by_phase: Box<[(usize, usize)]>,
    first: usize,
    steady_until: usize,
    steady_arrival: usize,
}

impl TapTimeline {
    fn new(arrival: usize, varies: bool, capacity: usize) -> Self {
        Self {
            arrival,
            clock_by_phase: if varies {
                vec![(0, 0); capacity + 1].into()
            } else {
                Box::new([])
            },
            first: MAX_DELAY_SAMPLES + 1,
            steady_until: 0,
            steady_arrival: arrival,
        }
    }

    fn clear(&mut self, clock: usize) {
        self.first = clock;
        self.steady_until = 0;
    }

    fn begin_transition(&mut self, clock: usize) {
        self.steady_until = clock;
    }

    pub(super) fn set(&mut self, clock: usize, arrival: usize) {
        self.arrival = arrival;
        if !self.clock_by_phase.is_empty() {
            let phase = clock - arrival;
            let at = phase % self.clock_by_phase.len();
            self.clock_by_phase[at] = (phase, clock);
        }
    }

    fn inherit(&mut self, old: &mut Self, clock: usize) {
        if old.clock_by_phase.is_empty() && !self.clock_by_phase.is_empty() {
            self.first = old.first;
            self.steady_until = clock;
            self.steady_arrival = old.arrival;
        } else {
            std::mem::swap(self, old);
        }
    }

    pub(super) fn delay_to(&self, clock: usize, target: usize) -> Option<usize> {
        if self.arrival == target || self.clock_by_phase.is_empty() {
            return Some(target - self.arrival);
        }
        let phase = clock - target;
        let (stored_phase, previous) = self.clock_by_phase[phase % self.clock_by_phase.len()];
        if stored_phase == phase && previous >= self.first && previous <= clock {
            return Some(clock - previous);
        }
        let previous = phase + self.steady_arrival;
        (previous >= self.first && previous < self.steady_until).then(|| clock - previous)
    }
}

pub(super) struct NodeTiming {
    pub(super) pre_fx: TapTimeline,
    pub(super) output: TapTimeline,
    stages: Vec<Stage>,
    instrument: bool,
}

impl NodeTiming {
    pub(super) fn new(
        node: &mut NodeSpec,
        input: usize,
        output: usize,
        variable_input: bool,
        variable_pre_fx: bool,
        variable_output: bool,
        history: usize,
    ) -> Self {
        let is_instrument = node.effects.input_instrument_latency() != 0;
        let mut varies = variable_input;
        let mut stages = Vec::new();
        let declared = node.latency_samples;
        let layout: Vec<_> = node.effects.timing_stages().collect();
        let described = layout.iter().map(|&(_, delay, _)| delay).sum::<usize>();
        let mut excess = described.saturating_sub(declared);
        let mut arrival = input;
        for (index, delay, worker_key) in layout {
            let live = worker_key.is_some();
            // Some engine clients declare the fixed part of a rack's delay
            // separately. Only the worker's change is added to that base.
            let bias = if live { excess.min(delay) } else { 0 };
            excess -= bias;
            let mut stage = Stage::new(live.then_some(index), delay - bias, varies, arrival);
            arrival += delay - bias;
            stage.declared_bias = bias;
            stage.worker_key = worker_key.unwrap_or(0);
            varies |= live;
            stages.push(stage);
        }
        if declared > described {
            stages.push(Stage::new(None, declared - described, varies, arrival));
        }
        Self {
            pre_fx: TapTimeline::new(
                input + node.effects.input_instrument_latency(),
                variable_pre_fx,
                history,
            ),
            output: TapTimeline::new(output, variable_output, history),
            stages,
            instrument: is_instrument,
        }
    }

    pub(super) fn live_delay_changed(&self, old: &Self) -> bool {
        self.stages.iter().any(|stage| {
            stage.worker_key != 0
                && old.stages.iter().any(|previous| {
                    stage.worker_key == previous.worker_key && stage.delay != previous.delay
                })
        })
    }

    pub(super) fn inherit(&mut self, old: &mut Self, clock: usize) {
        // Old tap history describes the actual PCM in surviving route delay
        // lines, even when those routes now feed a different mix.
        self.pre_fx.inherit(&mut old.pre_fx, clock);
        self.output.inherit(&mut old.output, clock);
        // Move the input history with each live worker, including when a
        // device or an upstream route has been added or removed.
        for (index, stage) in self.stages.iter_mut().enumerate() {
            let previous = if stage.worker_key != 0 {
                old.stages.iter_mut().find(|old| {
                    old.worker_key == stage.worker_key && old.declared_bias == stage.declared_bias
                })
            } else {
                old.stages.get_mut(index).filter(|old| {
                    old.unit.is_none() && stage.unit.is_none() && old.delay == stage.delay
                })
            };
            if let Some(previous) = previous {
                if !previous.input.is_empty() {
                    std::mem::swap(&mut stage.input, &mut previous.input);
                    std::mem::swap(&mut stage.seen, &mut previous.seen);
                }
                std::mem::swap(&mut stage.first_input, &mut previous.first_input);
            }
        }
    }

    pub(super) fn prepare(&mut self, node: &mut NodeSpec) -> bool {
        let mut changed = false;
        for stage in &mut self.stages {
            if let Some(unit) = stage.unit {
                let delay = node
                    .effects
                    .prepare_live_latency(unit)
                    .saturating_sub(stage.declared_bias);
                changed |= stage.delay != delay;
                stage.delay = delay;
            }
        }
        changed
    }

    pub(super) fn begin_transition(&mut self, clock: usize) {
        self.pre_fx.begin_transition(clock);
        self.output.begin_transition(clock);
    }

    pub(super) fn clear(&mut self, clock: usize) {
        self.pre_fx.clear(clock);
        self.output.clear(clock);
        for stage in &mut self.stages {
            stage.seen = 0;
        }
    }

    pub(super) fn tap(&self, tap: RouteTap) -> &TapTimeline {
        if tap == RouteTap::PreFx {
            &self.pre_fx
        } else {
            &self.output
        }
    }

    pub(super) fn arrive(&mut self, clock: usize, input: usize, exceeded: &mut bool) {
        let mut pre_fx = input;
        let mut output = input;
        for (index, stage) in self.stages.iter_mut().enumerate() {
            output = stage.arrive(clock, output, exceeded);
            *exceeded |= output > MAX_DELAY_SAMPLES;
            output = output.min(MAX_DELAY_SAMPLES);
            if index == 0 && self.instrument {
                pre_fx = output;
            }
        }
        self.pre_fx.set(clock, pre_fx);
        self.output.set(clock, output);
    }
}
