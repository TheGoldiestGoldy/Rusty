// SPDX-License-Identifier: GPL-3.0-or-later
// A buffer change is a trial until a stream opens with it. If the stream does
// not open, or the backend does not take the size, the last setting that had a
// working stream comes back and the user is told. The stream may open later
// than the change (stopped, plug-ins starting, a publication in flight), so the
// trial waits for whichever open comes first.

use super::*;
use daw_engine::driver::BufferSelection;

/// What a stream was asked to be, apart from its buffer. A later change to
/// this ends the trial: a failure is then not the buffer's alone.
#[derive(PartialEq)]
struct BufferRoute {
    backend: Backend,
    device: Option<cpal::DeviceId>,
    rate: Option<u32>,
}

/// A buffer change that no stream has confirmed yet.
pub(super) struct BufferTrial {
    frames: u32,
    route: BufferRoute,
    preference: PathBuf,
    previous_frames: u32,
    previous_saved: Option<u32>,
    #[cfg(feature = "native-pipewire")]
    previous_fixed_quantum: bool,
    /// The previous stream did not get its size either, so only a stream that
    /// does not open counts against the new one.
    previous_fell_short: bool,
    /// Playback was running and must run again after a restore.
    resume: bool,
    failure: Option<String>,
}

/// Why an open stream does not count as taking the requested size.
fn shortfall(info: &daw_engine::DriverInfo, fallback: Option<&str>) -> Option<String> {
    if let Some(reason) = fallback {
        return Some(format!("the chosen audio driver did not open ({reason})."));
    }
    match info.buffer_selection {
        BufferSelection::Unsupported { min, max, .. } => {
            Some(format!("the output offers {min}-{max} frames."))
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    /// Fake backend: a stream asked for one of these buffer sizes does not open.
    static TEST_REJECT_BUFFERS: std::cell::RefCell<Vec<u32>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The one place the control thread opens a playback stream.
pub(super) fn start_stream(
    graph: daw_engine::AudioGraph,
    config: &DriverConfig,
) -> Result<AudioDriver, String> {
    #[cfg(test)]
    if TEST_REJECT_BUFFERS.with(|sizes| sizes.borrow().contains(&config.buffer_frames)) {
        return Err(format!(
            "fake backend rejects {} frames",
            config.buffer_frames
        ));
    }
    AudioDriver::start(graph, config).map_err(|error| error.to_string())
}

impl Studio {
    fn buffer_route(&self, config: &DriverConfig) -> BufferRoute {
        BufferRoute {
            backend: config.backend_preference,
            device: config.device_id.clone(),
            rate: self.settings.preferred_sample_rate,
        }
    }

    /// Call after the preference is saved and before the old stream is
    /// dropped. `previous_saved` is what the preference held before.
    pub(super) fn begin_buffer_trial(
        &mut self,
        frames: u32,
        preference: &Path,
        previous_saved: Option<u32>,
    ) {
        let route = self.buffer_route(&self.driver_config());
        // An unconfirmed size is never a size to go back to.
        let earlier = self
            .audio_health
            .buffer_trial
            .take()
            .filter(|trial| trial.route == route);
        let trial = if let Some(earlier) = earlier {
            Some(BufferTrial {
                frames,
                resume: earlier.resume || self.playing,
                failure: None,
                ..earlier
            })
        } else {
            // With no working stream there is nothing to restore, and the new
            // size may be the user's repair.
            let stalled = self.audio_health.stream_stalled;
            self.current_audio_driver()
                .filter(|driver| {
                    let health = &driver.telemetry().health;
                    !stalled
                        && !health.panicked.load(Ordering::Acquire)
                        && !health.device_lost.load(Ordering::Acquire)
                })
                .map(|driver| BufferTrial {
                    frames,
                    route,
                    preference: preference.to_owned(),
                    previous_frames: self.buffer_frames,
                    previous_saved,
                    #[cfg(feature = "native-pipewire")]
                    previous_fixed_quantum: self.pipewire.fixed_quantum,
                    previous_fell_short: shortfall(driver.info(), driver.fallback_reason())
                        .is_some(),
                    resume: self.playing,
                    failure: None,
                })
        };
        self.audio_health.buffer_trial = trial;
    }

    /// The result of opening a playback stream. A stream that did not take the
    /// size under trial is closed and reported as a failure.
    pub(super) fn judge_buffer_trial(
        &mut self,
        config: &DriverConfig,
        opened: Result<AudioDriver, String>,
    ) -> Result<AudioDriver, String> {
        let route = self.buffer_route(config);
        let Some(mut trial) = self.audio_health.buffer_trial.take() else {
            return opened;
        };
        if trial.route != route || trial.frames != config.buffer_frames {
            return opened;
        }
        let opened =
            opened.and_then(
                |driver| match shortfall(driver.info(), driver.fallback_reason()) {
                    Some(reason) if !trial.previous_fell_short => Err(reason),
                    _ => Ok(driver),
                },
            );
        if let Err(error) = &opened {
            trial.failure = Some(error.clone());
            self.audio_health.buffer_trial = Some(trial);
        }
        opened
    }

    /// Explicit Stop or Pause: a later restore must not start playback again,
    /// and the stopped warm-up may open the stream the trial is waiting for.
    pub(super) fn stop_during_buffer_trial(&mut self) {
        if let Some(trial) = &mut self.audio_health.buffer_trial {
            trial.resume = false;
            self.output_warm_attempted = false;
        }
    }

    /// Put back the last working buffer after a failed trial. Runs after the
    /// failed open has returned, and again each frame for a delayed one.
    pub(super) fn settle_buffer_trial(&mut self) {
        if self.publication_transaction_blocks_restart()
            || self.audio_take_active()
            || self.settings.calibration_job.is_some()
        {
            return;
        }
        let Some(BufferTrial {
            frames,
            preference,
            previous_frames,
            previous_saved,
            #[cfg(feature = "native-pipewire")]
            previous_fixed_quantum,
            resume,
            failure: Some(failure),
            ..
        }) = self
            .audio_health
            .buffer_trial
            .take_if(|trial| trial.failure.is_some())
        else {
            return;
        };
        let saved = match previous_saved {
            Some(saved) => save_buffer_frames(&preference, saved),
            None => fs::remove_file(&preference).map_err(|error| error.to_string()),
        };
        self.note_output_clock_reconfiguration("the audio buffer change failed.");
        self.input_probes.clear();
        self.buffer_frames = previous_frames;
        #[cfg(feature = "native-pipewire")]
        {
            self.pipewire.fixed_quantum = previous_fixed_quantum;
        }
        self.settings.calibration_status =
            Some("buffer change failed; confirm or measure this route's offset.".into());
        self.drop_all_drivers();
        self.error = None;
        if resume && !self.playing {
            let visible = self.view;
            self.view = self.playback_view;
            self.start_playback_with_sources(false);
            self.view = visible;
        } else {
            self.restart_for_edit();
        }
        if !self.playing && self.current_audio_driver().is_none() {
            self.output_warm_attempted = false;
            self.warm_output_once();
        }
        #[cfg(feature = "native-pipewire")]
        let server_managed = self.backend == Backend::PipeWire && !self.pipewire.fixed_quantum;
        #[cfg(not(feature = "native-pipewire"))]
        let server_managed = false;
        let restored = if server_managed {
            "the server-managed buffer".to_owned()
        } else {
            format!("{previous_frames} frames")
        };
        let failure = failure.trim_end_matches('.');
        let mut message = format!(
            "could not change the buffer to {frames} frames: {failure}. {restored} is back. try another size."
        );
        if self.current_audio_driver().is_none() {
            message.push_str(" the audio output has not reopened.");
        }
        if let Err(error) = saved {
            message.push_str(&format!(" the saved setting was not restored: {error}."));
        }
        if let Some(error) = self.error.take() {
            message.push_str(&format!(" {error}"));
        }
        self.error = Some(message);
        self.status = "buffer change failed".into();
    }
}

#[cfg(test)]
#[path = "studio_buffer_change_tests.rs"]
mod buffer_change_tests;
