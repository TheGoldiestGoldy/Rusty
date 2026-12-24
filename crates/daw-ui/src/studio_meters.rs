// SPDX-License-Identifier: GPL-3.0-or-later
// Track meters fed by the engine's per-node block peaks (EngineTelemetry::
// node_peaks). A track's level is the loudest of the graph nodes it owns, so a
// meter only moves when that track really produces output. Nothing is simulated.

use super::*;

/// Samples of master output the top-bar scope shows (decimated by 4 in the
/// engine, so about 43 ms at 48 kHz).
pub(super) const MASTER_SCOPE_SAMPLES: usize = 512;

/// Hover text for the L/R output meter.
pub(super) fn master_peak_help(left: f32, right: f32) -> String {
    let level = |peak: f32| {
        if peak > 0.0 {
            format!("{:.1} dBFS", 20.0 * peak.log10())
        } else {
            "silent".to_owned()
        }
    };
    if left <= 0.0 && right <= 0.0 {
        "master output peak, left and right: silent.".to_owned()
    } else {
        format!(
            "master output peak, left and right: l {}, r {}.",
            level(left),
            level(right)
        )
    }
}

impl Studio {
    /// Graph nodes whose post-fader output belongs to `track`.
    pub(super) fn track_meter_nodes(track: &daw_core::Track, view: View) -> Vec<u32> {
        let mut nodes = Vec::new();
        match track.kind {
            TrackKind::Midi => {
                nodes.extend(
                    Self::track_midi_node(track.id)
                        .ok()
                        .map(|node| Self::rack_midi_fader_node(track, node)),
                );
                nodes.extend(Self::live_audio_bus_node(track.id).ok());
                if !track.session_slots.is_empty() {
                    nodes.extend(
                        Self::session_midi_node(track.id)
                            .ok()
                            .map(|node| Self::rack_midi_fader_node(track, node)),
                    );
                }
            }
            TrackKind::Group => nodes.extend(Self::group_node(track.id).ok()),
            TrackKind::Return => nodes.extend(Self::return_node(track.id).ok()),
            TrackKind::Audio
                if Self::audio_uses_insert_bus(track)
                    && (view == View::Session || track.frozen.is_none()) =>
            {
                nodes.extend(Self::live_audio_bus_node(track.id).ok());
            }
            _ => {
                // Arrangement lane and Session lane share this node id.
                nodes.extend(Self::track_audio_node(track.id).ok());
            }
        }
        nodes
    }

    /// Read the latest block peaks and RMS and advance every track meter's
    /// ballistics. A peak at 0 dBFS latches the strip's clip LED until the
    /// user clicks it.
    pub(super) fn update_track_meters(&mut self, dt: f32) {
        let (peaks, rms, clips): (HashMap<u32, f32>, HashMap<u32, f32>, HashMap<u32, f32>) = self
            .driver
            .as_ref()
            .map(|driver| {
                let telemetry = driver.telemetry();
                (
                    telemetry.node_peaks.iter().collect(),
                    telemetry.node_rms.iter().collect(),
                    telemetry.node_clips.iter().collect(),
                )
            })
            .unwrap_or_default();
        self.refresh_master_loudness();
        let live = self.driver.is_some();
        let mut active = false;
        for track in &self.project.tracks {
            let nodes = Self::track_meter_nodes(track, self.playback_view);
            if live
                && nodes
                    .iter()
                    .any(|node| clips.get(node).copied().unwrap_or(0.0) >= 0.5)
            {
                self.track_clips.insert(track.id);
            }
            let level = if live {
                nodes
                    .iter()
                    .filter_map(|node| peaks.get(node))
                    .fold(0.0_f32, |loudest, peak| loudest.max(*peak))
            } else {
                0.0
            };
            if level >= 1.0 {
                self.track_clips.insert(track.id);
            }
            let meter = self.track_meters.entry(track.id).or_default();
            meter.update(eg_meter_position(level), dt);
            active |= !meter.is_idle();
            let level = if live {
                nodes
                    .iter()
                    .filter_map(|node| rms.get(node))
                    .fold(0.0_f32, |loudest, peak| loudest.max(*peak))
            } else {
                0.0
            };
            let meter = self.track_rms_meters.entry(track.id).or_default();
            meter.update(eg_meter_position(level), dt);
            active |= !meter.is_idle();
        }
        let tracks = &self.project.tracks;
        self.track_meters
            .retain(|id, _| tracks.iter().any(|track| track.id == *id));
        self.track_rms_meters
            .retain(|id, _| tracks.iter().any(|track| track.id == *id));
        self.track_clips
            .retain(|id| tracks.iter().any(|track| track.id == *id));
        if active {
            self.meters_need_repaint = true;
        }
    }

    /// Read the live master loudness/true peak and latch the master clip LED.
    fn refresh_master_loudness(&mut self) {
        let Some(driver) = self.driver.as_ref() else {
            // A lost or parked driver must not leave the last LUFS/TP reading
            // frozen on screen while the peak meters read silence.
            self.master_loudness = daw_engine::MasterLoudness::default();
            return;
        };
        let before = self.master_loudness;
        let telemetry = driver.telemetry();
        self.master_loudness = telemetry.master_loudness();
        if self.master_loudness != before {
            self.meters_need_repaint = true;
        }
        if telemetry.master_clip.load(Ordering::Relaxed) {
            self.master_clip = true;
        }
    }

    /// Clear the latched clip flags in the engine and in the two local sets.
    pub(super) fn reset_clip_meters(&mut self) {
        let Some(driver) = self.driver.as_mut() else {
            self.master_clip = false;
            self.track_clips.clear();
            return;
        };
        match driver
            .controller()
            .immediate(EngineCommand::ResetClipMeters)
        {
            Ok(()) => {
                self.master_clip = false;
                self.track_clips.clear();
            }
            Err(error) => {
                self.error = Some(format!("could not reset clip meters: {error:?}"));
            }
        }
    }

    /// Read the latest left/right output peaks and advance both master
    /// meters. Returns the peaks (0 when no driver is running).
    pub(super) fn update_master_meters(&mut self, dt: f32) -> (f32, f32) {
        let (left, right) = self.driver.as_ref().map_or((0.0, 0.0), |driver| {
            let telemetry = driver.telemetry();
            (
                f32::from_bits(telemetry.current_peak_left_bits.load(Ordering::Relaxed)),
                f32::from_bits(telemetry.current_peak_right_bits.load(Ordering::Relaxed)),
            )
        });
        self.master_meter_left.update(eg_meter_position(left), dt);
        self.master_meter_right.update(eg_meter_position(right), dt);
        (left, right)
    }

    pub(super) fn master_meters_idle(&self) -> bool {
        self.master_meter_left.is_idle() && self.master_meter_right.is_idle()
    }

    /// The louder of the two master meters, for single-bar master readouts.
    pub(super) fn master_meter_mono(&self) -> EgMeter {
        let (left, right) = (self.master_meter_left, self.master_meter_right);
        if (right.level, right.peak) > (left.level, left.peak) {
            right
        } else {
            left
        }
    }

    /// Fill `scope_samples` with `width` points of the newest master output,
    /// or leave it empty (flat centre line) when there is nothing to show.
    pub(super) fn refresh_master_scope(&mut self, width: usize, show: bool) {
        self.scope_samples.clear();
        let Some(driver) = self.driver.as_ref().filter(|_| show) else {
            return;
        };
        driver.telemetry().scope.read_latest(&mut self.scope_buffer);
        let last = self.scope_buffer.len().saturating_sub(1);
        let points = width.max(2);
        self.scope_samples
            .extend((0..points).map(|index| self.scope_buffer[index * last / (points - 1)]));
    }

    #[cfg(test)]
    fn track_meter(&self, track_id: u64) -> EgMeter {
        self.track_meters
            .get(&track_id)
            .copied()
            .unwrap_or_default()
    }

    /// Format one live LUFS value for the master strip.
    pub(super) fn lufs_text(value: Option<f32>) -> String {
        value.map_or_else(|| "—".to_owned(), |value| format!("{value:.1}"))
    }

    /// True-peak text for the master strip.
    pub(super) fn true_peak_text(peak: f32) -> String {
        if peak > 0.0 {
            format!("{:.1}", 20.0 * peak.log10())
        } else {
            "-INF".to_owned()
        }
    }
}

#[cfg(test)]
mod track_meter_tests {
    use super::*;

    #[test]
    fn audio_tracks_meter_their_track_node_and_groups_their_bus() {
        let mut studio = Studio::with_sample_rate(44_100);
        let midi = studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .cloned()
            .expect("demo project has a MIDI track");
        let nodes = Studio::track_meter_nodes(&midi, View::Arrangement);
        assert!(nodes.contains(&Studio::track_midi_node(midi.id).unwrap()));

        studio.add_audio_track();
        let audio = studio.project.tracks.last().unwrap().clone();
        assert_eq!(
            Studio::track_meter_nodes(&audio, View::Arrangement),
            vec![Studio::track_audio_node(audio.id).unwrap()],
            "an audio track meters its one Arrangement node"
        );

        // Without a running driver every meter stays at rest.
        studio.update_track_meters(1.0 / 60.0);
        assert!(studio.track_meter(midi.id).is_idle());
    }
}
