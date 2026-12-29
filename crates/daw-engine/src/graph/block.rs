// SPDX-License-Identifier: GPL-3.0-or-later
//! One node's share of a render block. Each step covers the whole block
//! before the next: inputs, the node's own sound, effects, fader, meters.
//! The output equals the frame path bit for bit, so sums keep its order.

use crate::effects::BlockKeys;
use std::{mem::MaybeUninit, ops::Range};

use super::{
    AudioGraph, CURVE_GAIN, CURVE_PAN, DelayLine, Edge, KEY_SLOTS, KeyInputs, MAX_BLOCK,
    MidiRackBlock, MidiRackLink, NO_KEY, NONE, NodeKind, NodeSpec, RouteTap, Source, StereoFrame,
    drum_pad_output,
};

/// Raw pointers to one graph's per-node state for rendering a block, so
/// several threads can each render different nodes of the same level.
///
/// Ownership rule that makes this sound: while a job runs, a node index is
/// rendered by exactly one thread. That thread alone touches the node, its
/// incoming edges (each edge has one destination) and its key and source
/// delay lines (`key_delays[index]`, `source_delays[index]`). Its output
/// blocks, including the independent Drum Rack pad blocks, have one writer
/// and are read only by downstream levels. Everything else it reads
/// (`incoming`, `key_incoming`, `keys[..].connected`, MIDI links, other
/// nodes' outputs) is either never written during the job or was written by
/// an earlier level that finished before this level started (the caller
/// orders levels with acquire/release).
#[derive(Clone, Copy)]
pub(crate) struct BlockJob {
    nodes: *mut NodeSpec,
    midi_rack_blocks: *mut MidiRackBlock,
    midi_rack_block_indices: *const usize,
    midi_rack_inputs: *const Option<MidiRackLink>,
    edges: *mut Edge,
    incoming: *const Vec<usize>,
    key_incoming: *const Vec<(usize, usize)>,
    key_delays: *mut Vec<DelayLine>,
    source_delays: *mut DelayLine,
    keys: *const KeyInputs,
    native_scope: Option<usize>,
    key_out_index: *const usize,
    node_out: *mut StereoFrame,
    loans: BlockLoans,
    /// One writer per node; downstream levels only read finished taps.
    block_taps: *mut BlockTaps,
    key_out: *mut StereoFrame,
    pre_fx_out: *mut StereoFrame,
    pre_fx_out_index: *const usize,
    drum_outputs: *mut StereoFrame,
    drum_output_taps: *const Vec<(u8, usize)>,
    node_peaks: *mut f32,
    node_energy: *mut f64,
    node_frames: *mut u32,
    node_clip_latched: *mut bool,
    gain_curves: *const f32,
    pan_curves: *const f32,
    curve_flags: *const u8,
    master_dry_delay: *mut DelayLine,
    master_dry_out: *mut StereoFrame,
    sample_rate: u32,
    start: u64,
    midi_start: u64,
    len: usize,
    with_audio: bool,
}

// SAFETY: see the ownership rule on `BlockJob`; the pointed-to graph outlives
// every use because the render thread waits for all workers before it
// touches or swaps the graph again.
unsafe impl Send for BlockJob {}
// SAFETY: as above; shared access is limited to the read-only parts.
unsafe impl Sync for BlockJob {}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BlockTaps {
    output: Signal,
    post_fx: Signal,
    pre_fx: Signal,
}

#[derive(Clone, Copy, Debug, Default)]
struct Signal {
    silent: bool,
    finite: bool,
}

impl Signal {
    fn from_frames(frames: &[StereoFrame]) -> Self {
        let mut status = Self {
            silent: true,
            finite: true,
        };
        for frame in frames {
            status.silent &= *frame == StereoFrame::ZERO;
            status.finite &= frame.left.is_finite() && frame.right.is_finite();
        }
        status
    }
}

#[derive(Clone, Copy)]
enum BlockLoans {
    None,
    Publish {
        slots: *const usize,
        inherited: *const bool,
        frames: *mut StereoFrame,
    },
    Read {
        to: *const usize,
        slots: *const usize,
        frames: *const StereoFrame,
    },
}

/// Working buffers of one node, on the render thread's stack.
struct Scratch {
    source: [StereoFrame; MAX_BLOCK],
    gates: [f32; MAX_BLOCK],
    pre_fx: [StereoFrame; MAX_BLOCK],
}

impl AudioGraph {
    /// Prepare loan slots on the control thread, before the graph is queued.
    pub(super) fn prepare_loan_buffers(&mut self) {
        self.loan_slots.clear();
        let mut count = 0;
        self.loan_slots
            .extend(self.inherit_source.iter().map(|&matched| {
                if matched {
                    let slot = count;
                    count += 1;
                    slot
                } else {
                    NONE
                }
            }));
        self.loan_frames
            .resize(count * MAX_BLOCK, StereoFrame::ZERO);
    }

    /// New-graph jobs publish inherited sources. The old graph runs after
    /// them and reads those frames while both graphs stay alive.
    pub(crate) fn fade_block_job<'a>(
        &'a mut self,
        start: u64,
        len: usize,
        lender: Option<&'a Self>,
    ) -> (BlockJob, &'a [Vec<usize>]) {
        let mut job = self.make_block_job(start, start, len, true, 0);
        job.loans = if let Some(new) = lender {
            BlockLoans::Read {
                to: self.lend_to.as_ptr(),
                slots: new.loan_slots.as_ptr(),
                frames: new.loan_frames.as_ptr(),
            }
        } else {
            BlockLoans::Publish {
                slots: self.loan_slots.as_ptr(),
                inherited: self.inherited.as_ptr(),
                frames: self.loan_frames.as_mut_ptr(),
            }
        };
        (job, &self.levels)
    }

    /// Align one frame of a fading graph's master and direct outputs without
    /// overwriting its node taps or applying one route's delay to another.
    pub(crate) fn align_fade_frame(
        &mut self,
        at: usize,
        master: StereoFrame,
        auxiliary: &mut [StereoFrame],
    ) -> StereoFrame {
        for (&(pair, node), delay) in self
            .hardware_outputs
            .iter()
            .zip(&mut self.hardware_output_delays)
        {
            auxiliary[pair].add(delay.process_at(self.node_out[node * MAX_BLOCK + at], at));
        }
        self.hardware_master_delay.process_at(master, at)
    }

    /// Hand out the raw render job and only its disjoint, read-only dependency
    /// levels. Borrowing all of the graph during a job would alias its writes.
    pub(crate) fn block_job_at(
        &mut self,
        start: u64,
        midi_start: u64,
        len: usize,
        with_audio: bool,
        dry_base: usize,
    ) -> (BlockJob, &[Vec<usize>]) {
        let job = self.make_block_job(start, midi_start, len, with_audio, dry_base);
        (job, &self.levels)
    }

    fn make_block_job(
        &mut self,
        start: u64,
        midi_start: u64,
        len: usize,
        with_audio: bool,
        dry_base: usize,
    ) -> BlockJob {
        self.prepare_live_latency(len.min(MAX_BLOCK));
        let dry_base = dry_base.min(MAX_BLOCK.saturating_sub(1));
        BlockJob {
            nodes: self.nodes.as_mut_ptr(),
            midi_rack_blocks: self.midi_rack_blocks.as_mut_ptr(),
            midi_rack_block_indices: self.midi_rack_block_indices.as_ptr(),
            midi_rack_inputs: self.midi_rack_inputs.as_ptr(),
            edges: self.edges.as_mut_ptr(),
            incoming: self.incoming.as_ptr(),
            key_incoming: self.key_incoming.as_ptr(),
            key_delays: self.key_delays.as_mut_ptr(),
            source_delays: self.source_delays.as_mut_ptr(),
            keys: self.keys.as_ptr(),
            native_scope: self.native_scope,
            key_out_index: self.key_out_index.as_ptr(),
            node_out: self.node_out.as_mut_ptr(),
            loans: BlockLoans::None,
            block_taps: self.block_taps.as_mut_ptr(),
            key_out: self.key_out.as_mut_ptr(),
            pre_fx_out: self.pre_fx_out.as_mut_ptr(),
            pre_fx_out_index: self.pre_fx_out_index.as_ptr(),
            drum_outputs: self.drum_outputs.as_mut_ptr(),
            drum_output_taps: self.drum_output_taps.as_ptr(),
            node_peaks: self.node_peaks.as_mut_ptr(),
            node_energy: self.node_energy.as_mut_ptr(),
            node_frames: self.node_frames.as_mut_ptr(),
            node_clip_latched: self.node_clip_latched.as_mut_ptr(),
            gain_curves: self.gain_curves.as_ptr(),
            pan_curves: self.pan_curves.as_ptr(),
            curve_flags: self.curve_flags.as_ptr(),
            master_dry_delay: &mut self.master_dry_delay as *mut DelayLine,
            // SAFETY: dry_base is clamped below MAX_BLOCK and the block buffer
            // outlives the job; only the single master node writes this range.
            master_dry_out: unsafe { self.master_dry_block.as_mut_ptr().add(dry_base) },
            sample_rate: self.sample_rate,
            start,
            midi_start,
            len: len.min(MAX_BLOCK),
            with_audio,
        }
    }
}

impl BlockJob {
    /// Render node `index` for this job's block.
    ///
    /// # Safety
    /// `index` must be a node of the job's graph, rendered by no other thread
    /// during this job, and every node it reads (its audio, key and MIDI sources)
    /// must have finished this block before the call (an earlier level).
    /// A fading graph's lender must have completed the whole job and remain
    /// untouched until all readers of its loan blocks finish.
    pub(crate) unsafe fn run_node(&self, index: usize) {
        // SAFETY: exclusive per the caller contract and the
        // ownership rule on `BlockJob`.
        unsafe {
            let node = &mut *self.nodes.add(index);
            node.effects.begin_block_at(self.start);
            node.source.begin_block();
            if let Some(session) = &mut node.session {
                session.begin_block();
            }
            let midi_output = *self.midi_rack_block_indices.add(index);
            if midi_output != NONE {
                (*self.midi_rack_blocks.add(midi_output)).clear();
            }
            let out =
                std::slice::from_raw_parts_mut(self.node_out.add(index * MAX_BLOCK), self.len);
            self.mix_inputs(index, out);
            let mut scratch = Scratch {
                source: [StereoFrame::ZERO; MAX_BLOCK],
                gates: [1.0; MAX_BLOCK],
                pre_fx: [StereoFrame::ZERO; MAX_BLOCK],
            };
            // A live plug-in places MIDI at the frame it has reached, and only
            // the node's own clips and MIDI devices send any inside a block.
            let midi_input = *self.midi_rack_inputs.add(index);
            let own_midi = node.session.is_some() || node.midi_fx.is_some() || midi_input.is_some();
            let run = if own_midi && node.effects.has_live() {
                1
            } else {
                self.len.max(1)
            };
            for first in (0..self.len).step_by(run) {
                let span = first..(first + run).min(self.len);
                self.render_run(node, index, span, &mut scratch, out);
            }
            if let BlockLoans::Publish {
                slots,
                inherited,
                frames,
            } = self.loans
                && *inherited.add(index)
            {
                let slot = *slots.add(index);
                std::slice::from_raw_parts_mut(frames.add(slot * MAX_BLOCK), self.len)
                    .copy_from_slice(&scratch.source[..self.len]);
            }
            let mut taps = BlockTaps::default();
            let pre_fx = &mut scratch.pre_fx[..self.len];
            let own_pre_fx = *self.pre_fx_out_index.add(index);
            if own_pre_fx != NO_KEY {
                let tap = self.pre_fx_out.add(own_pre_fx * MAX_BLOCK);
                std::slice::from_raw_parts_mut(tap, self.len).copy_from_slice(pre_fx);
                taps.pre_fx = Signal::from_frames(pre_fx);
            }
            let own_key = *self.key_out_index.add(index);
            if own_key != NO_KEY {
                let tap = self.key_out.add(own_key * MAX_BLOCK);
                std::slice::from_raw_parts_mut(tap, self.len).copy_from_slice(out);
                taps.post_fx = Signal::from_frames(out);
            }
            self.apply_fader(node, index, pre_fx, out);
            taps.output = self.meter(index, out);
            *self.block_taps.add(index) = taps;
        }
    }

    /// Sum the incoming edges into `out`, in the order the frame path does.
    ///
    /// # Safety
    /// As [`Self::run_node`]; `out` is the node's own output block.
    unsafe fn mix_inputs(&self, index: usize, out: &mut [StereoFrame]) {
        out.fill(StereoFrame::ZERO);
        // SAFETY: this node owns its incoming edges, and the blocks they read
        // belong to other nodes, whose levels have finished.
        unsafe {
            let incoming = &*self.incoming.add(index);
            for &edge_id in incoming {
                let edge = &mut *self.edges.add(edge_id);
                let flags = &*self.block_taps.add(edge.source);
                let (input, signal) = match edge.tap {
                    RouteTap::DrumPad(_) => (
                        self.drum_outputs.add(edge.drum_output * MAX_BLOCK),
                        Signal::default(),
                    ),
                    RouteTap::PreFx => {
                        let block = *self.pre_fx_out_index.add(edge.source);
                        (self.pre_fx_out.add(block * MAX_BLOCK), flags.pre_fx)
                    }
                    RouteTap::PostFx => {
                        let block = *self.key_out_index.add(edge.source);
                        (self.key_out.add(block * MAX_BLOCK), flags.post_fx)
                    }
                    RouteTap::PostMixer => {
                        (self.node_out.add(edge.source * MAX_BLOCK), flags.output)
                    }
                };
                edge.mix(
                    std::slice::from_raw_parts(input, self.len),
                    signal,
                    self.start,
                    out,
                );
            }
        }
    }

    /// Add the node's own sound to its inputs in `out`, then run its effects,
    /// for the block frames in `span`.
    ///
    /// # Safety
    /// As [`Self::run_node`].
    unsafe fn render_run(
        &self,
        node: &mut NodeSpec,
        index: usize,
        span: Range<usize>,
        scratch: &mut Scratch,
        out: &mut [StereoFrame],
    ) {
        let first = span.start;
        let source = &mut scratch.source[span.clone()];
        let gates = &mut scratch.gates[span.clone()];
        let pre_fx = &mut scratch.pre_fx[span.clone()];
        let audio = &mut out[span];
        // SAFETY: the caller's contract, unchanged.
        let gated = unsafe { self.render_source(node, index, first, source, gates) };
        if let Some(scope) = self.native_scope {
            // SAFETY: the mailbox outlives this callback job and is shared only
            // through atomics; publication copies a bounded source span.
            unsafe {
                (&*(scope as *const crate::engine::NativeScopeRing))
                    .publish_if_requested(node.id, source);
            }
        }
        // SAFETY: only this node uses its source delay.
        let delay = unsafe { &mut *self.source_delays.add(index) };
        if delay.buffer.is_empty() {
            for (audio, source) in audio.iter_mut().zip(source.iter()) {
                audio.add(*source);
            }
        } else {
            for (offset, (audio, source)) in audio.iter_mut().zip(source.iter()).enumerate() {
                audio.add(delay.process_at(*source, first + offset));
            }
        }
        // SAFETY: the caller's contract, unchanged.
        unsafe { self.run_effects(node, index, first, pre_fx, audio) };
        // SAFETY: the index table is never written during a job.
        let has_pre_fx_tap = unsafe { *self.pre_fx_out_index.add(index) } != NO_KEY;
        node.observe_live_monitor(source, pre_fx, audio, has_pre_fx_tap);
        if gated {
            for ((pre_fx, audio), gate) in pre_fx.iter_mut().zip(audio).zip(gates.iter()) {
                *pre_fx = pre_fx.scaled(*gate);
                *audio = audio.scaled(*gate);
            }
        }
    }

    /// Fill `source` (silent on entry) with the node's own sound from block
    /// frame `first`. Returns whether `gates` was filled; otherwise all are 1.
    ///
    /// # Safety
    /// As [`Self::run_node`].
    unsafe fn render_source(
        &self,
        node: &mut NodeSpec,
        index: usize,
        first: usize,
        source: &mut [StereoFrame],
        gates: &mut [f32],
    ) -> bool {
        // SAFETY: the node, its MIDI output block and its pad
        // blocks belong to this thread; the MIDI block it reads was finished
        // by an earlier level.
        unsafe {
            let midi_input = *self.midi_rack_inputs.add(index);
            let midi_output = *self.midi_rack_block_indices.add(index);
            let drum_taps = &*self.drum_output_taps.add(index);
            let lent = match self.loans {
                BlockLoans::Read { to, slots, frames } if *to.add(index) != NONE => {
                    let slot = *slots.add(*to.add(index));
                    Some(std::slice::from_raw_parts(
                        frames.add(slot * MAX_BLOCK + first),
                        source.len(),
                    ))
                }
                _ => None,
            };
            if node.session.is_none()
                && node.midi_fx.is_none()
                && midi_input.is_none()
                && drum_taps.is_empty()
                && !matches!(node.source, Source::RackMidi(_))
            {
                // Live input monitors play while stopped too: an armed track
                // is heard as soon as it is armed.
                if self.with_audio
                    || node.kind == NodeKind::MidiTrack
                    || node.source.is_live_input()
                {
                    if let Some(lent) = lent {
                        source.copy_from_slice(lent);
                    } else {
                        node.source
                            .render(self.start + first as u64, self.sample_rate, source);
                    }
                }
                return false;
            }
            if lent.is_none()
                && source.len() > 1
                && drum_taps.is_empty()
                && midi_output == NONE
                && node
                    .session
                    .as_ref()
                    .is_none_or(|session| !session.has_replay())
                && node
                    .midi_fx
                    .as_deref()
                    .is_none_or(|chain| !chain.needs_frame_updates())
            {
                let linked = midi_input.map(|link| (link, &*self.midi_rack_blocks.add(link.block)));
                self.render_event_spans(node, first, source, gates, linked);
                return true;
            }
            for (offset, (source, gate_out)) in source.iter_mut().zip(gates).enumerate() {
                let at = first + offset;
                let project_frame = self.start + at as u64;
                let (gate, lane_audio) = self.advance_session(node, project_frame);
                node.process_midi_frame(
                    self.midi_start.saturating_add(at as u64),
                    self.sample_rate,
                );
                let gate = if let Some(input) = midi_input {
                    let block = &*self.midi_rack_blocks.add(input.block);
                    input.deliver(block, node, at, self.sample_rate) * gate
                } else {
                    gate
                };
                if let Source::RackMidi(rack) = &mut node.source {
                    (*self.midi_rack_blocks.add(midi_output)).record(rack, at, gate);
                }
                let suppress_arrangement = matches!(node.source, Source::ClipLane(_))
                    && node
                        .session
                        .as_ref()
                        .is_some_and(crate::session::SessionLane::suppresses_arrangement_audio);
                if (!suppress_arrangement && self.with_audio)
                    || node.kind == NodeKind::MidiTrack
                    || node.source.is_live_input()
                {
                    *source = lent.map_or_else(
                        || node.source.sample(project_frame, self.sample_rate),
                        |lent| lent[offset],
                    );
                }
                for &(pad, output) in drum_taps {
                    *self.drum_outputs.add(output * MAX_BLOCK + at) =
                        drum_pad_output(&node.source, pad).scaled(gate);
                }
                if lent.is_none() {
                    source.add(lane_audio);
                }
                *gate_out = gate;
            }
            true
        }
    }

    fn advance_session(&self, node: &mut NodeSpec, frame: u64) -> (f32, StereoFrame) {
        match &mut node.session {
            Some(session) if self.with_audio => session.advance(
                frame,
                self.sample_rate,
                &mut node.source,
                &mut node.effects,
                &mut node.midi_fx,
            ),
            Some(_) => (0.0, StereoFrame::ZERO),
            None => (1.0, StereoFrame::ZERO),
        }
    }

    /// Dispatch the first frame of each event span in the same order as the
    /// frame path, then render the instrument with no intervening MIDI.
    fn render_event_spans(
        &self,
        node: &mut NodeSpec,
        first: usize,
        source: &mut [StereoFrame],
        gates: &mut [f32],
        linked: Option<(MidiRackLink, &MidiRackBlock)>,
    ) {
        let render =
            self.with_audio || node.kind == NodeKind::MidiTrack || node.source.is_live_input();
        let limit = first + source.len();
        let mut at = first;
        while at < limit {
            let frame = self.start + at as u64;
            let midi = self.midi_start.saturating_add(at as u64);
            let (gate, lane_audio) = self.advance_session(node, frame);
            node.process_midi_frame(midi, self.sample_rate);
            gates[at - first] = if let Some((link, block)) = linked {
                link.deliver(block, node, at, self.sample_rate) * gate
            } else {
                gate
            };

            let mut end = limit;
            if self.with_audio
                && let Some(lane) = &node.session
            {
                let left = lane.next_event_frame().saturating_sub(frame).max(1);
                end = end.min(at + left.min((end - at) as u64) as usize);
            }
            if let Some(chain) = &node.midi_fx {
                let left = chain.next_event_frame().saturating_sub(midi).max(1);
                end = end.min(at + left.min((end - at) as u64) as usize);
            }
            if let Some((link, block)) = linked {
                end = link.next_event(block, at + 1, end);
            }
            let frames = &mut source[at - first..end - first];
            if render && frames.len() == 1 {
                frames[0] = node.source.sample(frame, self.sample_rate);
            } else if render {
                node.source.render(frame, self.sample_rate, frames);
            }
            frames[0].add(lane_audio);
            for (offset, sample) in frames.iter_mut().enumerate().skip(1) {
                let (gate, lane_audio) = match &mut node.session {
                    Some(lane) if self.with_audio => {
                        lane.advance_audio(frame + offset as u64, self.sample_rate, &node.source)
                    }
                    _ => (gate, StereoFrame::ZERO),
                };
                gates[at + offset - first] = if let Some((link, block)) = linked {
                    link.gate_at(block, at + offset) * gate
                } else {
                    gate
                };
                sample.add(lane_audio);
            }
            at = end;
        }
    }

    /// Run the rack over `audio` in place, keeping the pre-insert signal.
    ///
    /// # Safety
    /// As [`Self::run_node`].
    unsafe fn run_effects(
        &self,
        node: &mut NodeSpec,
        index: usize,
        first: usize,
        pre_fx: &mut [StereoFrame],
        audio: &mut [StereoFrame],
    ) {
        // SAFETY: these tables are read-only for the duration of a job.
        let (routes, connected) = unsafe {
            (
                &*self.key_incoming.add(index),
                (*self.keys.add(index)).connected,
            )
        };
        let silent = KeyInputs {
            frames: [StereoFrame::ZERO; KEY_SLOTS],
            connected,
        };
        if routes.is_empty() {
            node.effects
                .process_span(audio, pre_fx, BlockKeys::Constant(&silent));
        } else {
            // SAFETY: as `run_node`; the key sources are in finished levels.
            unsafe { self.run_keyed_effects(node, index, first, pre_fx, audio) };
        }
    }

    /// Align sidechain keys once before the effect stages. Keep the scratch
    /// allocation off the path for racks with no sidechain routes.
    ///
    /// # Safety
    /// As [`Self::run_node`].
    #[inline(never)]
    unsafe fn run_keyed_effects(
        &self,
        node: &mut NodeSpec,
        index: usize,
        first: usize,
        pre_fx: &mut [StereoFrame],
        audio: &mut [StereoFrame],
    ) {
        // SAFETY: this node owns its key delays; its key tables are read-only.
        let (routes, delays, connected) = unsafe {
            (
                &*self.key_incoming.add(index),
                &mut *self.key_delays.add(index),
                (*self.keys.add(index)).connected,
            )
        };
        let mut keys = [MaybeUninit::<KeyInputs>::uninit(); MAX_BLOCK];
        let keys = &mut keys[..audio.len()];
        for (offset, slot) in keys.iter_mut().enumerate() {
            let at = first + offset;
            let mut frame = KeyInputs {
                frames: [StereoFrame::ZERO; KEY_SLOTS],
                connected,
            };
            for (delay, &(from, slot)) in delays.iter_mut().zip(routes) {
                // SAFETY: the key source finished this block in an earlier level.
                let key = unsafe {
                    let block = *self.key_out_index.add(from);
                    *self.key_out.add(block * MAX_BLOCK + at)
                };
                frame.frames[slot].add(delay.process_at(key, at));
            }
            slot.write(frame);
        }
        // SAFETY: every element of this slice was initialized above, and
        // MaybeUninit<KeyInputs> has the same layout as KeyInputs.
        let keys =
            unsafe { std::slice::from_raw_parts(keys.as_ptr().cast::<KeyInputs>(), keys.len()) };
        node.effects
            .process_span(audio, pre_fx, BlockKeys::PerFrame(keys));
    }

    /// Fader and pan over `out`. The master also publishes its aligned dry
    /// signal, `pre_fx`, through the same fader.
    ///
    /// # Safety
    /// As [`Self::run_node`].
    unsafe fn apply_fader(
        &self,
        node: &NodeSpec,
        index: usize,
        pre_fx: &mut [StereoFrame],
        out: &mut [StereoFrame],
    ) {
        let master = node.kind == NodeKind::Master;
        if master {
            // SAFETY: only the single master node uses this delay.
            let delay = unsafe { &mut *self.master_dry_delay };
            for (at, frame) in pre_fx.iter_mut().enumerate() {
                *frame = delay.process_at(*frame, at);
            }
        }
        // SAFETY: ramp curves are filled before the job and not written in it.
        let flags = unsafe { *self.curve_flags.add(index) };
        if flags == 0 && node.session_gain.is_none() && node.session_pan.is_none() {
            let gains = fader_gains(node.gain, node.pan);
            out.iter_mut().for_each(|frame| scale(frame, gains));
            if master {
                pre_fx.iter_mut().for_each(|frame| scale(frame, gains));
            }
        } else {
            let base = index * MAX_BLOCK;
            for (at, (out, dry)) in out.iter_mut().zip(pre_fx.iter_mut()).enumerate() {
                // SAFETY: each node has MAX_BLOCK curve values.
                let gain = if flags & CURVE_GAIN != 0 {
                    unsafe { *self.gain_curves.add(base + at) }
                } else {
                    node.gain
                };
                // SAFETY: as above.
                let pan = if flags & CURVE_PAN != 0 {
                    unsafe { *self.pan_curves.add(base + at) }
                } else {
                    node.pan
                };
                let (gain, pan) = node.fader_at(self.start + at as u64, gain, pan);
                let gains = fader_gains(gain, pan);
                scale(out, gains);
                scale(dry, gains);
            }
        }
        if master {
            // SAFETY: the job reserved `len` frames here for the master alone.
            unsafe { std::slice::from_raw_parts_mut(self.master_dry_out, self.len) }
                .copy_from_slice(pre_fx);
        }
    }

    /// Peak, energy and clip flag of the finished block.
    ///
    /// # Safety
    /// As [`Self::run_node`].
    unsafe fn meter(&self, index: usize, out: &[StereoFrame]) -> Signal {
        // SAFETY: each node has its own meter cells.
        unsafe {
            let mut peak = *self.node_peaks.add(index);
            let mut energy = 0.0_f64;
            for frame in out {
                energy += f64::from(frame.left) * f64::from(frame.left)
                    + f64::from(frame.right) * f64::from(frame.right);
                let frame_peak = frame.left.abs().max(frame.right.abs());
                if frame_peak.is_finite() && frame_peak > peak {
                    peak = frame_peak;
                }
            }
            *self.node_peaks.add(index) = peak;
            if peak >= 1.0 {
                *self.node_clip_latched.add(index) = true;
            }
            *self.node_energy.add(index) += energy;
            *self.node_frames.add(index) += self.len as u32;
            Signal {
                silent: energy == 0.0,
                finite: energy.is_finite(),
            }
        }
    }
}

/// Left and right gain of a fader position.
#[inline]
fn fader_gains(gain: f32, pan: f32) -> (f32, f32) {
    (
        gain * if pan > 0.0 { 1.0 - pan } else { 1.0 },
        gain * if pan < 0.0 { 1.0 + pan } else { 1.0 },
    )
}

#[inline]
fn scale(frame: &mut StereoFrame, (left, right): (f32, f32)) {
    frame.left *= left;
    frame.right *= right;
}

impl Edge {
    /// Add this route's block to `out`. `input` is the finished tap, whose
    /// first frame is project frame `start`.
    fn mix(&mut self, input: &[StereoFrame], signal: Signal, start: u64, out: &mut [StereoFrame]) {
        if self.is_steady() && self.delay.buffer.is_empty() {
            let gain = if self.gated { 0.0 } else { self.gain };
            if (signal.silent && gain.is_finite()) || (signal.finite && gain == 0.0) {
                // A zero adds nothing; preserve non-finite arithmetic and
                // leave any history or moving gain to the normal path.
                return;
            }
            for (out, input) in out.iter_mut().zip(input) {
                out.add(input.scaled(gain));
            }
            return;
        }
        for (at, (out, input)) in out.iter_mut().zip(input).enumerate() {
            let gain = self.gain_at(start + at as u64);
            let aligned = self.delay.process_at(input.scaled(gain), at);
            out.add(self.select_aligned_rack_branch(aligned));
        }
    }

    /// No glide, curve, Session envelope or rack selector can change the gain
    /// inside the block, and none has state to advance.
    fn is_steady(&self) -> bool {
        self.curve.is_none()
            && self.ramp_remaining == 0
            && self.gain == self.target
            && self.session_send.is_none()
            && self.rack_selector.is_none()
    }
}
