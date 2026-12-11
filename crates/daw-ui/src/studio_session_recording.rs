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
        if self.recorder.is_some()
            || self.midi_take.is_some()
            || self.settings.calibration_job.is_some()
        {
            self.error = Some("finish the current take or calibration first".into());
            return;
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
            Some(_) => return,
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
        let mut start = if running { now } else { self.playhead_frame };
        if running {
            let count = self.plan_at(now, None).count_in.map_or(0, CountIn::frames);
            // Give the command one render block to reach the running transport.
            let earliest = now.saturating_add(count).saturating_add(128);
            let step = self.project.session.as_ref().map_or(0, |session| {
                session
                    .quantization
                    .ticks(self.project.bar_ticks_at(self.tick_at_frame(now)))
            });
            start = if step > 0 {
                daw_core::time::TempoTimeline::new(&self.project.tempo_map, self.sample_rate)
                    .map_or(earliest, |clock| {
                        clock.frame_at_tick(clock.next_grid(earliest, step))
                    })
            } else {
                earliest
            };
        }
        let start_tick = self.tick_at_frame(start);
        let end = target.bars.map(|bars| {
            self.tick_to_frame(self.session_record_end_tick(start_tick, bars))
                .max(start.saturating_add(1))
        });
        let mut plan = self.plan_at(start, end);
        // From stopped, count-in runs before the chosen position without
        // evaluating earlier clips or any Arrangement punch/loop range.
        plan.play_from = if running { now } else { start };
        plan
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
        plan: RecordingPlan,
        capture: Option<TrackCapture>,
        input: Option<TimedHardwareInput<'_>>,
    ) -> bool {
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
            Some(capture) => {
                driver
                    .controller()
                    .begin_track_capture(capture, plan.start, plan.count_in)
            }
            None => driver
                .controller()
                .immediate(EngineCommand::BeginRecording {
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
        if !self.midi_keyboard_available() {
            self.error = Some(
                "enable a midi port or the computer keys in devices before recording midi".into(),
            );
            return;
        }
        self.prepare_recording_rate();
        let plan = self.session_record_plan(slot);
        let mut take = MidiTake::new(
            slot.track,
            plan.start,
            self.sample_rate,
            self.project.tempo_map.clone(),
        );
        take.timing = Some(plan);
        if let Some(clip) = slot.overdub {
            if self.playing && self.playback_view == View::Session {
                let Some(meter) = self
                    .session_meters
                    .get(&clip)
                    .filter(|meter| meter.state().0)
                else {
                    self.error = Some("launch the midi clip before overdubbing it".into());
                    return;
                };
                take.session_loop_offset = take.start_tick.saturating_sub(meter.cycle_anchor());
            } else {
                self.session_active.insert(slot.track, clip);
            }
        }
        // BeginRecording replaces this before any stamped event can enter the take.
        if self.begin_session_take(plan, None, None) {
            self.session_record_target = Some(slot);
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
    ) -> i64 {
        let start = self.tick_at_frame(plan.start);
        slot.bars.map_or_else(
            || self.tap_take_placement(plan.start, frames).1,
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
            take_id: None,
            groove: None,
            color: None,
        };
        if !self.insert_session_clip(slot.track, slot.scene, clip) {
            self.error =
                Some("the target slot is unavailable. its contents were preserved.".into());
            return false;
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
                self.error = Some("the target clip changed before overdub finished".into());
                return;
            };
            let ClipKind::Midi(existing) = &mut clip.kind else {
                return;
            };
            let length = clip.duration.ticks().max(1);
            let phase_at = |tick: i64| phase.saturating_add(tick).rem_euclid(length);
            for note in &mut midi.notes {
                let start = phase_at(note.start.ticks());
                note.start = MusicalTime::from_ticks(start);
                note.duration = MusicalTime::from_ticks(note.duration.ticks().min(length - start));
            }
            existing.notes.extend(midi.notes);
            existing.notes.sort_by_key(|note| note.start.ticks());
            for lane in midi.controllers {
                let destination = existing.controller_mut(lane.target);
                for point in lane.points {
                    destination.set_point(phase_at(point.time.ticks()), point.value, point.step);
                }
            }
            self.selected_track = Some(slot.track);
            self.selected_clip = Some(id);
            self.session_slot = Some((slot.track, slot.scene));
            self.detail = Detail::Clip;
            self.dirty = true;
            self.status = "added midi to the slot".into();
        } else if self.insert_session_recording(slot, ClipKind::Midi(midi), duration) {
            self.status = "recorded midi into the slot".into();
        }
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
                    .immediate(EngineCommand::CancelRecording)
                    .is_ok()
        });
        if !keep_playing {
            self.pause_playback();
        }
        self.sync_live_midi();
        self.status = "slot recording cancelled".into();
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
        let path =
            std::env::temp_dir().join(format!("rusty-slot-record-test-{}.wav", std::process::id()));
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let slot = destination(Some(1));
        let plan = studio.session_record_plan(slot);
        let (recording, capture) = studio
            .prepare_track_take(path.clone(), 1, AudioInputTap::Master, Some(plan))
            .unwrap();
        studio.session_record_target = Some(slot);
        studio.recorder = Some(recording);
        controller
            .begin_track_capture(capture, plan.start, plan.count_in)
            .unwrap();
        engine.process_interleaved(&mut vec![0.0; 2 * 97_000], 2);
        studio.finish_recording();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 96_000);
        let saved = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&saved).unwrap();
        let clip = &studio.project.tracks[0].session_slots[&1];
        assert_eq!(clip.duration.ticks(), 4 * PPQ);
        assert_eq!(&reopened.project.tracks[0].session_slots[&1], clip);
        studio.history_step(false);
        assert!(studio.project.tracks[0].session_slots.is_empty());
        assert!(path.exists());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn session_record_free_duration_and_cancel_preserve_an_existing_slot() {
        let mut studio = slot_studio(TrackKind::Midi);
        let slot = destination(None);
        let plan = studio.session_record_plan(slot);
        assert_eq!(plan.end, None);
        assert_eq!(
            studio.session_take_duration(slot, plan, 51_000),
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
        assert_eq!(studio.session_take_duration(slot, plan, 1), 7 * PPQ);
    }

    #[test]
    fn session_record_rejected_track_capture_cannot_replace_the_first_start() {
        let mut builder = GraphBuilder::new(1_000);
        builder.add_node(NodeSpec::master(MASTER_ID));
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let (mut accepted, mut samples, handle) = TrackCapture::new(MASTER_ID, true, 64);
        accepted.set_range(8, Some(12));
        controller.begin_track_capture(accepted, 8, None).unwrap();
        let (rejected, mut rejected_samples, _) = TrackCapture::new(MASTER_ID, true, 64);
        assert!(controller.begin_track_capture(rejected, 28, None).is_err());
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
}
