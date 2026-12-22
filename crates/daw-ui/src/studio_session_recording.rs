// SPDX-License-Identifier: GPL-3.0-or-later

#[derive(Clone, Copy)]
struct SessionRecordTarget {
    track: u64,
    scene: u64,
    overdub: Option<u64>,
    bars: Option<u8>,
}

impl Studio {
    fn toggle_session_take(&mut self, track_id: u64, scene: u64) {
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

    fn session_record_plan(&self, target: SessionRecordTarget) -> RecordingPlan {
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

    fn begin_session_take(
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

    fn start_session_track_take(&mut self, slot: SessionRecordTarget, tap: AudioInputTap) {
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

    fn start_session_midi_take(&mut self, slot: SessionRecordTarget) {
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

    fn session_take_duration(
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

    fn insert_session_recording(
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

    fn finish_session_midi_take(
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
                let mut previous_step: Option<bool> = None;
                for point in lane.points {
                    let discontinuity = point.discontinuity
                        || (point.step && previous_step.is_none_or(|step| step));
                    previous_step = Some(point.step);
                    destination.set_overdub_point(
                        phase_at(point.time.ticks()),
                        point.value,
                        point.step,
                        discontinuity,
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
    fn recover_session_midi(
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

    fn cancel_session_take(&mut self) {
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

    fn poll_session_recording(&mut self) {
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
mod session_recording_tests {
    use super::*;

    fn slot_studio(kind: TrackKind) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("slot recording", Tempo::from_bpm(120.0).unwrap());
        studio.project.session = Some(daw_core::Session::default());
        let mut track = Track::new(1, "record", kind);
        track.armed = true;
        studio.project.tracks.push(track);
        studio.view = View::Session;
        studio.next_id = 10;
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    /// Unique per test, removed on drop so a failing assertion cleans up too.
    struct ScratchDir {
        path: PathBuf,
    }

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "rusty-slot-{tag}-{}-{nanos}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn destination(bars: Option<u8>) -> SessionRecordTarget {
        SessionRecordTarget {
            track: 1,
            scene: 1,
            overdub: None,
            bars,
        }
    }

    #[test]
    fn session_record_fixed_midi_crops_preroll_and_overdubs_at_loop_phase() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.project.count_in_bars = 1;
        studio.playhead_frame = 96_000;
        let slot = destination(Some(1));
        let plan = studio.session_record_plan(slot);
        assert_eq!(
            (plan.play_from, plan.start, plan.end),
            (96_000, 96_000, Some(192_000))
        );
        assert_eq!(plan.count_in.unwrap().frames(), 96_000);
        studio.history = ProjectHistory::new(&studio.project);
        let mut take = MidiTake::new(
            1,
            plan.start,
            studio.sample_rate,
            studio.project.tempo_map.clone(),
        );
        take.timing = Some(plan);
        take.note_on(0, 40, 100, 95_000);
        take.note_on(0, 60, 100, 120_000);
        take.note_on(0, 90, 100, 192_000);
        studio.midi_take = Some(take);
        studio.session_record_target = Some(slot);
        studio.playhead_frame = 200_000;
        studio.finish_midi_take();
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert!(studio.project.tracks[0].clips.is_empty());
        let original = studio.project.tracks[0].session_slots[&1].clone();
        assert_eq!(
            (original.start.ticks(), original.duration.ticks()),
            (0, 4 * PPQ)
        );
        let ClipKind::Midi(midi) = &original.kind else {
            panic!("expected MIDI")
        };
        assert_eq!(midi.notes.len(), 1);
        assert_eq!(
            (midi.notes[0].pitch, midi.notes[0].duration.ticks()),
            (60, 3 * PPQ)
        );

        let mut take = MidiTake::new(
            1,
            200_000,
            studio.sample_rate,
            studio.project.tempo_map.clone(),
        );
        take.timing = Some(studio.plan_at(200_000, None));
        take.session_loop_offset = PPQ;
        take.note_on(0, 67, 87, 296_000);
        take.note_off(0, 67, 302_000);
        take.controller(ControllerTarget::Cc(1), 111, 296_000);
        studio.midi_take = Some(take);

        studio.session_record_target = Some(SessionRecordTarget {
            overdub: Some(original.id),
            ..destination(None)
        });
        studio.playhead_frame = 310_000;
        studio.finish_midi_take();
        let overdubbed = &studio.project.tracks[0].session_slots[&1];
        assert_eq!(
            (overdubbed.id, overdubbed.duration),
            (original.id, original.duration)
        );
        let ClipKind::Midi(overdubbed) = &overdubbed.kind else {
            panic!("expected MIDI")
        };
        assert_eq!(overdubbed.notes.len(), 2);
        assert_eq!(overdubbed.notes[1].start.ticks(), PPQ);
        assert_eq!(overdubbed.controllers[0].points[0].time.ticks(), PPQ);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].session_slots[&1], original);
        studio.history_step(false);
        assert!(studio.project.tracks[0].session_slots.is_empty());
    }

    #[test]
    fn session_record_fixed_audio_uses_the_graph_capture_and_reopens() {
        let mut studio = slot_studio(TrackKind::Audio);
        let scratch = ScratchDir::new("audio");
        let path = scratch.path.join("slot.wav");
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(MASTER_ID))
            .route(1, MASTER_ID, 0.5);
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let slot = destination(Some(1));
        let plan = studio.session_record_plan(slot);
        let (recording, capture) = studio
            .prepare_track_take(path.clone(), 1, AudioInputTap::Master, Some(plan))
            .unwrap();
        studio.session_record_target = Some(slot);
        studio.recorder = Some(recording);
        controller.start_track_capture(capture).unwrap();
        controller
            .immediate(EngineCommand::BeginSessionRecording {
                ticket: 1,
                start_frame: plan.start,
                count_in: plan.count_in,
            })
            .unwrap();
        engine.process_interleaved(&mut vec![0.0; 2 * 97_000], 2);
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let mut wav = hound::WavReader::open(&path).unwrap();
        assert_eq!(wav.duration(), 96_000);
        assert!(
            wav.samples::<f32>()
                .any(|sample| sample.unwrap().abs() > 0.01)
        );
        let saved = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&saved).unwrap();
        let clip = &studio.project.tracks[0].session_slots[&1];
        assert_eq!(clip.duration.ticks(), 4 * PPQ);
        assert_eq!(&reopened.project.tracks[0].session_slots[&1], clip);
        studio.history_step(false);
        assert!(studio.project.tracks[0].session_slots.is_empty());
        assert!(path.exists());
    }

    #[test]
    fn session_record_free_duration_and_cancel_preserve_an_existing_slot() {
        let mut studio = slot_studio(TrackKind::Midi);
        let slot = destination(None);
        let plan = studio.session_record_plan(slot);
        assert_eq!(plan.end, None);
        assert_eq!(
            studio.session_take_duration(slot, plan, 51_000, studio.sample_rate),
            2 * PPQ + PPQ / 8
        );
        studio.session_append_midi(1, 1);
        let before = studio.project.clone();
        let mut take = MidiTake::new(1, 0, studio.sample_rate, studio.project.tempo_map.clone());
        take.note_on(0, 60, 100, 1000);
        studio.midi_take = Some(take);
        studio.session_record_target = Some(slot);
        studio.cancel_session_take();
        assert!(studio.midi_take.is_none() && studio.session_record_target.is_none());
        assert!(!studio.insert_session_recording(slot, ClipKind::Midi(MidiClip::default()), PPQ));
        assert_eq!(studio.project, before);
    }

    #[test]
    fn session_record_fixed_length_crosses_the_meter_change() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.project.meter_changes = vec![(1, daw_core::TimeSignature::new(3, 4).unwrap())];
        let slot = destination(Some(2));
        let plan = studio.session_record_plan(slot);
        assert_eq!(plan.end, Some(168_000));
        assert_eq!(
            studio.session_take_duration(slot, plan, 1, studio.sample_rate),
            7 * PPQ
        );
    }

    #[test]
    fn session_record_rejected_track_capture_cannot_replace_the_first_start() {
        let mut builder = GraphBuilder::new(1_000);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 2], 2);
        let (mut accepted, mut samples, handle) = TrackCapture::new(MASTER_ID, true, 64);
        accepted.set_range(8, Some(12));
        controller
            .begin_track_capture(accepted, 1, 8, None)
            .unwrap();
        let (rejected, mut rejected_samples, _) = TrackCapture::new(MASTER_ID, true, 64);
        assert!(
            controller
                .begin_track_capture(rejected, 2, 28, None)
                .is_err()
        );
        engine.process_interleaved(&mut [0.0; 64], 2);
        assert_eq!(handle.first_frame(), Some(8));
        assert_eq!(samples.slots(), 4);
        while samples.pop().is_ok() {}
        assert!(rejected_samples.pop().is_err());
        assert_eq!(
            controller
                .telemetry()
                .recording_start
                .load(Ordering::Acquire),
            9
        );
    }

    #[test]
    fn session_record_uses_count_in_tempo_at_the_candidate_boundary() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.playing = true;
        studio.playback_view = View::Session;
        studio.playhead_frame = 93_952;
        studio.project.count_in_bars = 1;
        studio
            .project
            .tempo_map
            .insert(
                MusicalTime::from_ticks(8 * PPQ),
                Tempo::from_bpm(60.0).unwrap(),
            )
            .unwrap();
        let plan = studio.session_record_plan(destination(Some(1)));
        assert_eq!((plan.start, plan.end), (384_000, Some(576_000)));
        assert_eq!(plan.count_in.unwrap().frames(), 192_000);
    }

    #[test]
    fn session_record_old_cancel_cannot_clear_a_replacement_tap_and_late_record_is_rejected() {
        let mut builder = GraphBuilder::new(1_000);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 2 * 257], 2);

        controller
            .immediate(EngineCommand::BeginLiveSessionRecording {
                ticket: 1,
                start_frame: 128,
                count_in: None,
            })
            .unwrap();
        engine.process_interleaved(&mut [0.0; 2 * 257], 2);
        assert_eq!(
            controller
                .telemetry()
                .session_recording_rejected
                .load(Ordering::Acquire),
            1
        );
        assert_eq!(
            controller
                .telemetry()
                .recording_start
                .load(Ordering::Acquire),
            0
        );
        assert_eq!(engine.project_frame(), 514);

        let (mut next, samples, handle) = TrackCapture::new(MASTER_ID, true, 32);
        next.set_range(800, Some(810));
        controller
            .immediate(EngineCommand::CancelSessionRecording { ticket: 1 })
            .unwrap();
        controller.begin_track_capture(next, 2, 800, None).unwrap();
        engine.process_interleaved(&mut [0.0; 2 * 500], 2);
        assert_eq!(handle.first_frame(), Some(800));
        assert_eq!(samples.slots(), 10);
        assert_eq!(
            controller
                .telemetry()
                .recording_start
                .load(Ordering::Acquire),
            801
        );
    }

    #[test]
    fn session_record_filters_controllers_by_destination_and_delivery() {
        let mut studio = slot_studio(TrackKind::Midi);
        let node = Studio::track_midi_node(1).unwrap();
        studio.midi_take = Some(MidiTake::new(
            1,
            0,
            48_000,
            studio.project.tempo_map.clone(),
        ));
        studio.session_record_target = Some(destination(None));
        for (node, delivered, value) in [
            (Some(node), true, 87),
            (None, false, 1),
            (Some(node), false, 2),
            (Some(node + 1), true, 3),
        ] {
            studio.apply_routed_midi(RoutedMidi {
                port: "overdub input".into(),
                event: MidiInputEvent::ControlChange {
                    channel: 0,
                    controller: 1,
                    value,
                },
                time_ns: 0,
                node,
                delivered,
                delivery_id: 0,
            });
        }
        let take = studio.midi_take.take().unwrap();
        let lane = &take.controllers[&ControllerTarget::Cc(1)];
        assert_eq!(lane.points.len(), 1);
        assert_eq!(lane.points[0].value, ControllerTarget::Cc(1).from_raw(87));
    }

    #[test]
    fn session_record_panic_closes_only_notes_held_by_that_port() {
        let mut studio = slot_studio(TrackKind::Midi);
        let node = Studio::track_midi_node(1).unwrap();
        studio.midi_take = Some(MidiTake::new(
            1,
            0,
            48_000,
            studio.project.tempo_map.clone(),
        ));
        studio.session_record_target = Some(destination(None));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(RoutedMidi {
            port: "included".into(),
            event: MidiInputEvent::NoteOn {
                channel: 0,
                note: 60,
                velocity: 100,
            },
            time_ns: 0,
            node: Some(node),
            delivered: true,
            delivery_id: 0,
        });
        for (port, frame) in [("excluded", 30_000), ("included", 36_000)] {
            studio.playhead_frame = frame;
            studio.apply_routed_midi(RoutedMidi {
                port: port.into(),
                event: MidiInputEvent::AllNotesOff { channel: 0 },
                time_ns: 0,
                node: None,
                delivered: true,
                delivery_id: 0,
            });
        }
        let (_, midi, _) = studio.midi_take.take().unwrap().finish(48_000);
        assert_eq!(midi.notes.len(), 1);
        assert_eq!(midi.notes[0].start.ticks(), PPQ);
        assert_eq!(midi.notes[0].duration.ticks(), PPQ / 2);
    }

    #[test]
    fn session_record_overdub_keeps_natural_wrap_and_rejects_realized_relaunch() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.session_append_midi(1, 1);
        let clip = studio.project.tracks[0].session_slots[&1].id;
        studio.project.tracks[0]
            .session_slots
            .get_mut(&1)
            .unwrap()
            .duration = MusicalTime::from_ticks(PPQ / 8);
        studio.session_active.insert(1, clip);
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let (mut control, mut engine) = daw_engine::create_engine(graph);
        let meter = Arc::clone(&studio.session_meters[&clip]);
        let (activation, _) = meter.overdub_state().unwrap();
        control.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 8_000], 2);
        assert_eq!(meter.overdub_state(), Some((activation, PPQ / 8)));
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.note_on(0, 61, 99, 300);
        take.note_off(0, 61, 1_300);
        assert!(meter.watch_overdub().is_some());
        take.session_overdub = Some(meter.clone());
        studio.midi_take = Some(take);
        studio.session_record_target = Some(SessionRecordTarget {
            overdub: Some(clip),
            ..destination(None)
        });

        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(clip);
        control.launch_session(launch).unwrap();
        engine.process_interleaved(&mut [0.0; 514], 2);
        assert_ne!(meter.overdub_state().unwrap().0, activation);
        let before = studio.project.clone();
        studio.finish_midi_take();
        assert_eq!(studio.project, before);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("relaunch"))
        );
    }

    #[test]
    fn session_record_follow_again_at_the_exclusive_end_keeps_the_take() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.session_append_midi(1, 1);
        let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
        clip.duration = MusicalTime::from_ticks(PPQ / 8);
        let id = clip.id;
        studio
            .project
            .session
            .as_mut()
            .unwrap()
            .launch_mut(id)
            .follow = Some(FollowAction {
            after: FollowAfter::Linked,
            chance: 100,
            a: FollowStep::Again,
            b: FollowStep::Stop,
        });
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let (mut control, mut engine) = daw_engine::create_engine(graph);
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(id);
        control.launch_session(launch).unwrap();
        control.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 2], 2);

        let meter = Arc::clone(&studio.session_meters[&id]);
        assert!(meter.watch_overdub().is_some());
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.timing = Some(studio.plan_at(0, Some(3_000)));
        take.session_overdub = Some(Arc::clone(&meter));
        take.note_on(0, 61, 99, 300);
        take.note_off(0, 61, 1_300);
        studio.midi_take = Some(take);
        studio.session_record_target = Some(SessionRecordTarget {
            overdub: Some(id),
            ..destination(None)
        });

        // Two realizations happen before the UI polls. The first is exactly
        // at the take's exclusive end and both are outside the take.
        engine.process_interleaved(&mut [0.0; 2 * 6_257], 2);
        assert_eq!(meter.first_overdub_change(), Some(3_000));
        studio.playhead_frame = engine.project_frame();
        studio.poll_session_recording();
        assert!(studio.midi_take.is_some());
        studio.finish_midi_take();
        let ClipKind::Midi(midi) = &studio.project.tracks[0].session_slots[&1].kind else {
            panic!("expected MIDI")
        };
        assert_eq!(midi.notes.len(), 1);
        assert_eq!(midi.notes[0].pitch, 61);
    }

    #[test]
    fn session_record_publishes_without_a_live_rebuild_and_rejects_stale_launch() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.playing = true;
        studio.playback_view = View::Session;
        let slot = destination(None);
        assert!(studio.insert_session_recording(slot, ClipKind::Midi(MidiClip::default()), PPQ));
        let id = studio.project.tracks[0].session_slots[&1].id;
        assert!(studio.session_uncompiled_clips.contains(&id));
        assert!(studio.playing);
        assert!(!studio.live_swap_pending);
        studio.session_launch_clip(1, id);
        assert_eq!(studio.status, "pause and play to hear the updated slot");
    }

    #[test]
    fn session_record_fixed_take_matches_its_clip_span_at_every_rate_tempo_and_playhead() {
        use daw_core::MusicalTime;
        for rate in [44_100_u32, 48_000, 96_000] {
            for bpm in [97.3_f64, 120.0, 133.33, 71.0] {
                for bars in [1_u8, 2, 4, 8] {
                    for playhead in [0_u64, 12_345] {
                        let mut studio = slot_studio(TrackKind::Audio);
                        studio.sample_rate = rate;
                        studio.project.tempo_map =
                            daw_core::TempoMap::new(Tempo::from_bpm(bpm).unwrap());
                        studio.playhead_frame = playhead;
                        let slot = destination(Some(bars));
                        let plan = studio.session_record_plan(slot);
                        let label = format!("{rate} Hz {bpm} bpm {bars} bars playhead {playhead}");
                        let start_tick = studio.tick_at_frame(plan.start);
                        assert_eq!(start_tick % (4 * PPQ), 0, "bar aligned: {label}");
                        assert!(plan.start >= playhead, "never before the playhead: {label}");
                        let at = |ticks: i64| {
                            studio
                                .project
                                .tempo_map
                                .sample_frame_at(MusicalTime::from_ticks(ticks), rate)
                                .unwrap()
                        };
                        assert_eq!(plan.start, at(start_tick), "{label}");
                        let clip_ticks =
                            studio.session_take_duration(slot, plan, 0, studio.sample_rate);
                        assert_eq!(clip_ticks, i64::from(bars) * 4 * PPQ, "{label}");
                        // The WAV length is the frame span of the clip's own ticks.
                        let wav_frames = plan.end.unwrap() - plan.start;
                        assert_eq!(
                            wav_frames,
                            at(start_tick + clip_ticks) - at(start_tick),
                            "{label}"
                        );
                        // Against the real-valued length the only error is the
                        // rounding of two frame conversions: under one frame.
                        let exact = f64::from(bars) * 4.0 * 60.0 / bpm * f64::from(rate);
                        assert!(
                            (wav_frames as f64 - exact).abs() < 1.0,
                            "{label}: {wav_frames} vs {exact}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn session_record_occupied_slot_says_why_and_stays_untouched() {
        let mut studio = slot_studio(TrackKind::Audio);
        let clip = Clip {
            id: 0,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(AudioClip::new(PathBuf::from("existing.wav"))),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        assert!(studio.publish_session_clip(1, 1, clip));
        let before = studio.project.clone();
        studio.toggle_session_take(1, 1);
        assert!(studio.session_record_target.is_none() && studio.recorder.is_none());
        assert_eq!(
            studio.error.as_deref(),
            Some("this slot already has a clip. clear the slot to record audio here.")
        );
        assert_eq!(studio.project, before);

        let mut studio = slot_studio(TrackKind::Midi);
        studio.session_append_midi(1, 1);
        studio.midi_overdub = false;
        let before = studio.project.clone();
        studio.toggle_session_take(1, 1);
        assert!(studio.session_record_target.is_none() && studio.midi_take.is_none());
        assert_eq!(
            studio.error.as_deref(),
            Some("this slot already has a clip. turn on overdub or clear the slot to record here.")
        );
        assert_eq!(studio.project, before);
    }

    fn two_note_clip() -> MidiClip {
        let mut take = MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default());
        take.note_on(0, 60, 100, 1_000);
        take.note_off(0, 60, 25_000);
        take.note_on(0, 64, 90, 25_000);
        take.note_off(0, 64, 49_000);
        take.finish(96_000).1
    }

    fn recovered_import(directory: &std::path::Path) -> daw_core::ImportedMidi {
        let files: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mid"))
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        daw_core::import_midi(&fs::read(&files[0]).unwrap()).unwrap()
    }

    fn recovered_notes(directory: &std::path::Path) -> Vec<u8> {
        let imported = recovered_import(directory);
        let mut pitches: Vec<u8> = imported
            .tracks
            .iter()
            .flat_map(|track| track.clip.notes.iter().map(|note| note.pitch))
            .collect();
        pitches.sort_unstable();
        pitches
    }

    #[test]
    fn session_recovered_midi_take_keeps_recorded_track_bend_range() {
        let scratch = ScratchDir::new("midi-range");
        TEST_TAKE_DIR.with(|dir| *dir.borrow_mut() = Some(scratch.path.clone()));
        let mut studio = slot_studio(TrackKind::Midi);
        studio.project.tracks[0].pitch_bend_range = 12;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.note_on(1, 60, 100, 0);
        take.member_expression(1, 0, 9000, 0);
        take.member_expression(1, 2, 70, 0);
        take.note_off(1, 60, 24_000);
        let clip = take.finish(48_000).1;
        let slot = SessionRecordTarget {
            scene: 99,
            ..destination(Some(1))
        };
        studio.finish_session_midi_take(slot, clip, 4 * PPQ, 0);
        let imported = recovered_import(&scratch.path);
        let track = imported
            .tracks
            .iter()
            .find(|track| track.clip.notes.iter().any(|note| note.pitch == 60))
            .expect("recovered note track");
        assert_eq!(
            track.pitch_bend_range,
            Some(12),
            "unplaced session take must export the recorded track's configured bend range"
        );
        let expression = track.clip.notes[0].expression.as_ref().unwrap();
        assert_eq!(expression.channel, Some(1));
        assert!(!expression.pitch.is_empty());
        TEST_TAKE_DIR.with(|dir| *dir.borrow_mut() = None);
    }

    #[test]
    fn session_record_unpublishable_midi_take_is_saved_as_a_midi_file() {
        // Removed scene: the slot can no longer take the clip.
        let scratch = ScratchDir::new("midi-scene");
        TEST_TAKE_DIR.with(|dir| *dir.borrow_mut() = Some(scratch.path.clone()));
        let mut studio = slot_studio(TrackKind::Midi);
        let slot = SessionRecordTarget {
            scene: 99,
            ..destination(Some(1))
        };
        let before = studio.project.clone();
        studio.finish_session_midi_take(slot, two_note_clip(), 4 * PPQ, 0);
        assert_eq!(studio.project, before);
        assert_eq!(recovered_notes(&scratch.path), vec![60, 64]);
        assert!(
            studio.status.starts_with("midi take saved at "),
            "{}",
            studio.status
        );
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("import it to place it")),
            "{:?}",
            studio.error
        );

        // Clip limit reached.
        let scratch = ScratchDir::new("midi-limit");
        TEST_TAKE_DIR.with(|dir| *dir.borrow_mut() = Some(scratch.path.clone()));
        let mut studio = slot_studio(TrackKind::Midi);
        let filler = Clip {
            id: 0,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        for scene in 1_000..1_000 + MAX_SESSION_SLOTS as u64 {
            studio.project.tracks[0]
                .session_slots
                .insert(scene, filler.clone());
        }
        let before = studio.project.clone();
        studio.finish_session_midi_take(destination(Some(1)), two_note_clip(), 4 * PPQ, 0);
        assert_eq!(studio.project, before);
        assert_eq!(recovered_notes(&scratch.path), vec![60, 64]);
        TEST_TAKE_DIR.with(|dir| *dir.borrow_mut() = None);
    }

    #[test]
    fn session_record_stale_begin_ticket_is_reported_as_rejected() {
        let mut builder = GraphBuilder::new(1_000);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        controller.immediate(EngineCommand::Play).unwrap();
        for ticket in [3, 2] {
            controller
                .immediate(EngineCommand::BeginLiveSessionRecording {
                    ticket,
                    start_frame: 5_000,
                    count_in: None,
                })
                .unwrap();
            engine.process_interleaved(&mut [0.0; 2 * 8], 2);
        }
        let rejected = || {
            controller
                .telemetry()
                .session_recording_rejected
                .load(Ordering::Acquire)
        };
        // Ticket 3 was accepted; the stale 2 is now reported, not ignored.
        assert_eq!(rejected(), 2);
    }
    #[test]
    fn phase_wrapped_session_overdub_preserves_an_existing_authored_hold() {
        let mut studio = slot_studio(TrackKind::Midi);
        studio.session_append_midi(1, 1);
        let id = studio.project.tracks[0].session_slots[&1].id;
        {
            let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
            clip.duration = MusicalTime::from_ticks(1920);
            let ClipKind::Midi(existing) = &mut clip.kind else {
                panic!("expected MIDI slot")
            };
            existing.notes.clear();
            existing.controllers.clear();
            let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
            lane.midi_channel = Some(1);
            lane.start_at_first = false;
            lane.set_point(960, ControllerTarget::Cc(64).from_raw(0), true);
            existing.controllers.push(lane);
        }
        let mut incoming = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.midi_channel = Some(1);
        lane.start_at_first = true;
        lane.set_point(240, ControllerTarget::Cc(64).from_raw(127), true);
        incoming.controllers.push(lane);
        studio.finish_session_midi_take(
            SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: Some(id),
                bars: None,
            },
            incoming,
            1920,
            240,
        );
        let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
            panic!("expected MIDI slot")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("merged sustain lane");
        let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
        assert!(
            events.iter().any(|event| event.tick == 0 && event.raw == 0),
            "phase-wrapped overdub must preserve the authored tick-zero hold: {events:?}"
        );
        assert!(
            events
                .iter()
                .all(|event| event.tick >= 480 || event.raw == 0),
            "wrapped pedal-down leaked before tick 480: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.tick == 480 && event.raw == 127),
            "wrapped incoming pedal-down missing: {events:?}"
        );
    }
}

#[cfg(test)]
mod equal_tick_session_overdub_tests {
    use super::*;

    #[test]
    fn wrapped_session_overdub_restoration_steps_from_existing_unstepped_hold() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("slot restoration", Tempo::from_bpm(120.0).unwrap());
        studio.project.session = Some(daw_core::Session::default());
        let mut track = Track::new(1, "record", TrackKind::Midi);
        track.armed = true;
        studio.project.tracks.push(track);
        studio.view = View::Session;
        studio.next_id = 10;
        studio.history = ProjectHistory::new(&studio.project);
        studio.session_append_midi(1, 1);
        let id = studio.project.tracks[0].session_slots[&1].id;
        {
            let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
            clip.duration = MusicalTime::from_ticks(1920);
            let ClipKind::Midi(existing) = &mut clip.kind else {
                panic!("expected MIDI slot")
            };
            existing.notes.clear();
            existing.controllers.clear();
            let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
            lane.midi_channel = Some(1);
            lane.start_at_first = false;
            lane.set_point(0, ControllerTarget::Cc(11).from_raw(0), false);
            existing.controllers.push(lane);
        }
        let mut incoming = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
        lane.midi_channel = Some(1);
        lane.start_at_first = true;
        lane.set_point(0, ControllerTarget::Cc(11).from_raw(127), true);
        incoming.controllers.push(lane);
        studio.finish_session_midi_take(
            SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: Some(id),
                bars: None,
            },
            incoming,
            1920,
            480,
        );
        let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
            panic!("expected MIDI slot")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("merged expression lane");
        let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
        assert!(
            events
                .iter()
                .filter(|event| event.tick < 480)
                .all(|event| event.raw == 0),
            "phase-wrapped restoration must not ramp toward 127 early: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.tick == 480 && event.raw == 127),
            "phase-wrapped restoration missing at tick 480: {events:?}"
        );
    }

    #[test]
    fn wrapped_session_overdub_replacing_the_first_breakpoint_keeps_the_authored_hold() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("slot overdub", Tempo::from_bpm(120.0).unwrap());
        studio.project.session = Some(daw_core::Session::default());
        let mut track = Track::new(1, "record", TrackKind::Midi);
        track.armed = true;
        studio.project.tracks.push(track);
        studio.view = View::Session;
        studio.next_id = 10;
        studio.history = ProjectHistory::new(&studio.project);
        studio.session_append_midi(1, 1);
        let id = studio.project.tracks[0].session_slots[&1].id;
        {
            let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
            clip.duration = MusicalTime::from_ticks(1920);
            let ClipKind::Midi(existing) = &mut clip.kind else {
                panic!("expected MIDI slot")
            };
            existing.notes.clear();
            existing.controllers.clear();
            let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
            lane.midi_channel = Some(1);
            lane.start_at_first = false;
            lane.set_point(960, ControllerTarget::Cc(64).from_raw(0), true);
            existing.controllers.push(lane);
        }
        let mut incoming = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.midi_channel = Some(1);
        lane.start_at_first = true;
        lane.set_point(480, ControllerTarget::Cc(64).from_raw(127), true);
        incoming.controllers.push(lane);
        // Phase 480 maps the incoming point exactly onto the existing first
        // breakpoint at tick 960.
        studio.finish_session_midi_take(
            SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: Some(id),
                bars: None,
            },
            incoming,
            1920,
            480,
        );
        let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
            panic!("expected MIDI slot")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("merged sustain lane");
        let events = daw_core::clip_controller_events(std::slice::from_ref(lane), 1920, false);
        assert!(
            events.iter().any(|event| event.tick == 0 && event.raw == 0),
            "wrapped equal-tick overdub must keep the authored hold: {events:?}"
        );
        assert!(
            events
                .iter()
                .all(|event| event.tick >= 960 || event.raw == 0),
            "wrapped replacement leaked before tick 960: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.tick == 960 && event.raw == 127),
            "wrapped replacement at tick 960 missing: {events:?}"
        );
    }

    #[test]
    fn session_overdub_keeps_legitimate_ramp_before_stepped_hold() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("slot ramp", Tempo::from_bpm(120.0).unwrap());
        studio.project.session = Some(daw_core::Session::default());
        let mut track = Track::new(1, "record", TrackKind::Midi);
        track.armed = true;
        studio.project.tracks.push(track);
        studio.view = View::Session;
        studio.next_id = 10;
        studio.history = ProjectHistory::new(&studio.project);
        studio.session_append_midi(1, 1);
        let id = studio.project.tracks[0].session_slots[&1].id;
        {
            let clip = studio.project.tracks[0].session_slots.get_mut(&1).unwrap();
            clip.duration = MusicalTime::from_ticks(1920);
            let ClipKind::Midi(existing) = &mut clip.kind else {
                panic!("expected MIDI slot")
            };
            existing.notes.clear();
            existing.controllers.clear();
        }
        let mut incoming = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
        lane.midi_channel = Some(1);
        lane.start_at_first = true;
        lane.set_point(0, ControllerTarget::Cc(11).from_raw(20), false);
        lane.set_point(240, ControllerTarget::Cc(11).from_raw(100), true);
        lane.set_point(480, ControllerTarget::Cc(11).from_raw(127), true);
        incoming.controllers.push(lane);
        studio.finish_session_midi_take(
            SessionRecordTarget {
                track: 1,
                scene: 1,
                overdub: Some(id),
                bars: None,
            },
            incoming,
            1920,
            0,
        );
        let ClipKind::Midi(merged) = &studio.project.tracks[0].session_slots[&1].kind else {
            panic!("expected MIDI slot")
        };
        let lane = merged
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("merged expression lane");
        let raw_at = |tick: i64| ControllerTarget::Cc(11).to_raw(lane.value_at(tick).unwrap());
        let midpoint = raw_at(120);
        assert!(
            midpoint > 20 && midpoint < 100,
            "session overdub replaced a legitimate ramp with a hold: {midpoint} {:?}",
            lane.points
        );
        assert_eq!(raw_at(240), 100);
        assert_eq!(raw_at(479), 100);
        assert_eq!(raw_at(480), 127);
    }
}
