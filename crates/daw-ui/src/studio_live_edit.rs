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

#[cfg(test)]
thread_local! {
    static TEST_REJECT_LIVE_SWAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_PUBLICATION_CLOCK_RACE: std::cell::RefCell<Option<(u32, daw_core::TempoMap)>> =
        const { std::cell::RefCell::new(None) };
    static TEST_FAIL_PUBLICATION_SPAWNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn fail_next_publication_spawns(count: u32) -> u32 {
    TEST_FAIL_PUBLICATION_SPAWNS.with(|remaining| remaining.replace(count))
}

#[cfg(test)]
fn take_publication_spawn_failure() -> Option<std::io::Error> {
    TEST_FAIL_PUBLICATION_SPAWNS.with(|remaining| {
        let count = remaining.get();
        if count > 0 {
            remaining.set(count - 1);
            Some(std::io::Error::other(
                "simulated publication worker spawn failure",
            ))
        } else {
            None
        }
    })
}

#[cfg(not(test))]
fn take_publication_spawn_failure() -> Option<std::io::Error> {
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicationRebuildPurpose {
    LiveRefresh,
    QueuedMedia,
    FullRestart,
    MonitorRefresh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicationApplyOutcome {
    Done,
    FullRestartDeferred,
    ClockDeferred,
}

/// A background live-media preparation for publication while playback runs.
/// The UI validates the project/media/transport/tempo generation before
/// applying the prepared demotions, streamed voices and warped voices.
struct PublicationRebuildJob {
    receiver: std::sync::mpsc::Receiver<Result<PreparedLiveMediaWork, String>>,
    expected_project: Project,
    expected_media: Vec<(PathBuf, AssetId)>,
    expected_transport: Option<(u32, usize)>,
    expected_sample_rate: u32,
    expected_budget_mb: usize,
    expected_streaming: bool,
    expected_playback_view: View,
    expected_view: View,
    expected_playhead: u64,
    expected_destination: Option<(u64, u64)>,
    expected_restart_origin: Option<u64>,
    expected_playback_instance: Option<u64>,
    expected_transport_revision: Option<u64>,
    expected_external_clock_revision: Option<u64>,
    expected_tempo_map: daw_core::TempoMap,
    tempo_map_is_playback: bool,
    expected_tempo_revision: Option<u64>,
    expected_queued_origin: Option<u64>,
    purpose: PublicationRebuildPurpose,
    warning: Option<String>,
    preserve_error: Option<String>,
    preserve_status: Option<String>,
}

fn retire_publication_job(job: PublicationRebuildJob) {
    // Transfer the receiver and any already-buffered result as one owner to
    // the retirement executor. Never drop or drain it on the UI thread.
    retire_off_ui(move || drop(job));
}

fn discard_prepared_result(result: Result<PreparedLiveMediaWork, String>) {
    if let Ok(work) = result {
        retire_prepared_live_media_work(work);
    }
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
        self.observe_clock_adoption();
        self.live_rebuild_after_clock_observed()
    }

    /// Compile/swap a live replacement after the caller has just observed
    /// clock adoption. The publication path uses this after revalidating its
    /// prepared media against the current map/revision.
    fn live_rebuild_after_clock_observed(&mut self) -> bool {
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
        #[cfg(test)]
        if TEST_REJECT_LIVE_SWAP.with(|reject| reject.get()) {
            // Simulate replace_graph_live rejecting the compiled replacement
            // after graph compilation consumed the prepared media voices.
            return false;
        }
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

    /// Publication must not demote media or prepare streamed/warped windows on
    /// the UI thread. Snapshot the cheap placement inputs now and let a worker
    /// do the blocking preparation; polling applies it only if the generation
    /// still matches.
    fn merge_publication_warning(&mut self, warning: Option<String>) {
        if let Some(warning) = warning {
            self.error = Some(match self.error.take() {
                Some(existing) if existing.contains(&warning) => existing,
                Some(existing) => format!("{existing} {warning}"),
                None => warning,
            });
        }
    }

    fn clear_publication_failure(&mut self) {
        if let Some(failure) = self.publication_failure.take()
            && self.error.as_deref() == Some(failure.message.as_str())
        {
            self.error = None;
        }
    }

    fn publication_failure_relevant_change(&self, failure: &PublicationFailure) -> bool {
        self.settings.media_budget_mb != failure.expected_budget_mb
            || self.media_loader.streaming_enabled() != failure.expected_streaming
            || self.sample_rate != failure.expected_sample_rate
    }

    fn note_publication_failure(
        &mut self,
        purpose: PublicationRebuildPurpose,
        message: String,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) {
        let pending_refresh = self.publication_refresh_pending.clone();
        let queued_canceled = matches!(purpose, PublicationRebuildPurpose::QueuedMedia)
            && self.pending_queued_resume.take().is_some();
        if queued_canceled {
            self.recording_context_generation =
                self.recording_context_generation.wrapping_add(1);
            self.error = Some(format!("{message} queued recording canceled."));
            self.status = "queued recording canceled".into();
        } else {
            self.error = Some(message);
        }
        let terminal = self.playing && self.driver.is_none();
        self.restore_publication_presentation(preserve_error, warning, preserve_status);
        if queued_canceled {
            self.status = "queued recording canceled".into();
        }
        if terminal {
            self.playing = false;
            self.drop_all_drivers();
            self.midi_reset_routing();
            self.schedule = ArrangementSchedule::default();
            self.session_active.clear();
            self.session_meters.clear();
            self.session_uncompiled_clips.clear();
            self.publication_rebuild_needed = false;
            self.deferred_publication_refresh = None;
            self.publication_refresh_pending = None;
            self.publication_failure = None;
            self.publication_opening_rate = None;
            self.publication_opening_aborted = None;
            self.playback_instance = self.playback_instance.wrapping_add(1);
            self.status = "playback stopped • audio output could not be reopened".into();
            return;
        }
        self.publication_rebuild_needed = false;
        match purpose {
            PublicationRebuildPurpose::MonitorRefresh => {
                self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
            }
            PublicationRebuildPurpose::FullRestart => {
                self.deferred_publication_refresh = Some(if self.playing {
                    DeferredPublicationRefresh::FullRestart
                } else {
                    DeferredPublicationRefresh::Monitor
                });
            }
            PublicationRebuildPurpose::LiveRefresh | PublicationRebuildPurpose::QueuedMedia => {}
        }
        if queued_canceled
            && matches!(purpose, PublicationRebuildPurpose::QueuedMedia)
            && let Some(pending) = pending_refresh
            && self.playing
            && self.driver.is_some()
        {
            let _ = self.spawn_publication_rebuild(
                false,
                self.playback_tempo_map().clone(),
                true,
                PublicationRebuildPurpose::LiveRefresh,
                pending.warning,
                pending.preserve_error,
                pending.preserve_status,
            );
            return;
        }
        let final_message = self
            .error
            .clone()
            .unwrap_or_else(|| "could not prepare the playback graph".into());
        self.publication_failure = Some(PublicationFailure {
            message: final_message,
            expected_budget_mb: self.settings.media_budget_mb,
            expected_streaming: self.media_loader.streaming_enabled(),
            expected_sample_rate: self.sample_rate,
        });
    }

    fn restore_publication_presentation(
        &mut self,
        preserve_error: Option<String>,
        warning: Option<String>,
        preserve_status: Option<String>,
    ) {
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
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_publication_rebuild(
        &mut self,
        session: bool,
        tempo_map: daw_core::TempoMap,
        tempo_map_is_playback: bool,
        purpose: PublicationRebuildPurpose,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> bool {
        if self.recorder.is_some() || self.midi_take.is_some() || self.session_performance.is_some() {
            return false;
        }
        self.clear_publication_failure();
        // Driver-opening publication purposes must prepare at the effective
        // clock the driver will actually open. switch_sample_rate only
        // exchanges maps; media preparation stays on the worker.
        if matches!(
            purpose,
            PublicationRebuildPurpose::FullRestart | PublicationRebuildPurpose::MonitorRefresh
        ) {
            let effective = self.effective_output_sample_rate();
            if effective != self.sample_rate {
                self.switch_sample_rate(effective);
            }
        }
        if matches!(purpose, PublicationRebuildPurpose::FullRestart) {
            self.observe_clock_adoption();
        }
        let expected_queued_origin = if matches!(purpose, PublicationRebuildPurpose::QueuedMedia) {
            self.pending_queued_resume
                .as_ref()
                .map(|intent| intent.plan.play_from)
        } else {
            None
        };
        let expected_destination = if matches!(purpose, PublicationRebuildPurpose::FullRestart) {
            self.explicit_restart_destination
                .filter(|(_, revision)| *revision == self.transport_context_revision)
        } else {
            None
        };
        let expected_restart_origin = match purpose {
            PublicationRebuildPurpose::FullRestart => Some(
                expected_destination
                    .map(|(frame, _)| frame)
                    .unwrap_or_else(|| self.recording_cursor_on_saved_map(self.playhead_frame)),
            ),
            PublicationRebuildPurpose::LiveRefresh if !tempo_map_is_playback => {
                Some(self.recording_cursor_on_saved_map(self.playhead_frame))
            }
            _ => None,
        };
        // Ordinary full-restart fallback freezes the audible handover at the
        // origin the worker prepares. Playback cannot advance during the
        // delay, so the restart never replays already-rendered audio.
        if matches!(purpose, PublicationRebuildPurpose::FullRestart)
            && self.playing
            && self.driver.is_some()
        {
            let origin = expected_restart_origin
                .unwrap_or_else(|| self.recording_cursor_on_saved_map(self.playhead_frame));
            self.playhead_frame = origin;
            let visible = self.view;
            self.view = self.playback_view;
            self.park_driver();
            self.view = visible;
        }
        let snapshot_playhead = expected_queued_origin
            .or(expected_restart_origin)
            .or_else(|| expected_destination.map(|(frame, _)| frame))
            .unwrap_or(self.playhead_frame);
        let snapshot = match self.live_media_snapshot(session, &tempo_map, snapshot_playhead) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.note_publication_failure(
                    purpose,
                    format!("could not prepare the playback graph: {error}"),
                    warning,
                    preserve_error,
                    preserve_status,
                );
                return false;
            }
        };
        let expected_project = self.project.clone();
        let expected_tempo_revision = tempo_map_is_playback
            .then_some(self.external_clock.revision);
        let expected_media = self.live_media_signature();
        let expected_transport = self.live_media_transport_identity();
        let expected_sample_rate = self.sample_rate;
        let expected_budget_mb = self.settings.media_budget_mb;
        let expected_streaming = self.media_loader.streaming_enabled();
        let expected_playback_view = self.playback_view;
        let expected_view = self.view;
        let expected_playhead = snapshot_playhead;
        let expected_playback_instance = (!matches!(purpose, PublicationRebuildPurpose::QueuedMedia))
            .then_some(self.playback_instance);
        let expected_transport_revision = expected_restart_origin
            .map(|_| self.transport_context_revision);
        let expected_external_clock_revision = (expected_restart_origin.is_some()
            && expected_destination.is_none())
        .then_some(self.external_clock.revision);
        let (sender, receiver) = std::sync::mpsc::channel();
        let spawned = if let Some(error) = take_publication_spawn_failure() {
            Err(error)
        } else {
            std::thread::Builder::new()
                .name("rusty-publication-rebuild".into())
                .spawn(move || {
                    let _ = sender.send(Self::prepare_live_media_work(snapshot));
                })
        };
        if let Err(error) = spawned {
            self.note_publication_failure(
                purpose,
                format!("could not prepare the playback graph: could not start playback media preparation: {error}"),
                warning,
                preserve_error,
                preserve_status,
            );
            return false;
        }
        if let Some(previous) = self.publication_rebuild_job.take() {
            retire_publication_job(previous);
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
            expected_view,
            expected_playhead,
            expected_destination,
            expected_restart_origin,
            expected_playback_instance,
            expected_transport_revision,
            expected_external_clock_revision,
            expected_tempo_map: tempo_map,
            tempo_map_is_playback,
            expected_tempo_revision,
            expected_queued_origin,
            purpose,
            warning,
            preserve_error,
            preserve_status,
        });
        self.publication_rebuild_needed = false;
        true
    }

    fn schedule_publication_live_rebuild(&mut self, warning: Option<String>) {
        if self.publication_failure.is_some()
            || !self.playing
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
        if self.external_clock.pending.is_some() {
            self.publication_rebuild_needed = true;
            if warning.is_some() {
                self.merge_publication_warning(warning);
            }
            return;
        }
        let session = self.playback_view == View::Session;
        let (tempo_map, tempo_map_is_playback) = if session {
            (self.project.tempo_map.clone(), false)
        } else {
            (self.playback_tempo_map().clone(), true)
        };
        let _ = self.spawn_publication_rebuild(
            session,
            tempo_map,
            tempo_map_is_playback,
            PublicationRebuildPurpose::LiveRefresh,
            warning,
            None,
            None,
        );
    }

    fn schedule_publication_monitor_refresh_preserving(
        &mut self,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> bool {
        if self.publication_failure.is_some()
            || self.playing
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
            || self.pending_queued_resume.is_some()
        {
            return false;
        }
        if self.external_clock.pending.is_some() {
            self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
            return false;
        }
        let session = self.view == View::Session;
        let tempo_map = self.playback_tempo_map().clone();
        self.spawn_publication_rebuild(
            session,
            tempo_map,
            true,
            PublicationRebuildPurpose::MonitorRefresh,
            None,
            preserve_error,
            preserve_status,
        )
    }

    fn schedule_deferred_publication_refresh(&mut self) {
        if self.publication_failure.is_some()
            || self.publication_rebuild_job.is_some()
            || self.external_clock.pending.is_some()
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
            || self.pending_queued_resume.is_some()
        {
            return;
        }
        let Some(kind) = self.deferred_publication_refresh else {
            return;
        };
        match kind {
            DeferredPublicationRefresh::Monitor => {
                if self.playing {
                    return;
                }
                if !self.midi_monitor_connections_present()
                    && !self.any_audio_armed()
                    && self.plugin_editors.is_empty()
                {
                    self.deferred_publication_refresh = None;
                    return;
                }
                if self.schedule_publication_monitor_refresh_preserving(
                    self.error.clone(),
                    Some(self.status.clone()),
                ) {
                    self.deferred_publication_refresh = None;
                }
            }
            DeferredPublicationRefresh::FullRestart => {
                if self.playing {
                    let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                    if self.schedule_publication_full_restart(
                        pending.warning,
                        pending.preserve_error,
                        pending.preserve_status,
                    ) {
                        self.deferred_publication_refresh = None;
                    }
                } else {
                    self.deferred_publication_refresh =
                        Some(DeferredPublicationRefresh::Monitor);
                    self.schedule_deferred_publication_refresh();
                }
            }
        }
    }

    fn schedule_pending_publication_refresh(&mut self) {
        if self.publication_failure.is_some()
            || self.publication_rebuild_job.is_some()
            || self.external_clock.pending.is_some()
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
            || self.pending_queued_resume.is_some()
            || !self.playing
        {
            return;
        }
        if matches!(
            self.deferred_publication_refresh,
            Some(DeferredPublicationRefresh::FullRestart)
        ) {
            let pending = self.publication_refresh_pending.clone().unwrap_or_default();
            if self.schedule_publication_full_restart(
                pending.warning,
                pending.preserve_error,
                pending.preserve_status,
            ) {
                self.deferred_publication_refresh = None;
            }
            return;
        }
        let Some(pending) = self.publication_refresh_pending.clone() else {
            return;
        };
        if self.current_audio_driver().is_some() {
            let _ = self.spawn_publication_rebuild(
                false,
                self.playback_tempo_map().clone(),
                true,
                PublicationRebuildPurpose::LiveRefresh,
                pending.warning,
                pending.preserve_error,
                pending.preserve_status,
            );
        } else {
            self.deferred_publication_refresh = Some(DeferredPublicationRefresh::FullRestart);
            let _ = self.schedule_publication_full_restart(
                pending.warning,
                pending.preserve_error,
                pending.preserve_status,
            );
        }
    }

    fn reconcile_canceled_queued_publication(&mut self) {
        if self.pending_queued_resume.is_some()
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
        {
            return;
        }
        let stale = self
            .publication_rebuild_job
            .as_ref()
            .is_some_and(|job| matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia));
        if !stale {
            return;
        }
        let job = self
            .publication_rebuild_job
            .take()
            .expect("stale queued publication job exists");
        self.restore_publication_presentation(
            job.preserve_error.clone(),
            job.warning.clone(),
            job.preserve_status.clone(),
        );
        // Drop drains any buffered result off the UI thread. A still-running
        // worker will observe the closed receiver when it finishes.
        retire_publication_job(job);
        self.schedule_pending_publication_refresh();
        if self.publication_rebuild_job.is_none() {
            self.schedule_deferred_publication_refresh();
        }
    }

    fn queued_recording_plan_valid(&self) -> bool {
        self.pending_queued_resume.as_ref().is_none_or(|intent| {
            intent.plan_revision == self.recording_plan_revision
                && intent.plan
                    == self.recording_plan_for_saved_cursor(intent.resolved_cursor_frame)
        })
    }

    fn schedule_queued_media_preparation(&mut self) -> bool {
        if self.publication_failure.is_some()
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
        {
            return false;
        }
        if self.pending_queued_resume.is_some() && !self.queued_recording_plan_valid() {
            self.cancel_pending_queued_recording(Some(
                "queued recording canceled: the recording plan changed.",
            ));
            self.schedule_pending_publication_refresh();
            return false;
        }
        if let Some(job) = self.publication_rebuild_job.as_ref() {
            if matches!(
                job.purpose,
                PublicationRebuildPurpose::LiveRefresh | PublicationRebuildPurpose::QueuedMedia
            ) {
                return true;
            }
            self.publication_rebuild_needed = true;
            return false;
        }
        if self.external_clock.pending.is_some() {
            self.publication_rebuild_needed = true;
            return false;
        }
        let tempo_map = self.project.tempo_map.clone();
        let spawned = self.spawn_publication_rebuild(
            false,
            tempo_map,
            false,
            PublicationRebuildPurpose::QueuedMedia,
            None,
            None,
            None,
        );
        if !spawned && self.pending_queued_resume.take().is_some() {
            let message = self
                .error
                .take()
                .unwrap_or_else(|| "could not prepare playback media".into());
            self.error = Some(format!("{message} queued recording canceled."));
            self.status = "queued recording canceled".into();
            self.schedule_pending_publication_refresh();
        }
        spawned
    }

    fn schedule_publication_full_restart(
        &mut self,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> bool {
        if self.publication_failure.is_some()
            || !self.playing
            || self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
        {
            return false;
        }
        if let Some(job) = self.publication_rebuild_job.as_mut() {
            if !matches!(job.purpose, PublicationRebuildPurpose::FullRestart) {
                self.publication_rebuild_needed = true;
            }
            if warning.is_some() {
                job.warning = warning;
            }
            if preserve_error.is_some() {
                job.preserve_error = preserve_error;
            }
            if preserve_status.is_some() {
                job.preserve_status = preserve_status;
            }
            return true;
        }
        let tempo_map = self.project.tempo_map.clone();
        self.spawn_publication_rebuild(
            false,
            tempo_map,
            false,
            PublicationRebuildPurpose::FullRestart,
            warning,
            preserve_error,
            preserve_status,
        )
    }

    fn reschedule_publication_job(&mut self, purpose: PublicationRebuildPurpose) {
        match purpose {
            PublicationRebuildPurpose::LiveRefresh => {
                if self.pending_queued_resume.is_some()
                    && self.recorder.is_none()
                    && self.midi_take.is_none()
                    && self.session_performance.is_none()
                {
                    let _ = self.schedule_queued_media_preparation();
                } else if matches!(
                    self.deferred_publication_refresh,
                    Some(DeferredPublicationRefresh::FullRestart)
                ) {
                    let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                    let _ = self.schedule_publication_full_restart(
                        pending.warning,
                        pending.preserve_error,
                        pending.preserve_status,
                    );
                } else if self.playing {
                    let warning = self
                        .publication_refresh_pending
                        .as_ref()
                        .and_then(|pending| pending.warning.clone());
                    self.schedule_publication_live_rebuild(warning);
                }
            }
            PublicationRebuildPurpose::QueuedMedia => {
                if self.pending_queued_resume.is_some() {
                    let _ = self.schedule_queued_media_preparation();
                } else {
                    self.schedule_pending_publication_refresh();
                }
            }
            PublicationRebuildPurpose::FullRestart => {
                let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                let _ = self.schedule_publication_full_restart(
                    pending.warning,
                    pending.preserve_error,
                    pending.preserve_status,
                );
            }
            PublicationRebuildPurpose::MonitorRefresh => {
                if self.recorder.is_some()
                    || self.midi_take.is_some()
                    || self.session_performance.is_some()
                {
                    self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
                } else if !self.playing
                    && (self.midi_monitor_connections_present()
                        || self.any_audio_armed()
                        || !self.plugin_editors.is_empty())
                {
                    let _ = self.schedule_publication_monitor_refresh_preserving(
                        self.error.clone(),
                        Some(self.status.clone()),
                    );
                }
            }
        }
    }

    fn apply_full_restart_with_rate(&mut self, expected_rate: u32, origin: Option<u64>) -> bool {
        self.publication_opening_rate = Some(expected_rate);
        self.publication_opening_aborted = None;
        self.restart_stream_now_with_origin(origin);
        if let Some(aborted) = self.publication_opening_aborted.take() {
            self.publication_opening_rate = None;
            self.pre_resolved_restart_origin = None;
            if aborted != self.sample_rate {
                self.switch_sample_rate(aborted);
            }
            self.playing = true;
            self.publication_rebuild_needed = true;
            self.deferred_publication_refresh = Some(DeferredPublicationRefresh::FullRestart);
            self.prepared_live_media_override = None;
            return false;
        }
        self.publication_opening_rate = None;
        true
    }

    fn apply_monitor_refresh_with_rate(&mut self, expected_rate: u32) -> bool {
        self.publication_opening_rate = Some(expected_rate);
        self.publication_opening_aborted = None;
        self.park_driver();
        self.start_monitor_driver();
        if let Some(aborted) = self.publication_opening_aborted.take() {
            self.publication_opening_rate = None;
            if aborted != self.sample_rate {
                self.switch_sample_rate(aborted);
            }
            self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
            self.prepared_live_media_override = None;
            return false;
        }
        self.publication_opening_rate = None;
        true
    }

    fn poll_publication_live_rebuild(&mut self) {
        self.observe_clock_adoption();
        self.reconcile_canceled_queued_publication();
        if let Some(failure) = self.publication_failure.clone() {
            if self.publication_failure_relevant_change(&failure) {
                self.clear_publication_failure();
            } else {
                return;
            }
        }
        if self.publication_rebuild_job.is_none() {
            if self.publication_rebuild_needed {
                if self.external_clock.pending.is_some() {
                    // Wait until the external clock ticket settles; the worker
                    // must prepare against the map that will actually apply.
                } else if self.pending_queued_resume.is_some()
                    && self.recorder.is_none()
                    && self.midi_take.is_none()
                    && self.session_performance.is_none()
                {
                    self.publication_rebuild_needed = false;
                    let _ = self.schedule_queued_media_preparation();
                } else if self.playing {
                    self.publication_rebuild_needed = false;
                    if matches!(
                        self.deferred_publication_refresh,
                        Some(DeferredPublicationRefresh::FullRestart)
                    ) {
                        let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                        let _ = self.schedule_publication_full_restart(
                            pending.warning,
                            pending.preserve_error,
                            pending.preserve_status,
                        );
                    } else if let Some(pending) = self.publication_refresh_pending.clone() {
                        if self.current_audio_driver().is_some() {
                            let _ = self.spawn_publication_rebuild(
                                false,
                                self.playback_tempo_map().clone(),
                                true,
                                PublicationRebuildPurpose::LiveRefresh,
                                pending.warning,
                                pending.preserve_error,
                                pending.preserve_status,
                            );
                        } else {
                            self.deferred_publication_refresh =
                                Some(DeferredPublicationRefresh::FullRestart);
                            let _ = self.schedule_publication_full_restart(
                                pending.warning,
                                pending.preserve_error,
                                pending.preserve_status,
                            );
                        }
                    }
                } else {
                    self.publication_rebuild_needed = false;
                    self.schedule_deferred_publication_refresh();
                }
            }
            self.schedule_pending_publication_refresh();
            self.schedule_deferred_publication_refresh();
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
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                if self
                    .publication_rebuild_job
                    .as_ref()
                    .is_some_and(|job| matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia))
                    && self.pending_queued_resume.is_some()
                    && !self.queued_recording_plan_valid()
                {
                    self.cancel_pending_queued_recording(Some(
                        "queued recording canceled: the recording plan changed.",
                    ));
                }
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let job = self.publication_rebuild_job.take().expect("job exists");
                self.note_publication_failure(
                    job.purpose,
                    "could not prepare the playback graph: the preparation worker disconnected."
                        .into(),
                    job.warning,
                    job.preserve_error,
                    job.preserve_status,
                );
                return;
            }
        };
        let job = self.publication_rebuild_job.take().expect("job exists");
        if (job.tempo_map_is_playback
            && matches!(
                job.purpose,
                PublicationRebuildPurpose::LiveRefresh | PublicationRebuildPurpose::MonitorRefresh
            )
            || matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia))
            && self.external_clock.pending.is_some()
        {
            // An external-clock ticket is still outstanding. Do not consume
            // prepared voices or fall back to a synchronous rebuild; retain
            // the publication work and reprepare after the ticket settles.
            self.restore_publication_presentation(
                job.preserve_error,
                job.warning,
                job.preserve_status,
            );
            self.publication_rebuild_needed = true;
            discard_prepared_result(result);
            return;
        }
        if self.pending_queued_resume.is_some()
            && self.recorder.is_none()
            && self.midi_take.is_none()
            && self.session_performance.is_none()
            && !matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)
        {
            // A queued take restarts at its own cursor/plan origin on the
            // saved project map. Never reuse a live-refresh or fallback voice
            // primed for a different position/map; prepare a queued snapshot.
            let warning = job.warning;
            let preserve_error = job.preserve_error;
            let preserve_status = job.preserve_status;
            self.restore_publication_presentation(
                preserve_error.clone(),
                warning.clone(),
                preserve_status.clone(),
            );
            discard_prepared_result(result);
            let _ = self.schedule_queued_media_preparation();
            if let Some(next) = self.publication_rebuild_job.as_mut()
                && matches!(next.purpose, PublicationRebuildPurpose::QueuedMedia)
            {
                next.warning = warning;
                next.preserve_error = preserve_error;
                next.preserve_status = preserve_status;
            }
            return;
        }
        if matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)
            && self.pending_queued_resume.is_some()
            && !self.queued_recording_plan_valid()
        {
            self.cancel_pending_queued_recording(Some(
                "queued recording canceled: the recording plan changed.",
            ));
        }
        let active_take = self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some();
        let media_valid = !active_take
            && self.project == job.expected_project
            && self.live_media_signature() == job.expected_media
            && self.live_media_transport_identity() == job.expected_transport
            && self.sample_rate == job.expected_sample_rate
            && self.settings.media_budget_mb == job.expected_budget_mb
            && self.media_loader.streaming_enabled() == job.expected_streaming;
        let tempo_valid = if job.tempo_map_is_playback {
            self.playback_tempo_map() == &job.expected_tempo_map
                && job.expected_tempo_revision == Some(self.external_clock.revision)
        } else {
            self.project.tempo_map == job.expected_tempo_map
        };
        let queued_clock_valid = if matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia) {
            if let Some(intent) = self.pending_queued_resume.as_ref() {
                let (intent_rate, intent_generation) =
                    (intent.sample_rate, intent.audio_reconfig_generation);
                let effective_rate = self.effective_output_sample_rate();
                intent_rate == job.expected_sample_rate
                    && intent_rate == self.sample_rate
                    && intent_generation == self.audio_reconfig_generation
                    && effective_rate == intent_rate
            } else {
                true
            }
        } else {
            true
        };
        if matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)
            && self.pending_queued_resume.is_some()
            && !queued_clock_valid
        {
            self.cancel_pending_queued_recording(Some(
                "queued recording canceled: the audio clock or sample rate changed.",
            ));
        }
        let queued_origin_valid = match (job.purpose, job.expected_queued_origin) {
            (PublicationRebuildPurpose::QueuedMedia, Some(expected)) => self
                .pending_queued_resume
                .as_ref()
                .is_some_and(|intent| {
                    intent.plan.play_from == expected
                        && intent.plan
                            == self.recording_plan_for_saved_cursor(intent.resolved_cursor_frame)
                }),
            (PublicationRebuildPurpose::QueuedMedia, None) => false,
            _ => true,
        };
        let view_valid = match job.purpose {
            PublicationRebuildPurpose::MonitorRefresh => {
                self.view == job.expected_view && self.playhead_frame == job.expected_playhead
            }
            PublicationRebuildPurpose::LiveRefresh | PublicationRebuildPurpose::FullRestart => {
                self.playback_view == job.expected_playback_view
            }
            PublicationRebuildPurpose::QueuedMedia => true,
        };
        let destination_valid = match job.purpose {
            PublicationRebuildPurpose::FullRestart => {
                job.expected_destination
                    == self
                        .explicit_restart_destination
                        .filter(|(_, revision)| *revision == self.transport_context_revision)
            }
            _ => true,
        };
        let transport_valid = job
            .expected_transport_revision
            .is_none_or(|revision| self.transport_context_revision == revision);
        let external_clock_valid = job
            .expected_external_clock_revision
            .is_none_or(|revision| self.external_clock.revision == revision);
        let playback_instance_valid = job
            .expected_playback_instance
            .is_none_or(|instance| self.playback_instance == instance);
        let deferred_live_skip = matches!(job.purpose, PublicationRebuildPurpose::LiveRefresh)
            && matches!(
                self.deferred_publication_refresh,
                Some(DeferredPublicationRefresh::FullRestart)
            );
        let pre_valid = media_valid
            && tempo_valid
            && queued_clock_valid
            && queued_origin_valid
            && view_valid
            && destination_valid
            && transport_valid
            && external_clock_valid
            && playback_instance_valid
            && !deferred_live_skip
            && self.session_performance.is_none()
            && match job.purpose {
                PublicationRebuildPurpose::LiveRefresh => {
                    self.playing && self.current_audio_driver().is_some()
                }
                PublicationRebuildPurpose::QueuedMedia => self.pending_queued_resume.is_some(),
                PublicationRebuildPurpose::FullRestart => self.playing,
                PublicationRebuildPurpose::MonitorRefresh => !self.playing,
            };
        let mut effective_clock_changed = false;
        if pre_valid
            && !active_take
            && matches!(
                job.purpose,
                PublicationRebuildPurpose::FullRestart | PublicationRebuildPurpose::MonitorRefresh
            )
        {
            let effective = self.effective_output_sample_rate();
            if effective != job.expected_sample_rate {
                effective_clock_changed = true;
                if effective != self.sample_rate {
                    self.switch_sample_rate(effective);
                }
            }
        }
        let valid = pre_valid && !effective_clock_changed;
        if !valid {
            let transport_replaced = !playback_instance_valid;
            self.restore_publication_presentation(
                job.preserve_error,
                job.warning,
                job.preserve_status,
            );
            discard_prepared_result(result);
            if transport_replaced {
                self.publication_rebuild_needed = false;
                if self.publication_refresh_pending.is_none()
                    && !matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)
                    && matches!(
                        self.deferred_publication_refresh,
                        Some(DeferredPublicationRefresh::FullRestart)
                    )
                {
                    self.deferred_publication_refresh = None;
                }
            } else {
                self.reschedule_publication_job(job.purpose);
            }
            self.schedule_deferred_publication_refresh();
            return;
        }
        let work = match result {
            Ok(work) => work,
            Err(error) => {
                self.note_publication_failure(
                    job.purpose,
                    format!("could not prepare the playback graph: {error}"),
                    job.warning,
                    job.preserve_error,
                    job.preserve_status,
                );
                return;
            }
        };
        let warning = job.warning;
        let preserve_error = job.preserve_error;
        let preserve_status = job.preserve_status;
        let purpose = job.purpose;
        let restart_origin = job.expected_restart_origin;
        let expected_apply_map = job.expected_tempo_map.clone();
        let expected_apply_revision = job.expected_tempo_revision;
        #[cfg(test)]
        if let Some((ticket, map)) =
            TEST_PUBLICATION_CLOCK_RACE.with(|slot| slot.borrow_mut().take())
        {
            self.external_clock.pending = Some(PendingExternalClock {
                ticket,
                map,
                schedule: None,
                frame: u64::MAX,
            });
            if let Some(driver) = self.driver.as_ref() {
                driver
                    .telemetry()
                    .external_clock_applied
                    .store(ticket, Ordering::Release);
            }
        }
        let prepared = self.apply_prepared_live_media(work);
        self.prepared_live_media_override = Some(prepared);
        let mut deferred_full_restart = false;
        if let Some(intent) = self.pending_queued_resume.take() {
            let queued_started = self.resume_queued_recording(intent);
            if !queued_started {
                let queued_error = self.error.clone();
                let queued_status = self.status.clone();
                if self.prepared_live_media_override.is_some() {
                    match purpose {
                        PublicationRebuildPurpose::FullRestart => {
                            if self.playing
                                && !self.apply_full_restart_with_rate(
                                    job.expected_sample_rate,
                                    restart_origin,
                                )
                            {
                                deferred_full_restart = true;
                            }
                        }
                        PublicationRebuildPurpose::LiveRefresh => {
                            if self.playing && self.current_audio_driver().is_some() {
                                match self.apply_publication_live_rebuild(
                                    Some(&expected_apply_map),
                                    expected_apply_revision,
                                ) {
                                    PublicationApplyOutcome::FullRestartDeferred => {
                                        deferred_full_restart = true;
                                    }
                                    PublicationApplyOutcome::ClockDeferred => {}
                                    PublicationApplyOutcome::Done => {}
                                }
                            }
                        }
                        PublicationRebuildPurpose::QueuedMedia => {
                            if self.playing && self.current_audio_driver().is_some() {
                                // Queued media was primed for the queued plan
                                // origin, not the live transport position.
                                // Never live-swap it into the running graph.
                                self.prepared_live_media_override = None;
                                deferred_full_restart = true;
                            }
                        }
                        PublicationRebuildPurpose::MonitorRefresh => {}
                    }
                }
                if let Some(error) = queued_error {
                    self.error = Some(error);
                }
                if queued_status.contains("queued recording canceled") {
                    self.status = queued_status;
                }
                if !deferred_full_restart {
                    self.prepared_live_media_override = None;
                }
            }
        } else {
            match purpose {
                PublicationRebuildPurpose::FullRestart => {
                    if self.playing
                        && !self.apply_full_restart_with_rate(
                            job.expected_sample_rate,
                            restart_origin,
                        )
                    {
                        deferred_full_restart = true;
                    }
                    if matches!(
                        self.deferred_publication_refresh,
                        Some(DeferredPublicationRefresh::FullRestart)
                    ) && !deferred_full_restart
                    {
                        self.deferred_publication_refresh = None;
                    }
                    if !self.playing {
                        self.publication_refresh_pending = None;
                    }
                    self.prepared_live_media_override = None;
                }
                PublicationRebuildPurpose::QueuedMedia => {
                    self.prepared_live_media_override = None;
                }
                PublicationRebuildPurpose::LiveRefresh => {
                    match self.apply_publication_live_rebuild(
                        Some(&expected_apply_map),
                        expected_apply_revision,
                    ) {
                        PublicationApplyOutcome::FullRestartDeferred => {
                            deferred_full_restart = true;
                        }
                        PublicationApplyOutcome::ClockDeferred => {}
                        PublicationApplyOutcome::Done => {}
                    }
                }
                PublicationRebuildPurpose::MonitorRefresh => {
                    if !self.playing
                        && self.session_performance.is_none()
                        && self.recorder.is_none()
                        && self.midi_take.is_none()
                        && self.view == job.expected_view
                        && self.playhead_frame == job.expected_playhead
                    {
                        let _ = self.apply_monitor_refresh_with_rate(job.expected_sample_rate);
                    }
                    self.prepared_live_media_override = None;
                }
            }
        }
        if deferred_full_restart {
            let _ = self.schedule_publication_full_restart(
                warning.clone(),
                preserve_error.clone(),
                preserve_status.clone(),
            );
        }
        self.restore_publication_presentation(preserve_error, warning, preserve_status);
        if self.publication_rebuild_needed && self.external_clock.pending.is_none() {
            self.publication_rebuild_needed = false;
            if self.pending_queued_resume.is_some()
                && self.recorder.is_none()
                && self.midi_take.is_none()
            {
                let _ = self.schedule_queued_media_preparation();
            } else if !deferred_full_restart && self.publication_rebuild_job.is_none() {
                if matches!(
                    self.deferred_publication_refresh,
                    Some(DeferredPublicationRefresh::FullRestart)
                ) {
                    let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                    let _ = self.schedule_publication_full_restart(
                        pending.warning,
                        pending.preserve_error,
                        pending.preserve_status,
                    );
                } else {
                    let warning = self
                        .publication_refresh_pending
                        .as_ref()
                        .and_then(|pending| pending.warning.clone());
                    self.schedule_publication_live_rebuild(warning);
                }
            }
        }
        self.schedule_pending_publication_refresh();
        self.schedule_deferred_publication_refresh();
    }

    fn apply_publication_live_rebuild(
        &mut self,
        expected_tempo_map: Option<&daw_core::TempoMap>,
        expected_tempo_revision: Option<u64>,
    ) -> PublicationApplyOutcome {
        if !self.playing {
            self.prepared_live_media_override = None;
            self.publication_refresh_pending = None;
            return PublicationApplyOutcome::Done;
        }
        if self.current_audio_driver().is_none() {
            self.prepared_live_media_override = None;
            self.publication_rebuild_needed = true;
            return PublicationApplyOutcome::FullRestartDeferred;
        }
        // Re-observe immediately before consuming prepared voices. A clock
        // ticket acknowledged between validation and application must not
        // pair new-map compilation with old-map streamed placements.
        self.observe_clock_adoption();
        if self.external_clock.pending.is_some() {
            self.prepared_live_media_override = None;
            self.publication_rebuild_needed = true;
            return PublicationApplyOutcome::ClockDeferred;
        }
        if let Some(expected_map) = expected_tempo_map {
            let revision_ok = expected_tempo_revision
                .is_none_or(|revision| self.external_clock.revision == revision);
            if self.playback_tempo_map() != expected_map || !revision_ok {
                self.prepared_live_media_override = None;
                self.publication_rebuild_needed = true;
                return PublicationApplyOutcome::ClockDeferred;
            }
        }
        if !self.live_rebuild_after_clock_observed() {
            // Ordinary fallback must not seek back to a stale worker
            // snapshot. A FullRestart worker freezes the handover origin and
            // prepares fresh media for it asynchronously.
            self.prepared_live_media_override = None;
            self.publication_rebuild_needed = true;
            return PublicationApplyOutcome::FullRestartDeferred;
        }
        self.prepared_live_media_override = None;
        self.publication_refresh_pending = None;
        PublicationApplyOutcome::Done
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
