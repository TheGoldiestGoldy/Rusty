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
    publication: AtomicU64,
    published_node: AtomicU32,
    published_revision: AtomicU64,
    published_len: AtomicU32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeScopePublication {
    pub generation: u64,
    pub node_id: u32,
    pub revision: u64,
    pub len: usize,
}

impl NativeScopeRing {
    pub const CAPACITY: usize = 4096;
    const NONE: u32 = u32::MAX;

    pub fn request(&self, node_id: u32, revision: u64) {
        self.request_revision.store(revision, Ordering::Relaxed);
        self.request_node.store(node_id, Ordering::Release);
    }

    pub(crate) fn publish_if_requested(&self, node_id: u32, source: &[StereoFrame]) {
        let requested = self.request_node.load(Ordering::Acquire);
        if requested != node_id {
            return;
        }
        let revision = self.request_revision.load(Ordering::Relaxed);
        let len = source.len().min(Self::CAPACITY);
        for (index, frame) in source[..len].iter().enumerate() {
            let mono = (frame.left + frame.right) * 0.5;
            self.samples[index].store(mono.to_bits(), Ordering::Relaxed);
        }
        self.published_node.store(node_id, Ordering::Relaxed);
        self.published_revision.store(revision, Ordering::Relaxed);
        self.published_len.store(len as u32, Ordering::Relaxed);
        self.publication.fetch_add(1, Ordering::Release);
    }

    /// Read one coherent bounded publication. A concurrent callback publication
    /// causes one retry at most; callers can simply retry on `None`.
    pub fn read_latest(&self, out: &mut [f32]) -> Option<NativeScopePublication> {
        let capacity = out.len().min(Self::CAPACITY);
        for _ in 0..2 {
            let generation = self.publication.load(Ordering::Acquire);
            if generation == 0 {
                out.fill(0.0);
                return None;
            }
            let node_id = self.published_node.load(Ordering::Relaxed);
            let revision = self.published_revision.load(Ordering::Relaxed);
            let len = (self.published_len.load(Ordering::Relaxed) as usize).min(capacity);
            for (index, slot) in out[..len].iter_mut().enumerate() {
                *slot = f32::from_bits(self.samples[index].load(Ordering::Relaxed));
            }
            if self.publication.load(Ordering::Acquire) == generation {
                out[len..].fill(0.0);
                return Some(NativeScopePublication {
                    generation,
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
            publication: AtomicU64::new(0),
            published_node: AtomicU32::new(Self::NONE),
            published_revision: AtomicU64::new(0),
            published_len: AtomicU32::new(0),
        }
    }
}
