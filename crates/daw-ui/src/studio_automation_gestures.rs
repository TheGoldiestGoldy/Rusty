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

use super::*;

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
    pub(super) start_tick: i64,
    /// The lane's points when the gesture began: the merge keeps everything
    /// outside `[start_tick, last_tick]` exactly as it was.
    pub(super) baseline: Vec<AutomationPoint>,
    /// Raw `(tick, value)` samples in stored-domain units, time ordered.
    pub(super) samples: Vec<(i64, f32)>,
    pub(super) last_tick: i64,
    pub(super) last_value: f32,
    /// LATCH only: the pointer is up but the write continues.
    pub(super) latch_holding: bool,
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
    pub(super) fn automation_write_active(&self) -> bool {
        self.automation_armed
            && self.playing
            && self.playback_view == View::Arrangement
            && !self.audio_take_present()
            && !self.midi_take_present()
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
    pub(super) fn automation_knob_change(
        &mut self,
        track: u64,
        target: AutomationTarget,
        value: f32,
    ) {
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        if self
            .automation_gesture
            .as_ref()
            .is_some_and(|gesture| gesture.track == track && gesture.target == target)
        {
            if tick
                < self
                    .automation_gesture
                    .as_ref()
                    .map_or(tick, |g| g.last_tick)
            {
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
    pub(super) fn automation_pointer_released(&mut self) {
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
    pub(super) fn automation_write_frame(&mut self) {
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
    pub(super) fn finish_automation_writes(&mut self) {
        if self.automation_gesture.is_some() {
            self.finish_automation_gesture();
        }
    }

    /// Global automation ARM key.
    pub(super) fn toggle_automation_arm(&mut self) {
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
    pub(super) fn copy_selected_automation_points(&mut self) {
        let mut lanes: Vec<(u64, usize)> = self
            .automation_selected
            .iter()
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
    pub(super) fn paste_automation_points(&mut self) {
        let mut lanes: Vec<(u64, usize)> = self
            .automation_selected
            .iter()
            .map(|(track, lane, _)| (*track, *lane))
            .collect();
        lanes.sort_unstable();
        lanes.dedup();
        let tick = self.tick_at_frame(self.playhead_frame).max(0);
        for (track, lane) in lanes {
            let tick = self
                .selected_envelope(track, lane)
                .map_or(tick, |(clip, envelope)| {
                    self.session_envelope_phase(clip, envelope)
                });
            self.apply_automation_edit(AutomationEdit::PastePoints { track, lane, tick });
        }
    }

    pub(super) fn delete_selected_automation_points(&mut self) {
        let mut lanes: Vec<(u64, usize)> = self
            .automation_selected
            .iter()
            .map(|(track, lane, _)| (*track, *lane))
            .collect();
        lanes.sort_unstable();
        lanes.dedup();
        for (track, lane) in lanes {
            self.apply_automation_edit(AutomationEdit::DeleteSelection { track, lane });
        }
    }

    /// Top-bar RE-ENABLE: every lane bypassed by a manual touch plays again.
    pub(super) fn reenable_automation(&mut self) {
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
#[path = "studio_automation_gesture_tests.rs"]
mod automation_gesture_tests;
