// SPDX-License-Identifier: GPL-3.0-or-later

use crate::graph::StereoFrame;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Bounded mailbox for the raw source signal of one selected native node.
/// The request is written by the control/UI side; the audio callback publishes
/// only when the node id matches. `revision` lets callers reject stale graph
/// selections without identifying a rack by position.
pub struct NativeScopeRing {
    samples: Box<[AtomicU32]>,
    request_node: AtomicU32,
    request_revision: AtomicU64,
    request_graph_generation: AtomicU64,
    /// Even values are stable; odd values mean a publication is being written.
    publication: AtomicU64,
    published_node: AtomicU32,
    published_revision: AtomicU64,
    published_graph_generation: AtomicU64,
    published_len: AtomicU32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeScopePublication {
    pub generation: u64,
    pub graph_generation: u64,
    pub node_id: u32,
    pub revision: u64,
    pub len: usize,
}

impl NativeScopeRing {
    pub const CAPACITY: usize = 4096;
    const NONE: u32 = u32::MAX;

    pub fn request(&self, node_id: u32, revision: u64, graph_generation: u64) {
        self.request_revision.store(revision, Ordering::Relaxed);
        self.request_graph_generation
            .store(graph_generation, Ordering::Relaxed);
        self.request_node.store(node_id, Ordering::Release);
    }

    pub(crate) fn publish_if_requested(&self, node_id: u32, source: &[StereoFrame]) {
        let requested = self.request_node.load(Ordering::Acquire);
        if requested != node_id {
            return;
        }
        let revision = self.request_revision.load(Ordering::Relaxed);
        let graph_generation = self.request_graph_generation.load(Ordering::Acquire);
        let len = source.len().min(Self::CAPACITY);
        let sequence = self.publication.load(Ordering::Relaxed);
        let stable = sequence | 1;
        self.publication.store(stable, Ordering::Release);
        for (index, frame) in source[..len].iter().enumerate() {
            let mono = (frame.left + frame.right) * 0.5;
            self.samples[index].store(mono.to_bits(), Ordering::Relaxed);
        }
        self.published_node.store(node_id, Ordering::Relaxed);
        self.published_revision.store(revision, Ordering::Relaxed);
        self.published_graph_generation
            .store(graph_generation, Ordering::Relaxed);
        self.published_len.store(len as u32, Ordering::Relaxed);
        self.publication
            .store(stable.wrapping_add(1) & !1, Ordering::Release);
    }

    /// Read one coherent bounded publication. A concurrent callback publication
    /// causes one retry at most; callers can simply retry on `None`.
    pub fn read_latest(&self, out: &mut [f32]) -> Option<NativeScopePublication> {
        let capacity = out.len().min(Self::CAPACITY);
        for _ in 0..2 {
            let generation = self.publication.load(Ordering::Acquire);
            if generation == 0 || generation & 1 != 0 {
                out.fill(0.0);
                return None;
            }
            let node_id = self.published_node.load(Ordering::Relaxed);
            let revision = self.published_revision.load(Ordering::Relaxed);
            let graph_generation = self.published_graph_generation.load(Ordering::Relaxed);
            let len = (self.published_len.load(Ordering::Relaxed) as usize).min(capacity);
            for (index, slot) in out[..len].iter_mut().enumerate() {
                *slot = f32::from_bits(self.samples[index].load(Ordering::Relaxed));
            }
            if self.publication.load(Ordering::Acquire) == generation {
                out[len..].fill(0.0);
                return Some(NativeScopePublication {
                    generation,
                    graph_generation,
                    node_id,
                    revision,
                    len,
                });
            }
        }
        out.fill(0.0);
        None
    }
}

impl Default for NativeScopeRing {
    fn default() -> Self {
        Self {
            samples: (0..Self::CAPACITY).map(|_| AtomicU32::new(0)).collect(),
            request_node: AtomicU32::new(Self::NONE),
            request_revision: AtomicU64::new(0),
            request_graph_generation: AtomicU64::new(0),
            publication: AtomicU64::new(0),
            published_node: AtomicU32::new(Self::NONE),
            published_revision: AtomicU64::new(0),
            published_graph_generation: AtomicU64::new(0),
            published_len: AtomicU32::new(0),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_rejects_in_progress_seqlock_publication() {
        let ring = NativeScopeRing::default();
        ring.publication.store(1, Ordering::Release);
        let mut out = [1.0_f32; 4];
        assert!(ring.read_latest(&mut out).is_none());
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn publication_carries_graph_generation() {
        let ring = NativeScopeRing::default();
        ring.request(7, 3, 11);
        ring.publish_if_requested(
            7,
            &[StereoFrame {
                left: 0.25,
                right: 0.5,
            }],
        );
        let mut out = [0.0_f32; 4];
        let publication = ring.read_latest(&mut out).expect("publication");
        assert_eq!(publication.graph_generation, 11);
        assert_eq!(publication.node_id, 7);
        assert_eq!(publication.revision, 3);
        assert_eq!(publication.len, 1);
        assert_eq!(out[0], 0.375);
    }

    #[test]
    fn wrong_node_does_not_publish_requested_scope() {
        let ring = NativeScopeRing::default();
        ring.request(7, 3, 11);
        ring.publish_if_requested(
            8,
            &[StereoFrame {
                left: 1.0,
                right: 1.0,
            }],
        );
        let mut out = [1.0_f32; 4];
        assert!(ring.read_latest(&mut out).is_none());
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn old_graph_publication_remains_identifiable_after_request_changes() {
        let ring = NativeScopeRing::default();
        ring.request(7, 3, 11);
        ring.publish_if_requested(
            7,
            &[StereoFrame {
                left: 0.25,
                right: 0.5,
            }],
        );
        ring.request(7, 4, 12);
        let mut out = [0.0_f32; 4];
        let publication = ring.read_latest(&mut out).expect("old publication");
        assert_eq!(publication.graph_generation, 11);
        assert_ne!(publication.graph_generation, 12);
        assert_eq!(publication.revision, 3);
    }
}
