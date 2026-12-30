// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use daw_engine::{EngineTelemetry, NativeParamHandle, engine::NativeScopeRequest};
use std::sync::{Arc, Weak, atomic::Ordering};

const REFRESH: f64 = 1.0 / 30.0;
const STALE: f64 = 0.15;

#[derive(Default)]
pub(super) struct NativeScopeState {
    samples: Vec<f32>,
    owner: Weak<EngineTelemetry>,
    store: Weak<NativeParamStore>,
    request: Option<NativeScopeRequest>,
    graph: u64,
    publication: Option<u64>,
    last_read: f64,
    fresh_since: f64,
    visible: bool,
}

impl NativeScopeState {
    fn close(&mut self) {
        if let Some(request) = self.request.take()
            && let Some(owner) = self.owner.upgrade()
        {
            owner.clear_native_scope(request);
        }
        self.samples.clear();
        self.publication = None;
    }

    pub(super) fn finish_frame(&mut self) {
        if !std::mem::take(&mut self.visible) && self.request.is_some() {
            self.close();
        }
    }

    fn update(&mut self, now: f64, telemetry: &Arc<EngineTelemetry>, store: &NativeParamHandle) {
        self.visible = true;
        let graph = telemetry.graph_swaps.load(Ordering::Acquire);
        if self.owner.as_ptr() != Arc::as_ptr(telemetry)
            || self.store.as_ptr() != Arc::as_ptr(store)
            || self.graph != graph
            // A stalled UI cannot date even an unread first publication.
            // Renew the ticket before reading so its entire history expires.
            || now - self.fresh_since >= STALE
        {
            self.close();
            self.owner = Arc::downgrade(telemetry);
            self.store = Arc::downgrade(store);
            self.graph = graph;
        }
        let request = *self.request.get_or_insert_with(|| {
            self.last_read = f64::NEG_INFINITY;
            self.fresh_since = now;
            telemetry.request_native_scope(store)
        });
        if now - self.last_read >= REFRESH {
            self.last_read = now;
            let mut scratch = [0.0; 256];
            if let Some((publication, len)) = telemetry.read_native_scope(request, &mut scratch)
                && Some(publication) != self.publication
            {
                self.publication = Some(publication);
                self.fresh_since = now;
                self.samples.clear();
                let signal = &scratch[..len];
                if signal.iter().any(|sample| sample.abs() > 0.0001) {
                    self.samples.extend_from_slice(signal);
                }
            }
        }
    }
}

impl Studio {
    pub(super) fn draw_native_scope(&mut self, ui: &mut egui::Ui, rect: Rect, key: InstrumentKey) {
        if ui.is_rect_visible(rect) {
            self.paint_native_scope(ui.painter(), rect, key);
        }
    }

    pub(super) fn paint_native_scope(
        &mut self,
        painter: &egui::Painter,
        rect: Rect,
        key: InstrumentKey,
    ) {
        let state = &mut self.meters.native_scope;
        if let (Some(driver), Some(store)) = (&self.driver, self.instrument_handles.native(&key)) {
            state.update(painter.ctx().input(|i| i.time), driver.telemetry(), store);
        } else {
            state.close();
        }
        eg_scope(painter, rect, &state.samples);
        eg_label(
            painter,
            rect.left_top() + Vec2::new(8.0, 4.0),
            egui::Align2::LEFT_TOP,
            "source",
            EG_ASH,
        );
        if !state.samples.is_empty() {
            repaint::motion(painter.ctx());
        }
    }
}

#[cfg(test)]
#[path = "studio_native_scope_tests.rs"]
mod tests;
