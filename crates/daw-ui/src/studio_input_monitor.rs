// SPDX-License-Identifier: GPL-3.0-or-later
// The MON switch: whether an audio track's live input is returned through its
// channel. ARM only chooses what is recorded. The switch belongs to the open
// session, is never saved, and is tied to the exact input it was turned on
// for, so no other path can bring a live return back by itself.

use super::*;

/// The input a MON switch was turned on for.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MonitoredInput {
    pub(super) tap: Option<AudioInputTap>,
    pub(super) id: Option<String>,
    pub(super) label: Option<String>,
    pub(super) channels: RecordInputChannels,
    /// The device behind the route once discovery has named it. An auto route
    /// that resolves to another device is a different input.
    pub(super) device: Option<cpal::DeviceId>,
}

/// Tracks whose live input the user asked to hear.
#[derive(Debug, Default)]
pub(super) struct InputMonitors(pub(super) HashMap<u64, MonitoredInput>, bool);

impl InputMonitors {
    /// Whether this track's live input may reach any output, send or tap.
    /// Comparing the route here covers every way it can change, undo included.
    pub(super) fn live(&self, track: &Track) -> bool {
        track.kind == TrackKind::Audio
            && track.input_tap != Some(AudioInputTap::Master)
            && self.0.get(&track.id).is_some_and(|input| {
                input.tap == track.input_tap
                    && input.id == track.record_input_id
                    && input.label == track.record_input
                    && input.channels == track.record_input_channels
            })
    }
}

/// The MON key. Returns true when pressed.
pub(super) fn input_monitor_key(
    ui: &mut egui::Ui,
    place: &'static str,
    track: &Track,
    on: bool,
    size: Vec2,
) -> bool {
    let help = if track.input_tap == Some(AudioInputTap::Master) {
        "the master mix is already audible, so it has no live return."
    } else if on {
        "you hear this input through the track. click to stop hearing it. recording continues."
    } else {
        "hear this input through the track. it never changes what is recorded. use headphones near a mic."
    };
    eg_key(ui, (place, track.id), size, "MON", on, EgKeyStyle::Toggle)
        .help("MONITOR", help)
        .clicked()
}

impl Studio {
    #[cfg(test)]
    pub(super) fn input_monitored(&self, track_id: u64) -> bool {
        self.project
            .tracks
            .iter()
            .any(|track| track.id == track_id && self.input_monitors.live(track))
    }

    pub(super) fn any_input_monitored(&self) -> bool {
        self.project
            .tracks
            .iter()
            .any(|track| self.input_monitors.live(track))
    }

    /// An audio input is open on purpose: to be recorded or to be heard.
    pub(super) fn any_audio_input_wanted(&self) -> bool {
        self.any_input_monitored()
            || self
                .project
                .tracks
                .iter()
                .any(|track| track.kind == TrackKind::Audio && track.armed)
    }

    /// Another track takes its input from this one, so the live edge between
    /// them exists only while this track is monitored.
    fn input_is_tapped(&self, track_id: u64) -> bool {
        self.project.tracks.iter().any(|track| {
            matches!(track.input_tap, Some(AudioInputTap::Track { track_id: source, .. }) if source == track_id)
        })
    }

    /// Turn a track's live return on or off. A gain ramp: playback, the
    /// project and a running take are untouched.
    pub(super) fn toggle_input_monitor(&mut self, track_id: u64) {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Audio)
        else {
            return;
        };
        let name = track.name.clone();
        let on = self.input_monitors.live(track);
        if !on {
            let refusal = if track.input_tap == Some(AudioInputTap::Master) {
                Some("the master mix is already audible.".to_owned())
            } else if self.view == View::Arrangement && track.frozen.is_some() {
                Some("unfreeze the track before monitoring it in arrangement.".into())
            } else if self.settings.calibration_job.is_some() {
                Some("finish the latency measurement before monitoring.".into())
            } else if let Some(lost) = &self.audio_health.lost_device {
                Some(format!("reconnect {} before monitoring.", lost.label))
            } else if track.input_tap.is_none()
                && matches!(self.capture_devices, Some((_, Ok(_))))
                && self.track_capture_settings(Some(track_id)).is_err()
            {
                Some(format!(
                    "reconnect {}, or choose another input for {name}.",
                    track.record_input.as_deref().unwrap_or("an interface")
                ))
            } else {
                None
            };
            if let Some(refusal) = refusal {
                self.error = Some(refusal);
                return;
            }
        }
        let tapped = self.input_is_tapped(track_id);
        if tapped && self.audio_take_present() {
            self.status = "stop the take before changing its source monitoring".into();
            return;
        }
        self.audio_health.inputs_held = false;
        if on {
            self.input_monitors.0.remove(&track_id);
            self.status = format!("{name} • live input off");
        } else {
            let device = self
                .track_capture_settings(Some(track_id))
                .ok()
                .map(|(source, _)| source.id.clone());
            let track = &self.project.tracks[self
                .project
                .tracks
                .iter()
                .position(|track| track.id == track_id)
                .unwrap_or_default()];
            self.input_monitors.0.insert(
                track_id,
                MonitoredInput {
                    tap: track.input_tap,
                    id: track.record_input_id.clone(),
                    label: track.record_input.clone(),
                    channels: track.record_input_channels,
                    device: device.filter(|_| track.input_tap.is_none()),
                },
            );
            self.status = format!("{name} • live input on");
        }
        self.push_input_monitors();
        self.ensure_input_monitoring();
    }

    /// Ramp the monitor nodes and their send routes. Not a project edit.
    fn push_input_monitors(&mut self) {
        self.update_mixer_faders();
        self.push_mixer_routes();
    }

    /// Turn live returns off without asking: lost audio, another project,
    /// another driver. Only the user turns them on again.
    pub(super) fn clear_input_monitors(&mut self) {
        if self.input_monitors.0.is_empty() {
            return;
        }
        self.input_monitors.0.clear();
        self.push_input_monitors();
    }

    pub(super) fn clear_input_monitor(&mut self, track_id: u64) {
        if self.input_monitors.0.remove(&track_id).is_some() {
            self.push_input_monitors();
        }
    }

    /// Detach the old ring before a different idle capture can write into it.
    /// A graph that is still fading out retains its old Arc and cannot hear
    /// frames from the replacement. The next graph uses the fresh ring.
    pub(super) fn isolate_idle_monitor_ring(&mut self, track_id: u64) {
        if self.track_monitors.remove(&track_id).is_some() {
            self.input_monitors.1 = true;
        }
    }

    /// Rebuild the graph with MON off and the replacement ring. Do not disturb
    /// a running take or Session performance; keep the refresh pending.
    pub(super) fn refresh_monitor_input_graph(&mut self) {
        if !self.input_monitors.1
            || self.audio_take_present()
            || self.midi_take_present()
            || self.session_performance.is_some()
        {
            return;
        }
        self.input_monitors.1 = false;
        if self.driver.is_some() {
            self.restart_for_edit();
        }
    }

    /// Drop every MON whose input changed, vanished or failed. A running take
    /// keeps going; its own faults are reported by the recorder.
    pub(super) fn retire_failed_input_monitors(&mut self) {
        if self.input_monitors.0.is_empty() {
            return;
        }
        let mut dropped = Vec::new();
        let mut reasons = Vec::new();
        let mut resolved = Vec::new();
        let mut changed_sources = Vec::new();
        for (&id, input) in &self.input_monitors.0 {
            let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .filter(|track| self.input_monitors.live(track))
            else {
                dropped.push(id);
                continue;
            };
            if let Some(tap) = track.input_tap {
                if matches!(tap, AudioInputTap::Track { track_id, .. }
                    if !self.project.tracks.iter().any(|track| track.id == track_id))
                {
                    dropped.push(id);
                }
                continue;
            }
            let label = track.record_input.as_deref().unwrap_or("the input");
            let probe_error = self
                .input_probes
                .get(&id)
                .and_then(|probe| probe.input.as_ref().err());
            let reason = if matches!(self.capture_devices, Some((_, Ok(_)))) {
                match self.track_capture_settings(Some(id)) {
                    Err(_) => {
                        changed_sources.push(id);
                        Some(format!("{label} is not connected"))
                    }
                    Ok((source, _))
                        if input
                            .device
                            .as_ref()
                            .is_some_and(|device| *device != source.id) =>
                    {
                        changed_sources.push(id);
                        Some(format!("the automatic input is now {}", source.label))
                    }
                    Ok((source, _)) => {
                        if input.device.is_none() {
                            resolved.push((id, source.id.clone()));
                        }
                        probe_error.map(|error| format!("{label} stopped: {error}"))
                    }
                }
            } else {
                probe_error.map(|error| format!("{label} stopped: {error}"))
            };
            #[cfg(feature = "native-pipewire")]
            let reason = reason.or_else(|| {
                self.current_audio_driver()
                    .and_then(AudioDriver::pipewire_capture)
                    .filter(|capture| !capture.available())
                    .map(|_| format!("{label} stopped"))
            });
            if let Some(reason) = reason {
                dropped.push(id);
                reasons.push(format!("{} live input off: {reason}.", track.name));
            }
        }
        for (id, device) in resolved {
            if let Some(input) = self.input_monitors.0.get_mut(&id) {
                input.device = Some(device);
            }
        }
        if dropped.is_empty() {
            return;
        }
        for id in dropped {
            self.input_monitors.0.remove(&id);
        }
        let recording_tracks = self.recording_lane_track_ids();
        for id in changed_sources {
            if !recording_tracks.contains(&id) {
                self.isolate_idle_monitor_ring(id);
            }
        }
        self.push_input_monitors();
        if !reasons.is_empty() {
            let message = format!("{} press mon to hear it again.", reasons.join(" "));
            // Never cover a loss or save error with the milder news.
            if self.error.is_none() {
                self.error = Some(message);
            } else {
                self.status = message;
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_input_monitor_tests.rs"]
mod input_monitor_tests;
