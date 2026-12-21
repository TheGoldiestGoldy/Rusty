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

struct LiveReplacement {
    graph: daw_engine::AudioGraph,
    schedule: ArrangementSchedule,
    loop_frames: Option<(u64, u64)>,
}

/// A background live-media preparation for publication while playback runs.
/// The UI validates the project/media/transport generation before applying the
/// prepared demotions and streamed voices.
struct PublicationRebuildJob {
    receiver: std::sync::mpsc::Receiver<Result<PreparedLiveMediaWork, String>>,
    expected_project: Project,
    expected_media: Vec<(PathBuf, AssetId)>,
    expected_transport: Option<(u32, usize)>,
    expected_sample_rate: u32,
    expected_budget_mb: usize,
    expected_streaming: bool,
    expected_playback_view: View,
    warning: Option<String>,
    preserve_error: Option<String>,
    preserve_status: Option<String>,
}

impl Studio {
    fn arrangement_convolution_workload_bound(&self) -> u64 {
        let bound = |effects: &[BuiltinEffect]| {
            EffectRack::convolution_workload_bound(effects, self.sample_rate)
        };
        let tracks: u64 = self.project.tracks.iter().map(|track| {
            let racks = match track.kind {
                TrackKind::Group | TrackKind::Return => 1,
                TrackKind::Audio | TrackKind::Midi if track.frozen.is_some() => 0,
                // Native, noninterleaved audio racks run independently on
                // the input monitor and the Arrangement clip lane.
                TrackKind::Audio if !track.has_interleaved_effects()
                    && !rack_uses_expanded_graph(track) => 2,
                TrackKind::Audio | TrackKind::Midi => 1,
                TrackKind::Master => 0,
            };
            let mut frames = bound(&track.effects);
            for rack in &track.racks {
                rack.visit_audio_effects(&mut |effect| frames += bound(std::slice::from_ref(effect)));
            }
            frames * racks
        }).sum();
        tracks + bound(&self.project.master.effects)
    }

    fn defer_spatial_live_edit(&mut self, frames: u32) -> bool {
        if self.spatial_ui.deferred_graph {
            return true;
        }
        let next = self.arrangement_convolution_workload_bound();
        let overlap = next.saturating_add(self.spatial_ui.workload_frames);
        let defer = (overlap > 0 && self.live_swap_pending)
            || next > daw_engine::spatial::live_spatial_render_budget(self.sample_rate, frames)
            || overlap > live_spatial_fade_budget(self.sample_rate, frames);
        if defer {
            self.spatial_ui.deferred_graph = true;
            self.status = "spatial changes will apply after playback stops".into();
        }
        defer
    }

    /// Compile the graph, Arrangement schedule and loop bracket for a live
    /// replacement against the followed playback tempo map when one is
    /// active. Saved project and export compilation stay on the project map.
    fn compile_live_replacement(&mut self) -> Result<LiveReplacement, String> {
        let visible = self.view;
        self.view = self.playback_view;
        let (compiled, schedule, loop_frames) = self.with_playback_tempo_map(|studio| {
            let compiled = studio.compiled_graph_with_plugins(PluginGraphMode::Realtime, true);
            let schedule = studio.compiled_arrangement_schedule();
            let loop_frames = studio.playback_loop_frames();
            (compiled, schedule, loop_frames)
        });
        self.view = visible;
        compiled.map(|graph| LiveReplacement {
            graph,
            schedule,
            loop_frames,
        })
    }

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
        {
            return false;
        }
        self.observe_clock_adoption();
        if self.external_clock.pending.is_some() {
            self.fx_rebuild_pending = true;
            return true;
        }
        let Some(driver) = self.driver.as_ref() else { return false };
        let frames = driver.spatial_buffer_frames();
        // Compiling can transfer live plug-in workers and publish new mixer
        // routes. Decide whether to defer before preparing a replacement.
        if self.defer_spatial_live_edit(frames) {
            return true;
        }
        let Ok(LiveReplacement {
            mut graph,
            schedule,
            loop_frames,
        }) = self.compile_live_replacement()
        else {
            return false;
        };
        let spatial = SpatialGraphUi::take(&mut graph);
        graph.set_sequencer(self.arrangement_sequencer(&schedule));
        graph.set_live_arrangement_loop(loop_frames);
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

    fn live_media_signature(&self) -> Vec<(PathBuf, AssetId)> {
        let mut signature: Vec<_> = self
            .media
            .iter()
            .map(|(path, media)| (path.clone(), media.asset.id()))
            .collect();
        signature.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        signature
    }

    fn live_media_transport_identity(&self) -> Option<(u32, usize)> {
        self.media_transport
            .as_ref()
            .map(|(rate, transport)| (*rate, Arc::as_ptr(transport) as usize))
    }

    /// Publication must not demote media or prepare streamed windows on the
    /// UI thread. Snapshot the cheap placement inputs now and let a worker do
    /// the blocking preparation; `poll_publication_live_rebuild` applies it
    /// only if the generation still matches.
    fn merge_publication_warning(&mut self, warning: Option<String>) {
        if let Some(warning) = warning {
            self.error = Some(match self.error.take() {
                Some(existing) if existing.contains(&warning) => existing,
                Some(existing) => format!("{existing} {warning}"),
                None => warning,
            });
        }
    }

    fn schedule_publication_live_rebuild(&mut self, warning: Option<String>) {
        if !self.playing
            || self.current_audio_driver().is_none()
            || self.recorder.is_some()
            || self.midi_take.is_some()
        {
            return;
        }
        if let Some(job) = self.publication_rebuild_job.as_mut() {
            self.publication_rebuild_needed = true;
            if let Some(warning) = warning {
                job.warning = Some(match job.warning.take() {
                    Some(existing) if existing.contains(&warning) => existing,
                    Some(existing) => format!("{existing} {warning}"),
                    None => warning,
                });
            }
            return;
        }
        let session = self.playback_view == View::Session;
        let snapshot = match self.live_media_snapshot(session) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.error = Some(format!("could not prepare the playback graph: {error}"));
                return;
            }
        };
        let expected_project = self.project.clone();
        let expected_media = self.live_media_signature();
        let expected_transport = self.live_media_transport_identity();
        let expected_sample_rate = self.sample_rate;
        let expected_budget_mb = self.settings.media_budget_mb;
        let expected_streaming = self.media_loader.streaming_enabled();
        let expected_playback_view = self.playback_view;
        let (sender, receiver) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("rusty-publication-rebuild".into())
            .spawn(move || {
                let _ = sender.send(Self::prepare_live_media_work(snapshot));
            });
        if let Err(error) = spawned {
            self.error = Some(format!("could not start playback media preparation: {error}"));
            return;
        }
        self.publication_rebuild_job = Some(PublicationRebuildJob {
            receiver,
            expected_project,
            expected_media,
            expected_transport,
            expected_sample_rate,
            expected_budget_mb,
            expected_streaming,
            expected_playback_view,
            warning,
            preserve_error: None,
            preserve_status: None,
        });
        self.publication_rebuild_needed = false;
    }

    fn poll_publication_live_rebuild(&mut self) {
        if self.publication_rebuild_job.is_none() {
            if self.publication_rebuild_needed {
                self.publication_rebuild_needed = false;
                self.schedule_publication_live_rebuild(None);
            }
            return;
        }
        let result = match self
            .publication_rebuild_job
            .as_ref()
            .expect("job exists")
            .receiver
            .try_recv()
        {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let job = self.publication_rebuild_job.take().expect("job exists");
                self.merge_publication_warning(job.warning);
                self.schedule_publication_live_rebuild(None);
                return;
            }
        };
        let job = self.publication_rebuild_job.take().expect("job exists");
        let valid = self.playing
            && self.current_audio_driver().is_some()
            && self.recorder.is_none()
            && self.midi_take.is_none()
            && self.project == job.expected_project
            && self.live_media_signature() == job.expected_media
            && self.live_media_transport_identity() == job.expected_transport
            && self.sample_rate == job.expected_sample_rate
            && self.settings.media_budget_mb == job.expected_budget_mb
            && self.media_loader.streaming_enabled() == job.expected_streaming
            && self.playback_view == job.expected_playback_view;
        if !valid {
            self.merge_publication_warning(job.warning);
            self.schedule_publication_live_rebuild(None);
            return;
        }
        let work = match result {
            Ok(work) => work,
            Err(error) => {
                self.error = Some(format!("could not prepare the playback graph: {error}"));
                self.merge_publication_warning(job.warning);
                return;
            }
        };
        let warning = job.warning;
        let preserve_error = job.preserve_error;
        let preserve_status = job.preserve_status;
        let prepared = self.apply_prepared_live_media(work);
        self.prepared_live_media_override = Some(prepared);
        self.apply_publication_live_rebuild();
        // A fallback full restart clears self.error via apply_error and may
        // overwrite the queued-cancel status. Restore the publication outcome
        // presentation after the deferred graph refresh as well.
        if let Some(error) = preserve_error {
            if self.error.as_deref() != Some(error.as_str()) {
                self.error = Some(match self.error.take() {
                    Some(existing) if existing.contains(&error) => existing,
                    Some(existing) => format!("{existing} {error}"),
                    None => error,
                });
            }
        } else {
            self.merge_publication_warning(warning);
        }
        if let Some(status) = preserve_status {
            self.status = status;
        }
        if self.publication_rebuild_needed {
            self.publication_rebuild_needed = false;
            self.schedule_publication_live_rebuild(None);
        }
    }

    fn apply_publication_live_rebuild(&mut self) {
        if self.playing && self.current_audio_driver().is_some() && !self.live_rebuild() {
            // Session playback or a failed live swap uses the normal full
            // restart, but consumes the already prepared media above so
            // the UI thread never reopens/demotes or reads windows.
            self.restart_stream();
        }
        self.prepared_live_media_override = None;
    }
}

#[cfg(test)]
mod live_edit_tests {
    use super::*;

    #[test]
    fn spatial_preflight_bounds_the_compiled_racks_and_defers_an_inflight_swap() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("space", Tempo::default());
        let mut audio = Track::new(1, "audio", TrackKind::Audio);
        let effect = BuiltinEffect::new(BuiltinEffectKind::Convolution);
        audio.effects.push(effect.clone());
        studio.project.master.effects.push(effect);
        studio.project.tracks.push(audio);
        let graph = studio.compiled_graph().unwrap();
        assert_eq!(studio.arrangement_convolution_workload_bound(), 3 * 69_600);
        assert_eq!(studio.arrangement_convolution_workload_bound(), graph.spatial_workload_frames());
        assert!(!studio.defer_spatial_live_edit(32));
        studio.live_swap_pending = true;
        let compile_count = studio.graph_compiles;
        assert!(studio.defer_spatial_live_edit(32));
        assert_eq!(studio.graph_compiles, compile_count);
    }

    #[test]
    fn pending_swap_defers_spatial_edit_without_replacing_live_graph() {
        let Some(mut studio) = playing_studio() else { return };
        studio.add_midi_track();
        assert!(studio.live_swap_pending);
        let compile_count = studio.graph_compiles;
        let live_routes = studio.live_routes.clone();
        let mut hall = BuiltinEffect::new(BuiltinEffectKind::Convolution);
        hall.spatial.response = ImpulseResponse::Factory(daw_core::spatial_fx::FactoryIr::Hall);
        hall.spatial.size = 2.0;
        studio.project.master.effects = vec![hall];
        studio.restart_for_edit();
        assert!(studio.spatial_ui.deferred_graph);
        assert!(studio.playing);
        assert_eq!(studio.graph_compiles, compile_count);
        assert_eq!(studio.live_routes, live_routes);
        studio.stop_playback();
        studio.start_playback();
        assert!(studio.playing, "{:?}", studio.error);
        assert!(!studio.spatial_ui.deferred_graph);
        assert_eq!(studio.spatial_ui.workload_frames, 192_000);
    }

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
