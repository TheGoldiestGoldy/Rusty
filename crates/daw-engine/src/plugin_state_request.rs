// SPDX-License-Identifier: GPL-3.0-or-later
//! Asking a live plug-in worker for its state.

use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

/// Control side of an isolated worker. It is used only by UI/worker threads —
/// never by the audio callback — so a mutex and condition variable are safe.
#[derive(Default)]
pub(crate) struct StateCapture {
    pub(crate) next_id: u64,
    pub(crate) active: Option<u64>,
    pub(crate) answer: Option<Result<Vec<u8>, String>>,
}

pub(crate) type StateExchange = Arc<(Mutex<StateCapture>, Condvar)>;

/// A state request claimed before a bridge retires. Only the waiting thread
/// blocks. Dropping the request also cancels it if that thread cannot start.
pub struct PluginStateRequest {
    pub(crate) slot: StateExchange,
    pub(crate) requested: Arc<AtomicBool>,
}

impl PluginStateRequest {
    /// Whether the answer is in, waiting for it up to `timeout`. A caller that
    /// may be cancelled waits in short steps with this, then takes the answer
    /// with `wait`.
    pub fn answered(&self, timeout: Duration) -> bool {
        let (slot, ready) = &*self.slot;
        let Ok(capture) = slot.lock() else {
            return true;
        };
        ready
            .wait_timeout_while(capture, timeout, |capture| capture.answer.is_none())
            .map_or(true, |(capture, _)| capture.answer.is_some())
    }

    pub fn wait(self, timeout: Duration) -> Result<Vec<u8>, String> {
        let (slot, ready) = &*self.slot;
        let capture = slot.lock().map_err(|_| "Plugin state channel poisoned")?;
        let (mut capture, _) = ready
            .wait_timeout_while(capture, timeout, |capture| capture.answer.is_none())
            .map_err(|_| "Plugin state channel poisoned")?;
        capture
            .answer
            .take()
            .unwrap_or_else(|| Err("Plugin worker did not return state before the deadline".into()))
    }
}

impl Drop for PluginStateRequest {
    fn drop(&mut self) {
        if let Ok(mut capture) = self.slot.0.lock() {
            capture.active = None;
            capture.answer = None;
            self.requested.store(false, Ordering::Release);
        }
    }
}
