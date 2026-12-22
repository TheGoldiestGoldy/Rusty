// SPDX-License-Identifier: GPL-3.0-or-later
use daw_engine::engine::{CountIn, EngineTelemetry};

#[derive(Clone, Copy, Debug, PartialEq)]
struct RecordingPlan {
    play_from: u64,
    start: u64,
    end: Option<u64>,
    count_in: Option<CountIn>,
    /// Loop recording (brief 210): the engine keeps this project loop on
    /// and the take is split into one pass per `end - start` frames.
    loop_pass: Option<(u64, u64)>,
    session_ticket: u32,
}

impl RecordingPlan {
    fn includes(self, frame: u64) -> bool {
        frame >= self.start && self.end.is_none_or(|end| frame < end)
    }

    fn clamp_end(self, frame: u64) -> u64 {
        frame.min(self.end.unwrap_or(u64::MAX))
    }
}

impl Studio {
    fn count_in_bars(&self) -> u8 {
        match self.project.count_in_bars {
            bars @ (1 | 2 | 4) => bars,
            _ => 0,
        }
    }

    fn cycle_count_in_bars(&mut self) {
        let count = self.count_in_bars();
        self.project.count_in_bars = if count == 0 {
            1
        } else if count == 4 {
            0
        } else {
            count * 2
        };
        self.dirty = true;
        self.note_recording_plan_changed();
    }

    fn toggle_punch_range(&mut self) {
        let range = self
            .project
            .punch_range
            .filter(|range| range.is_valid())
            .map_or_else(
                || self.playhead_bar_range(1),
                |range| ArrangementLoop {
                    enabled: !range.enabled,
                    ..range
                },
            );
        self.project.punch_range = Some(range);
        self.dirty = true;
        self.note_recording_plan_changed();
    }

    /// Playback restarts compile the saved project map. Resolve a transport
    /// cursor from any adopted followed map into that same coordinate system
    /// so worker priming, seek, capture gating and publication agree.
    fn recording_cursor_on_saved_map(&self, frame: u64) -> u64 {
        if let Some(applied) = &self.external_clock.applied {
            let tick = tick_at_project_frame(applied, self.sample_rate, frame);
            self.project
                .tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick), self.sample_rate)
                .unwrap_or(frame)
        } else {
            frame
        }
    }

    /// Project inputs that feed the resolved recording plan. History
    /// restoration compares these across every successful step so an
    /// intermediate plan state cannot be skipped even when a later restore
    /// returns to the original values.
    fn recording_plan_inputs_differ(before: &Project, after: &Project) -> bool {
        before.arrangement_loop != after.arrangement_loop
            || before.punch_range != after.punch_range
            || before.count_in_bars != after.count_in_bars
            || before.tempo_map != after.tempo_map
            || before.time_signature != after.time_signature
            || before.meter_changes != after.meter_changes
            || before.metronome_volume.to_bits() != after.metronome_volume.to_bits()
            || before.metronome_enabled != after.metronome_enabled
    }

    fn recording_plan(&self) -> Option<RecordingPlan> {
        let cursor = self.recording_cursor_on_saved_map(self.playhead_frame);
        self.recording_plan_for(cursor, &self.project.tempo_map)
    }

    fn recording_plan_for(
        &self,
        playhead_frame: u64,
        tempo_map: &daw_core::TempoMap,
    ) -> Option<RecordingPlan> {
        let frame_at = |tick| {
            tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick), self.sample_rate)
                .unwrap_or(0)
        };
        let punch = self
            .project
            .punch_range
            .filter(|range| range.active())
            .map(|range| (frame_at(range.start.ticks()), frame_at(range.end.ticks())))
            .filter(|&(start, end)| start < end);
        if punch.is_none() && self.count_in_bars() == 0 {
            return None;
        }
        let start = punch.map_or(playhead_frame, |(start, _)| start);
        Some(self.plan_at_for(
            playhead_frame,
            start,
            punch.map(|(_, end)| end),
            tempo_map,
        ))
    }

    /// Audio takes: an active punch keeps its linear window. Otherwise an
    /// active Arrangement loop records one take per pass, starting at the
    /// loop start after a count-in or a pre-roll.
    fn audio_recording_plan(&self) -> Option<RecordingPlan> {
        let cursor = self.recording_cursor_on_saved_map(self.playhead_frame);
        self.audio_recording_plan_for(cursor, &self.project.tempo_map)
    }

    fn recording_plan_for_saved_cursor(&self, cursor: u64) -> RecordingPlan {
        self.audio_recording_plan_for(cursor, &self.project.tempo_map)
            .unwrap_or(RecordingPlan {
                play_from: cursor,
                start: cursor,
                end: None,
                count_in: None,
                loop_pass: None,
                session_ticket: 0,
            })
    }

    fn audio_recording_plan_for(
        &self,
        playhead_frame: u64,
        tempo_map: &daw_core::TempoMap,
    ) -> Option<RecordingPlan> {
        if self.project.punch_range.is_some_and(|range| range.active()) {
            return self.recording_plan_for(playhead_frame, tempo_map);
        }
        let Some(range) = self.project.arrangement_loop.filter(|range| range.active()) else {
            return self.recording_plan_for(playhead_frame, tempo_map);
        };
        let frame_at = |tick| {
            tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick), self.sample_rate)
                .unwrap_or(0)
        };
        let start = frame_at(range.start.ticks());
        let end = frame_at(range.end.ticks());
        if end <= start {
            return self.recording_plan_for(playhead_frame, tempo_map);
        }
        let mut plan = self.plan_at_for(playhead_frame, start, None, tempo_map);
        plan.loop_pass = Some((start, end));
        Some(plan)
    }

    fn plan_at(&self, start: u64, end: Option<u64>) -> RecordingPlan {
        self.plan_at_for(self.playhead_frame, start, end, self.playback_tempo_map())
    }

    fn plan_at_for(
        &self,
        playhead_frame: u64,
        start: u64,
        end: Option<u64>,
        tempo_map: &daw_core::TempoMap,
    ) -> RecordingPlan {
        let bars = self.count_in_bars();
        let tick = tick_at_project_frame(tempo_map, self.sample_rate, start);
        let bpm = tempo_map.bpm_at(MusicalTime::from_ticks(tick)).unwrap_or(120.0);
        let changes = &self.project.meter_changes;
        let initial = self.project.time_signature;
        let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(changes, initial, tick);
        let meter = daw_core::meter::meter_at(changes, initial, bar);
        let frames_per_beat =
            f64::from(self.sample_rate) * 60.0 / bpm * 4.0 / f64::from(meter.denominator);
        let gain = self.project.metronome_volume.clamp(0.0, 1.0);
        let count_in = (bars > 0).then_some(CountIn {
            frames_per_beat: frames_per_beat as f32,
            beats_per_bar: meter.numerator,
            bars,
            metronome_node: METRONOME_ID,
            gain,
            playback_click: self.project.metronome_enabled,
        });
        let frame_at = |tick| {
            tempo_map
                .sample_frame_at(MusicalTime::from_ticks(tick), self.sample_rate)
                .unwrap_or(0)
        };
        let play_from = if let Some(count) = count_in {
            start.saturating_sub(count.frames())
        } else if playhead_frame < start {
            playhead_frame
        } else {
            let previous = daw_core::meter::bar_and_offset_of_tick(changes, initial, (tick - offset - 1).max(0)).0;
            let previous_meter = daw_core::meter::meter_at(changes, initial, previous);
            frame_at(tick.saturating_sub(daw_core::meter::bar_ticks(previous_meter)).max(0))
        };
        RecordingPlan {
            play_from,
            start,
            end,
            count_in,
            loop_pass: None,
            session_ticket: 0,
        }
    }

    /// The loop an actively capturing take records over, which playback must
    /// keep. A draining finalizer no longer owns the transport boundary.
    fn active_loop_pass(&self) -> Option<(u64, u64)> {
        self.recorder
            .as_ref()
            .filter(|take| !take.preview.is_finalizing())?
            .timing?
            .loop_pass
    }

    fn active_recording_plan(&self) -> Option<RecordingPlan> {
        self.recorder
            .as_ref()
            .filter(|take| !take.preview.is_finalizing())
            .and_then(|take| take.timing)
            .or_else(|| self.midi_take.as_ref().and_then(|take| take.timing))
    }

    /// Whether an engine that has not yet acknowledged the planned take start
    /// should interpret Record as cancel-the-waiting-start. A draining
    /// recorder is deliberately excluded: rebuilding a stopped monitor driver
    /// gives `recording_start == 0`, which must not turn the next Record into
    /// Pause while the previous take finishes.
    fn recording_start_pending_with(&self, telemetry: &EngineTelemetry) -> bool {
        self.active_recording_plan().is_some() && {
            let start = telemetry.recording_start.load(Ordering::Acquire);
            start == 0 || telemetry.rendered_frames.load(Ordering::Acquire) < start
        }
    }

    fn waiting_for_record_start(&self) -> bool {
        self.driver
            .as_ref()
            .is_some_and(|driver| self.recording_start_pending_with(driver.telemetry()))
    }

    fn count_in_display(&self) -> Option<String> {
        let count = self.active_recording_plan()?.count_in?;
        let telemetry = self.driver.as_ref()?.telemetry();
        let remaining = telemetry.count_in_remaining.load(Ordering::Acquire);
        let remaining = if telemetry.recording_start.load(Ordering::Acquire) == 0 {
            count.frames()
        } else {
            remaining
        };
        if remaining == 0 {
            return None;
        }
        let bar = f64::from(count.frames_per_beat) * f64::from(count.beats_per_bar);
        let bars = ((remaining as f64 / bar).ceil() as u64).min(u64::from(count.bars));
        Some(format!("-{bars:02}"))
    }

    fn prepare_recording_rate(&mut self) {
        if !self.playing && self.follows_stream_rate() {
            let rate = self.play_sample_rate();
            if rate != self.sample_rate {
                self.switch_sample_rate(rate);
            }
        }
    }
}

/// The renderer announces the fixed engine frame at which the take opens.
/// Translate the backend's first-input-sample timestamp onto that clock.
fn input_frame_from_record_start(
    telemetry: &EngineTelemetry,
    stamp_ns: u64,
    rate: u32,
    calibrated_offset: Option<i64>,
) -> Option<i64> {
    let start = telemetry
        .recording_start
        .load(Ordering::Acquire)
        .checked_sub(1)?;
    let clock = telemetry.live_clock()?.clock;
    let input_offset = if let Some(offset) = calibrated_offset {
        i128::from(clock.offset_at(stamp_ns, 0)) - i128::from(offset)
    } else {
        let output_delay_ns = telemetry.predicted_playback_delay_us.load(Ordering::Relaxed) as f64 * 1_000.0;
        ((stamp_ns as f64 - output_delay_ns - clock.ref_ns) * f64::from(rate) / 1e9).round() as i128
    };
    Some(
        (i128::from(clock.ref_frame) - i128::from(start) + input_offset)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
    )
}

fn input_record_slice(position: i64, len: usize, limit: u64) -> std::ops::Range<usize> {
    let offset = position.saturating_neg().clamp(0, len as i64) as usize;
    let stop = (i128::from(limit) - i128::from(position)).clamp(0, len as i128) as usize;
    offset..stop.max(offset)
}

#[cfg(test)]
mod record_timing_tests {
    use super::*;

    #[test]
    fn count_in_at_song_zero_keeps_the_take_at_zero_and_punch_uses_its_own_range() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Punch", Tempo::from_bpm(120.0).unwrap());
        studio.project.count_in_bars = 1;
        let zero = studio.recording_plan().unwrap();
        assert_eq!((zero.play_from, zero.start), (0, 0));
        assert_eq!(zero.count_in.unwrap().frames(), 96_000);
        studio.project.punch_range = Some(ArrangementLoop {
            start: MusicalTime::from_ticks(8 * PPQ),
            end: MusicalTime::from_ticks(12 * PPQ),
            enabled: true,
        });
        let punch = studio.recording_plan().unwrap();
        assert_eq!(
            (punch.play_from, punch.start, punch.end),
            (96_000, 192_000, Some(288_000))
        );
        studio.project.count_in_bars = 0;
        studio.playhead_frame = 150_000;
        assert_eq!(studio.recording_plan().unwrap().play_from, 150_000);
    }

    #[test]
    fn planned_punch_crops_the_microphone_callback_at_both_boundary_samples() {
        check_punch_input_alignment(None, 119_000_000, 0);
    }

    #[test]
    fn calibrated_punch_uses_the_measured_offset_and_does_not_subtract_output_again() {
        check_punch_input_alignment(Some(7), 124_000_000, 1_000_000);
    }

    #[test]
    fn jack_punch_uses_the_server_quantum_before_the_first_callback_and_when_parked() {
        let source = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::Jack, "input"),
            label: "JACK capture".into(),
            channels: 2,
        };
        let info = daw_engine::DriverInfo {
            backend: "Jack".into(),
            device: "JACK Output".into(),
            device_id: "jack:output".into(),
            sample_rate: 48_000,
            channels: 2,
            physical_output_channels: 2,
            requested_fixed_buffer_frames: None,
            buffer_selection: daw_engine::driver::BufferSelection::ServerManaged,
            negotiated_buffer_frames: None,
            jack_buffer_frames_at_open: Some(512),
            jack_route: None,
            rt_scheduling: daw_engine::realtime::PriorityStatus::Unavailable,
            render_workers: 0,
        };
        let channels = InputChannelMap::Stereo(0);
        let key = calibration_key_for_output(&source, channels, &info, 512, 128).unwrap();
        let mut settings = AppSettings::default();
        settings.confirmed_input_calibrations.insert(key.clone());
        settings.input_calibrations.insert(key, InputCalibration { measured: Some(7), ..InputCalibration::default() });
        for observed in [0, 512] {
            let offset = input_offset_for_output(&settings, &source, channels, &info, observed, 128);
            assert_eq!(offset, Some(7));
            check_punch_input_alignment(offset, 124_000_000, 1_000_000);
        }
        assert_eq!(input_offset_for_output(&settings, &source, channels, &info, 256, 128), None);
    }

    fn check_punch_input_alignment(offset: Option<i64>, callback_ns: u64, input_age_ns: u64) {
        use rtrb::RingBuffer;
        let mut builder = GraphBuilder::new(1_000);
        builder.add_node(NodeSpec::master(9));
        let graph = builder.build().unwrap();
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        let telemetry = Arc::clone(controller.telemetry());
        telemetry
            .predicted_playback_delay_us
            .store(3_000, Ordering::Relaxed);
        controller
            .immediate(EngineCommand::BeginRecording {
                start_frame: 100,
                count_in: Some(CountIn {
                    frames_per_beat: 30.0,
                    beats_per_bar: 4,
                    bars: 1,
                    metronome_node: 0,
                    gain: 1.0,
                    playback_click: false,
                }),
            })
            .unwrap();
        let origin = 1_000_000_000;
        engine.process_interleaved_at(&mut [0.0; 256], 2, origin);
        let clock = Arc::new(CaptureClock {
            live_origin_ns: origin,
            input_age_ns: AtomicU64::new(input_age_ns),
            ..CaptureClock::default()
        });
        assert!(
            clock
                .timed_gate
                .set(TimedInputGate {
                    telemetry,
                    rate: 1_000,
                    limit: 5,
                    offset,
                })
                .is_ok()
        );
        let (producer, mut consumer) = RingBuffer::new(32);
        let (done, _done) = std::sync::mpsc::sync_channel(1);
        let mut sink = CaptureSink {
            timed_next_frame: None,
            physical_channels: 1,
            selected_channels: InputChannelMap::Mono(0).byte_offsets(),
            producer,
            dropped: Arc::default(),
            monitor: Arc::new(RecordingMonitor::new()),
            clock: Arc::clone(&clock),
            done,
        };
        let samples = (96..108)
            .flat_map(|frame| (frame as f32).to_le_bytes())
            .collect::<Vec<_>>();
        assert_eq!(engine.project_frame(), 108);
        // The sequence starts four frames before the punch boundary once aligned.
        sink.write_at(&samples, callback_ns);
        assert_eq!(
            std::iter::from_fn(|| consumer.pop().ok())
                .map(|frame| frame.left)
                .collect::<Vec<_>>(),
            [100.0, 101.0, 102.0, 103.0, 104.0]
        );
        assert_eq!(clock.timed_first_offset.load(Ordering::Acquire), 0);
        assert!(clock.timed_finished.load(Ordering::Acquire));
    }

    #[test]
    fn queued_plan_translates_count_in_punch_and_loop_to_saved_map() {
        use daw_core::time::{Tempo, TempoMap};
        let rate = 48_000_u32;
        let saved = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let mut studio = Studio::with_sample_rate(rate);
        studio.project = Project::new("Queued followed", Tempo::from_bpm(120.0).unwrap());
        studio.project.tempo_map = saved.clone();
        studio.external_clock.applied = Some(followed.clone());
        studio.project.count_in_bars = 1;
        studio.project.punch_range = Some(ArrangementLoop {
            start: MusicalTime::from_ticks(1_920),
            end: MusicalTime::from_ticks(3_840),
            enabled: true,
        });
        let cursor = followed
            .sample_frame_at(MusicalTime::from_ticks(3_840), rate)
            .unwrap();
        let resolved = studio.recording_cursor_on_saved_map(cursor);
        assert_eq!(resolved, 96_000);
        let plan = studio.recording_plan_for_saved_cursor(resolved);
        assert_eq!((plan.start, plan.end), (48_000, Some(96_000)));
        let count = plan.count_in.unwrap();
        assert_eq!(count.frames(), 96_000);
        assert_eq!(plan.play_from, 0);
        studio.project.punch_range = None;
        studio.project.arrangement_loop = Some(ArrangementLoop {
            start: MusicalTime::from_ticks(1_920),
            end: MusicalTime::from_ticks(3_840),
            enabled: true,
        });
        let loop_plan = studio.audio_recording_plan_for(resolved, &saved).unwrap();
        assert_eq!(
            (loop_plan.start, loop_plan.end, loop_plan.loop_pass),
            (48_000, None, Some((48_000, 96_000)))
        );
        assert_eq!(loop_plan.play_from, 0);
        assert_eq!(loop_plan.count_in.unwrap().frames(), 96_000);
    }

    #[test]
    fn planned_midi_punch_drops_preroll_and_trims_held_notes_at_the_out_point() {
        let mut take = MidiTake::new(1, 24_000, 48_000, daw_core::TempoMap::default());
        take.timing = Some(RecordingPlan {
            play_from: 0,
            start: 24_000,
            end: Some(48_000),
            count_in: None,
            loop_pass: None,
            session_ticket: 0,
        });
        take.note_on(0, 55, 100, 23_999);
        take.note_on(0, 60, 100, 24_000);
        take.note_on(0, 70, 100, 48_000);
        take.controller(ControllerTarget::Cc(1), 64, 23_999);
        take.controller(ControllerTarget::Cc(1), 117, 36_000);
        take.controller(ControllerTarget::Cc(1), 40, 48_000);
        let (_, midi, duration) = take.finish(60_000);
        assert_eq!(duration, PPQ);
        assert_eq!(midi.notes.len(), 1);
        assert_eq!(
            (
                midi.notes[0].pitch,
                midi.notes[0].start.ticks(),
                midi.notes[0].duration.ticks()
            ),
            (60, 0, PPQ)
        );
        assert_eq!(midi.controllers[0].points.len(), 1);
        assert_eq!(midi.controllers[0].points[0].time.ticks(), PPQ / 2);
    }
}
