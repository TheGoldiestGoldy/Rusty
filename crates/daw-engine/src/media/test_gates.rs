// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic gates for tests that need to hold a media read-ahead thread.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

struct GateState {
    armed: bool,
    entered: bool,
    released: bool,
}

struct Gate {
    state: Mutex<GateState>,
    cvar: Condvar,
}

static ACTIVE: Mutex<Option<Arc<Gate>>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

pub struct ReadAheadGateGuard {
    gate: Arc<Gate>,
    previous: Option<Arc<Gate>>,
    _serial: MutexGuard<'static, ()>,
}

impl ReadAheadGateGuard {
    pub fn wait_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while !state.entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .gate
                .cvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = next;
        }
        true
    }

    pub fn release(&self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.released = true;
        self.gate.cvar.notify_all();
    }
}

impl Drop for ReadAheadGateGuard {
    fn drop(&mut self) {
        self.release();
        *ACTIVE.lock().unwrap_or_else(|error| error.into_inner()) = self.previous.take();
    }
}

/// Arm a gate that blocks the next media read-ahead thread in its first read.
pub fn arm_read_ahead_gate() -> ReadAheadGateGuard {
    let serial = SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let gate = Arc::new(Gate {
        state: Mutex::new(GateState {
            armed: true,
            entered: false,
            released: false,
        }),
        cvar: Condvar::new(),
    });
    let previous = ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .replace(Arc::clone(&gate));
    ReadAheadGateGuard {
        gate,
        previous,
        _serial: serial,
    }
}

pub(crate) fn maybe_block_read_ahead() {
    let gate = ACTIVE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .map(Arc::clone);
    let Some(gate) = gate else {
        return;
    };
    let mut state = gate.state.lock().unwrap_or_else(|error| error.into_inner());
    if !state.armed {
        return;
    }
    state.armed = false;
    state.entered = true;
    gate.cvar.notify_all();
    while !state.released {
        state = gate
            .cvar
            .wait(state)
            .unwrap_or_else(|error| error.into_inner());
    }
}
