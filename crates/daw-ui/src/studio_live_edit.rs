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

use super::*;

pub(super) struct LiveReplacement {
    pub(super) graph: daw_engine::AudioGraph,
    pub(super) schedule: ArrangementSchedule,
    pub(super) loop_frames: Option<(u64, u64)>,
}

#[cfg(test)]
thread_local! {
    pub(super) static TEST_REJECT_LIVE_SWAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static TEST_REJECT_HANDOVER_STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static TEST_HANDOVER_ACK_TIMEOUT_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(2_000) };
    pub(super) static TEST_PUBLICATION_CLOCK_RACE: std::cell::RefCell<Option<(u32, daw_core::TempoMap)>> =
        const { std::cell::RefCell::new(None) };
    static TEST_FAIL_PUBLICATION_SPAWNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    pub(super) static TEST_FORCED_DRIVER_RATE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn handover_ack_timeout() -> Duration {
    Duration::from_millis(TEST_HANDOVER_ACK_TIMEOUT_MS.with(|ms| ms.get()))
}

#[cfg(not(test))]
fn handover_ack_timeout() -> Duration {
    Duration::from_secs(2)
}

#[cfg(test)]
pub(super) fn fail_next_publication_spawns(count: u32) -> u32 {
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
pub(super) enum PublicationRebuildPurpose {
    LiveRefresh,
    QueuedMedia,
    FullRestart,
    MonitorRefresh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PublicationApplyOutcome {
    Done,
    FullRestartDeferred,
    ClockDeferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PublicationSpawnOutcome {
    Prepared,
    Deferred,
    Failed,
}

impl PublicationSpawnOutcome {
    pub(super) fn is_prepared(self) -> bool {
        matches!(self, Self::Prepared)
    }
}

/// Musical restart coordinate bound to the source clock/map it was measured
/// in. Each destination rate/map resolves it exactly once instead of treating
/// a raw frame number as portable across sample rates.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RestartOrigin {
    pub(super) frame: u64,
    pub(super) sample_rate: u32,
    pub(super) tempo_map: daw_core::TempoMap,
}

impl RestartOrigin {
    pub(super) fn new(frame: u64, sample_rate: u32, tempo_map: &daw_core::TempoMap) -> Self {
        Self {
            frame,
            sample_rate: sample_rate.max(1),
            tempo_map: tempo_map.clone(),
        }
    }

    pub(super) fn resolve(&self, tempo_map: &daw_core::TempoMap, sample_rate: u32) -> u64 {
        let sample_rate = sample_rate.max(1);
        if &self.tempo_map == tempo_map {
            if self.sample_rate == sample_rate {
                return self.frame;
            }
            // Same map: scale by elapsed time exactly instead of quantizing
            // through integer musical ticks. Round to the nearest frame.
            let numerator = u128::from(self.frame) * u128::from(sample_rate);
            let denominator = u128::from(self.sample_rate);
            let rounded = (numerator + denominator / 2) / denominator;
            return u64::try_from(rounded).unwrap_or(u64::MAX);
        }
        let tick = tick_at_project_frame(&self.tempo_map, self.sample_rate, self.frame);
        tempo_map
            .sample_frame_at(MusicalTime::from_ticks(tick), sample_rate)
            .unwrap_or(self.frame)
    }
}

/// A background live-media preparation for publication while playback runs.
/// The UI validates the project/media/transport/tempo generation before
/// applying the prepared demotions, streamed voices and warped voices.
pub(super) struct PublicationRebuildJob {
    pub(super) receiver: std::sync::mpsc::Receiver<Result<PreparedLiveMediaWork, String>>,
    pub(super) expected_project: Project,
    pub(super) expected_media: Vec<(PathBuf, AssetId)>,
    pub(super) expected_transport: Option<(u32, usize)>,
    pub(super) expected_sample_rate: u32,
    pub(super) expected_budget_mb: usize,
    pub(super) expected_streaming: bool,
    pub(super) expected_playback_view: View,
    pub(super) expected_view: View,
    pub(super) expected_playhead: u64,
    pub(super) expected_destination: Option<(u64, u64)>,
    pub(super) expected_restart_origin: Option<RestartOrigin>,
    pub(super) expected_playback_instance: Option<u64>,
    pub(super) expected_transport_revision: Option<u64>,
    pub(super) expected_external_clock_revision: Option<u64>,
    pub(super) expected_tempo_map: daw_core::TempoMap,
    pub(super) tempo_map_is_playback: bool,
    pub(super) expected_tempo_revision: Option<u64>,
    pub(super) expected_queued_origin: Option<u64>,
    pub(super) purpose: PublicationRebuildPurpose,
    pub(super) warning: Option<String>,
    pub(super) preserve_error: Option<String>,
    pub(super) preserve_status: Option<String>,
    /// Bounds active preparation and retirement ownership together.
    pub(super) ownership: MediaOwnershipPermit,
}

/// A checked renderer stop in flight before a full-restart handover. The
/// restart origin and worker preparation wait for `stop_ack` rather than
/// freezing a delay-compensated UI cursor or transferring the driver early.
pub(super) struct PendingDriverHandover {
    pub(super) ticket: u32,
    pub(super) telemetry: Arc<daw_engine::engine::EngineTelemetry>,
    pub(super) playback_instance: u64,
    pub(super) transport_revision: u64,
    pub(super) sample_rate: u32,
    /// Tempo map the source renderer used when it produced the acknowledged
    /// frame. The frame is meaningless in another map without this.
    pub(super) source_tempo_map: daw_core::TempoMap,
    pub(super) started_at: Instant,
    pub(super) warning: Option<String>,
    pub(super) preserve_error: Option<String>,
    pub(super) preserve_status: Option<String>,
}

pub(super) fn publication_retirement_job(job: PublicationRebuildJob) -> RetirementJob {
    // Transfer the receiver, ownership permit and any already-buffered result
    // as one owner to the retirement executor.
    Box::new(move || drop(job))
}

#[cfg(test)]
pub(super) fn retire_publication_job(job: PublicationRebuildJob) -> Result<(), RetirementJob> {
    retire_off_ui_job(publication_retirement_job(job))
}

pub(super) fn discard_publication_job(
    job: PublicationRebuildJob,
    result: Result<PreparedLiveMediaWork, String>,
) -> RetirementJob {
    Box::new(move || {
        // Keep the Studio admission permit until blocking destruction of the
        // prepared work finishes; otherwise another preparation could be
        // admitted while this owner still exists.
        let ownership = job.ownership;
        if let Ok(work) = result {
            drop(work);
        }
        drop(ownership);
    })
}

impl Studio {
    pub(super) fn arrangement_convolution_workload_bound(&self) -> u64 {
        let bound = |effects: &[BuiltinEffect]| {
            EffectRack::convolution_workload_bound(effects, self.sample_rate)
        };
        let tracks: u64 = self
            .project
            .tracks
            .iter()
            .map(|track| {
                let racks = match track.kind {
                    TrackKind::Group | TrackKind::Return => 1,
                    TrackKind::Audio | TrackKind::Midi if track.frozen.is_some() => 0,
                    // Native, noninterleaved audio racks run independently on
                    // the input monitor and the Arrangement clip lane.
                    TrackKind::Audio
                        if !track.has_interleaved_effects() && !rack_uses_expanded_graph(track) =>
                    {
                        2
                    }
                    TrackKind::Audio | TrackKind::Midi => 1,
                    TrackKind::Master => 0,
                };
                let mut frames = bound(&track.effects);
                for rack in &track.racks {
                    rack.visit_audio_effects(&mut |effect| {
                        frames += bound(std::slice::from_ref(effect))
                    });
                }
                frames * racks
            })
            .sum();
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
    pub(super) fn compile_live_replacement(&mut self) -> Result<LiveReplacement, String> {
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
    pub(super) fn live_rebuild(&mut self) -> bool {
        self.observe_clock_adoption();
        // The old graph keeps playing while new plug-ins start.
        if self.playing
            && self.playback_view == View::Arrangement
            && !self.audio_take_present()
            && !self.midi_take_present()
            && self.external_clock.pending.is_none()
            && self.driver.is_some()
            && !self.plugins_ready(StartRequest::Rebuild)
        {
            return true;
        }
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
            || self.audio_take_present()
            || self.midi_take_present()
        {
            return false;
        }
        if self.external_clock.pending.is_some() {
            self.fx_rebuild_pending = true;
            return true;
        }
        let Some(driver) = self.driver.as_ref() else {
            return false;
        };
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
        self.rendered_tempo_map = Some(self.playback_tempo_map().clone());
        self.live_swap_pending = true;
        // The swap was accepted: its adoption promises are now verifiable.
        self.pending_live_adoptions = std::mem::take(&mut self.planned_live_adoptions);
        true
    }

    pub(super) fn live_media_signature(&self) -> Vec<(PathBuf, AssetId)> {
        let mut signature: Vec<_> = self
            .media
            .iter()
            .map(|(path, media)| (path.clone(), media.asset.id()))
            .collect();
        signature.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        signature
    }

    pub(super) fn live_media_transport_identity(&self) -> Option<(u32, usize)> {
        self.media_transport
            .as_ref()
            .map(|(rate, transport)| (*rate, Arc::as_ptr(transport) as usize))
    }

    /// Publication must not demote media or prepare streamed/warped windows on
    /// the UI thread. Snapshot the cheap placement inputs now and let a worker
    /// do the blocking preparation; polling applies it only if the generation
    /// still matches.
    pub(super) fn merge_publication_warning(&mut self, warning: Option<String>) {
        if let Some(warning) = warning {
            self.error = Some(match self.error.take() {
                Some(existing) if existing.contains(&warning) => existing,
                Some(existing) => format!("{existing} {warning}"),
                None => warning,
            });
        }
    }

    pub(super) fn clear_publication_failure(&mut self) {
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
        // Any current publication failure blocks the publication queue, so a
        // retained queued recording cannot start and must be canceled with a
        // clear reason instead of remaining stranded.
        let queued_canceled = self.pending_queued_resume.take().is_some();
        if queued_canceled {
            self.recording_context_generation = self.recording_context_generation.wrapping_add(1);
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
        // The error of a save may be over by now.
        if let Some(error) = preserve_error.filter(|error| !self.recovery.saves.complained(error)) {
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
    pub(super) fn spawn_publication_rebuild(
        &mut self,
        session: bool,
        tempo_map: daw_core::TempoMap,
        tempo_map_is_playback: bool,
        purpose: PublicationRebuildPurpose,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> PublicationSpawnOutcome {
        self.spawn_publication_rebuild_inner(
            session,
            tempo_map,
            tempo_map_is_playback,
            purpose,
            warning,
            preserve_error,
            preserve_status,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_publication_rebuild_inner(
        &mut self,
        session: bool,
        tempo_map: daw_core::TempoMap,
        tempo_map_is_playback: bool,
        purpose: PublicationRebuildPurpose,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
        handover_origin: Option<RestartOrigin>,
    ) -> PublicationSpawnOutcome {
        if self.audio_take_present()
            || self.midi_take_present()
            || self.session_performance.is_some()
        {
            return PublicationSpawnOutcome::Failed;
        }
        if matches!(purpose, PublicationRebuildPurpose::FullRestart)
            && handover_origin.is_none()
            && let Some(pending) = self.pending_driver_handover.as_mut()
        {
            if warning.is_some() {
                pending.warning = warning;
            }
            if preserve_error.is_some() {
                pending.preserve_error = preserve_error;
            }
            if preserve_status.is_some() {
                pending.preserve_status = preserve_status;
            }
            return PublicationSpawnOutcome::Deferred;
        }
        self.clear_publication_failure();
        let handover_origin_present = handover_origin.is_some();
        let expected_destination = if matches!(purpose, PublicationRebuildPurpose::FullRestart) {
            self.explicit_restart_destination
                .filter(|(_, revision)| *revision == self.transport_context_revision)
        } else {
            None
        };
        // Resolve a restart coordinate in the source clock before switching to
        // the destination rate. The bound origin is then converted once for
        // the replacement clock instead of carrying a raw frame across rates.
        let mut raw_restart_origin = None;
        if matches!(purpose, PublicationRebuildPurpose::FullRestart) {
            self.observe_clock_adoption();
            if handover_origin.is_none() && self.playing && self.driver.is_some() {
                return if self.begin_driver_handover(
                    purpose,
                    warning,
                    preserve_error,
                    preserve_status,
                ) {
                    PublicationSpawnOutcome::Prepared
                } else {
                    PublicationSpawnOutcome::Failed
                };
            }
            raw_restart_origin = Some(if let Some(origin) = handover_origin {
                origin
            } else if let Some((frame, _)) = expected_destination {
                RestartOrigin::new(frame, self.sample_rate, &self.project.tempo_map)
            } else if let Some(origin) = self.pending_restart_origin.take() {
                origin
            } else {
                RestartOrigin::new(
                    self.recording_cursor_on_saved_map(self.playhead_frame),
                    self.sample_rate,
                    &self.project.tempo_map,
                )
            });
            // Retain the clock-bound origin until a worker owns it: a later
            // Settings rate change must convert this coordinate, not the raw
            // cursor.
            self.pending_restart_origin = raw_restart_origin.clone();
        }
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
        // Resolve the restart coordinate into the destination clock before
        // admission. A saturated admission must retain the converted
        // destination instead of discarding it and reinterpreting the old
        // cursor at a later rate.
        let expected_queued_origin = if matches!(purpose, PublicationRebuildPurpose::QueuedMedia) {
            self.pending_queued_resume
                .as_ref()
                .map(|intent| intent.plan.play_from)
        } else {
            None
        };
        let expected_restart_origin = match purpose {
            PublicationRebuildPurpose::FullRestart => {
                let origin = raw_restart_origin.expect("full restart origin exists");
                let resolved = origin.resolve(&self.project.tempo_map, self.sample_rate);
                if handover_origin_present
                    || origin.sample_rate != self.sample_rate
                    || origin.tempo_map != self.project.tempo_map
                {
                    self.playhead_frame = resolved;
                }
                Some(
                    if origin.sample_rate == self.sample_rate
                        && origin.tempo_map == self.project.tempo_map
                    {
                        origin
                    } else {
                        RestartOrigin::new(resolved, self.sample_rate, &self.project.tempo_map)
                    },
                )
            }
            PublicationRebuildPurpose::LiveRefresh if !tempo_map_is_playback => {
                Some(RestartOrigin::new(
                    self.recording_cursor_on_saved_map(self.playhead_frame),
                    self.sample_rate,
                    &self.project.tempo_map,
                ))
            }
            _ => None,
        };
        // Bound active preparation and retirement ownership together. When
        // saturated, coalesce/defer instead of allocating another worker and
        // snapshot; polling retries once ownership drains.
        let Some(ownership) = self.media_ownership.try_acquire() else {
            self.publication_rebuild_needed = true;
            match purpose {
                PublicationRebuildPurpose::FullRestart if self.playing => {
                    self.deferred_publication_refresh =
                        Some(DeferredPublicationRefresh::FullRestart);
                }
                PublicationRebuildPurpose::MonitorRefresh if !self.playing => {
                    self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
                }
                _ => {}
            }
            self.restore_publication_presentation(preserve_error, warning, preserve_status);
            return PublicationSpawnOutcome::Deferred;
        };
        let snapshot_playhead = expected_queued_origin
            .or_else(|| {
                expected_restart_origin
                    .as_ref()
                    .map(|origin| origin.resolve(&self.project.tempo_map, self.sample_rate))
            })
            .or_else(|| expected_destination.map(|(frame, _)| frame))
            .unwrap_or(self.playhead_frame);
        let snapshot = match self.live_media_snapshot(session, &tempo_map, snapshot_playhead) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                drop(ownership);
                self.note_publication_failure(
                    purpose,
                    format!("could not prepare the playback graph: {error}"),
                    warning,
                    preserve_error,
                    preserve_status,
                );
                return PublicationSpawnOutcome::Failed;
            }
        };
        let expected_project = self.project.clone();
        let expected_tempo_revision = tempo_map_is_playback.then_some(self.external_clock.revision);
        let expected_media = self.live_media_signature();
        let expected_transport = self.live_media_transport_identity();
        let expected_sample_rate = self.sample_rate;
        let expected_budget_mb = self.settings.media_budget_mb;
        let expected_streaming = self.media_loader.streaming_enabled();
        let expected_playback_view = self.playback_view;
        let expected_view = self.view;
        let expected_playhead = snapshot_playhead;
        let expected_playback_instance =
            (!matches!(purpose, PublicationRebuildPurpose::QueuedMedia))
                .then_some(self.playback_instance);
        let expected_transport_revision = (expected_restart_origin.is_some()
            || matches!(purpose, PublicationRebuildPurpose::LiveRefresh))
        .then_some(self.transport_context_revision);
        let expected_external_clock_revision = (expected_restart_origin.is_some()
            && expected_destination.is_none())
        .then_some(self.external_clock.revision);
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker_ownership = ownership.clone();
        let spawned = if let Some(error) = take_publication_spawn_failure() {
            Err(error)
        } else {
            std::thread::Builder::new()
                .name("rusty-publication-rebuild".into())
                .spawn(move || {
                    let _ownership = worker_ownership;
                    let _ = sender.send(Self::prepare_live_media_work(snapshot));
                })
        };
        if let Err(error) = spawned {
            drop(ownership);
            self.note_publication_failure(
                purpose,
                format!("could not prepare the playback graph: could not start playback media preparation: {error}"),
                warning,
                preserve_error,
                preserve_status,
            );
            return PublicationSpawnOutcome::Failed;
        }
        if let Some(previous) = self.publication_rebuild_job.take() {
            self.defer_retirement_job(publication_retirement_job(previous));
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
            ownership,
        });
        self.publication_rebuild_needed = false;
        self.pending_restart_origin = None;
        PublicationSpawnOutcome::Prepared
    }

    fn begin_driver_handover(
        &mut self,
        purpose: PublicationRebuildPurpose,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> bool {
        let ticket = self.handover_ticket.wrapping_add(1).max(1);
        // The renderer's acknowledged frame belongs to the tempo map the
        // running graph was compiled with, not a later edited project map.
        let source_tempo_map = self
            .rendered_tempo_map
            .clone()
            .unwrap_or_else(|| self.playback_tempo_map().clone());
        let (sample_rate, telemetry, delivered) = {
            let Some(driver) = self.driver.as_mut() else {
                return false;
            };
            let sample_rate = driver.info().sample_rate;
            let telemetry = Arc::clone(driver.telemetry());
            #[cfg(test)]
            let delivered = if TEST_REJECT_HANDOVER_STOP.with(|reject| reject.get()) {
                Err(daw_engine::QueueError::Full)
            } else {
                driver
                    .controller()
                    .immediate(EngineCommand::StopWithAck { ticket })
            };
            #[cfg(not(test))]
            let delivered = driver
                .controller()
                .immediate(EngineCommand::StopWithAck { ticket });
            (sample_rate, telemetry, delivered)
        };
        self.handover_ticket = ticket;
        match delivered {
            Ok(()) => {
                self.pending_driver_handover = Some(PendingDriverHandover {
                    ticket,
                    telemetry,
                    playback_instance: self.playback_instance,
                    transport_revision: self.transport_context_revision,
                    sample_rate,
                    source_tempo_map,
                    started_at: Instant::now(),
                    warning,
                    preserve_error,
                    preserve_status,
                });
                true
            }
            Err(_) => {
                // Stop delivery was rejected. Explicitly stop logical playback
                // and close the stream rather than parking it or continuing
                // silently without a checked handover boundary.
                self.drop_all_drivers();
                self.note_publication_failure(
                    purpose,
                    "could not stop playback for the audio handover: the audio command queue is full."
                        .into(),
                    warning,
                    preserve_error,
                    preserve_status,
                );
                false
            }
        }
    }

    /// Advance a pending checked renderer stop. Returns true when normal
    /// publication polling may continue.
    fn poll_driver_handover(&mut self) -> bool {
        let Some(pending) = self.pending_driver_handover.as_ref() else {
            return true;
        };
        let ack = pending.telemetry.stop_ack.load(Ordering::Acquire);
        let driver_matches = self.playing
            && self
                .driver
                .as_ref()
                .is_some_and(|driver| Arc::ptr_eq(driver.telemetry(), &pending.telemetry))
            && self.playback_instance == pending.playback_instance;
        if ack != pending.ticket {
            if !driver_matches {
                let pending = self
                    .pending_driver_handover
                    .take()
                    .expect("handover exists");
                self.restore_publication_presentation(
                    pending.preserve_error,
                    pending.warning,
                    pending.preserve_status,
                );
                self.schedule_deferred_publication_refresh();
                return true;
            }
            if pending.telemetry.stop_ack_rejected.load(Ordering::Acquire) == pending.ticket
                || pending.started_at.elapsed() >= handover_ack_timeout()
            {
                let pending = self
                    .pending_driver_handover
                    .take()
                    .expect("handover exists");
                self.drop_all_drivers();
                self.note_publication_failure(
                    PublicationRebuildPurpose::FullRestart,
                    "audio output did not acknowledge the handover stop.".into(),
                    pending.warning,
                    pending.preserve_error,
                    pending.preserve_status,
                );
                return false;
            }
            return false;
        }
        let pending = self
            .pending_driver_handover
            .take()
            .expect("handover exists");
        let stopped_frame = pending.telemetry.stop_ack_frame.load(Ordering::Relaxed);
        if !driver_matches {
            self.restore_publication_presentation(
                pending.preserve_error,
                pending.warning,
                pending.preserve_status,
            );
            self.schedule_deferred_publication_refresh();
            return true;
        }
        if self.audio_take_present()
            || self.midi_take_present()
            || self.session_performance.is_some()
        {
            // Defensive ownership revalidation: never park a stream or start a
            // restart while a take owns the transport, even if a synthetic test
            // bypassed the recording admission guard.
            self.restore_publication_presentation(
                pending.preserve_error,
                pending.warning,
                pending.preserve_status,
            );
            self.stop_after_stream_failure();
            self.error = Some(
                "could not complete the audio handover while a take owns the transport.".into(),
            );
            self.status = "playback stopped".into();
            return true;
        }
        let origin = if self.transport_context_revision == pending.transport_revision {
            if let Some((frame, revision)) = self.explicit_restart_destination
                && revision == self.transport_context_revision
            {
                RestartOrigin::new(frame, self.sample_rate, &self.project.tempo_map)
            } else {
                // The acknowledged frame belongs to the source renderer's rate
                // and tempo map. Keep both bound so a map or rate edit between
                // submission and acknowledgement cannot reinterpret it.
                RestartOrigin::new(
                    stopped_frame,
                    pending.sample_rate,
                    &pending.source_tempo_map,
                )
            }
        } else if let Some(origin) = self.pending_restart_origin.take() {
            // A newer seek has already been translated to the saved map.
            origin
        } else {
            // An explicit seek/Return superseded the transaction. Still park
            // the acknowledged stop, then restart at the new destination.
            let frame = self
                .explicit_restart_destination
                .filter(|(_, revision)| *revision == self.transport_context_revision)
                .map(|(frame, _)| frame)
                .unwrap_or_else(|| self.recording_cursor_on_saved_map(self.playhead_frame));
            RestartOrigin::new(frame, self.sample_rate, &self.project.tempo_map)
        };
        // A saved-map restart commits to the saved project map; clear any
        // followed playback map now so a retried worker cannot translate the
        // already-resolved saved-map origin a second time.
        if self.external_clock.applied.take().is_some() {
            self.external_clock.revision = self.external_clock.revision.wrapping_add(1);
        }
        let resolved = origin.resolve(&self.project.tempo_map, self.sample_rate);
        self.playhead_frame = resolved;
        if let Some(mut driver) = self.driver.take() {
            let callbacks_at_park = driver.telemetry().callbacks.load(Ordering::Relaxed);
            driver.controller().collect_retired();
            self.parked_driver = Some(ParkedDriver {
                driver,
                parked_at: Instant::now(),
                callbacks_at_park,
                buffer_frames: self.buffer_frames,
            });
            self.sync_live_midi();
        }
        let session = self.playback_view == View::Session;
        let tempo_map = self.project.tempo_map.clone();
        let _ = self.spawn_publication_rebuild_inner(
            session,
            tempo_map,
            false,
            PublicationRebuildPurpose::FullRestart,
            pending.warning,
            pending.preserve_error,
            pending.preserve_status,
            Some(origin),
        );
        true
    }

    pub(super) fn schedule_publication_live_rebuild(&mut self, warning: Option<String>) {
        if self.publication_failure.is_some()
            || !self.playing
            || self.current_audio_driver().is_none()
            || self.audio_take_present()
            || self.midi_take_present()
        {
            return;
        }
        if self.pending_driver_handover.is_some() {
            self.publication_rebuild_needed = true;
            if let Some(warning) = warning {
                self.merge_publication_warning(Some(warning));
            }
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

    pub(super) fn schedule_publication_monitor_refresh_preserving(
        &mut self,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> bool {
        if self.publication_failure.is_some()
            || self.playing
            || self.audio_take_present()
            || self.midi_take_present()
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
        .is_prepared()
    }

    fn schedule_deferred_publication_refresh(&mut self) {
        if self.publication_failure.is_some()
            || self.publication_rebuild_job.is_some()
            || self.pending_driver_handover.is_some()
            || self.external_clock.pending.is_some()
            || self.audio_take_present()
            || self.midi_take_present()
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
                    && !self.any_audio_input_wanted()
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
                    self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
                    self.schedule_deferred_publication_refresh();
                }
            }
        }
    }

    fn schedule_pending_publication_refresh(&mut self) {
        if self.publication_failure.is_some()
            || self.publication_rebuild_job.is_some()
            || self.pending_driver_handover.is_some()
            || self.external_clock.pending.is_some()
            || self.audio_take_present()
            || self.midi_take_present()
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
            || self.audio_take_present()
            || self.midi_take_present()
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
        self.defer_retirement_job(publication_retirement_job(job));
        self.schedule_pending_publication_refresh();
        if self.publication_rebuild_job.is_none() {
            self.schedule_deferred_publication_refresh();
        }
    }

    fn queued_recording_plan_valid(&self) -> bool {
        self.pending_queued_resume.as_ref().is_none_or(|intent| {
            intent.plan_revision == self.recording_plan_revision
                && intent.plan == self.recording_plan_for_saved_cursor(intent.resolved_cursor_frame)
        })
    }

    pub(super) fn schedule_queued_media_preparation(&mut self) -> bool {
        if self.publication_failure.is_some()
            || self.audio_take_present()
            || self.midi_take_present()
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
        if self.pending_driver_handover.is_some() {
            self.publication_rebuild_needed = true;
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
        let outcome = self.spawn_publication_rebuild(
            false,
            tempo_map,
            false,
            PublicationRebuildPurpose::QueuedMedia,
            None,
            None,
            None,
        );
        match outcome {
            PublicationSpawnOutcome::Prepared => true,
            PublicationSpawnOutcome::Deferred => {
                self.publication_rebuild_needed = true;
                false
            }
            PublicationSpawnOutcome::Failed => {
                if self.pending_queued_resume.take().is_some() {
                    let message = self
                        .error
                        .take()
                        .unwrap_or_else(|| "could not prepare playback media".into());
                    self.error = Some(format!("{message} queued recording canceled."));
                    self.status = "queued recording canceled".into();
                    self.schedule_pending_publication_refresh();
                }
                false
            }
        }
    }

    pub(super) fn schedule_publication_full_restart(
        &mut self,
        warning: Option<String>,
        preserve_error: Option<String>,
        preserve_status: Option<String>,
    ) -> bool {
        if self.publication_failure.is_some()
            || !self.playing
            || self.audio_take_present()
            || self.midi_take_present()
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
        let session = self.playback_view == View::Session;
        let tempo_map = self.project.tempo_map.clone();
        self.spawn_publication_rebuild(
            session,
            tempo_map,
            false,
            PublicationRebuildPurpose::FullRestart,
            warning,
            preserve_error,
            preserve_status,
        )
        .is_prepared()
    }

    fn reschedule_publication_job(&mut self, purpose: PublicationRebuildPurpose) {
        match purpose {
            PublicationRebuildPurpose::LiveRefresh => {
                if self.pending_queued_resume.is_some()
                    && !self.audio_take_present()
                    && !self.midi_take_present()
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
                if self.audio_take_present()
                    || self.midi_take_present()
                    || self.session_performance.is_some()
                {
                    self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
                } else if !self.playing
                    && (self.midi_monitor_connections_present()
                        || self.any_audio_input_wanted()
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

    pub(super) fn apply_full_restart_with_rate(
        &mut self,
        expected_rate: u32,
        origin: Option<RestartOrigin>,
    ) -> bool {
        self.publication_opening_rate = Some(expected_rate);
        self.publication_opening_aborted = None;
        let bound_origin = origin.clone();
        self.restart_stream_now_with_origin(origin);
        if let Some(aborted) = self.publication_opening_aborted.take() {
            self.publication_opening_rate = None;
            self.pre_resolved_restart_origin = None;
            self.pending_restart_origin = None;
            if let Some(origin) = bound_origin {
                // The resolved frame was in the expected rate's coordinates.
                // Rebind it to the rate that actually opened before the
                // deferred retry reads the raw playhead.
                let map = origin.tempo_map.clone();
                self.playhead_frame = origin.resolve(&map, aborted);
            }
            if aborted != self.sample_rate {
                self.switch_sample_rate(aborted);
            }
            self.pending_restart_origin = Some(RestartOrigin::new(
                self.playhead_frame,
                self.sample_rate,
                &self.project.tempo_map,
            ));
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
        let _ = self.park_driver();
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

    pub(super) fn poll_publication_live_rebuild(&mut self) {
        if !self.publication_plugins_ready() {
            return;
        }
        // Whatever this starts must happen now, with the media just prepared.
        self.with_plugins_in_place(Self::poll_publication_job);
    }

    fn poll_publication_job(&mut self) {
        self.flush_deferred_retirements();
        self.expire_queued_take();
        self.observe_clock_adoption();
        if !self.poll_driver_handover() {
            return;
        }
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
                    && !self.audio_take_present()
                    && !self.midi_take_present()
                    && self.session_performance.is_none()
                {
                    let scheduled = self.schedule_queued_media_preparation();
                    if scheduled
                        || self.publication_failure.is_some()
                        || self.pending_queued_resume.is_none()
                    {
                        self.publication_rebuild_needed = false;
                    }
                } else if self.playing {
                    let mut scheduled = false;
                    if matches!(
                        self.deferred_publication_refresh,
                        Some(DeferredPublicationRefresh::FullRestart)
                    ) {
                        let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                        scheduled = self.schedule_publication_full_restart(
                            pending.warning,
                            pending.preserve_error,
                            pending.preserve_status,
                        );
                    } else if let Some(pending) = self.publication_refresh_pending.clone() {
                        if self.current_audio_driver().is_some() {
                            scheduled = self
                                .spawn_publication_rebuild(
                                    false,
                                    self.playback_tempo_map().clone(),
                                    true,
                                    PublicationRebuildPurpose::LiveRefresh,
                                    pending.warning,
                                    pending.preserve_error,
                                    pending.preserve_status,
                                )
                                .is_prepared();
                        } else {
                            self.deferred_publication_refresh =
                                Some(DeferredPublicationRefresh::FullRestart);
                            scheduled = self.schedule_publication_full_restart(
                                pending.warning,
                                pending.preserve_error,
                                pending.preserve_status,
                            );
                        }
                    }
                    if scheduled || self.publication_failure.is_some() {
                        self.publication_rebuild_needed = false;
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
        if self.queued_take_awaits_input() {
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
                if self.publication_rebuild_job.as_ref().is_some_and(|job| {
                    matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)
                }) && self.pending_queued_resume.is_some()
                    && !self.queued_recording_plan_valid()
                {
                    self.cancel_pending_queued_recording(Some(
                        "queued recording canceled: the recording plan changed.",
                    ));
                }
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                // Route disconnection through the same ownership/generation
                // validation as a returned result. An obsolete worker must not
                // install failure state against newer playback or clear newer
                // deferred work; a current failure cancels queued intent below.
                Err("the preparation worker disconnected.".into())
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
                job.preserve_error.clone(),
                job.warning.clone(),
                job.preserve_status.clone(),
            );
            self.publication_rebuild_needed = true;
            self.defer_retirement_job(discard_publication_job(job, result));
            return;
        }
        if result.is_ok()
            && self.pending_queued_resume.is_some()
            && !self.audio_take_present()
            && !self.midi_take_present()
            && self.session_performance.is_none()
            && !matches!(job.purpose, PublicationRebuildPurpose::QueuedMedia)
        {
            // A queued take restarts at its own cursor/plan origin on the
            // saved project map. Never reuse a live-refresh or fallback voice
            // primed for a different position/map; prepare a queued snapshot.
            // Worker failures/disconnections must fall through validation so
            // a current failure cancels the queued intent instead of looping.
            let warning = job.warning.clone();
            let preserve_error = job.preserve_error.clone();
            let preserve_status = job.preserve_status.clone();
            self.restore_publication_presentation(
                preserve_error.clone(),
                warning.clone(),
                preserve_status.clone(),
            );
            self.defer_retirement_job(discard_publication_job(job, result));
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
        let active_take = self.audio_take_present()
            || self.midi_take_present()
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
            (PublicationRebuildPurpose::QueuedMedia, Some(expected)) => {
                self.pending_queued_resume.as_ref().is_some_and(|intent| {
                    intent.plan.play_from == expected
                        && intent.plan
                            == self.recording_plan_for_saved_cursor(intent.resolved_cursor_frame)
                })
            }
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
            let purpose = job.purpose;
            // The restart coordinate is the only trustworthy position across
            // a rate or tempo-map change. Convert it once, and only while this
            // job still owns the transport: a newer Stop or seek wins.
            let origin_owned =
                playback_instance_valid && transport_valid && destination_valid && view_valid;
            if transport_replaced {
                self.pending_restart_origin = None;
            } else if origin_owned
                && !(matches!(job.purpose, PublicationRebuildPurpose::LiveRefresh)
                    && job.tempo_map_is_playback)
            {
                // Arrangement refreshes snapshot a running cursor. The output
                // clock switch already converted its current position. A late
                // result must never restore the older snapshot over it.
                let source = job.expected_restart_origin.clone().unwrap_or_else(|| {
                    RestartOrigin::new(
                        job.expected_playhead,
                        job.expected_sample_rate,
                        &job.expected_tempo_map,
                    )
                });
                let rate_changed = self.sample_rate != job.expected_sample_rate;
                let tempo_changed = !tempo_valid && !job.tempo_map_is_playback;
                let destination_map = if tempo_changed {
                    &self.project.tempo_map
                } else {
                    &source.tempo_map
                };
                let rebased = rebased_restart_origin(
                    &source,
                    destination_map,
                    self.sample_rate,
                    rate_changed,
                    tempo_changed,
                );
                if let Some(rebased) = rebased {
                    self.playhead_frame = rebased.frame;
                    self.pending_restart_origin = Some(rebased);
                }
            }
            self.restore_publication_presentation(
                job.preserve_error.clone(),
                job.warning.clone(),
                job.preserve_status.clone(),
            );
            self.defer_retirement_job(discard_publication_job(job, result));
            if !transport_replaced {
                self.reschedule_publication_job(purpose);
            }
            // Retiring any obsolete worker must reconcile a newer queued take,
            // even when that obsolete result was an error or disconnection.
            if self.publication_rebuild_job.is_none()
                && self.pending_queued_resume.is_some()
                && !self.audio_take_present()
                && !self.midi_take_present()
                && self.session_performance.is_none()
            {
                if !self.queued_recording_plan_valid() {
                    self.cancel_pending_queued_recording(Some(
                        "queued recording canceled: the recording plan changed.",
                    ));
                } else {
                    let _ = self.schedule_queued_media_preparation();
                }
            }
            // An obsolete playback instance must not clear newer deferred
            // work; if the newer session needs reacquisition, the deferred
            // scheduler below prepares it for the current instance.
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
        let ownership = job.ownership;
        let prepared = self.apply_prepared_live_media(work, ownership);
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
                        && !self
                            .apply_full_restart_with_rate(job.expected_sample_rate, restart_origin)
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
                        && !self.audio_take_present()
                        && !self.midi_take_present()
                        && self.view == job.expected_view
                        && self.playhead_frame == job.expected_playhead
                    {
                        let _ = self.apply_monitor_refresh_with_rate(job.expected_sample_rate);
                    }
                    self.prepared_live_media_override = None;
                }
            }
        }
        let mut scheduled = false;
        if deferred_full_restart {
            scheduled = self.schedule_publication_full_restart(
                warning.clone(),
                preserve_error.clone(),
                preserve_status.clone(),
            );
        }
        self.restore_publication_presentation(preserve_error, warning, preserve_status);
        if self.publication_rebuild_needed && self.external_clock.pending.is_none() {
            if self.pending_queued_resume.is_some()
                && !self.audio_take_present()
                && !self.midi_take_present()
                && self.session_performance.is_none()
            {
                scheduled |= self.schedule_queued_media_preparation();
            } else if !deferred_full_restart && self.publication_rebuild_job.is_none() {
                if matches!(
                    self.deferred_publication_refresh,
                    Some(DeferredPublicationRefresh::FullRestart)
                ) {
                    let pending = self.publication_refresh_pending.clone().unwrap_or_default();
                    scheduled |= self.schedule_publication_full_restart(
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
                    scheduled |= self.publication_rebuild_job.is_some()
                        || self.pending_driver_handover.is_some();
                }
            }
            if scheduled || self.publication_failure.is_some() {
                self.publication_rebuild_needed = false;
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

/// Rebind a retained restart coordinate when the destination clock or tempo
/// map changed. The source origin is resolved once against the destination
/// map and rate; a rate-only change keeps the source map while a tempo change
/// uses the destination map. Returns None when neither changed.
fn rebased_restart_origin(
    source: &RestartOrigin,
    destination_map: &daw_core::TempoMap,
    destination_rate: u32,
    rate_changed: bool,
    tempo_changed: bool,
) -> Option<RestartOrigin> {
    (rate_changed || tempo_changed).then(|| {
        RestartOrigin::new(
            source.resolve(destination_map, destination_rate),
            destination_rate,
            destination_map,
        )
    })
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
        assert_eq!(
            studio.arrangement_convolution_workload_bound(),
            graph.spatial_workload_frames()
        );
        assert!(!studio.defer_spatial_live_edit(32));
        studio.live_swap_pending = true;
        let compile_count = studio.graph_compiles;
        assert!(studio.defer_spatial_live_edit(32));
        assert_eq!(studio.graph_compiles, compile_count);
    }

    #[test]
    fn pending_swap_defers_spatial_edit_without_replacing_live_graph() {
        let Some(mut studio) = playing_studio() else {
            return;
        };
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
            assert!(
                std::env::var_os("RUSTIE_REQUIRE_AUDIO").is_none(),
                "{:?}",
                studio.error
            );
            return None;
        }
        Some(studio)
    }

    #[test]
    fn edits_while_playing_swap_live_and_never_stop_the_transport() {
        let Some(mut studio) = playing_studio() else {
            return;
        };
        let frame_before = studio
            .driver
            .as_ref()
            .unwrap()
            .telemetry()
            .project_frame
            .load(Ordering::Relaxed);
        studio.add_midi_track();
        assert!(studio.playing, "adding a track keeps playing");
        assert!(studio.live_swap_pending);
        let track = studio.project.tracks[0].id;
        studio.selected_track = Some(track);
        studio.add_builtin_effect(BuiltinEffectKind::Eq3);
        assert!(studio.playing, "adding an effect keeps playing");
        let frame_after = studio
            .driver
            .as_ref()
            .unwrap()
            .telemetry()
            .project_frame
            .load(Ordering::Relaxed);
        assert!(
            frame_after >= frame_before,
            "the engine clock never goes back"
        );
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
        let Some(mut studio) = playing_studio() else {
            return;
        };
        assert!(studio.playback_view == View::Arrangement);
        assert_eq!(
            studio.sequencer_revision, 1,
            "playback attached a sequencer"
        );
        let telemetry = std::sync::Arc::clone(studio.driver.as_ref().unwrap().telemetry());
        std::thread::sleep(Duration::from_millis(50));
        let swaps = telemetry.graph_swaps.load(Ordering::Relaxed);
        let track = studio
            .project
            .tracks
            .iter()
            .find(|t| {
                matches!(t.kind, TrackKind::Midi | TrackKind::Audio)
                    && studio.project.track_audible(t)
            })
            .expect("demo project has an audible track")
            .id;
        studio.add_automation_lane(track, AutomationTarget::Volume);
        assert_eq!(
            studio.sequencer_revision, 2,
            "the new schedule went to the engine"
        );
        assert!(!studio.live_swap_pending, "no graph rebuild");
        assert!(studio.playing);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            telemetry.graph_swaps.load(Ordering::Relaxed),
            swaps,
            "the graph stayed"
        );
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
        assert_eq!(
            fold(450, 250, Some((100, 200))),
            450,
            "started past the loop"
        );
    }

    #[test]
    fn combined_rate_and_tempo_change_resolves_the_bound_origin_once() {
        use daw_core::time::{Tempo, TempoMap};
        let source_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let mut destination_map = source_map.clone();
        let _ = destination_map.insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap());
        let source = RestartOrigin::new(48_000, 48_000, &source_map);
        // 48,000 frames at 48 kHz/120 BPM is one second. At 96 kHz/60 BPM the
        // same musical position is four seconds, i.e. 192,000 frames.
        let rebased = rebased_restart_origin(&source, &destination_map, 96_000, true, true)
            .expect("a changed rate and map must rebase");
        assert_eq!(rebased.frame, 192_000);
        assert_eq!(rebased.sample_rate, 96_000);
        assert_eq!(rebased.resolve(&destination_map, 96_000), 192_000);
        // Rate-only keeps the source map and scales elapsed time.
        let rate_only = rebased_restart_origin(&source, &source_map, 96_000, true, false)
            .expect("a rate change must rebase");
        assert_eq!(rate_only.resolve(&source_map, 96_000), 96_000);
        // Tempo-only keeps the rate and moves to the destination map.
        let tempo_only = rebased_restart_origin(&source, &destination_map, 48_000, false, true)
            .expect("a tempo change must rebase");
        assert_eq!(tempo_only.resolve(&destination_map, 48_000), 96_000);
        assert!(
            rebased_restart_origin(&source, &source_map, 48_000, false, false).is_none(),
            "no change must retain the existing origin"
        );
    }
}
