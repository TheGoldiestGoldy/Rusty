// SPDX-License-Identifier: GPL-3.0-or-later
use std::sync::Arc;

use crate::{StereoFrame, engine::LIVE_SWAP_FADE_FRAMES};

const FADE: usize = LIVE_SWAP_FADE_FRAMES as usize;

/// A pre-sized fractional delay. During a live graph fade both branches
/// share the old history and each records only its own new frames.
pub(super) struct Predelay {
    history: Option<Arc<[StereoFrame]>>,
    standby: Option<Arc<[StereoFrame]>>,
    shadow: [StereoFrame; FADE],
    shadow_start: usize,
    shadow_len: usize,
    overlap: bool,
    position: usize,
    filled: usize,
}

impl Predelay {
    pub fn new(max_delay: usize) -> Self {
        Self {
            history: Some(vec![StereoFrame::ZERO; max_delay.max(FADE + 2)].into()),
            standby: None,
            shadow: [StereoFrame::ZERO; FADE],
            shadow_start: 0,
            shadow_len: 0,
            overlap: false,
            position: 0,
            filled: 0,
        }
    }

    pub fn reset(&mut self) {
        self.position = 0;
        self.filled = 0;
        self.shadow_start = 0;
        self.shadow_len = 0;
    }

    pub fn adopt(&mut self, old: &mut Self) {
        if let Some(history) = &old.history {
            old.standby = self.history.replace(Arc::clone(history));
            self.overlap = true;
            old.overlap = true;
            self.shadow_start = old.position;
            old.shadow_start = old.position;
            self.position = old.position;
            self.filled = old.filled;
        }
    }

    pub fn finish_overlap(&mut self, old: &mut Self) {
        if !self.overlap || !old.overlap {
            return;
        }
        let (Some(current), Some(previous)) = (&mut self.history, &old.history) else {
            return;
        };
        if !Arc::ptr_eq(current, previous) || Arc::strong_count(current) != 2 {
            return;
        }
        drop(old.history.take()); // The live rack holds the other strong reference.
        if let Some(current) = Arc::get_mut(current) {
            let first = (current.len() - self.shadow_start).min(self.shadow_len);
            let remaining = self.shadow_len - first;
            current[self.shadow_start..self.shadow_start + first]
                .copy_from_slice(&self.shadow[..first]);
            current[..remaining].copy_from_slice(&self.shadow[first..self.shadow_len]);
        }
        self.overlap = false;
        old.overlap = false;
        self.shadow_len = 0;
        old.shadow_len = 0;
    }

    pub fn process(&mut self, input: StereoFrame, delay: f32) -> StereoFrame {
        let Some(history) = &mut self.history else {
            return input;
        };
        let len = history.len();
        if self.overlap {
            if let Some(slot) = self.shadow.get_mut(self.shadow_len) {
                *slot = input;
                self.shadow_len += 1;
            }
        } else if let Some(history) = Arc::get_mut(history) {
            history[self.position] = input;
        }
        let delay = delay.clamp(0.0, (len - 2) as f32);
        let offset = delay as usize;
        let fraction = delay - offset as f32;
        let read = |lag| {
            if lag > self.filled {
                return StereoFrame::ZERO;
            }
            let at = (self.position + len - lag) % len;
            let shadow = (at + len - self.shadow_start) % len;
            if self.overlap && shadow < self.shadow_len {
                self.shadow[shadow]
            } else {
                history[at]
            }
        };
        let first = read(offset);
        let result = if fraction == 0.0 {
            first
        } else {
            let second = read(offset + 1);
            StereoFrame {
                left: first.left + fraction * (second.left - first.left),
                right: first.right + fraction * (second.right - first.right),
            }
        };
        self.position = (self.position + 1) % len;
        self.filled = (self.filled + 1).min(len - 1);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_no_alloc::assert_no_alloc;

    #[test]
    fn predelay_fractional_reader_continues_across_wrapped_live_handoff() {
        let mut old = Predelay::new(602);
        let mut next = Predelay::new(602);
        let mut old_reference = Predelay::new(602);
        let mut next_reference = Predelay::new(602);
        let delay = 331.75;
        assert_no_alloc(|| {
            for at in 0..600 {
                let frame = StereoFrame {
                    left: at as f32,
                    right: -0.5,
                };
                assert_eq!(
                    old.process(frame, delay),
                    old_reference.process(frame, delay)
                );
                next_reference.process(frame, delay);
            }
            next.adopt(&mut old);
            for at in 0..FADE {
                let left = StereoFrame {
                    left: -(at as f32),
                    right: 0.5,
                };
                let right = StereoFrame {
                    left: at as f32 + 42.0,
                    right: -0.5,
                };
                assert_eq!(old.process(left, delay), old_reference.process(left, delay));
                assert_eq!(
                    next.process(right, delay),
                    next_reference.process(right, delay)
                );
            }
            next.finish_overlap(&mut old);
            for _ in 0..1000 {
                assert_eq!(
                    next.process(StereoFrame::ZERO, delay),
                    next_reference.process(StereoFrame::ZERO, delay)
                );
            }
            next.reset();
            assert_eq!(next.process(StereoFrame::ZERO, delay), StereoFrame::ZERO);
        });
    }
}
