// SPDX-License-Identifier: GPL-3.0-or-later
// Live edits (maturity 1, first stage): while the Arrangement plays, an edit
// compiles a new graph and hands it to the running stream with
// `replace_graph_live`. The engine crossfades from the old graph over about
// 5 ms, keeps playing, keeps the loop, and rebases its arrangement clock at
// the swap point. The new graph carries its own arrangement sequencer
// (maturity 2), which chases held notes and automation at the swap point.
// Nothing stops or restarts.
//
// State-preserving (marathon 05): unchanged nodes keep voices, tails and
// cursors through the swap (`AudioGraph::adopt_state_from`); effect knobs
// never get here (studio_live_params.rs). Live plug-in workers are still
// respawned. Anything during a recording still takes the full restart path.
// Session (marathon 08): each Session track is one lane node and lanes can
// carry their state, but Session edits still take the full restart until a
// rebuilt lane can resume in phase with queued launches kept.

impl Studio {
    /// Try a live swap for the current edit. Returns false when the caller
    /// must fall back to a full restart.
    fn live_rebuild(&mut self) -> bool {
        // Session playback keeps the full restart for now (marathon 08 QA):
        // a lane that cannot carry its state would resume off the grid and
        // drop queued launches while the other lanes keep their phase.
        if !self.playing
            || self.playback_view != View::Arrangement
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.driver.is_none()
        {
            return false;
        }
        if self.spatial_ui.deferred_graph {
            return true;
        }
        let session = self.playback_view == View::Session;
        if session {
            // The rebuilt lanes resume what is playing now.
            self.sync_session_active();
        }
        let visible = self.view;
        self.view = self.playback_view;
        let compiled = self.compiled_graph_with_plugins(PluginGraphMode::Realtime, true);
        let schedule = self.compiled_arrangement_schedule();
        self.view = visible;
        let Ok(mut graph) = compiled else {
            return false;
        };
        let workload = graph.spatial_workload_frames();
        let current = self.spatial_ui.workload_frames;
        let frames = self.driver.as_ref().map_or(self.buffer_frames, |driver| {
            let actual = driver.telemetry().health.last_buffer_frames.load(Ordering::Relaxed);
            if actual == 0 { self.buffer_frames } else { actual.min(self.buffer_frames) }
        });
        if workload.saturating_add(current) > live_spatial_fade_budget(self.sample_rate, frames)
            || ((workload > 0 || current > 0) && self.live_swap_pending)
        {
            self.spatial_ui.deferred_graph = true;
            self.planned_live_adoptions.clear();
            self.status = "spatial changes will apply after playback stops".into();
            return true;
        }
        let spatial = SpatialGraphUi::take(&mut graph);
        if !session {
            graph.set_sequencer(self.arrangement_sequencer(&schedule));
            graph.set_live_arrangement_loop(self.playback_loop_frames());
        }
        let revision = self.arrangement_seek_revision.wrapping_add(1);
        let Some(driver) = self.driver.as_mut() else {
            return false;
        };
        if driver.replace_graph_live(graph, revision).is_err() {
            return false;
        }
        self.spatial_ui.activate(spatial, true);
        self.arrangement_seek_revision = revision;
        self.pending_arrangement_seek = None;
        self.schedule = schedule;
        self.live_swap_pending = true;
        // The swap was accepted: its adoption promises are now verifiable.
        self.pending_live_adoptions = std::mem::take(&mut self.planned_live_adoptions);
        true
    }
}

#[cfg(test)]
mod live_edit_tests {
    use super::*;

    /// Plays the demo project headlessly by driving the engine by hand.
    fn playing_studio() -> Option<Studio> {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.start_playback();
        // No audio device in CI: nothing to test live swaps against. Set
        // RUSTIE_REQUIRE_AUDIO=1 (for example with a PulseAudio null sink)
        // to make a missing device a failure instead of a skip.
        if studio.driver.is_none() {
            assert!(std::env::var_os("RUSTIE_REQUIRE_AUDIO").is_none(), "{:?}", studio.error);
            return None;
        }
        Some(studio)
    }

    #[test]
    fn edits_while_playing_swap_live_and_never_stop_the_transport() {
        let Some(mut studio) = playing_studio() else { return };
        let frame_before = studio.driver.as_ref().unwrap().telemetry().project_frame.load(Ordering::Relaxed);
        studio.add_midi_track();
        assert!(studio.playing, "adding a track keeps playing");
        assert!(studio.live_swap_pending);
        let track = studio.project.tracks[0].id;
        studio.selected_track = Some(track);
        studio.add_builtin_effect(BuiltinEffectKind::Eq3);
        assert!(studio.playing, "adding an effect keeps playing");
        let frame_after = studio.driver.as_ref().unwrap().telemetry().project_frame.load(Ordering::Relaxed);
        assert!(frame_after >= frame_before, "the engine clock never goes back");
    }

    #[test]
    fn without_playback_edits_take_the_normal_path() {
        let mut studio = Studio::with_sample_rate(48_000);
        assert!(!studio.live_rebuild(), "nothing is playing");
        studio.playing = true;
        assert!(!studio.live_rebuild(), "no stream: fall back to a restart");
        studio.playing = false;
        assert!(!studio.live_swap_pending);
    }

    #[test]
    fn automation_edits_while_playing_replace_only_the_sequencer() {
        let Some(mut studio) = playing_studio() else { return };
        assert!(studio.playback_view == View::Arrangement);
        assert_eq!(studio.sequencer_revision, 1, "playback attached a sequencer");
        let telemetry = std::sync::Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        std::thread::sleep(Duration::from_millis(50));
        let swaps = telemetry.graph_swaps.load(Ordering::Relaxed);
        let track = studio
            .project
            .tracks
            .iter()
            .find(|t| matches!(t.kind, TrackKind::Midi | TrackKind::Audio) && studio.project.track_audible(t))
            .expect("demo project has an audible track")
            .id;
        studio.add_automation_lane(track, AutomationTarget::Volume);
        assert_eq!(studio.sequencer_revision, 2, "the new schedule went to the engine");
        assert!(!studio.live_swap_pending, "no graph rebuild");
        assert!(studio.playing);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(telemetry.graph_swaps.load(Ordering::Relaxed), swaps, "the graph stayed");
        // Re-applying the same schedule sends nothing.
        studio.refresh_arrangement_schedule();
        assert_eq!(studio.sequencer_revision, 2);
    }

    #[test]
    fn the_playhead_folds_the_engine_timeline_into_the_loop() {
        let fold = Studio::fold_timeline;
        assert_eq!(fold(500, 0, None), 500);
        assert_eq!(fold(150, 0, Some((100, 200))), 150);
        assert_eq!(fold(200, 0, Some((100, 200))), 100);
        assert_eq!(fold(450, 0, Some((100, 200))), 150);
        assert_eq!(fold(450, 250, Some((100, 200))), 450, "started past the loop");
    }
}
