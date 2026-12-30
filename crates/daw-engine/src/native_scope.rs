// SPDX-License-Identifier: GPL-3.0-or-later
//! Only the callback publishes, after all workers have returned. A request
//! identifies a live parameter store (one track/device UID pair), not a node
//! number that another graph or rack branch can reuse.
use super::{EngineTelemetry, RenderEngine};
use crate::NativeParamStore;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

const WINDOW: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NativeScopeRequest(u64);

#[derive(Default)]
pub(super) struct NativeScopeRing {
    ticket: AtomicU32,
    requested: AtomicU64,
    sequence: AtomicU64,
    published: AtomicU64,
    graph: AtomicU64,
    end: AtomicU32,
    len: AtomicU32,
    samples: ScopeSamples,
}

struct ScopeSamples([AtomicU32; WINDOW]);
impl Default for ScopeSamples {
    fn default() -> Self {
        Self([const { AtomicU32::new(0) }; WINDOW])
    }
}

impl EngineTelemetry {
    pub fn request_native_scope(&self, store: &NativeParamStore) -> NativeScopeRequest {
        let ring = &self.native_scope;
        let ticket = ring.ticket.fetch_add(1, Ordering::Relaxed);
        let request = (u64::from(ticket) << 32) | u64::from(store.scope_id());
        ring.requested.store(request, Ordering::Release);
        NativeScopeRequest(request)
    }

    pub fn clear_native_scope(&self, request: NativeScopeRequest) {
        let _ = self.native_scope.requested.compare_exchange(
            request.0,
            0,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }

    /// Returns (publication counter, sample count). The destination is scratch:
    /// on failure no part of it is suitable for display.
    pub fn read_native_scope(
        &self,
        request: NativeScopeRequest,
        out: &mut [f32],
    ) -> Option<(u64, usize)> {
        let ring = &self.native_scope;
        let sequence = ring.sequence.load(Ordering::Acquire);
        if sequence & 1 != 0 || ring.published.load(Ordering::Relaxed) != request.0 {
            return None;
        }
        let graph = ring.graph.load(Ordering::Relaxed);
        let len = out.len().min(ring.len.load(Ordering::Relaxed) as usize);
        let start = ring.end.load(Ordering::Relaxed) as usize + WINDOW - len;
        for (i, dst) in out[..len].iter_mut().enumerate() {
            *dst = f32::from_bits(ring.samples.0[(start + i) % WINDOW].load(Ordering::Relaxed));
        }
        // If any payload load observed the next write, its release fence
        // synchronizes with this fence and the odd sequence must be visible.
        fence(Ordering::Acquire);
        (ring.sequence.load(Ordering::Relaxed) == sequence
            && ring.requested.load(Ordering::Acquire) == request.0
            && self.graph_swaps.load(Ordering::Acquire) == graph)
            .then_some((sequence, len))
    }
}

impl NativeScopeRing {
    pub(super) fn discard_history(&self) {
        let request = self.requested.load(Ordering::Acquire);
        if request != 0 {
            self.append(
                request,
                self.graph.load(Ordering::Relaxed),
                std::iter::empty(),
            );
        }
    }

    fn append(&self, request: u64, graph: u64, samples: impl ExactSizeIterator<Item = f32>) {
        let same = self.published.load(Ordering::Relaxed) == request
            && self.graph.load(Ordering::Relaxed) == graph;
        let old = if same && samples.len() != 0 {
            self.len.load(Ordering::Relaxed) as usize
        } else {
            0
        };
        let end = self.end.load(Ordering::Relaxed) as usize;
        let count = samples.len();
        let seq = self.sequence.load(Ordering::Relaxed);
        self.sequence.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (i, value) in samples.enumerate() {
            self.samples.0[(end + i) % WINDOW].store(value.to_bits(), Ordering::Relaxed);
        }
        self.end
            .store(((end + count) % WINDOW) as u32, Ordering::Relaxed);
        self.len
            .store((old + count).min(WINDOW) as u32, Ordering::Relaxed);
        self.graph.store(graph, Ordering::Relaxed);
        self.published.store(request, Ordering::Relaxed);
        self.sequence.store(seq.wrapping_add(2), Ordering::Release);
    }
}

impl RenderEngine {
    pub(super) fn prepare_scope(&mut self) {
        let request = self
            .telemetry
            .native_scope
            .requested
            .load(Ordering::Acquire);
        self.graph.select_scope(request);
    }

    pub(super) fn publish_scope(&self, len: usize) {
        if let Some((request, samples)) = self.graph.scope_samples(len) {
            let graph = self.telemetry.graph_swaps.load(Ordering::Relaxed);
            self.telemetry.native_scope.append(request, graph, samples);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineCommand, GraphBuilder, NodeSpec, Source, StereoFrame, create_engine};

    #[test]
    fn native_scope_sums_only_matching_lanes_and_drops_old_graph_during_fade() {
        let selected = NativeParamStore::new(&[]);
        let other = NativeParamStore::new(&[]);
        let make = |value: f32| {
            let mut builder = GraphBuilder::new(48000);
            for (id, store, sample) in [
                (1, &selected, value),
                (2, &other, 0.7),
                (3, &selected, 0.125),
            ] {
                let mut node = NodeSpec::audio(
                    id,
                    Source::Samples {
                        frames: vec![
                            StereoFrame {
                                left: sample,
                                right: sample
                            };
                            1024
                        ]
                        .into(),
                        start_frame: 0,
                    },
                );
                node.set_native_scope(store);
                builder.add_node(node).route(id, 9, 1.0);
            }
            builder.add_node(NodeSpec::master(9));
            builder.build().unwrap()
        };
        let (mut control, mut engine) = create_engine(make(0.25));
        let t = control.telemetry().clone();
        let request = t.request_native_scope(&selected);
        control.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 256];
        engine.process_interleaved(&mut out, 2);
        let mut trace = [0.0; WINDOW];
        assert_eq!(t.read_native_scope(request, &mut trace).unwrap().1, 128);
        assert_eq!(trace[..128], [0.375; 128]);
        assert!(control.replace_graph_live(make(-0.25), 1).is_ok());
        engine.process_interleaved(&mut out, 2);
        assert_eq!(t.read_native_scope(request, &mut trace).unwrap().1, 128);
        assert_eq!(trace[..128], [-0.125; 128]);
        let next = t.request_native_scope(&other);
        assert!(t.read_native_scope(request, &mut trace).is_none());
        assert!(t.read_native_scope(next, &mut trace).is_none());
        engine.process_interleaved(&mut out[..2], 2);
        assert_eq!(t.read_native_scope(next, &mut trace).unwrap().1, 1);
        assert_eq!(trace[0], 0.7);
        control.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert_eq!(t.read_native_scope(next, &mut trace).unwrap().1, 0);
    }

    #[test]
    fn concurrent_reads_never_mix_publications() {
        let t = EngineTelemetry::default();
        let request = t.request_native_scope(&NativeParamStore::new(&[]));
        let ring = &t.native_scope;
        ring.append(request.0, 0, [1.0; WINDOW].into_iter());
        let mut trace = [0.0; WINDOW];
        std::thread::scope(|s| {
            s.spawn(|| {
                for n in 2..2000 {
                    ring.append(request.0, 0, [n as f32; WINDOW].into_iter());
                }
            });
            for _ in 0..4000 {
                if let Some((sequence, len)) = t.read_native_scope(request, &mut trace) {
                    assert_eq!(len, WINDOW);
                    assert!(trace.iter().all(|&x| x == (sequence / 2) as f32));
                }
            }
        });
        assert!(t.read_native_scope(request, &mut trace).is_some());
        assert_eq!(trace, [1999.0; WINDOW]);
        t.graph_swaps.fetch_add(1, Ordering::Release);
        assert!(t.read_native_scope(request, &mut trace).is_none());
    }
}
