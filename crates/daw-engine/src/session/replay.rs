// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

impl SessionLane {
    pub(super) fn prepare_replay(
        &mut self,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        let replay = self.replay.as_mut().expect("replay lane");
        if let Some(previous) = replay.position(frame) {
            let tick = self.clock.tick(frame as f64).round() as i64;
            let mut chase = previous.unwrap_or(SessionReplayCue {
                frame,
                tick,
                clip: None,
                source_clip: 0,
                phase_ticks: 0,
                launch_age_ticks: 0,
                kind: SessionTransitionKind::Initial,
            });
            // Chase the last cue on a seek or loop wrap. Advances within a
            // pass keep its musical phase, not a cursor from the old clock.
            if let Some(id) = chase.clip
                && let Ok(index) = self.voices.binary_search_by_key(&id, |voice| voice.clip)
            {
                let elapsed = tick.saturating_sub(chase.tick);
                chase.phase_ticks = (chase.phase_ticks.saturating_add(elapsed))
                    .rem_euclid(self.voices[index].duration.max(1));
                chase.launch_age_ticks = chase.launch_age_ticks.saturating_add(elapsed);
                chase.tick = tick;
                chase.frame = frame;
            }
            chase.kind = SessionTransitionKind::Initial;
            self.apply_replay_cue(chase, frame, rate, source, effects, midi_fx);
        }
        while let Some(cue) = self.replay.as_mut().and_then(|replay| replay.pop(frame)) {
            self.apply_replay_cue(cue, frame, rate, source, effects, midi_fx);
        }
    }

    fn apply_replay_cue(
        &mut self,
        cue: SessionReplayCue,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        let target = cue.clip.and_then(|clip| {
            self.voices
                .binary_search_by_key(&clip, |voice| voice.clip)
                .ok()
        });
        let previous = self.active;
        if matches!(
            cue.kind,
            SessionTransitionKind::Repeat | SessionTransitionKind::Follow
        ) && let Some(old) = previous
        {
            self.emit_due(old, frame, rate, source, effects, midi_fx);
        }
        if cue.kind == SessionTransitionKind::Repeat
            && let Some(index) = target
        {
            if let Some(old) = previous {
                self.release(old, frame, rate, source, effects, midi_fx);
            }
            self.active = Some(index);
            self.publish(previous);
            self.publish(Some(index));
        } else {
            self.apply_target(
                cue.frame, cue.tick, target, false, frame, rate, source, effects, midi_fx,
            );
            if cue.source_clip != 0 && self.replay_source_clip == cue.source_clip {
                self.outgoing = None;
                self.fade_in = GATE_FRAMES;
            }
        }
        if let Some(index) = target {
            self.replay_source_clip = cue.source_clip;
            if cue.kind == SessionTransitionKind::Initial && cue.launch_age_ticks > 0 {
                self.envelope = GATE_FRAMES;
            }
            self.cycle_tick = cue.tick.saturating_sub(cue.phase_ticks);
            self.launch_anchor = cue.tick.saturating_sub(cue.launch_age_ticks);
            self.begin_cycle_from(index, frame, cue.phase_ticks);
        } else if cue.kind == SessionTransitionKind::Initial {
            self.outgoing = None;
            self.envelope = 0;
        }
        self.repeat_next = i64::MAX;
        self.follow_at = i64::MAX;
    }
}
