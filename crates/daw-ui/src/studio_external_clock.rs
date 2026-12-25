// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// Clock changes are prepared on the control thread. A replacement takes
/// effect at one exact upcoming pulse, including while a take owns the driver.
#[derive(Default)]
pub(super) struct ExternalClock {
    pub(super) applied: Option<daw_core::TempoMap>,
    pub(super) revision: u64,
    evaluated_pulse: Option<u64>,
    pub(super) last_queued: Option<Instant>,
    pub(super) pending: Option<PendingExternalClock>,
}

pub(super) struct PendingExternalClock {
    pub(super) ticket: u32,
    pub(super) map: daw_core::TempoMap,
    pub(super) schedule: Option<ArrangementSchedule>,
    pub(super) frame: u64,
}

impl Studio {
    pub(super) fn playback_tempo_map(&self) -> &daw_core::TempoMap {
        self.external_clock
            .applied
            .as_ref()
            .unwrap_or(&self.project.tempo_map)
    }

    /// Compile live playback state against the adopted followed map without
    /// mutating the saved project or export map. Exports call the export
    /// routing directly and keep the saved project tempo map.
    pub(super) fn with_playback_tempo_map<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        let Some(mut followed) = self.external_clock.applied.take() else {
            return run(self);
        };
        std::mem::swap(&mut self.project.tempo_map, &mut followed);
        let result = run(self);
        std::mem::swap(&mut self.project.tempo_map, &mut followed);
        self.external_clock.applied = Some(followed);
        result
    }

    pub(super) fn playback_tick_at(&self, frame: u64) -> i64 {
        tick_at_project_frame(self.playback_tempo_map(), self.sample_rate, frame)
    }

    pub(super) fn playback_frame_at(&self, tick: i64) -> u64 {
        self.playback_tempo_map()
            .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), self.sample_rate)
            .unwrap_or(0)
    }

    /// The Arrangement loop bracket in frames of `map`, or `None` when the
    /// loop does not apply (inactive, Session view, or a take owns the pass).
    fn projected_loop_range(&self, map: &daw_core::TempoMap) -> Option<(u64, u64)> {
        if self.active_loop_pass().is_some()
            || self.playback_view != View::Arrangement
            || self.audio_take_present()
            || self.midi_take_present()
        {
            return None;
        }
        let range = self.project.arrangement_loop.filter(|r| r.active())?;
        let start = map
            .sample_frame_at(
                MusicalTime::from_ticks(range.start.ticks()),
                self.sample_rate,
            )
            .ok()?;
        let end = map
            .sample_frame_at(MusicalTime::from_ticks(range.end.ticks()), self.sample_rate)
            .ok()?;
        (end > start).then_some((start, end))
    }

    pub(super) fn adopt_followed_map(&mut self, map: daw_core::TempoMap) {
        if let Some(take) = self.midi_take.as_mut() {
            take.tempo_map = map.clone();
        }
        self.rendered_tempo_map = Some(map.clone());
        self.external_clock.applied = Some(map);
        self.external_clock.revision = self.external_clock.revision.wrapping_add(1);
    }

    pub(super) fn observe_clock_adoption(&mut self) {
        let Some(driver) = self.driver.as_ref() else {
            return;
        };
        let telemetry = Arc::clone(driver.telemetry());
        let applied = telemetry.external_clock_applied.load(Ordering::Acquire);
        let rejected = telemetry.external_clock_rejected.load(Ordering::Acquire);
        let now = telemetry.project_frame.load(Ordering::Acquire);
        if self.settle_external_clock(applied, rejected, now)
            && let Some(driver) = self.driver.as_mut()
        {
            driver.controller().cancel_external_clock();
        }
    }

    /// Reconcile a pending external clock update with renderer telemetry.
    /// Returns true when the update can never be reached and must be
    /// cancelled; the engine then rejects its ticket and the next call clears
    /// it, releasing any deferred live edits or schedule refreshes.
    pub(super) fn settle_external_clock(&mut self, applied: u32, rejected: u32, now: u64) -> bool {
        let Some(pending) = &self.external_clock.pending else {
            return false;
        };
        if applied == pending.ticket {
            let pending = self.external_clock.pending.take().unwrap();
            self.adopt_followed_map(pending.map);
            if let Some(schedule) = pending.schedule {
                self.schedule = schedule;
            }
            return false;
        }
        if rejected == pending.ticket {
            self.external_clock.pending = None;
            return false;
        }
        let loop_range = self.display_loop.or_else(|| self.playback_loop_frames());
        pending.frame <= now || loop_range.is_some_and(|(_, end)| pending.frame >= end)
    }

    pub(super) fn external_update_reachable(&self, frame: u64, now: u64) -> bool {
        if frame <= now {
            return false;
        }
        match self.display_loop.or_else(|| self.playback_loop_frames()) {
            Some((_, end)) => frame < end,
            None => true,
        }
    }

    pub(super) fn follow_incoming_tempo(&mut self) {
        use daw_engine::session::{SessionLaunch, SessionSceneClockUpdate};
        self.observe_clock_adoption();
        let Some(bpm) = self.clock_input_bpm else {
            return;
        };
        if !self.playing
            || self.live_meter_pending
            || self.external_clock.pending.is_some()
            || self.pending_performance_scene.is_some()
        {
            return;
        }
        let Some((stamp, _)) = self.last_external_pulse else {
            return;
        };
        if live_clock_ns().saturating_sub(stamp) > 250_000_000 {
            self.clock_input_bpm = None;
            self.last_external_pulse = None;
            return;
        }
        if self.external_clock.evaluated_pulse == Some(stamp)
            || self
                .external_clock
                .last_queued
                .is_some_and(|last| last.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        self.external_clock.evaluated_pulse = Some(stamp);
        let Some(driver) = self.driver.as_ref() else {
            return;
        };
        let telemetry = Arc::clone(driver.telemetry());
        let Some(snapshot) = telemetry.live_clock().filter(|clock| clock.playing) else {
            return;
        };
        let map = self.playback_tempo_map();
        let now = snapshot.project_frame;
        let rate = self.sample_rate;
        let tick = tick_at_project_frame(map, rate, now);
        let Ok(timeline) = daw_core::time::TempoTimeline::new(map, rate) else {
            return;
        };
        // Clock pulses continue through Stop on many controllers. A running
        // source with SPP has an absolute tick; otherwise align to the nearest
        // pulse. Never jump the transport to eliminate phase error.
        let target = self.last_external_pulse.map_or(bpm, |(stamp, expected)| {
            let frame = now.saturating_add_signed(snapshot.clock.offset_at(stamp, 0));
            let actual = timeline.position_at_frame(frame as f64).0;
            let grid = (PPQ / 24) as f64;
            let expected =
                expected.map_or_else(|| (actual / grid).round() * grid, |value| value as f64);
            let slew = ((expected - actual) / PPQ as f64).clamp(-1. / 24., 1. / 24.);
            bpm * (1. + slew)
        });
        if map
            .bpm_at(MusicalTime::from_ticks(tick))
            .is_ok_and(|value| (value - target).abs() < 0.05)
            && !map
                .changes()
                .any(|(at, _)| at.ticks() > tick.saturating_add(1))
        {
            return;
        }
        let Ok(tempo) = Tempo::from_bpm(target) else {
            return;
        };
        let lead = snapshot.latency.saturating_mul(4).max(u64::from(rate) / 20);
        let boundary = timeline.next_grid(now.saturating_add(lead), PPQ / 24);
        let frame = timeline.frame_at_tick(boundary);
        if !self.external_update_reachable(frame, now) {
            return;
        }
        let Ok(projected) =
            daw_engine::midi_clock::followed_map(map, MusicalTime::from_ticks(boundary), tempo)
        else {
            return;
        };
        if projected.sample_frame_at(MusicalTime::from_ticks(boundary), rate) != Ok(frame) {
            return;
        }

        // All schedule compilation is synchronous. Only the detached map is
        // edited; project history, dirty state and serializers are untouched.
        let mut projected = projected;
        let (seq, pending_schedule) = if self.playback_view == View::Arrangement {
            std::mem::swap(&mut self.project.tempo_map, &mut projected);
            let visible = std::mem::replace(&mut self.view, self.playback_view);
            let schedule = self.compiled_arrangement_schedule();
            self.view = visible;
            std::mem::swap(&mut self.project.tempo_map, &mut projected);
            let seq = Some(self.arrangement_sequencer(&schedule));
            (seq, Some(schedule))
        } else {
            (None, None)
        };
        let ticket = telemetry
            .external_clock_applied
            .load(Ordering::Acquire)
            .max(telemetry.external_clock_rejected.load(Ordering::Acquire))
            .wrapping_add(1)
            .max(1);
        let Ok(packet) = SessionSceneClockUpdate::new(
            ticket,
            frame,
            boundary,
            SessionLaunch::new(0),
            &projected,
            rate,
            self.project.time_signature,
            &self.project.meter_changes,
        ) else {
            return;
        };
        // A running Arrangement loop is measured in frames, so rebase it on
        // the same map and boundary as the rest of the transport. An active
        // loop pass belongs to the take recorder and keeps its own frames.
        let loop_range = self.projected_loop_range(&projected);
        let packet = packet.external(seq).with_loop_range(loop_range);
        if let Some(driver) = self.driver.as_mut()
            && driver.controller().schedule_session_scene(packet).is_ok()
        {
            self.external_clock.pending = Some(PendingExternalClock {
                ticket,
                map: projected,
                schedule: pending_schedule,
                frame,
            });
            self.external_clock.last_queued = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod external_clock_tests {
    use super::*;
    #[test]
    fn live_meter_keeps_followed_tempo_and_refuses_to_overwrite_a_queued_scene() {
        use daw_engine::graph::{GraphBuilder, NodeSpec};
        let mut studio = Studio::with_sample_rate(48_000);
        let followed = daw_core::TempoMap::new(Tempo::from_bpm(60.0).unwrap());
        studio.adopt_followed_map(followed.clone());
        let mut builder = GraphBuilder::new(48_000);
        let click = builder
            .project_timeline(&followed, studio.project.time_signature, &[])
            .expect("project timeline must attach to the graph builder");
        builder
            .add_node(NodeSpec::audio(1, click))
            .add_node(NodeSpec::master(2))
            .route(1, 2, 1.0);
        let (mut control, mut renderer) = daw_engine::create_engine(builder.build().unwrap());
        control.immediate(EngineCommand::Play).unwrap();
        renderer.process_interleaved(&mut [0.0; 512 * 2], 2);
        assert!(studio.set_time_signature(3, 4));
        control
            .schedule_session_scene(studio.meter_clock_update().unwrap())
            .unwrap();
        let telemetry = control.telemetry();
        telemetry.session_scene_applied.store(9, Ordering::Release);
        let mut signal = vec![0.0; 48_200 * 2];
        for chunk in signal.chunks_mut(1024) {
            renderer.process_interleaved(chunk, 2);
        }
        let peak = |at: usize| {
            signal[(at - 512) * 2..(at - 512 + 160) * 2]
                .iter()
                .map(|sample| sample.abs())
                .fold(0.0_f32, f32::max)
        };
        assert_eq!(
            peak(24_000),
            0.0,
            "project's 120 BPM click must stay silent"
        );
        assert!(
            peak(48_000) > 0.01,
            "followed 60 BPM click survives meter edit"
        );
        assert_eq!(telemetry.session_scene_applied.load(Ordering::Acquire), 9);

        studio.pending_performance_scene = Some(PendingPerformanceScene {
            ticket: 10,
            frame: 96_000,
            scene: None,
            map: followed,
            meters: studio.project.meter_changes.clone(),
        });
        let saved_meter = studio.project.time_signature;
        assert!(!studio.set_time_signature(7, 8));
        studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(2, TimeSignature::new(5, 4).unwrap()));
        assert_eq!(studio.project.time_signature, saved_meter);
        assert!(studio.project.meter_changes.is_empty());
    }

    #[test]
    fn projected_loop_range_rebases_the_musical_loop_on_the_incoming_map() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playback_view = View::Arrangement;
        studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
            start: MusicalTime::ZERO,
            end: MusicalTime::from_ticks(PPQ * 4),
            enabled: true,
        });
        let opening = studio.project.tempo_map.clone();
        let slow = daw_engine::midi_clock::followed_map(
            &opening,
            MusicalTime::ZERO,
            Tempo::from_bpm(60.).unwrap(),
        )
        .unwrap();
        assert_eq!(studio.projected_loop_range(&opening), Some((0, 96_000)));
        let slow_end = slow
            .sample_frame_at(MusicalTime::from_ticks(PPQ * 4), 48_000)
            .unwrap();
        assert!(slow_end > 96_000);
        assert_eq!(studio.projected_loop_range(&slow), Some((0, slow_end)));
    }

    #[test]
    fn held_midi_note_and_audio_take_span_a_tempo_change_without_modifying_the_saved_map() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tempo_map = daw_core::TempoMap::default();
        let before = serde_json::to_vec(&studio.project).unwrap();
        let mut take = MidiTake::new(1, 0, 48000, studio.project.tempo_map.clone());
        take.note_on(1, 60, 101, 12000);
        studio.midi_take = Some(take);
        let map = daw_engine::midi_clock::followed_map(
            &studio.project.tempo_map,
            MusicalTime::from_ticks(PPQ),
            Tempo::from_bpm(60.).unwrap(),
        )
        .unwrap();
        let end = map
            .sample_frame_at(MusicalTime::from_ticks(PPQ * 2), 48000)
            .unwrap();
        studio.adopt_followed_map(map);
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(end);
        assert_eq!(clip.notes[0].start.ticks(), PPQ / 2);
        assert_eq!(clip.notes[0].duration.ticks(), PPQ * 3 / 2);
        assert_eq!(
            studio.tap_take_placement(12000, end - 12000),
            (PPQ / 2, PPQ * 3 / 2, 0)
        );
        assert_eq!(serde_json::to_vec(&studio.project).unwrap(), before);
    }
}
