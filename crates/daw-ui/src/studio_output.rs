// SPDX-License-Identifier: GPL-3.0-or-later
// Warm output stream. Opening a PulseAudio playback stream costs up to ~2 s
// before the server starts pulling audio (measured on 2026-11-29 with both the
// native PulseAudio and ALSA-pulse paths, at 64/128/512 frames). Rusty used to
// open a new stream on every Play, so every Play waited that long. Instead,
// Stop/Pause park the open stream, and Play hands it a freshly compiled graph
// through the engine's lock-free graph swap. A silent stream is also opened at
// startup so the first Play is fast too.

use super::*;
use daw_engine::OutputLoss;
use daw_engine::driver::{JackGraph, JackRoute};

/// Whether an open output stream is kept running silently between plays.
pub(super) struct ParkedDriver {
    pub(super) driver: AudioDriver,
    pub(super) parked_at: Instant,
    pub(super) callbacks_at_park: u64,
    pub(super) buffer_frames: u32,
}

#[cfg(test)]
thread_local! {
    /// Force the next parking stop to be rejected, for the queued-take
    /// cancellation regression without racing a real command ring.
    pub(super) static TEST_REJECT_PARK_STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a parked stream is the requested route itself. A fallback that
/// happened to open is retried on the next Play, never adopted silently as
/// the requested backend.
pub(super) fn parked_route_matches(
    requested: Backend,
    actual_backend: &str,
    fallback_reason: Option<&str>,
) -> bool {
    fallback_reason.is_none() && actual_backend == format!("{requested:?}")
}

/// What a look at the server says about the links of a stream.
pub(super) enum JackLinks {
    Hold,
    /// Somebody led them elsewhere by hand. The stream's route follows. Says
    /// where the sound goes now.
    Moved(String),
    /// Nothing plays, and links to these programs are gone although their ports
    /// are there. Play makes them again.
    Loose(String),
    Broken(OutputLoss, String),
}

/// While nothing plays, a missing link is no loss: a cord is taken out before
/// it goes in elsewhere. And a port can be replaced by one of the same name.
///
/// A link that was made while the route was already broken, unseen, can be a
/// moved cord or an addition. It counts as moved, and the words say so.
pub(super) fn jack_links(route: &JackRoute, server: &JackGraph, stopped: bool) -> JackLinks {
    let Some((loss, clients)) = route.broken(server) else {
        return JackLinks::Hold;
    };
    if stopped && route.take_over(server) {
        let now = route.peer_clients();
        let left: Vec<_> = clients
            .into_iter()
            .filter(|old| !now.contains(old))
            .collect();
        let mut line = format!("playing to \"{}\"", now.join(", "));
        if !left.is_empty() {
            line.push_str(&format!(", no longer to \"{}\"", left.join(", ")));
        }
        return JackLinks::Moved(line + ".");
    }
    let clients = clients.join(", ");
    if stopped && loss == OutputLoss::LinkCut {
        JackLinks::Loose(clients)
    } else {
        JackLinks::Broken(loss, clients)
    }
}

impl Studio {
    pub(super) fn current_audio_driver(&self) -> Option<&AudioDriver> {
        self.driver
            .as_ref()
            .or_else(|| self.parked_driver.as_ref().map(|parked| &parked.driver))
    }

    /// Stop the transport but keep the device stream open for the next Play.
    /// Returns false when the renderer could not be sent the stop, in which
    /// case the stream is closed and the error is reported.
    pub(super) fn park_driver(&mut self) -> bool {
        self.observe_clock_adoption();
        self.external_clock.pending = None;
        self.external_clock.last_queued = None;
        let Some(mut driver) = self.driver.take() else {
            return true;
        };
        let controller = driver.controller();
        controller.cancel_external_clock();
        if let Some(take) = &self.session_performance {
            controller.stop_session_capture(take.ticket);
        } else {
            // Stop also disables monitoring in the renderer, so one
            // guaranteed command covers the whole parked state.
            #[cfg(test)]
            let stopped = if TEST_REJECT_PARK_STOP.with(|reject| reject.get()) {
                false
            } else {
                controller.immediate(EngineCommand::Stop).is_ok()
            };
            #[cfg(not(test))]
            let stopped = controller.immediate(EngineCommand::Stop).is_ok();
            if !stopped {
                // Never retain a stream whose stop command was rejected: close
                // the device instead and report the failed handover.
                drop(driver);
                self.error = Some(
                    "could not queue the stop command on the audio engine; closed the output stream."
                        .into(),
                );
                self.sync_live_midi();
                return false;
            }
        }
        controller.collect_retired();
        let callbacks_at_park = driver.telemetry().callbacks.load(Ordering::Relaxed);
        self.parked_driver = Some(ParkedDriver {
            driver,
            parked_at: Instant::now(),
            callbacks_at_park,
            buffer_frames: self.buffer_frames,
        });
        self.sync_live_midi();
        true
    }

    /// Forget every open stream, e.g. after a stall or a device change.
    pub(super) fn drop_all_drivers(&mut self) {
        self.keep_plugin_states();
        // A Session take keeps its own stop and trace order below.
        if self.session_performance.is_none()
            && !self.audio_health.stream_stalled
            && let Some(driver) = self.driver.as_mut()
        {
            driver.fade_out();
        }
        if self.session_performance.is_some() {
            // The take retains telemetry and trace readers after stream teardown.
            // Stop the callback before reading its final scene and trace state.
            self.driver = None;
            self.parked_driver = None;
            self.finish_session_performance_after_stream_loss();
        } else {
            self.poll_performance_scene();
            self.driver = None;
            self.parked_driver = None;
        }
        self.external_clock.pending = None;
        self.external_clock.last_queued = None;
        self.pending_driver_handover = None;
        self.pending_performance_scene = None;
        self.spatial_ui.readers.clear();
        self.spatial_ui.resident_bytes = 0;
        self.spatial_ui.previous_bytes = 0;
        self.spatial_ui.workload_frames = 0;
        self.settings.confirmed_input_calibrations.clear();
        self.sync_live_midi();
    }

    /// Reuse the parked stream when it is alive and matches; otherwise open a
    /// new one. The returned driver plays `graph`, stopped, ready for Seek/Play.
    /// `jack` is the server's graph when the caller has just read it.
    pub(super) fn acquire_driver(
        &mut self,
        graph: daw_engine::AudioGraph,
        config: &DriverConfig,
        jack: Option<JackGraph>,
    ) -> Result<AudioDriver, String> {
        if let Some(lost) = &self.audio_health.lost_device {
            // A missing output is not the new buffer's fault.
            self.audio_health.buffer_trial = None;
            return Err(lost.refusal());
        }
        self.audio_health.jack_line = None;
        let mut line = None;
        let mut graph = graph;
        let spatial = SpatialGraphUi::take(&mut graph);
        if let Some(parked) = self.parked_driver.take() {
            let callbacks = parked.driver.telemetry().callbacks.load(Ordering::Relaxed);
            let alive = callbacks > parked.callbacks_at_park
                || parked.parked_at.elapsed() < Duration::from_millis(250);
            let healthy = !parked.driver.telemetry().health.stopped();
            let route = parked
                .driver
                .info()
                .jack_route
                .as_ref()
                .filter(|_| alive && healthy && config.backend_preference == Backend::Jack);
            let links = route.and_then(|route| {
                let server = jack.or_else(JackGraph::open)?;
                Some((route, jack_links(route, &server, true)))
            });
            let (moved, outdated) = match links {
                Some((_, JackLinks::Moved(words))) => {
                    line = Some(words);
                    (true, false)
                }
                // Only a new stream links itself to a port that has come since.
                Some((route, JackLinks::Hold)) => (false, route.peer_clients().is_empty()),
                Some((route, JackLinks::Loose(clients))) => {
                    line = Some(format!("linked to \"{clients}\" again."));
                    self.audio_health.jack_output_to_restore = Some(route.clone());
                    (false, true)
                }
                // A port is still away. The stream reports it as it plays.
                Some((_, JackLinks::Broken(..))) | None => (false, false),
            };
            if !alive || !healthy || moved || outdated {
                self.settings.confirmed_input_calibrations.clear();
            }
            if alive
                && healthy
                && !outdated
                && !self.audio_health.stream_stalled
                && parked.buffer_frames == config.buffer_frames
                // The parked stream must be the requested backend itself, not
                // a fallback that happened to open: a fallback is retried on
                // the next Play instead of being adopted silently.
                && parked_route_matches(
                    config.backend_preference,
                    &parked.driver.info().backend,
                    parked.driver.fallback_reason(),
                )
                && parked.driver.info().sample_rate == config.sample_rate
                && config.device_id.as_ref().is_none_or(|id| parked.driver.info().device_id == id.to_string())
            {
                if let Err(error) = parked.driver.check_spatial_workload(spatial.workload) {
                    self.parked_driver = Some(parked);
                    return Err(error.to_string());
                }
                let mut driver = parked.driver;
                match driver.replace_graph(graph) {
                    Ok(()) => {
                        self.seed_master_monitor_for_driver(&mut driver)?;
                        self.spatial_ui.activate(spatial, true);
                        self.tell_jack_links(line);
                        return Ok(driver);
                    }
                    Err(returned) => graph = *returned,
                }
            }
        }
        let mut driver = self.open_playback_route(graph, config)?;
        self.seed_master_monitor_for_driver(&mut driver)?;
        self.spatial_ui.activate(spatial, false);
        self.tell_jack_links(line);
        Ok(driver)
    }

    /// Say what became of the links that were not as Rusty left them.
    fn tell_jack_links(&mut self, line: Option<String>) {
        self.audio_health.jack_loose = None;
        if let Some(line) = &line {
            self.status.clone_from(line);
        }
        self.audio_health.jack_line = line;
    }

    pub(super) fn open_playback_route(
        &mut self,
        graph: daw_engine::AudioGraph,
        config: &DriverConfig,
    ) -> Result<AudioDriver, String> {
        let opened = start_stream(graph, config);
        let driver = self.judge_buffer_trial(config, opened)?;
        // A fresh, open stream supersedes a previous stall or panic report.
        self.audio_health.engine_failed = false;
        self.audio_health.stream_stalled = false;
        self.audio_health.logged_stall = false;
        self.audio_health.callback_watch = None;
        if let Some(previous) = &self.audio_health.jack_output_to_restore {
            let current = driver
                .info()
                .jack_route
                .as_ref()
                .ok_or("cannot reopen the previous jack playback route")?;
            current.restore(previous, false)?;
            self.audio_health.jack_output_to_restore = None;
        }
        if config.backend_preference == Backend::Jack {
            self.audio_health.pinned_output = None;
        }
        // The new engine has not received the previous engine's monitor
        // command, even when the controls themselves have not changed.
        self.mastering.sent_monitor = None;
        Ok(driver)
    }

    /// Open a silent stream once at startup so the first Play reuses it.
    pub(super) fn warm_output_once(&mut self) {
        if self.output_warm_attempted
            || self.engine_is_lost()
            || self.playing
            || self.publication_rebuild_job.is_some()
            || self.publication_rebuild_needed
            || self.deferred_publication_refresh.is_some()
            || self.settings.calibration_job.is_some()
            || self.audio_health.lost_device.is_some()
        {
            return;
        }
        self.output_warm_attempted = true;
        if self.driver.is_some() || self.parked_driver.is_some() || self.audio_take_present() {
            return;
        }
        if self.follows_stream_rate() {
            let rate = self.play_sample_rate();
            if rate != self.sample_rate {
                self.switch_sample_rate(rate);
            }
        }
        let graph = daw_engine::process::shared(|| {
            let mut builder = GraphBuilder::new(self.sample_rate);
            builder.add_node(NodeSpec::master(MASTER_ID));
            builder.build()
        });
        let Ok(graph) = graph else {
            return;
        };
        let config = self.driver_config();
        // Best effort: if no device is available the first Play reports it.
        if let Ok(driver) = self.open_playback_route(graph, &config) {
            let callbacks_at_park = driver.telemetry().callbacks.load(Ordering::Relaxed);
            self.parked_driver = Some(ParkedDriver {
                driver,
                parked_at: Instant::now(),
                callbacks_at_park,
                buffer_frames: self.buffer_frames,
            });
        }
    }

    /// Free graphs the audio callback has swapped out. Called every frame.
    pub(super) fn collect_retired_graphs(&mut self) {
        let mut retired = 0;
        if let Some(driver) = self.driver.as_mut() {
            retired += driver.controller().collect_retired();
        }
        if let Some(parked) = self.parked_driver.as_mut() {
            retired += parked.driver.controller().collect_retired();
        }
        if retired != 0 {
            self.spatial_ui.previous_bytes = 0;
        }
    }
}

#[cfg(test)]
#[path = "studio_output_tests.rs"]
mod output_tests;
