// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RecordingPlan {
    pub(super) play_from: u64,
    pub(super) start: u64,
    pub(super) end: Option<u64>,
    pub(super) count_in: Option<CountIn>,
    /// Loop recording (brief 210): the engine keeps this project loop on
    /// and the take is split into one pass per `end - start` frames.
    pub(super) loop_pass: Option<(u64, u64)>,
    pub(super) session_ticket: u32,
}

impl RecordingPlan {
    pub(super) fn includes(self, frame: u64) -> bool {
        frame >= self.start && self.end.is_none_or(|end| frame < end)
    }

    pub(super) fn clamp_end(self, frame: u64) -> u64 {
        frame.min(self.end.unwrap_or(u64::MAX))
    }
}

impl Studio {
    pub(super) fn count_in_bars(&self) -> u8 {
        match self.project.count_in_bars {
            bars @ (1 | 2 | 4) => bars,
            _ => 0,
        }
    }

    pub(super) fn cycle_count_in_bars(&mut self) {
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

    pub(super) fn toggle_punch_range(&mut self) {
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
    pub(super) fn recording_cursor_on_saved_map(&self, frame: u64) -> u64 {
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
    pub(super) fn recording_plan_inputs_differ(before: &Project, after: &Project) -> bool {
        before.arrangement_loop != after.arrangement_loop
            || before.punch_range != after.punch_range
            || before.count_in_bars != after.count_in_bars
            || before.tempo_map != after.tempo_map
            || before.time_signature != after.time_signature
            || before.meter_changes != after.meter_changes
            || before.metronome_volume.to_bits() != after.metronome_volume.to_bits()
            || before.metronome_enabled != after.metronome_enabled
    }

    pub(super) fn recording_plan(&self) -> Option<RecordingPlan> {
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
        Some(self.plan_at_for(playhead_frame, start, punch.map(|(_, end)| end), tempo_map))
    }

    /// Audio takes: an active punch keeps its linear window. Otherwise an
    /// active Arrangement loop records one take per pass, starting at the
    /// loop start after a count-in or a pre-roll.
    pub(super) fn audio_recording_plan(&self) -> Option<RecordingPlan> {
        let cursor = self.recording_cursor_on_saved_map(self.playhead_frame);
        self.audio_recording_plan_for(cursor, &self.project.tempo_map)
    }

    pub(super) fn recording_plan_for_saved_cursor(&self, cursor: u64) -> RecordingPlan {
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

    pub(super) fn plan_at(&self, start: u64, end: Option<u64>) -> RecordingPlan {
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
        let bpm = tempo_map
            .bpm_at(MusicalTime::from_ticks(tick))
            .unwrap_or(120.0);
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
            let previous = daw_core::meter::bar_and_offset_of_tick(
                changes,
                initial,
                (tick - offset - 1).max(0),
            )
            .0;
            let previous_meter = daw_core::meter::meter_at(changes, initial, previous);
            frame_at(
                tick.saturating_sub(daw_core::meter::bar_ticks(previous_meter))
                    .max(0),
            )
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
    pub(super) fn active_loop_pass(&self) -> Option<(u64, u64)> {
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

    pub(super) fn waiting_for_record_start(&self) -> bool {
        self.driver
            .as_ref()
            .is_some_and(|driver| self.recording_start_pending_with(driver.telemetry()))
    }

    pub(super) fn count_in_display(&self) -> Option<String> {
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

    pub(super) fn prepare_recording_rate(&mut self) {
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
pub(super) fn input_frame_from_record_start(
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
        let output_delay_ns = telemetry
            .predicted_playback_delay_us
            .load(Ordering::Relaxed) as f64
            * 1_000.0;
        ((stamp_ns as f64 - output_delay_ns - clock.ref_ns) * f64::from(rate) / 1e9).round() as i128
    };
    Some(
        (i128::from(clock.ref_frame) - i128::from(start) + input_offset)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
    )
}

pub(super) fn input_record_slice(position: i64, len: usize, limit: u64) -> std::ops::Range<usize> {
    let offset = position.saturating_neg().clamp(0, len as i64) as usize;
    let stop = (i128::from(limit) - i128::from(position)).clamp(0, len as i128) as usize;
    offset..stop.max(offset)
}

#[cfg(test)]
#[path = "studio_record_timing_tests.rs"]
mod record_timing_tests;
