// SPDX-License-Identifier: GPL-3.0-or-later
//! Automatic meters and monitors. Only the worker waits for the audio helper,
//! device and JACK connections. The window adopts a stream on a later frame.

use super::studio_recording::CAPTURE_OPEN_TIMEOUT;
use super::*;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};

pub(super) const QUEUED_BEHIND_INPUT: &str =
    "record queued • waiting for the input • stop or escape to cancel";

pub(super) struct OpeningInput {
    project: u64,
    track: u64,
    source: cpal::DeviceId,
    physical_channels: usize,
    channels: InputChannelMap,
    rate: u32,
    buffer_frames: u32,
    monitor: Arc<RecordingMonitor>,
    result: Option<Receiver<Result<CaptureInput, String>>>,
    worker: std::thread::JoinHandle<()>,
}

impl OpeningInput {
    fn current(&self, studio: &Studio) -> bool {
        self.project == studio.project_generation
            && self.rate == studio.sample_rate
            && self.buffer_frames == studio.buffer_frames
            && studio
                .track_monitors
                .get(&self.track)
                .is_some_and(|ring| Arc::ptr_eq(ring, &self.monitor))
            && !(self.source.host() == cpal::HostId::Jack
                && studio.audio_health.missing_jack_capture.is_some())
            && studio
                .track_capture_settings(Some(self.track))
                .is_ok_and(|(source, channels)| {
                    self.source == source.id
                        && self.physical_channels == source.channels
                        && self.channels == channels
                })
    }
}

fn input_sources_may_alias(first: &cpal::DeviceId, second: &cpal::DeviceId) -> bool {
    if first == second {
        return true;
    }
    // ALSA direct IDs and PulseAudio source IDs can name the same physical
    // card, but discovery does not expose a stable cross-backend card key.
    // Reject the overlap conservatively while either exclusive ALSA open is
    // still being established.
    matches!(
        (first.host(), second.host()),
        (cpal::HostId::Alsa, cpal::HostId::Alsa)
            | (cpal::HostId::Alsa, cpal::HostId::PulseAudio)
            | (cpal::HostId::PulseAudio, cpal::HostId::Alsa)
    )
}

impl Studio {
    pub(super) fn opening_input_for(&self, id: u64) -> bool {
        self.audio_health
            .input_opening
            .as_ref()
            .is_some_and(|job| job.track == id && job.result.is_some())
    }

    pub(super) fn cancel_input_open(&mut self, track: u64) {
        if let Some(job) = &mut self.audio_health.input_opening
            && job.track == track
            && job.result.take().is_some()
        {
            // No other input may write into the ring the worker still owns.
            self.isolate_idle_monitor_ring(track);
        }
    }

    pub(super) fn clear_input_probes(&mut self) {
        if let Some(job) = &self.audio_health.input_opening {
            self.cancel_input_open(job.track);
        }
        self.input_probes.clear();
    }

    /// Whether a take on `source` must wait for an input that is opening. A
    /// cancelled worker still owns its device until it has exited.
    pub(super) fn input_open_blocks(&self, source: &cpal::DeviceId, targets: &[u64]) -> bool {
        self.audio_health.input_opening.as_ref().is_some_and(|job| {
            input_sources_may_alias(&job.source, source) || targets.contains(&job.track)
        })
    }

    /// Never race an exclusive open, or start a take late on a different
    /// route.
    pub(super) fn input_open_conflicts(&mut self, source: &CaptureSource, targets: &[u64]) -> bool {
        if self.input_open_blocks(&source.id, targets) {
            self.error =
                Some("the input is still opening. press record again when it is ready.".into());
            self.status = "recording not started".into();
            return true;
        }
        false
    }

    /// A meter may still be opening the input this take needs. Keep the press
    /// and start when the input is free. Returns false when nothing is in the
    /// way.
    pub(super) fn queue_recording_behind_input(
        &mut self,
        tracks: &[u64],
        arm: Option<u64>,
    ) -> bool {
        // A track tap records what another track plays and opens no input.
        let tapped = self
            .project
            .tracks
            .iter()
            .any(|track| tracks.contains(&track.id) && track.input_tap.is_some());
        let blocked = !tapped
            && tracks.iter().any(|&id| {
                self.track_capture_settings(Some(id))
                    .is_ok_and(|(source, _)| self.input_open_blocks(&source.id, tracks))
            });
        if !blocked {
            return false;
        }
        self.error = None;
        if let Some(intent) = self.record_intent(tracks, arm) {
            self.clear_publication_failure();
            self.pending_queued_resume = Some(intent);
            self.status = QUEUED_BEHIND_INPUT.into();
            self.schedule_queued_media_preparation();
        }
        true
    }

    /// Whether the waiting take still needs an input that a meter is opening.
    pub(super) fn queued_take_awaits_input(&self) -> bool {
        self.pending_queued_resume.as_ref().is_some_and(|intent| {
            let tracks: Vec<u64> = intent
                .targets
                .iter()
                .map(|target| target.track_id)
                .collect();
            intent
                .targets
                .iter()
                .any(|target| self.input_open_blocks(&target.source_id, &tracks))
        })
    }

    /// An input that never opens must not start a take minutes later.
    pub(super) fn expire_queued_take(&mut self) {
        let waited_out = self
            .pending_queued_resume
            .as_ref()
            .is_some_and(|intent| intent.ready_since.elapsed() >= CAPTURE_OPEN_TIMEOUT);
        if waited_out && self.queued_take_awaits_input() {
            self.cancel_pending_queued_recording(Some(
                "queued recording canceled: the input did not open within 2 seconds, so the new take did not start.",
            ));
        }
    }

    pub(super) fn begin_input_open(
        &mut self,
        track: u64,
        source: &CaptureSource,
        channels: InputChannelMap,
    ) -> Result<(), String> {
        let saved = self
            .audio_health
            .jack_capture_to_restore
            .get(&track)
            .cloned();
        let rate = self.sample_rate;
        let frames = self.buffer_frames;
        let device = source.clone();
        self.spawn_input_open(track, source, channels, move |monitor| {
            let input = CaptureInput::open_with(
                &device,
                channels,
                rate,
                frames,
                monitor,
                daw_engine::process::engine_for_probe,
            )?;
            input.stream.restore_jack_route(saved.as_ref())?;
            Ok(input)
        })
    }

    pub(super) fn spawn_input_open(
        &mut self,
        track: u64,
        source: &CaptureSource,
        channels: InputChannelMap,
        open: impl FnOnce(Arc<RecordingMonitor>) -> Result<CaptureInput, String> + Send + 'static,
    ) -> Result<(), String> {
        let monitor = Arc::clone(
            self.track_monitors
                .entry(track)
                .or_insert_with(RecordingMonitor::shared),
        );
        let ring = Arc::clone(&monitor);
        // Rendezvous: if the window cancels, even an already completed
        // stream is dropped by the worker, not by a receiver on the window.
        let (sender, receiver) = sync_channel(0);
        let worker = std::thread::Builder::new()
            .name("rusty-input-open".into())
            .spawn(move || {
                let _ = sender.send(open(ring));
            })
            .map_err(|error| format!("could not open the input: {error}"))?;
        self.audio_health.input_opening = Some(OpeningInput {
            project: self.project_generation,
            track,
            source: source.id.clone(),
            physical_channels: source.channels,
            channels,
            rate: self.sample_rate,
            buffer_frames: self.buffer_frames,
            monitor,
            result: Some(receiver),
            worker,
        });
        Ok(())
    }

    pub(super) fn poll_input_open(
        &mut self,
        ctx: &egui::Context,
        wanted: &[u64],
        recording: &[u64],
    ) {
        let Some(mut job) = self.audio_health.input_opening.take() else {
            return;
        };
        let track = job.track;
        if job.result.is_some()
            && (!wanted.contains(&track)
                || recording.contains(&track)
                || self.engine_is_lost()
                || !job.current(self))
        {
            job.result = None;
            self.isolate_idle_monitor_ring(track);
        }
        let Some(result) = &job.result else {
            if !job.worker.is_finished() {
                self.audio_health.input_opening = Some(job);
                repaint::after(ctx, repaint::MOTION);
            }
            return;
        };
        let input = match result.try_recv() {
            Ok(input) => input,
            Err(TryRecvError::Empty) => {
                self.audio_health.input_opening = Some(job);
                return;
            }
            Err(TryRecvError::Disconnected) => Err("the input stopped while opening".into()),
        };
        if let Ok(input) = &input
            && let Some(route) = input.stream.jack_route()
        {
            self.audio_health
                .jack_capture_to_restore
                .insert(track, route);
        }
        self.input_probes.insert(
            track,
            InputProbe {
                source_id: job.source,
                channels: job.channels,
                rate: job.rate,
                input,
                attempted_at: Instant::now(),
            },
        );
    }
}

#[cfg(test)]
#[path = "studio_input_open_tests.rs"]
mod input_open_tests;
