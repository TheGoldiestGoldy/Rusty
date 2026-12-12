// SPDX-License-Identifier: GPL-3.0-or-later
use crate::EngineCommand;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const MIX_TRACE_CAPACITY: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SessionMixerTransition {
    pub frame: u64,
    pub command: EngineCommand,
}

pub struct SessionMixerTrace {
    queue: Consumer<SessionMixerTransition>,
    overflow: Arc<AtomicBool>,
}

pub(crate) struct SessionMixerTraceWriter {
    queue: Producer<SessionMixerTransition>,
    overflow: Arc<AtomicBool>,
    enabled: bool,
}

impl SessionMixerTrace {
    pub fn drain(&mut self, out: &mut Vec<SessionMixerTransition>, limit: usize) -> bool {
        while let Ok(event) = self.queue.pop() {
            if out.len() >= limit {
                return false;
            }
            out.push(event);
        }
        !self.overflow.load(Ordering::Acquire)
    }

    pub fn reset(&mut self) {
        while self.queue.pop().is_ok() {}
        self.overflow.store(false, Ordering::Release);
    }
}

impl SessionMixerTraceWriter {
    pub(crate) fn new() -> (Self, SessionMixerTrace) {
        let (producer, consumer) = RingBuffer::new(MIX_TRACE_CAPACITY);
        let overflow = Arc::new(AtomicBool::new(false));
        (
            Self {
                queue: producer,
                overflow: Arc::clone(&overflow),
                enabled: false,
            },
            SessionMixerTrace {
                queue: consumer,
                overflow,
            },
        )
    }

    pub(crate) fn enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(crate) fn write(&mut self, frame: u64, command: EngineCommand) {
        if self.enabled
            && self
                .queue
                .push(SessionMixerTransition { frame, command })
                .is_err()
        {
            self.overflow.store(true, Ordering::Release);
        }
    }
}
