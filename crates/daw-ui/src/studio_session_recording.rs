// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[derive(Clone, Copy)]
pub(super) struct SessionRecordTarget {
    pub(super) track: u64,
    pub(super) scene: u64,
    pub(super) overdub: Option<u64>,
    pub(super) bars: Option<u8>,
}

impl Studio {
    pub(super) fn toggle_session_take(&mut self, track_id: u64, scene: u64) {
        let starts_transport = self.session_record_target.is_none()
            && (!self.playing || self.playback_view != View::Session)
            && self.recorder.is_none()
            && self.midi_take.is_none()
            && self.session_performance.is_none()
            && self.settings.calibration_job.is_none()
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.armed);
        let request = StartRequest::SessionTake {
            track: track_id,
            scene,
        };
        if starts_transport && !self.record_plugins_ready(request) {
            return;
        }
        self.plugin_starts.direct += 1;
        self.toggle_session_take_now(track_id, scene);
        self.plugin_starts.direct -= 1;
        self.plugin_starts.drop_unused();
    }

    fn toggle_session_take_now(&mut self, track_id: u64, scene: u64) {
        if let Some(target) = self.session_record_target {
            if (target.track, target.scene) == (track_id, scene) {
                if self.waiting_for_record_start() {
                    self.cancel_session_take();
                } else {
                    self.toggle_recording();
                }
            }
            return;
        }
        if self.session_performance.is_some()
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.settings.calibration_job.is_some()
        {
            self.error = Some("finish the current take or calibration first".into());
            return;
        }
        // Starting a Session take is a competing capture context. Invalidate
        // any Arrangement take waiting for publication media.
        if self.pending_queued_resume.take().is_some() {
            self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
            self.status = "queued recording canceled".into();
        }
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.armed)
        else {
            return;
        };
        let overdub = match track.session_slots.get(&scene) {
            Some(clip) if self.midi_overdub && matches!(clip.kind, ClipKind::Midi(_)) => {
                Some(clip.id)
            }
            Some(clip) => {
                self.error = Some(if matches!(clip.kind, ClipKind::Midi(_)) {
                    "this slot already has a clip. turn on overdub or clear the slot to record here."
                } else {
                    "this slot already has a clip. clear the slot to record audio here."
                }
                .into());
                return;
            }
            None => None,
        };
        let kind = track.kind;
        if overdub.is_none() && self.visible_clip_count() >= MAX_SESSION_SLOTS {
            self.error = Some(format!("session clip limit reached ({MAX_SESSION_SLOTS})"));
            return;
        }
        let target = SessionRecordTarget {
            track: track_id,
            scene,
            overdub,
            bars: self.session_record_bars,
        };
        if kind == TrackKind::Midi {
            self.start_session_midi_take(target);
        } else if kind == TrackKind::Audio {
            self.start_audio_take(Some(target));
        }
    }

    pub(super) fn session_record_plan(&self, target: SessionRecordTarget) -> RecordingPlan {
        let now = self.midi_transport_frame();
        let running = self.playing && self.playback_view == View::Session;
        // A stopped take starts on a bar line so the WAV and the clip share one
        // exact tick span; a raw playhead is neither bar nor tick aligned.
        let stopped_tick =
            (!running).then(|| self.session_bar_start_at_or_after(self.playhead_frame));
        let mut start = stopped_tick.map_or(now, |tick| self.playback_frame_at(tick));
        if running {
            let lead = self.driver.as_ref().map_or(1024, |driver| {
                let observed = driver
                    .telemetry()
                    .live_clock()
                    .map_or(0, |clock| clock.latency);
                let configured = driver
                    .info()
                    .requested_fixed_buffer_frames
                    .map_or(0, u64::from);
                observed.max(configured).max(512).saturating_mul(2)
            });
            let grid = self
                .project
                .session
                .as_ref()
                .map_or(LaunchGrid::None, |session| session.quantization);
            let clock = daw_engine::session::SessionClock::with_meter(
                self.playback_tempo_map(),
                self.sample_rate,
                self.project.time_signature,
                &self.project.meter_changes,
            );
            start = now.saturating_add(lead);
            loop {
                let count = self
                    .plan_at(start, None)
                    .count_in
                    .map_or(0, CountIn::frames);
                let earliest = now.saturating_add(lead).saturating_add(count);
                if earliest < start || start == u64::MAX {
                    break;
                }
                start = clock.as_ref().map_or_else(
                    |_| earliest.saturating_add(1),
                    |clock| clock.recording_boundary_after(earliest, grid),
                );
            }
        }
        let start_tick = stopped_tick.unwrap_or_else(|| self.playback_tick_at(start));
        // The take length is the frame span of the clip's exact tick span, so a
        // fixed-length WAV and its slot loop agree to the frame (rounding of the
        // two tick-to-frame conversions is the only difference, never an offset
        // from an unaligned start).
        let end = target.bars.map(|bars| {
            let end_tick = self.session_record_end_tick(start_tick, bars);
            let span = self
                .playback_frame_at(end_tick)
                .saturating_sub(self.playback_frame_at(start_tick));
            start.saturating_add(span.max(1))
        });
        let mut plan = self.plan_at(start, end);
        // From stopped, count-in runs before the chosen position without
        // evaluating earlier clips or any Arrangement punch/loop range.
        plan.play_from = if running { now } else { start };
        plan
    }

    fn session_bar_start_at_or_after(&self, frame: u64) -> i64 {
        use daw_core::meter::{bar_and_offset_of_tick, bar_start_tick};
        let changes = &self.project.meter_changes;
        let initial = self.project.time_signature;
        let tick = self.playback_tick_at(frame);
        let (bar, offset) = bar_and_offset_of_tick(changes, initial, tick);
        let bar = if offset == 0 {
            bar
        } else {
            bar.saturating_add(1)
        };
        bar_start_tick(changes, initial, bar)
    }

    fn session_record_end_tick(&self, start_tick: i64, bars: u8) -> i64 {
        use daw_core::meter::{bar_and_offset_of_tick, bar_start_tick, bar_ticks, meter_at};
        let changes = &self.project.meter_changes;
        let initial = self.project.time_signature;
        let (bar, offset) = bar_and_offset_of_tick(changes, initial, start_tick);
        let end_bar = bar.saturating_add(u64::from(bars));
        let end_bar_ticks = bar_ticks(meter_at(changes, initial, end_bar));
        bar_start_tick(changes, initial, end_bar).saturating_add(offset.min(end_bar_ticks - 1))
    }

    pub(super) fn begin_session_take(
        &mut self,
        mut plan: RecordingPlan,
        capture: Option<TrackCapture>,
        input: Option<TimedHardwareInput<'_>>,
    ) -> bool {
        self.session_record_ticket = self.session_record_ticket.saturating_add(1);
        plan.session_ticket = self.session_record_ticket;
        if !self.playing || self.playback_view != View::Session {
            let previous = self.playhead_frame;
            self.playhead_frame = plan.play_from;
            self.start_playback_with_capture(false, capture, Some((plan, input)));
            if !self.playing {
                self.playhead_frame = previous;
            }
            return self.playing;
        }
        let Some(mut driver) = self.driver.take() else {
            return false;
        };
        let offset = input
            .as_ref()
            .and_then(|input| self.input_offset(input.source, input.channels, &driver));
        let telemetry = Arc::clone(driver.telemetry());
        telemetry.recording_start.store(0, Ordering::Release);
        let started = match capture {
            Some(capture) => driver.controller().begin_track_capture(
                capture,
                plan.session_ticket,
                plan.start,
                plan.count_in,
            ),
            None => driver
                .controller()
                .immediate(EngineCommand::BeginLiveSessionRecording {
                    ticket: plan.session_ticket,
                    start_frame: plan.start,
                    count_in: plan.count_in,
                }),
        }
        .is_ok();
        if started && let Some(input) = input {
            let _ = input.clock.timed_gate.set(TimedInputGate {
                telemetry,
                rate: self.sample_rate,
                limit: plan.end.map_or(u64::MAX, |end| end - plan.start),
                offset,
            });
        }
        self.driver = Some(driver);
        if !started {
            self.error = Some("cannot queue the slot take. try record again.".into());
        }
        started
    }

    pub(super) fn start_session_track_take(
        &mut self,
        slot: SessionRecordTarget,
        tap: AudioInputTap,
    ) {
        if !self.recording_output_clock_available() {
            return;
        }
        self.prepare_recording_rate();
        let result = next_take_path(slot.track).and_then(|path| {
            let plan = self.session_record_plan(slot);
            self.prepare_track_take(path, slot.track, tap, Some(plan))
                .map(|(recording, capture)| (plan, recording, capture))
        });
        let (plan, recording, capture) = match result {
            Ok(parts) => parts,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if self.begin_session_take(plan, Some(capture), None) {
            self.session_record_target = Some(slot);
            self.recorder = Some(recording);
            self.status = "recording audio into the slot".into();
        } else {
            let partial = partial_path(&recording.path);
            drop(recording);
            let _ = fs::remove_file(partial);
        }
    }

    pub(super) fn start_session_midi_take(&mut self, slot: SessionRecordTarget) {
        if !self.recording_output_clock_available() {
            return;
        }
        if !self.midi_keyboard_available() {
            self.error = Some(
                "enable a midi port or the computer keys in devices before recording midi".into(),
            );
            return;
        }
        self.prepare_recording_rate();
        let plan = self.session_record_plan(slot);
        let mut take = self.initial_midi_take(slot.track, plan.start, Some(plan));
        if let Some(clip) = slot.overdub {
            if self.playing && self.playback_view == View::Session {
                let Some((meter, anchor)) = self.session_meters.get(&clip).and_then(|meter| {
                    let (_, anchor) = meter.watch_overdub()?;
                    Some((Arc::clone(meter), anchor))
                }) else {
                    self.error = Some("launch the midi clip before overdubbing it".into());
                    return;
                };
                take.session_loop_offset = take.start_tick.saturating_sub(anchor);
                take.session_overdub = Some(meter);
            } else {
                self.session_active.insert(slot.track, clip);
            }
        }
        // BeginRecording replaces this before any stamped event can enter the take.
        if self.begin_session_take(plan, None, None) {
            self.session_record_target = Some(slot);
            if let Some(clip) = slot.overdub
                && take.session_overdub.is_none()
            {
                if let Some(meter) = self
                    .session_meters
                    .get(&clip)
                    .filter(|meter| meter.watch_overdub().is_some())
                    .cloned()
                {
                    take.session_overdub = Some(meter);
                } else {
                    self.cancel_session_take();
                    self.error = Some("the clip is not playing. overdub cancelled.".into());
                    return;
                }
            }
            self.midi_take = Some(take);
            self.sync_live_midi();
            self.error = None;
            self.status = "recording midi into the slot".into();
        }
    }

    pub(super) fn session_take_duration(
        &self,
        slot: SessionRecordTarget,
        plan: RecordingPlan,
        frames: u64,
        sample_rate: u32,
    ) -> i64 {
        let start = self.playback_tick_at(plan.start);
        slot.bars.map_or_else(
            || {
                self.tap_take_placement_at_rate(plan.start, frames, sample_rate)
                    .1
            },
            |bars| {
                self.session_record_end_tick(start, bars)
                    .saturating_sub(start)
            },
        )
    }

    pub(super) fn insert_session_recording(
        &mut self,
        slot: SessionRecordTarget,
        kind: ClipKind,
        duration: i64,
    ) -> bool {
        let clip = Clip {
            id: 0,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(duration.max(1)),
            kind,
            scale_override: self.project.global_scale,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        if !self.publish_session_clip(slot.track, slot.scene, clip) {
            self.error =
                Some("the target slot is unavailable. its contents were preserved.".into());
            return false;
        }
        if self.playing
            && let Some(id) = self.selected_clip
        {
            self.session_uncompiled_clips.insert(id);
        }
        self.session_slot = Some((slot.track, slot.scene));
        true
    }

    pub(super) fn finish_session_midi_take(
        &mut self,
        slot: SessionRecordTarget,
        mut midi: MidiClip,
        duration: i64,
        phase: i64,
    ) {
        if let Some(id) = slot.overdub {
            let Some(clip) = self
                .project
                .track_mut(slot.track)
                .and_then(|track| track.session_slots.get_mut(&slot.scene))
                .filter(|clip| clip.id == id)
            else {
                self.recover_session_midi(
                    slot,
                    &midi,
                    duration,
                    "the target clip changed before overdub finished",
                );
                return;
            };
            let ClipKind::Midi(existing) = &mut clip.kind else {
                self.recover_session_midi(slot, &midi, duration, "the target slot is not midi");
                return;
            };
            let length = clip.duration.ticks().max(1);
            let phase_at = |tick: i64| phase.saturating_add(tick).rem_euclid(length);
            for note in &mut midi.notes {
                let start = phase_at(note.start.ticks());
                note.start = MusicalTime::from_ticks(start);
                let length = note.duration.ticks().min(length - start).max(1);
                note.duration = MusicalTime::from_ticks(length);
                if let Some(expression) = &note.expression {
                    note.expression = Some(expression.cropped(0, length));
                }
            }
            existing.notes.extend(midi.notes);
            existing.notes.sort_by_key(|note| note.start.ticks());
            for lane in midi.controllers {
                let destination =
                    existing.controller_mut_for_channel(lane.target, lane.midi_channel);
                if destination.points.is_empty() {
                    destination.start_at_first = lane.start_at_first || phase != 0;
                }
                if let Some(earliest) = lane
                    .points
                    .iter()
                    .map(|point| phase_at(point.time.ticks()))
                    .min()
                {
                    destination.anchor_before_overdub(earliest);
                }
                for point in lane.points {
                    destination.set_overdub_point(
                        phase_at(point.time.ticks()),
                        point.value,
                        point.step,
                        point.discontinuity,
                    );
                }
            }
            self.selected_track = Some(slot.track);
            self.selected_clip = Some(id);
            self.session_slot = Some((slot.track, slot.scene));
            self.detail = Detail::Clip;
            self.dirty = true;
            if self.playing {
                self.session_uncompiled_clips.insert(id);
            }
            self.status = "added midi to the slot".into();
        } else if self.insert_session_recording(slot, ClipKind::Midi(midi.clone()), duration) {
            self.status = "recorded midi into the slot".into();
        } else {
            self.recover_session_midi(slot, &midi, duration, "the slot could not take the clip");
        }
    }

    /// A MIDI take that cannot be published must not vanish with the in-memory
    /// take. Write it as a standard MIDI file next to the audio takes; the user
    /// can drag it back in with midi import.
    pub(super) fn recover_session_midi(
        &mut self,
        slot: SessionRecordTarget,
        midi: &MidiClip,
        duration: i64,
        reason: &str,
    ) {
        match self.save_unplaced_midi_take(&take_directory(), slot.track, midi, duration) {
            Ok(path) => {
                self.status = format!("midi take saved at {}", path.display());
                self.error = Some(format!(
                    "{reason}. the take was saved as a midi file. import it to place it."
                ));
            }
            Err(error) => {
                self.error = Some(format!(
                    "{reason}. the midi take could not be saved: {error}"
                ));
            }
        }
    }

    fn save_unplaced_midi_take(
        &self,
        directory: &std::path::Path,
        track_id: u64,
        midi: &MidiClip,
        duration: i64,
    ) -> Result<PathBuf, String> {
        let bpm = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |tempo| tempo.bpm());
        let signature = (
            self.project.time_signature.numerator,
            self.project.time_signature.denominator,
        );
        let pitch_bend_range = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map_or(daw_core::DEFAULT_PITCH_BEND_RANGE, |track| {
                track.pitch_bend_range
            });
        let export = [daw_core::ExportMidiTrack {
            name: "midi take",
            channel: 0,
            pitch_bend_range,
            clips: vec![(0, duration.max(1), midi)],
        }];
        let bytes = daw_core::export_midi(bpm, signature, &export)?;
        fs::create_dir_all(directory).map_err(|error| format!("recording directory: {error}"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_millis());
        let mut path = directory.join(format!("Take-{stamp}-{track_id}.mid"));
        let mut suffix = 1;
        while path.exists() {
            path = directory.join(format!("Take-{stamp}-{track_id}-{suffix}.mid"));
            suffix += 1;
        }
        fs::write(&path, bytes).map_err(|error| format!("write {}: {error}", path.display()))?;
        Ok(path)
    }

    pub(super) fn cancel_session_take(&mut self) {
        if self.session_record_target.take().is_none() {
            return;
        }
        self.midi_take = None;
        if let Some(take) = self.recorder.take() {
            let partial = partial_path(&take.path);
            drop(take);
            let _ = fs::remove_file(partial);
        }
        let keep_playing = self.driver.as_mut().is_some_and(|driver| {
            let advancing = driver
                .telemetry()
                .live_clock()
                .is_some_and(|clock| clock.playing);
            advancing
                && driver
                    .controller()
                    .immediate(EngineCommand::CancelSessionRecording {
                        ticket: self.session_record_ticket,
                    })
                    .is_ok()
        });
        if !keep_playing {
            self.pause_playback();
        }
        self.sync_live_midi();
        self.status = "slot recording cancelled".into();
    }

    pub(super) fn poll_session_recording(&mut self) {
        if self.session_record_target.is_none() {
            return;
        }
        let rejected = self.driver.as_ref().is_some_and(|driver| {
            driver
                .telemetry()
                .session_recording_rejected
                .load(Ordering::Acquire)
                == self.session_record_ticket
        });
        if rejected {
            self.cancel_session_take();
            self.error = Some(
                "the audio callback missed the recording boundary. try recording again.".into(),
            );
        } else if self
            .midi_take
            .as_ref()
            .is_some_and(|take| !take.session_overdub_valid())
        {
            self.cancel_session_take();
            self.error = Some("the clip relaunched or stopped. overdub cancelled.".into());
        }
    }
}

#[cfg(test)]
#[path = "studio_session_recording_tests.rs"]
mod session_recording_tests;

#[cfg(test)]
#[path = "studio_equal_tick_session_overdub_tests.rs"]
mod equal_tick_session_overdub_tests;
