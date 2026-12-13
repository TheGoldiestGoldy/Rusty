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
            let mut chase = previous.main.unwrap_or(SessionReplayCue {
                frame,
                tick,
                clip: None,
                source_clip: 0,
                phase_ticks: 0,
                launch_age_ticks: 0,
                kind: SessionTransitionKind::Initial,
                opening_audio: None,
            });
            // Chase the last cue on a seek or loop wrap. Advances within a
            // pass keep its musical phase, not a cursor from the old clock.
            if let Some(id) = chase.clip
                && let Ok(index) = self.voices.binary_search_by_key(&id, |voice| voice.clip)
            {
                let loop_ticks = self.voices[index].duration.max(1);
                let first_wrap_tick = chase
                    .tick
                    .saturating_sub(chase.phase_ticks)
                    .saturating_add(loop_ticks);
                let elapsed = tick.saturating_sub(chase.tick);
                chase.phase_ticks =
                    (chase.phase_ticks.saturating_add(elapsed)).rem_euclid(loop_ticks);
                chase.launch_age_ticks = chase.launch_age_ticks.saturating_add(elapsed);
                chase.opening_audio = chase.opening_audio.map(|audio| {
                    let elapsed = frame.saturating_sub(chase.frame);
                    let mut state = Self::advance_opening_audio(audio, elapsed, rate);
                    let steps = elapsed.min(u64::from(GATE_FRAMES)) as u8;
                    state.voice_gain = state.voice_gain.saturating_add(steps).min(GATE_FRAMES);
                    state.track_gate = state.track_gate.saturating_add(steps).min(GATE_FRAMES);
                    if elapsed >= audio.rescale(audio.frames_to_wrap, rate) {
                        // The reader has reached a later cycle, but the
                        // opening crossfade continues independently.
                        let at = self.clock.tick(frame as f64).floor() as i64;
                        let passes = at.saturating_sub(first_wrap_tick).max(0) / loop_ticks;
                        let mut cycle =
                            first_wrap_tick.saturating_add(passes.saturating_mul(loop_ticks));
                        let next = cycle.saturating_add(loop_ticks);
                        if self.clock.frame(next) <= frame {
                            cycle = next;
                        }
                        let start = self.clock.frame(cycle);
                        let end = self.clock.frame(cycle.saturating_add(loop_ticks));
                        let length = end.saturating_sub(start).max(1);
                        state.sample_rate = self.clock.rate;
                        state.position = frame.saturating_sub(start).min(length - 1);
                        state.loop_frames = NonZeroU64::new(length).unwrap();
                        state.frames_to_wrap = end.saturating_sub(frame).max(1);
                        chase.phase_ticks = tick.saturating_sub(cycle).max(0);
                    }
                    state
                });
                chase.tick = tick;
                chase.frame = frame;
            }
            chase.kind = SessionTransitionKind::Initial;
            self.apply_replay_cue(chase, frame, rate, source, effects, midi_fx);
            if let Some(mut tail) = previous.tail
                && let Some(audio) = tail.opening_audio
            {
                let elapsed = frame.saturating_sub(tail.frame);
                let mut state = Self::advance_opening_audio(audio, elapsed, rate);
                let steps = elapsed.min(u64::from(GATE_FRAMES)) as u8;
                if state.falling {
                    state.voice_gain = state.voice_gain.saturating_sub(steps);
                }
                state.track_gate = if chase.clip.is_some() {
                    state.track_gate.saturating_add(steps).min(GATE_FRAMES)
                } else {
                    state.track_gate.saturating_sub(steps)
                };
                if state.voice_gain > 0 && state.track_gate > 0 {
                    tail.opening_audio = Some(state);
                    self.apply_replay_cue(tail, frame, rate, source, effects, midi_fx);
                }
            }
        }
        while let Some(cue) = self.replay.as_mut().and_then(|replay| replay.pop(frame)) {
            self.apply_replay_cue(cue, frame, rate, source, effects, midi_fx);
        }
    }

    fn advance_opening_audio(
        mut state: CapturedAudioState,
        elapsed: u64,
        playback_rate: u32,
    ) -> CapturedAudioState {
        let passed = u64::try_from(
            (u128::from(elapsed) * u128::from(state.sample_rate.get())
                + u128::from(playback_rate) / 2)
                / u128::from(playback_rate),
        )
        .unwrap_or(u64::MAX);
        state.position = ((u128::from(state.position) + u128::from(passed))
            % u128::from(state.loop_frames.get())) as u64;
        state.frames_to_wrap = state.frames_to_wrap.saturating_sub(passed);
        state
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
        if cue.kind == SessionTransitionKind::OpeningTail {
            if let (Some(index), Some(audio)) = (target, cue.opening_audio) {
                Self::restore_opening_audio(&mut self.voices[index], audio, frame, rate);
                self.outgoing = Some((index, audio.voice_gain, audio.falling));
                self.envelope = audio.track_gate;
            }
            return;
        }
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
            if let Some(audio) = cue.opening_audio {
                self.outgoing = None;
                Self::restore_opening_audio(&mut self.voices[index], audio, frame, rate);
                self.cycle_end = frame.saturating_add(audio.rescale(audio.frames_to_wrap, rate));
                self.fade_in = audio.voice_gain;
                self.envelope = audio.track_gate;
            }
        } else if cue.kind == SessionTransitionKind::Initial {
            self.outgoing = None;
            self.envelope = 0;
        }
        self.repeat_next = i64::MAX;
        self.follow_at = i64::MAX;
    }

    fn restore_opening_audio(
        voice: &mut SessionVoice,
        state: CapturedAudioState,
        frame: u64,
        rate: u32,
    ) {
        if let Some(audio) = &mut voice.audio {
            let (position, length) = state.playback_position(rate);
            audio.set_cycle(0, length);
            voice.audio_cycle = Some(SessionAudioCycle {
                project_anchor: frame,
                reader_anchor: position,
                length: NonZeroU64::new(length).unwrap(),
                resumed: true,
            });
        }
    }
}
