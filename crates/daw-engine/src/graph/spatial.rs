// SPDX-License-Identifier: GPL-3.0-or-later
use super::{AudioGraph, RouteTap};

impl AudioGraph {
    pub fn set_spatial_reservation(&mut self, bytes: usize) {
        self.spatial_reservation = bytes;
    }

    pub fn spatial_reservation(&self) -> usize {
        self.spatial_reservation
    }

    /// Prepared native reverb tail through the actual render graph, including
    /// return and master paths and post-FX versus pre-FX send taps. This is
    /// called by export preparation, never from render.
    pub fn native_spatial_tail_frames(&self) -> u64 {
        let mut input_tail = vec![0_u64; self.nodes.len()];
        let mut output_tail = vec![0_u64; self.nodes.len()];
        for &node in &self.topological_order {
            let input = self.incoming[node]
                .iter()
                .map(|&route| {
                    let edge = &self.edges[route];
                    match edge.tap {
                        RouteTap::DrumPad(_) => 0,
                        RouteTap::PreFx => input_tail[edge.source],
                        RouteTap::PostFx | RouteTap::PostMixer => output_tail[edge.source],
                    }
                })
                .max()
                .unwrap_or(0);
            let input = match &self.nodes[node].source {
                super::Source::SoundFont { instrument } => {
                    input.max(instrument.release_tail_frames())
                }
                _ => input,
            };
            input_tail[node] = input;
            output_tail[node] =
                input.saturating_add(self.nodes[node].effects.native_spatial_tail());
        }
        output_tail[self.master]
    }

    /// Return the graph node and effect UID with each reader. One effect in
    /// the editor can be instantiated on separate monitor and clip nodes.
    pub fn take_analysis_readers(&mut self) -> Vec<(u32, u64, crate::analysis::AnalysisReader)> {
        let mut readers = Vec::new();
        for node in &mut self.nodes {
            readers.extend(
                node.effects
                    .take_analysis_readers()
                    .map(|(uid, reader)| (node.id, uid, reader)),
            );
        }
        readers
    }

    pub fn impulse_response_error(&self) -> Option<(u64, &crate::spatial::IrError)> {
        self.nodes
            .iter()
            .find_map(|node| node.effects.impulse_response_error())
    }

    /// The convolution workload estimate for one advancing branch of this
    /// graph. The count is in stereo-equivalent prepared IR frames.
    pub fn spatial_workload_frames(&self) -> u64 {
        self.nodes
            .iter()
            .map(|node| node.effects.spatial_workload_frames())
            .sum()
    }

    /// Release the retired convolution history references while the incoming
    /// graph still owns each shared Arc. Called at fade completion (including
    /// premature stop), before the old graph is placed on the retirement queue.
    pub(crate) fn finish_spatial_overlap(&mut self, old: &mut Self) {
        for (index, &previous) in self.previous_index.iter().enumerate() {
            if let Some(retiring) = old.nodes.get_mut(previous)
                && retiring.id == self.nodes[index].id
            {
                self.nodes[index]
                    .effects
                    .finish_spatial_overlap(&mut retiring.effects);
            }
        }
    }
}
