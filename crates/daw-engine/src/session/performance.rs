// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio-thread observations of a Session performance. Each graph lane has
//! one producer, including when lanes render in parallel. The controller
//! drains their consumers and refuses a take whose trace lost any event.

use daw_core::session_capture::CapturedAudioState;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const TRACE_CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionTransitionKind {
    Initial,
    OpeningTail,
    Launch,
    Follow,
    Repeat,
    Stop,
}

/// A launch that actually ran or a stop that actually took effect. The tick
/// anchor is the clip's current loop phase, including a legato start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionTransition {
    pub frame: u64,
    pub tick: i64,
    pub clip: Option<u64>,
    pub anchor_tick: i64,
    pub launch_tick: i64,
    pub kind: SessionTransitionKind,
    pub opening_audio: Option<CapturedAudioState>,
}

pub struct SessionTraceReader {
    queue: Consumer<SessionTransition>,
    missed: Arc<AtomicBool>,
}

pub(super) struct SessionTraceWriter {
    queue: Producer<SessionTransition>,
    missed: Arc<AtomicBool>,
    enabled: bool,
}

impl std::fmt::Debug for SessionTraceWriter {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("SessionTraceWriter")
            .field("enabled", &self.enabled)
            .finish()
    }
}

impl SessionTraceReader {
    /// Append to control-thread storage with an explicit overall take limit.
    /// An overflow is permanent until the Session recorder starts a new take.
    pub fn drain(&mut self, out: &mut Vec<SessionTransition>, limit: usize) -> bool {
        while let Ok(event) = self.queue.pop() {
            if out.len() >= limit {
                return false;
            }
            out.push(event);
        }
        !self.missed.load(Ordering::Acquire)
    }

    pub fn reset(&mut self) {
        while self.queue.pop().is_ok() {}
        self.missed.store(false, Ordering::Release);
    }
}

impl SessionTraceWriter {
    pub(super) fn channel() -> (Self, SessionTraceReader) {
        let (producer, consumer) = RingBuffer::new(TRACE_CAPACITY);
        let missed = Arc::new(AtomicBool::new(false));
        (
            Self {
                queue: producer,
                missed: Arc::clone(&missed),
                enabled: false,
            },
            SessionTraceReader {
                queue: consumer,
                missed,
            },
        )
    }

    pub(super) fn start(&mut self, state: SessionTransition) {
        self.enabled = true;
        self.publish(state);
    }

    pub(super) fn stop(&mut self) {
        self.enabled = false;
    }

    pub(super) fn publish(&mut self, state: SessionTransition) {
        if self.enabled && self.queue.push(state).is_err() {
            self.missed.store(true, Ordering::Release);
        }
    }
}

/// Sample-aligned cue prepared from one captured Arrangement region. The
/// compiler preserves the order of all cues that share a render sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionReplayCue {
    pub frame: u64,
    pub tick: i64,
    pub clip: Option<u64>,
    pub source_clip: u64,
    pub phase_ticks: i64,
    pub launch_age_ticks: i64,
    pub kind: SessionTransitionKind,
    pub opening_audio: Option<CapturedAudioState>,
}

#[derive(Debug)]
pub(super) struct SessionReplay {
    pub(super) cues: Vec<SessionReplayCue>,
    cursor: usize,
    last_frame: Option<u64>,
}

pub(super) struct SessionReplayOpening {
    pub(super) main: Option<SessionReplayCue>,
    pub(super) tail: Option<SessionReplayCue>,
}

impl SessionReplay {
    pub(super) fn new(mut cues: Vec<SessionReplayCue>) -> Self {
        cues.sort_by_key(|cue| cue.frame);
        Self {
            cues,
            cursor: 0,
            last_frame: None,
        }
    }

    pub(super) fn next_frame(&self) -> u64 {
        self.cues.get(self.cursor).map_or(u64::MAX, |cue| cue.frame)
    }

    pub(super) fn take_position_from(&mut self, old: &Self) {
        self.cursor = old.cursor;
        self.last_frame = old.last_frame;
    }

    /// Reanchor when a seek or loop wrap moves the Arrangement cursor. The
    /// caller receives the last launch/stop and its captured outgoing voice,
    /// or an empty state if seeking before the first cue.
    pub(super) fn position(&mut self, frame: u64) -> Option<SessionReplayOpening> {
        if self.last_frame == Some(frame) {
            return None;
        }
        let discontinuity = self
            .last_frame
            .is_none_or(|last| last.saturating_add(1) != frame);
        self.last_frame = Some(frame);
        if !discontinuity {
            return None;
        }
        self.cursor = self.cues.partition_point(|cue| cue.frame < frame);
        let earlier = &self.cues[..self.cursor];
        Some(SessionReplayOpening {
            main: earlier
                .iter()
                .rfind(|cue| cue.kind != SessionTransitionKind::OpeningTail)
                .copied(),
            tail: earlier
                .last()
                .filter(|cue| cue.kind == SessionTransitionKind::OpeningTail)
                .copied(),
        })
    }

    pub(super) fn pop(&mut self, frame: u64) -> Option<SessionReplayCue> {
        let cue = *self
            .cues
            .get(self.cursor)
            .filter(|cue| cue.frame <= frame)?;
        self.cursor += 1;
        Some(cue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_overflow_is_sticky_and_resettable() {
        let (mut writer, mut reader) = SessionTraceWriter::channel();
        let initial = SessionTransition {
            frame: 0,
            tick: 0,
            clip: None,
            anchor_tick: 0,
            launch_tick: 0,
            kind: SessionTransitionKind::Initial,
            opening_audio: None,
        };
        writer.start(initial);
        for frame in 1..=TRACE_CAPACITY as u64 {
            writer.publish(SessionTransition { frame, ..initial });
        }
        writer.stop();
        let mut events = Vec::new();
        assert!(!reader.drain(&mut events, usize::MAX));
        assert_eq!(events.len(), TRACE_CAPACITY);
        assert!(!reader.drain(&mut events, usize::MAX));
        reader.reset();
        events.clear();
        writer.start(initial);
        assert!(reader.drain(&mut events, usize::MAX));
        assert_eq!(events, vec![initial]);
    }
}
