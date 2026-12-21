// SPDX-License-Identifier: GPL-3.0-or-later
// Automation gesture recording (manual launch 190 · 07B record and edit).
//
// A global transport ARM key enables write mode. While armed and playing the
// Arrangement, moving any knob writes sampled points into that parameter's
// lane: TOUCH writes while the knob is held and reconnects to the
// pre-existing curve on release; LATCH (Settings) keeps writing the last
// value until the transport stops or the ARM is released. One completed
// gesture is one undo step (the project history coalesces while a write is
// open). When disarmed, touching an automated knob bypasses its lane until
// the top-bar RE-ENABLE key restores it.
//
// Knob moves report through `Studio::automation_knob_change` with the lane's
// stored-domain value; the frame loop reports the pointer release. Samples
// are recorded at the actual project tick of the playhead, never wall time,
// and thinned to at most one point per 10 ms of musical time while keeping
// the maximum normalized-range error at or below 0.5%.
//
// Clip-owned envelopes (a later assignment, not built here) reuse the same
// recording primitives with clip-relative ticks:
// `daw_core::thinned_envelope_points` for the reduction and
// `AutomationLane::merge_recorded_region` for replacing only the touched
// span. There is no clip-envelope UI in this file.

use daw_core::{AutomationPoint, thinned_envelope_points};

/// How armed writing follows the knob (Settings > Arrangement).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AutomationRecordMode {
    /// Write while the knob is held; reconnect on release.
    #[default]
    Touch,
    /// Keep writing the last value after release until stop or disarm.
    Latch,
}

/// One open automation write: the touched region is replaced when it ends.
#[derive(Clone, Debug)]
pub(crate) struct AutomationGesture {
    pub(crate) track: u64,
    pub(crate) target: AutomationTarget,
    pub(crate) lane_index: usize,
    /// Whether the lane played before the gesture (restored at the end).
    enabled_before: bool,
    start_tick: i64,
    /// The lane's points when the gesture began: the merge keeps everything
    /// outside `[start_tick, last_tick]` exactly as it was.
    baseline: Vec<AutomationPoint>,
    /// Raw `(tick, value)` samples in stored-domain units, time ordered.
    samples: Vec<(i64, f32)>,
    last_tick: i64,
    last_value: f32,
    /// LATCH only: the pointer is up but the write continues.
    latch_holding: bool,
}

/// Automation points copied from a lane, anchored to their earliest tick.
#[derive(Clone, Debug)]
pub(crate) struct AutomationClipboard {
    pub(crate) target: AutomationTarget,
    pub(crate) points: Vec<(i64, f32, AutomationSegment)>,
}

impl Studio {
    /// Whether armed gesture writing applies right now: global ARM on,
    /// Arrangement playing, no audio or MIDI take running.
    fn automation_write_active(&self) -> bool {
        self.automation_armed
            && self.playing
            && self.playback_view == View::Arrangement
            && self.recorder.is_none()
            && self.midi_take.is_none()
    }

    /// Ticks per 10 ms at the tempo in force at `at_tick`: the thinning gap.
    fn automation_min_tick_gap(&self, at_tick: i64) -> i64 {
        let bpm = self
            .project
            .tempo_map
            .bpm_at(MusicalTime::from_ticks(at_tick.max(0)))
            .unwrap_or(120.0);
        ((PPQ as f64) * bpm / 6_000.0).round().max(1.0) as i64
    }

    fn automation_lane_index(&self, owner: u64, target: AutomationTarget) -> Option<usize> {
        if owner == MASTER_CHANNEL_KEY {
            self.project
                .master
                .automation
                .iter()
                .position(|lane| lane.target == target)
        } else {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == owner)?
                .automation
                .iter()
                .position(|lane| lane.target == target)
        }
    }

    /// Ensure a lane exists for `target`, initialised flat at `value` at the
    /// playhead. Returns its index.
    fn ensure_lane_for_gesture(
        &mut self,
        track: u64,
        target: AutomationTarget,
        value: f32,
    ) -> Option<usize> {
        if let Some(index) = self.automation_lane_index(track, target) {
            return Some(index);
        }
        match target {
            AutomationTarget::DeviceParam { .. } | AutomationTarget::MasterDevice { .. } => {
                // Native device lanes validate the device and parameter.
                self.device_automation_info(track, target)?;
                let tick = self.tick_at_frame(self.playhead_frame).max(0);
                let index = {
                    let lanes = self.automation_lanes_mut(track)?;
                    let mut lane = AutomationLane::new(target);
                    lane.set_point(MusicalTime::from_ticks(tick), target.clamp(value));
                    lanes.push(lane);
                    lanes.len() - 1
                };
                self.dirty = true;
                self.refresh_arrangement_schedule();
                Some(index)
            }
            AutomationTarget::Volume
            | AutomationTarget::Pan
            | AutomationTarget::Send { .. }
            | AutomationTarget::MasterVolume
            | AutomationTarget::PluginParam { .. } => {
                self.add_automation_lane(track, target);
                self.automation_lane_index(track, target)
            }
        }
    }

    /// Open a write gesture on `(track, target)`. The lane stops playing for
    /// the duration of the hold so the knob itself drives the parameter.
    fn automation_begin_gesture(
        &mut self,
        track: u64,
        target: AutomationTarget,
        value: f32,
        latch_holding: bool,
    ) {
        // A second knob must not silently abandon the first write: close it
        // into its lane before opening the new gesture.
        if self.automation_gesture.is_some() {
            self.finish_automation_gesture();
            // The finished write is one completed gesture. The frame loop
            // still sees a held gesture (latch or the new drag), so commit it
            // here or two gestures would share one undo step.
            let selection = self.editor_selection();
            self.history.observe(&mut self.project, selection, false);
        }
        let Some(lane_index) = self.ensure_lane_for_gesture(track, target, value) else {
            return;
        };
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        let Some(lanes) = self.automation_lanes_mut(track) else {
            return;
        };
        let Some(lane) = lanes.get_mut(lane_index) else {
            return;
        };
        let value = target.clamp(value);
        let enabled_before = lane.enabled;
        lane.enabled = false;
        self.automation_gesture = Some(AutomationGesture {
            track,
            target,
            lane_index,
            enabled_before,
            start_tick: tick,
            baseline: lane.points.clone(),
            samples: vec![(tick, value)],
            last_tick: tick,
            last_value: value,
            latch_holding,
        });
        self.dirty = true;
        self.refresh_arrangement_schedule();
        self.status = format!(
            "recording {} automation · {}",
            self.automation_lane_label(track, target).to_lowercase(),
            if latch_holding { "latch" } else { "touch" }
        );
    }

    /// Append one sample to the open gesture, collapsing repeated ticks.
    fn automation_record_sample(&mut self, tick: i64, value: f32) {
        let Some(gesture) = self.automation_gesture.as_mut() else {
            return;
        };
        let value = gesture.target.clamp(value);
        if tick == gesture.last_tick {
            gesture.last_value = value;
            if let Some(last) = gesture.samples.last_mut() {
                last.1 = value;
            }
        } else {
            gesture.samples.push((tick, value));
            gesture.last_tick = tick;
            gesture.last_value = value;
        }
    }

    /// One knob value change while the user holds it. `value` is in the
    /// lane's stored domain (normalized 0..=1 for device and plug-in
    /// parameters, linear gain for faders).
    fn automation_knob_change(&mut self, track: u64, target: AutomationTarget, value: f32) {
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        if self
            .automation_gesture
            .as_ref()
            .is_some_and(|gesture| gesture.track == track && gesture.target == target)
        {
            if tick < self.automation_gesture.as_ref().map_or(tick, |g| g.last_tick) {
                // The loop wrapped mid-write: close this region and open the
                // next one from the merged lane. Still one gesture, one undo.
                let latch = self
                    .automation_gesture
                    .as_ref()
                    .is_some_and(|gesture| gesture.latch_holding);
                self.finish_automation_gesture();
                self.automation_begin_gesture(track, target, value, latch);
            } else {
                self.automation_record_sample(tick, value);
            }
            return;
        }
        let existing = self.automation_lane_index(track, target);
        if self.automation_write_active() {
            self.automation_begin_gesture(track, target, value, false);
        } else if let Some(index) = existing
            && let Some(lanes) = self.automation_lanes_mut(track)
            && let Some(lane) = lanes.get_mut(index)
            && lane.enabled
            && !lane.points.is_empty()
        {
            // Disarmed or stopped: touching an automated knob bypasses its
            // lane until the RE-ENABLE key restores it (manual control now).
            lane.enabled = false;
            self.automation_reenable.insert((track, target));
            self.dirty = true;
            self.refresh_arrangement_schedule();
            self.status = format!(
                "{} automation bypassed by touch · re-enable restores it",
                self.automation_lane_label(track, target)
            );
        }
    }

    /// The frame loop reports the pointer release: TOUCH finishes the write,
    /// LATCH keeps writing the last value until stop or disarm.
    fn automation_pointer_released(&mut self) {
        if self.automation_gesture.is_none() {
            return;
        }
        if self.automation_record_mode == AutomationRecordMode::Latch {
            if let Some(gesture) = self.automation_gesture.as_mut() {
                gesture.latch_holding = true;
            }
        } else {
            self.finish_automation_gesture();
        }
    }

    /// Per-frame upkeep while playing: a LATCH hold keeps sampling the last
    /// value at the playhead tick (never wall time).
    fn automation_write_frame(&mut self) {
        let Some(gesture) = self.automation_gesture.as_ref() else {
            return;
        };
        if !gesture.latch_holding || !self.automation_write_active() {
            return;
        }
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        if tick < gesture.last_tick {
            let (track, target, value) = (gesture.track, gesture.target, gesture.last_value);
            self.finish_automation_gesture();
            self.automation_begin_gesture(track, target, value, true);
        } else if tick != gesture.last_tick {
            self.automation_record_sample(tick, gesture.last_value);
        }
    }

    /// Close the open gesture: thin the samples, replace only the touched
    /// region, restore the lane's pre-gesture playback state.
    fn finish_automation_gesture(&mut self) {
        let Some(gesture) = self.automation_gesture.take() else {
            return;
        };
        let min_gap = self.automation_min_tick_gap(gesture.start_tick);
        let (lo, hi) = gesture.target.range();
        let tolerance = 0.005 * (hi - lo).max(f32::EPSILON);
        let thinned = thinned_envelope_points(&gesture.samples, min_gap, tolerance);
        let label = self.automation_lane_label(gesture.track, gesture.target);
        let points = thinned.len();
        let mut merged = false;
        if let Some(lanes) = self.automation_lanes_mut(gesture.track) {
            let index = if lanes
                .get(gesture.lane_index)
                .is_some_and(|lane| lane.target == gesture.target)
            {
                Some(gesture.lane_index)
            } else {
                lanes.iter().position(|lane| lane.target == gesture.target)
            };
            if let Some(index) = index
                && let Some(lane) = lanes.get_mut(index)
            {
                lane.merge_recorded_region(
                    &gesture.baseline,
                    gesture.start_tick,
                    gesture.last_tick,
                    &thinned,
                );
                lane.enabled = gesture.enabled_before;
                merged = true;
            }
        }
        if !merged {
            // The lane was removed while the knob was held: nothing to merge,
            // and the project must not be marked dirty for a lost write.
            self.status = format!("{label} automation lane no longer exists; write discarded");
            return;
        }
        self.dirty = true;
        self.refresh_arrangement_schedule();
        self.status = format!("recorded {label} automation · {points} points");
    }

    /// Transport stop or pause ends a latch write.
    fn finish_automation_writes(&mut self) {
        if self.automation_gesture.is_some() {
            self.finish_automation_gesture();
        }
    }

    /// Global automation ARM key.
    fn toggle_automation_arm(&mut self) {
        self.automation_armed = !self.automation_armed;
        if !self.automation_armed {
            // Disarming is the explicit latch release.
            self.finish_automation_writes();
            self.status = "automation disarmed".into();
        } else {
            self.status = "automation armed · knob moves write into their lanes".into();
        }
    }

    /// Copy the selected automation points of every lane that has some.
    fn copy_selected_automation_points(&mut self) {
        let mut lanes: Vec<(u64, usize)> = self.automation_selected.iter()
            .map(|(track, lane, _)| (*track, *lane))
            .collect();
        lanes.sort_unstable();
        lanes.dedup();
        for (track, lane) in lanes {
            self.apply_automation_edit(AutomationEdit::CopyPoints { track, lane });
        }
    }

    /// Paste the copied points at the playhead into the lanes that own the
    /// selection (the lane menu pastes into any lane).
    fn paste_automation_points(&mut self) {
        let mut lanes: Vec<(u64, usize)> = self.automation_selected.iter()
            .map(|(track, lane, _)| (*track, *lane))
            .collect();
        lanes.sort_unstable();
        lanes.dedup();
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        for (track, lane) in lanes {
            let tick = self.selected_envelope(track, lane)
                .map_or(tick, |(clip, envelope)| self.session_envelope_phase(clip, envelope));
            self.apply_automation_edit(AutomationEdit::PastePoints { track, lane, tick });
        }
    }

    fn delete_selected_automation_points(&mut self) {
        let mut lanes: Vec<(u64, usize)> = self.automation_selected.iter()
            .map(|(track, lane, _)| (*track, *lane))
            .collect();
        lanes.sort_unstable();
        lanes.dedup();
        for (track, lane) in lanes {
            self.apply_automation_edit(AutomationEdit::DeleteSelection { track, lane });
        }
    }

    /// Top-bar RE-ENABLE: every lane bypassed by a manual touch plays again.
    fn reenable_automation(&mut self) {
        let pending = std::mem::take(&mut self.automation_reenable);
        if pending.is_empty() {
            return;
        }
        let mut restored = 0;
        for (track, target) in pending {
            if let Some(lanes) = self.automation_lanes_mut(track)
                && let Some(lane) = lanes.iter_mut().find(|lane| lane.target == target)
            {
                lane.enabled = true;
                restored += 1;
            }
        }
        self.dirty = true;
        self.refresh_arrangement_schedule();
        self.status = format!("re-enabled {restored} automation lane(s)");
    }
}

#[cfg(test)]
mod automation_gesture_tests {
    use super::*;

    /// A studio playing the Arrangement from tick zero, automation armed.
    fn armed_studio() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        studio.playhead_frame = 0;
        studio.automation_armed = true;
        studio
    }

    fn midi_track(studio: &Studio) -> u64 {
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .expect("demo project has a MIDI track")
            .id
    }

    /// Step the playhead to `tick` and report one knob change.
    fn drag(studio: &mut Studio, track: u64, target: AutomationTarget, tick: i64, value: f32) {
        studio.playhead_frame = studio.tick_to_frame(tick);
        studio.automation_knob_change(track, target, value);
    }

    #[test]
    fn gesture_touch_preserves_outside_curve() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        let lanes = &mut studio.project.track_mut(track).unwrap().automation;
        let mut lane = AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(0), 1.0);
        lane.points[0].segment = AutomationSegment::Hold;
        lane.set_point(MusicalTime::from_ticks(4_000), 1.0);
        lanes.push(lane);
        let baseline = lanes[0].points.clone();
        drag(&mut studio, track, AutomationTarget::Volume, 1_000, 0.6);
        drag(&mut studio, track, AutomationTarget::Volume, 1_500, 0.3);
        drag(&mut studio, track, AutomationTarget::Volume, 2_000, 0.9);
        studio.automation_pointer_released();
        let lane = &studio.project.track_mut(track).unwrap().automation[0];
        assert!(lane.enabled, "the lane plays again after the write");
        // Baseline points outside the touched region survive byte for byte.
        for baseline_point in &baseline {
            assert!(
                lane.points.contains(baseline_point),
                "baseline point {baseline_point:?} was dropped"
            );
        }
        let region: Vec<_> = lane
            .points
            .iter()
            .filter(|point| (1_000..=2_000).contains(&point.time.ticks()))
            .collect();
        assert!(!region.is_empty(), "the touched region holds the recording");
        assert!(
            region[..region.len() - 1]
                .iter()
                .all(|point| point.segment == AutomationSegment::Linear),
            "written joins are linear"
        );
        // The release carries the untouched Hold approach, so the recorded
        // value holds until the curve reconnects at the next baseline point.
        assert_eq!(
            region.last().map(|point| point.segment),
            Some(AutomationSegment::Hold)
        );
        for &(tick, value) in &[(1_000, 0.6), (1_500, 0.3), (2_000, 0.9)] {
            let at = lane.value_at(MusicalTime::from_ticks(tick)).unwrap();
            assert!((at - value).abs() <= 0.01, "tick {tick}: {at} vs {value}");
        }
        assert_eq!(lane.value_at(MusicalTime::from_ticks(4_500)), Some(1.0));
    }

    #[test]
    fn gesture_latch_stops_at_transport_stop() {
        let mut studio = armed_studio();
        studio.automation_record_mode = AutomationRecordMode::Latch;
        let track = midi_track(&studio);
        drag(&mut studio, track, AutomationTarget::Pan, 0, 0.0);
        studio.automation_pointer_released();
        assert!(
            studio
                .automation_gesture
                .as_ref()
                .is_some_and(|gesture| gesture.latch_holding),
            "latch keeps writing after the release"
        );
        studio.playhead_frame = studio.tick_to_frame(500);
        studio.automation_write_frame();
        studio.playhead_frame = studio.tick_to_frame(1_000);
        studio.automation_write_frame();
        studio.stop_playback();
        assert!(studio.automation_gesture.is_none(), "stop ends the write");
        let lane = &studio.project.track_mut(track).unwrap().automation[0];
        let region: Vec<_> = lane
            .points
            .iter()
            .filter(|point| point.time.ticks() <= 1_000)
            .collect();
        assert!(region.len() >= 2, "the latch region was written");
        assert!(
            lane.points.iter().all(|point| point.time.ticks() <= 1_000),
            "nothing was written after the stop"
        );
    }

    #[test]
    fn a_second_knob_finishes_the_first_gesture() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        drag(&mut studio, track, AutomationTarget::Volume, 0, 0.6);
        drag(&mut studio, track, AutomationTarget::Pan, 100, -0.5);
        let volume = studio
            .project
            .track_mut(track)
            .unwrap()
            .automation
            .iter()
            .find(|lane| lane.target == AutomationTarget::Volume)
            .expect("the first gesture wrote its lane");
        assert!(volume.enabled, "the first lane is restored, not left bypassed");
        assert!(!volume.points.is_empty());
        assert!(
            studio
                .automation_gesture
                .as_ref()
                .is_some_and(|gesture| gesture.target == AutomationTarget::Pan),
            "the second knob owns the open gesture"
        );
        studio.automation_pointer_released();
        let pan = studio
            .project
            .track_mut(track)
            .unwrap()
            .automation
            .iter()
            .find(|lane| lane.target == AutomationTarget::Pan)
            .expect("the second gesture wrote its lane");
        assert!(pan.enabled);
    }

    #[test]
    fn gesture_thinning_respects_time_and_range_error() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        // Sampled every 5 ticks, far denser than the 10 ms (≈19 tick) limit.
        let mut samples = Vec::new();
        for tick in (0..=4_800_i64).step_by(5) {
            let phase = tick as f32 / 4_800.0 * std::f32::consts::TAU * 2.0;
            let value = 0.5 + 0.4 * phase.sin();
            samples.push((tick, value));
            drag(&mut studio, track, AutomationTarget::Volume, tick, value);
        }
        studio.automation_pointer_released();
        let min_gap = studio.automation_min_tick_gap(0);
        let lane = &studio.project.track_mut(track).unwrap().automation[0];
        let points = &lane.points;
        assert_eq!(points.first().map(|point| point.time.ticks()), Some(0));
        assert_eq!(
            points.last().map(|point| point.time.ticks()),
            Some(4_800),
            "endpoints are retained"
        );
        assert!(
            points.len() < samples.len() / 4,
            "thinning reduced the recording: {} points for {} samples",
            points.len(),
            samples.len()
        );
        for pair in points.windows(2) {
            assert!(
                pair[1].time.ticks() - pair[0].time.ticks() >= min_gap,
                "at most one point per 10 ms: {pair:?}"
            );
        }
        // The thinned polyline stays within 0.5% of the input gesture.
        for &(tick, value) in &samples {
            let at = lane.value_at(MusicalTime::from_ticks(tick)).unwrap();
            assert!(
                (at - value).abs() <= 0.01 + f32::EPSILON,
                "tick {tick}: {at} vs {value}"
            );
        }
    }

    #[test]
    fn gesture_undo_restores_exact_lane() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        studio.project.track_mut(track).unwrap().automation.push({
            let mut lane = AutomationLane::new(AutomationTarget::Volume);
            lane.set_point(MusicalTime::from_ticks(0), 1.0);
            lane.set_point(MusicalTime::from_ticks(4_000), 1.0);
            lane
        });
        let baseline = studio.project.track_mut(track).unwrap().automation[0].clone();
        // The lane existed before the gesture: a fresh history around it.
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        let undo_before = studio.history.undo_len();
        for step in 0..6 {
            drag(&mut studio, track, AutomationTarget::Volume, step * 500, 0.5 + step as f32 * 0.05);
            studio
                .history
                .observe(&mut studio.project, selection.clone(), true);
        }
        studio.automation_pointer_released();
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(
            studio.history.undo_len(),
            undo_before + 1,
            "one gesture, one undo step"
        );
        let recorded = studio.project.track_mut(track).unwrap().automation[0].clone();
        assert_ne!(recorded, baseline, "the gesture changed the lane");
        studio.history_step(false);
        assert_eq!(
            studio.project.track_mut(track).unwrap().automation[0],
            baseline,
            "undo restores the exact lane"
        );
    }

    #[test]
    fn manual_override_reenable_restores_automation() {
        let mut studio = armed_studio();
        studio.automation_armed = false;
        let track = midi_track(&studio);
        studio.project.track_mut(track).unwrap().automation.push({
            let mut lane = AutomationLane::new(AutomationTarget::Volume);
            lane.set_point(MusicalTime::from_ticks(0), 1.0);
            lane.set_point(MusicalTime::from_ticks(4_000), 0.2);
            lane
        });
        assert!(
            !studio.compiled_automation_curves().is_empty(),
            "the lane plays before the touch"
        );
        studio.playhead_frame = studio.tick_to_frame(500);
        studio.automation_knob_change(track, AutomationTarget::Volume, 0.7);
        let lane = &studio.project.track_mut(track).unwrap().automation[0];
        assert!(!lane.enabled, "the touch bypasses the lane");
        assert_eq!(lane.points.len(), 2, "bypass preserves the points");
        assert!(
            studio.automation_reenable.contains(&(track, AutomationTarget::Volume)),
            "the lane waits for RE-ENABLE"
        );
        assert!(
            studio
                .compiled_automation_curves()
                .iter()
                .all(|curve| curve.param != daw_engine::AutomationParam::Gain),
            "the bypassed lane no longer drives the fader"
        );
        studio.reenable_automation();
        let lane = &studio.project.track_mut(track).unwrap().automation[0];
        assert!(lane.enabled, "RE-ENABLE restores the lane");
        assert!(studio.automation_reenable.is_empty());
        assert!(
            studio
                .compiled_automation_curves()
                .iter()
                .any(|curve| curve.param == daw_engine::AutomationParam::Gain),
            "the restored lane drives the fader again"
        );
    }

    #[test]
    fn recorded_gesture_plays_and_exports_identically() {
        let mut project = Project::new("Gesture export", Tempo::default());
        let mut source = Track::new(1, "Source", TrackKind::Midi);
        source.clips.push(Clip {
            id: 10,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(4 * PPQ),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks = vec![source];
        let mut studio = armed_studio();
        studio.project = project;
        // Pan sweeps across ticks that land mid-block in the engine render
        // (25 frames per tick at 120 BPM / 48 kHz, 257-frame buffers).
        for (tick, value) in [(0, 0.0_f32), (480, 0.8), (1_050, -0.6), (1_900, 0.1)] {
            drag(&mut studio, 1, AutomationTarget::Pan, tick, value);
        }
        studio.automation_pointer_released();
        assert!(
            !studio.project.track_mut(1).unwrap().automation.is_empty(),
            "the gesture created a pan lane"
        );

        let frames = studio.tick_to_frame(4 * PPQ);
        let schedule = studio.compiled_arrangement_schedule();
        let pan_curve = schedule
            .curves()
            .iter()
            .find(|curve| curve.param == daw_engine::AutomationParam::Pan)
            .expect("the recorded pan gesture compiled into the schedule");
        assert_eq!(
            pan_curve.points.len(),
            studio.project.track_mut(1).unwrap().automation[0].points.len(),
            "every recorded point reached the schedule"
        );
        let file = std::env::temp_dir().join(format!(
            "rustie-gesture-export-parity-{}.wav",
            std::process::id()
        ));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();
        let _ = fs::remove_file(&file);

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 257 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());

        assert!(exported.iter().any(|sample| sample.abs() > 0.01));
        assert_eq!(exported, played, "playback matches the export");
        // The pan sweep is audible in the balance: left and right differ
        // well beyond rounding, relative to the render's own peak.
        let peak = exported.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        let widest = exported
            .chunks_exact(2)
            .map(|pair| (pair[0] - pair[1]).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            widest > 0.2 * peak,
            "the recorded pan gesture reached the render: {widest} vs peak {peak}"
        );
    }

    #[test]
    fn recorded_gesture_survives_save_and_reopen() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        drag(&mut studio, track, AutomationTarget::Volume, 0, 1.0);
        drag(&mut studio, track, AutomationTarget::Volume, 900, 0.4);
        drag(&mut studio, track, AutomationTarget::Volume, 1_800, 0.8);
        studio.automation_pointer_released();
        let json = serde_json::to_string(&studio.project).unwrap();
        let mut reopened: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(reopened, studio.project);
        let lane = &reopened.track_mut(track).unwrap().automation[0];
        assert!(lane.enabled);
        assert!(lane.points.len() >= 2);
    }

    /// One held note on track 1 with a pan gesture recorded across ticks that
    /// land mid-block in a 257-frame engine render.
    fn recorded_pan_studio() -> (Studio, u64) {
        let mut project = Project::new("Gesture blocks", Tempo::default());
        let mut source = Track::new(1, "Source", TrackKind::Midi);
        source.clips.push(Clip {
            id: 10,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(2 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(2 * PPQ),
                velocity: 110,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks = vec![source];
        let mut studio = armed_studio();
        studio.project = project;
        for (tick, value) in [(0, -0.9_f32), (289, 0.7), (611, -0.4), (1_505, 0.9)] {
            drag(&mut studio, 1, AutomationTarget::Pan, tick, value);
        }
        studio.automation_pointer_released();
        let frames = studio.tick_to_frame(2 * PPQ);
        (studio, frames)
    }

    /// Render a schedule through the real engine, one block size at a time.
    fn render_blocks(studio: &mut Studio, schedule: &ArrangementSchedule, frames: u64, block: usize) -> Vec<f32> {
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; block * 2];
        while (played.len() as u64) < frames * 2 {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(frames as usize * 2);
        played
    }

    #[test]
    fn recorded_gesture_event_across_a_block_boundary_is_sample_exact() {
        let (mut studio, frames) = recorded_pan_studio();
        let schedule = studio.compiled_arrangement_schedule();
        assert!(
            schedule.curves().iter().any(|curve| curve.param == daw_engine::AutomationParam::Pan),
            "the gesture compiled into the schedule"
        );
        // One point lands at frame 611·25 = 15275, inside the 257-frame blocks
        // but not on a block edge.
        let per_block = render_blocks(&mut studio, &schedule, frames, 257);
        let per_frame = render_blocks(&mut studio, &schedule, frames, 1);
        assert_eq!(
            per_block, per_frame,
            "a recorded event spanning a block boundary is sample exact"
        );
        assert!(per_block.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn automation_lane_edits_share_the_existing_undo_history() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        studio.project.track_mut(track).unwrap().automation.push({
            let mut lane = AutomationLane::new(AutomationTarget::Volume);
            for step in 0..5 {
                lane.set_point(MusicalTime::from_ticks(step * 480), 0.2 + step as f32 * 0.1);
            }
            lane
        });
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);

        // Select two points, copy them, paste at the playhead.
        studio.apply_automation_edit(AutomationEdit::Select {
            track,
            lane: 0,
            points: vec![1, 2],
        });
        assert_eq!(studio.automation_selected.len(), 2);
        studio.apply_automation_edit(AutomationEdit::CopyPoints { track, lane: 0 });
        assert!(studio.automation_clipboard.is_some());
        studio.apply_automation_edit(AutomationEdit::PastePoints {
            track,
            lane: 0,
            tick: 20_000,
        });
        let lane = &studio.project.track_mut(track).unwrap().automation[0];
        assert_eq!(lane.points.len(), 7, "two points pasted");
        let pasted = lane.points.iter().filter(|point| point.time.ticks() >= 20_000).count();
        assert_eq!(pasted, 2);
        studio.history.observe(&mut studio.project, selection.clone(), false);
        assert_eq!(studio.history.undo_len(), 1);
        studio.history_step(false);
        assert_eq!(
            studio.project.track_mut(track).unwrap().automation[0].points.len(),
            5,
            "undo removes the paste"
        );

        // Clear and simplify are each one undo step too.
        studio.apply_automation_edit(AutomationEdit::ClearLane { track, lane: 0 });
        assert!(studio.project.track_mut(track).unwrap().automation[0].points.is_empty());
        studio.history.observe(&mut studio.project, selection.clone(), false);
        studio.history_step(false);
        assert_eq!(
            studio.project.track_mut(track).unwrap().automation[0].points.len(),
            5,
            "undo restores a cleared lane"
        );

        for (step, point) in studio.project.track_mut(track).unwrap().automation[0]
            .points
            .iter_mut()
            .enumerate()
        {
            point.time = MusicalTime::from_ticks(step as i64 * 480);
            point.value = 0.5;
            point.segment = AutomationSegment::Linear;
        }
        studio.apply_automation_edit(AutomationEdit::Simplify { track, lane: 0 });
        assert_eq!(
            studio.project.track_mut(track).unwrap().automation[0].points.len(),
            2,
            "a flat line simplifies to its endpoints"
        );
    }

    #[test]
    fn point_selection_clears_when_an_edit_can_reorder_points() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        studio.project.track_mut(track).unwrap().automation.push({
            let mut lane = AutomationLane::new(AutomationTarget::Volume);
            for step in 0..5 {
                lane.set_point(MusicalTime::from_ticks(step * 480), 0.2 + step as f32 * 0.1);
            }
            lane
        });
        studio.apply_automation_edit(AutomationEdit::Select {
            track,
            lane: 0,
            points: vec![1, 2],
        });
        assert_eq!(studio.edit_focus, EditFocus::Automation);
        // Inserting a point before the selection invalidates those indices.
        studio.apply_automation_edit(AutomationEdit::Add {
            track,
            lane: 0,
            tick: 120,
            value: 0.5,
            hold: false,
        });
        assert!(studio.automation_selected.is_empty());
        // Pasting re-sorts the lane, so its selection goes too.
        studio.apply_automation_edit(AutomationEdit::Select {
            track,
            lane: 0,
            points: vec![2, 3],
        });
        studio.apply_automation_edit(AutomationEdit::CopyPoints { track, lane: 0 });
        studio.apply_automation_edit(AutomationEdit::PastePoints {
            track,
            lane: 0,
            tick: 20_000,
        });
        assert!(studio.automation_selected.is_empty());
    }

    #[test]
    fn selecting_a_clip_takes_the_shortcuts_back_from_automation() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        studio.project.track_mut(track).unwrap().automation.push({
            let mut lane = AutomationLane::new(AutomationTarget::Volume);
            lane.set_point(MusicalTime::from_ticks(0), 1.0);
            lane.set_point(MusicalTime::from_ticks(480), 0.5);
            lane
        });
        studio.apply_automation_edit(AutomationEdit::Select {
            track,
            lane: 0,
            points: vec![0, 1],
        });
        assert_eq!(studio.edit_focus, EditFocus::Automation);
        let clip = studio.project.track_mut(track).unwrap().clips[0].id;
        studio.select_arrangement_clip(track, clip, false, false);
        assert_eq!(studio.edit_focus, EditFocus::Clips);
        assert!(
            studio.automation_selected.is_empty(),
            "a clip selection drops automation focus and selection"
        );
        studio.click_track_header(track, false);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
    }

    #[test]
    fn latch_second_knob_is_a_separate_undo_step() {
        let mut studio = armed_studio();
        studio.automation_record_mode = AutomationRecordMode::Latch;
        let track = midi_track(&studio);
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        drag(&mut studio, track, AutomationTarget::Volume, 0, 0.6);
        studio.automation_pointer_released();
        studio.history.observe(&mut studio.project, selection.clone(), true);
        assert_eq!(studio.history.undo_len(), 0, "latch keeps its write open");
        // A second knob ends the first write; it is its own undo step.
        drag(&mut studio, track, AutomationTarget::Pan, 700, -0.4);
        assert_eq!(studio.history.undo_len(), 1);
        studio.automation_pointer_released();
        studio.history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert!(
            studio.project.track_mut(track).unwrap().automation.iter()
                .all(|lane| lane.target != AutomationTarget::Pan),
            "undo removes only the pan gesture"
        );
        studio.history_step(false);
        assert!(
            studio.project.track_mut(track).unwrap().automation.is_empty(),
            "the second undo removes the volume gesture"
        );
    }

    #[test]
    fn automation_lane_copy_paste_rejects_a_different_parameter() {
        let mut studio = armed_studio();
        let track = midi_track(&studio);
        {
            let lanes = &mut studio.project.track_mut(track).unwrap().automation;
            let mut volume = AutomationLane::new(AutomationTarget::Volume);
            volume.set_point(MusicalTime::from_ticks(0), 1.0);
            volume.set_point(MusicalTime::from_ticks(480), 0.5);
            lanes.push(volume);
            let mut pan = AutomationLane::new(AutomationTarget::Pan);
            pan.set_point(MusicalTime::from_ticks(0), 0.0);
            lanes.push(pan);
        }
        studio.apply_automation_edit(AutomationEdit::CopyPoints { track, lane: 0 });
        studio.apply_automation_edit(AutomationEdit::PastePoints {
            track,
            lane: 1,
            tick: 2_000,
        });
        assert_eq!(
            studio.project.track_mut(track).unwrap().automation[1].points.len(),
            1,
            "pan does not receive volume points"
        );
        assert!(studio.status.contains("different parameter"));
    }
}
