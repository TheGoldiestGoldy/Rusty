// SPDX-License-Identifier: GPL-3.0-or-later
use super::{AudioGraph, MAX_BLOCK, NodeSpec, StereoFrame};
use crate::NativeParamStore;

#[derive(Debug)]
pub(super) struct Lane {
    id: u32,
    pub(super) active: bool,
    pub(super) mono: [f32; MAX_BLOCK],
}

impl NodeSpec {
    /// Call at live graph construction for the monitor and its Session lane.
    pub fn set_native_scope(&mut self, store: &NativeParamStore) {
        self.native_scope = Some(crate::process::shared(|| {
            Box::new(Lane {
                id: store.scope_id(),
                active: false,
                mono: [0.0; MAX_BLOCK],
            })
        }));
    }
}

#[derive(Default)]
pub(super) struct Selection {
    request: u64,
    lanes: [Option<usize>; 2],
}

impl AudioGraph {
    pub(crate) fn select_scope(&mut self, request: u64) {
        if self.native_scope.request == request {
            return;
        }
        let mut selection = Selection {
            request,
            lanes: [None; 2],
        };
        let mut matches = 0;
        // Bounded by MAX_NODES and only on a selection or graph change.
        for (index, node) in self.nodes.iter_mut().enumerate() {
            if let Some(lane) = &mut node.native_scope {
                lane.active = request != 0 && lane.id == request as u32;
                if lane.active {
                    if let Some(slot) = selection.lanes.get_mut(matches) {
                        *slot = Some(index);
                    }
                    matches += 1;
                }
            }
        }
        if matches > 2 {
            selection.lanes = [None; 2];
        }
        self.native_scope = selection;
    }

    pub(crate) fn scope_samples(
        &self,
        len: usize,
    ) -> Option<(u64, impl ExactSizeIterator<Item = f32> + '_)> {
        let [first, second] = self.native_scope.lanes;
        let first = first?;
        let sample = move |index: usize, i: usize| {
            if len == 1 {
                mono(self.src_frame[index])
            } else {
                self.nodes[index]
                    .native_scope
                    .as_ref()
                    .map_or(0.0, |lane| lane.mono[i])
            }
        };
        Some((
            self.native_scope.request,
            (0..len).map(move |i| sample(first, i) + second.map_or(0.0, |index| sample(index, i))),
        ))
    }
}

pub(super) fn mono(frame: StereoFrame) -> f32 {
    (frame.left + frame.right) * 0.5
}
