// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const NATIVE_SCOPE_SAMPLES: usize = 256;
const NATIVE_SCOPE_REFRESH: f64 = 1.0 / 30.0;
const NATIVE_SCOPE_STALE: f64 = 0.15;

#[derive(Default)]
pub(super) struct NativeScopeState {
    samples: Vec<f32>,
    node: Option<u32>,
    revision: u64,
    graph_generation: u64,
    publication: u64,
    last_read: f64,
    last_signal: f64,
    peak: f32,
}

impl NativeScopeState {
    fn update(
        &mut self,
        now: f64,
        telemetry: Option<&daw_engine::EngineTelemetry>,
        node: Option<u32>,
        graph_generation: u64,
    ) {
        let changed = self.node != node || self.graph_generation != graph_generation;
        if changed {
            self.node = node;
            self.revision = self.revision.wrapping_add(1).max(1);
            self.graph_generation = graph_generation;
            self.publication = 0;
            self.last_signal = now;
            self.samples.clear();
        }
        if let (Some(telemetry), Some(node)) = (telemetry, node) {
            telemetry.request_native_scope(node, self.revision, graph_generation);
            if now - self.last_read >= NATIVE_SCOPE_REFRESH || changed {
                self.last_read = now;
                if let Some(publication) = telemetry.read_native_scope(&mut self.samples_mut())
                    && publication.revision == self.revision
                    && publication.graph_generation == graph_generation
                    && publication.node_id == node
                {
                    self.samples.truncate(publication.len);
                    self.publication = publication.generation;
                    self.last_signal = now;
                    self.peak = self
                        .samples
                        .iter()
                        .map(|sample| sample.abs())
                        .fold(0.0, f32::max);
                }
            }
        }
        if node.is_none() || now - self.last_signal > NATIVE_SCOPE_STALE || self.peak <= 0.0001 {
            self.samples.clear();
            self.peak = 0.0;
        }
    }

    fn samples_mut(&mut self) -> &mut [f32] {
        if self.samples.len() != NATIVE_SCOPE_SAMPLES {
            self.samples.resize(NATIVE_SCOPE_SAMPLES, 0.0);
        }
        &mut self.samples
    }
}

impl Studio {
    pub(super) fn native_scope_node(&self, track: u64, expected: BuiltinKind) -> Option<u32> {
        let track_data = self.project.tracks.iter().find(|item| item.id == track)?;
        if Self::instrument_rack(track_data).is_some() {
            return None;
        }
        let (kind, _, _) = self.native_device_of(track)?;
        (kind == expected)
            .then(|| Self::track_midi_node(track).ok())
            .flatten()
    }

    pub(super) fn draw_native_scope(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        track: u64,
        expected: BuiltinKind,
        label: &str,
    ) {
        let node = self.native_scope_node(track, expected);
        let telemetry = self.driver.as_ref().map(|driver| &**driver.telemetry());
        let now = ui.input(|input| input.time);
        let graph_generation = telemetry.map_or(
            0,
            daw_engine::EngineTelemetry::native_scope_graph_generation,
        );
        self.meters
            .native_scope
            .update(now, telemetry, node, graph_generation);
        eg_scope(ui.painter(), rect, &self.meters.native_scope.samples);
        eg_label(
            ui.painter(),
            rect.left_top() + Vec2::new(8.0, 8.0),
            egui::Align2::LEFT_TOP,
            label,
            EG_ASH,
        );
        if !self.meters.native_scope.samples.is_empty() {
            repaint::motion(ui.ctx());
        }
    }
}
