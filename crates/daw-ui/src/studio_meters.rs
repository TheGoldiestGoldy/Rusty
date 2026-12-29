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

/// Everything the on-screen meters and the scope remember between frames.
pub(super) struct MeterState {
    master_left: EgMeter,
    master_right: EgMeter,
    /// Peak ballistics per track id.
    tracks: HashMap<u64, EgMeter>,
    /// RMS ballistics per track id.
    track_rms: HashMap<u64, EgMeter>,
    /// Tracks whose clip LED is latched.
    track_clips: HashSet<u64>,
    /// Latched master clip LED.
    master_clip: bool,
    loudness: daw_engine::MasterLoudness,
    needs_repaint: bool,
    scope_buffer: Vec<f32>,
    /// `scope_buffer` resampled to the scope's width (reused).
    scope_samples: Vec<f32>,
    pub(super) native_scope: NativeScopeState,
}

impl Default for MeterState {
    fn default() -> Self {
        Self {
            master_left: EgMeter::default(),
            master_right: EgMeter::default(),
            tracks: HashMap::new(),
            track_rms: HashMap::new(),
            track_clips: HashSet::new(),
            master_clip: false,
            loudness: daw_engine::MasterLoudness::default(),
            needs_repaint: false,
            scope_buffer: vec![0.0; MASTER_SCOPE_SAMPLES],
            scope_samples: Vec::with_capacity(512),
            native_scope: NativeScopeState::default(),
        }
    }
}

impl MeterState {
    /// Read the latest block peaks and RMS and advance every track meter's
    /// ballistics. A peak at 0 dBFS latches the strip's clip LED until the
    /// user clicks it. `telemetry` is `None` when no driver is running.
    pub(super) fn update(
        &mut self,
        telemetry: Option<&EngineTelemetry>,
        tracks: &[daw_core::Track],
        view: View,
        dt: f32,
    ) {
        self.needs_repaint = false;
        let (peaks, rms, clips): (HashMap<u32, f32>, HashMap<u32, f32>, HashMap<u32, f32>) =
            telemetry
                .map(|telemetry| {
                    (
                        telemetry.node_peaks.iter().collect(),
                        telemetry.node_rms.iter().collect(),
                        telemetry.node_clips.iter().collect(),
                    )
                })
                .unwrap_or_default();
        self.refresh_loudness(telemetry);
        let live = telemetry.is_some();
        let mut active = false;
        for track in tracks {
            let nodes = Studio::track_meter_nodes(track, view);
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
            let meter = self.tracks.entry(track.id).or_default();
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
            let meter = self.track_rms.entry(track.id).or_default();
            meter.update(eg_meter_position(level), dt);
            active |= !meter.is_idle();
        }
        self.tracks
            .retain(|id, _| tracks.iter().any(|track| track.id == *id));
        self.track_rms
            .retain(|id, _| tracks.iter().any(|track| track.id == *id));
        self.track_clips
            .retain(|id| tracks.iter().any(|track| track.id == *id));
        if active {
            self.needs_repaint = true;
        }
    }

    /// Read the live master loudness/true peak and latch the master clip LED.
    fn refresh_loudness(&mut self, telemetry: Option<&EngineTelemetry>) {
        let Some(telemetry) = telemetry else {
            // A lost or parked driver must not leave the last LUFS/TP reading
            // frozen on screen while the peak meters read silence.
            self.loudness = daw_engine::MasterLoudness::default();
            return;
        };
        let before = self.loudness;
        self.loudness = telemetry.master_loudness();
        if self.loudness != before {
            self.needs_repaint = true;
        }
        if telemetry.master_clip.load(Ordering::Relaxed) {
            self.master_clip = true;
        }
    }

    /// Advance both master meters and return the left/right peaks.
    pub(super) fn update_master(
        &mut self,
        telemetry: Option<&EngineTelemetry>,
        dt: f32,
    ) -> (f32, f32) {
        let (left, right) = telemetry.map_or((0.0, 0.0), |telemetry| {
            (
                f32::from_bits(telemetry.current_peak_left_bits.load(Ordering::Relaxed)),
                f32::from_bits(telemetry.current_peak_right_bits.load(Ordering::Relaxed)),
            )
        });
        self.master_left.update(eg_meter_position(left), dt);
        self.master_right.update(eg_meter_position(right), dt);
        (left, right)
    }

    /// Fill the scope with `width` points of the newest master output, or
    /// leave it empty (flat centre line) without telemetry.
    pub(super) fn refresh_scope(&mut self, telemetry: Option<&EngineTelemetry>, width: usize) {
        self.scope_samples.clear();
        let Some(telemetry) = telemetry else {
            return;
        };
        telemetry.scope.read_latest(&mut self.scope_buffer);
        let last = self.scope_buffer.len().saturating_sub(1);
        let points = width.max(2);
        self.scope_samples
            .extend((0..points).map(|index| self.scope_buffer[index * last / (points - 1)]));
    }

    /// Forget the latched clip LEDs.
    pub(super) fn reset_clips(&mut self) {
        self.master_clip = false;
        self.track_clips.clear();
    }

    /// Drop the outgoing project's readings. The loudness reading, the repaint
    /// flag and the scope's scratch buffer are refreshed by the next frame.
    pub(super) fn reset_for_project(&mut self) {
        self.tracks.clear();
        self.track_rms.clear();
        self.track_clips.clear();
        self.master_left = EgMeter::default();
        self.master_right = EgMeter::default();
        self.master_clip = false;
        self.scope_samples.clear();
    }

    /// The track's peak meter, at rest when it has none.
    pub(super) fn track(&self, id: u64) -> EgMeter {
        self.tracks.get(&id).copied().unwrap_or_default()
    }

    /// The track's RMS meter, at rest when it has none.
    pub(super) fn rms(&self, id: u64) -> EgMeter {
        self.track_rms.get(&id).copied().unwrap_or_default()
    }

    /// Whether the track's clip LED is latched.
    pub(super) fn clipped(&self, id: u64) -> bool {
        self.track_clips.contains(&id)
    }

    /// The left and right master meters.
    pub(super) fn master(&self) -> (EgMeter, EgMeter) {
        (self.master_left, self.master_right)
    }

    /// Whether the master clip LED is latched.
    pub(super) fn master_clipped(&self) -> bool {
        self.master_clip
    }

    pub(super) fn loudness(&self) -> daw_engine::MasterLoudness {
        self.loudness
    }

    pub(super) fn scope(&self) -> &[f32] {
        &self.scope_samples
    }

    /// Whether the last `update` left something still moving.
    pub(super) fn needs_repaint(&self) -> bool {
        self.needs_repaint
    }

    pub(super) fn master_idle(&self) -> bool {
        self.master_left.is_idle() && self.master_right.is_idle()
    }

    /// The louder of the two master meters, for single-bar master readouts.
    pub(super) fn master_mono(&self) -> EgMeter {
        let (left, right) = self.master();
        if (right.level, right.peak) > (left.level, left.peak) {
            right
        } else {
            left
        }
    }

    #[cfg(test)]
    pub(super) fn master_right_mut(&mut self) -> &mut EgMeter {
        &mut self.master_right
    }

    #[cfg(test)]
    pub(super) fn set_track(&mut self, id: u64, meter: EgMeter) {
        self.tracks.insert(id, meter);
    }

    #[cfg(test)]
    pub(super) fn has_no_tracks(&self) -> bool {
        self.tracks.is_empty()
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

    /// Advance every track meter from the running driver's telemetry.
    pub(super) fn update_track_meters(&mut self, dt: f32) {
        let telemetry = self.driver.as_ref().map(|driver| &**driver.telemetry());
        self.meters
            .update(telemetry, &self.project.tracks, self.playback_view, dt);
    }

    /// Clear the latched clip flags in the engine and in the two local sets.
    pub(super) fn reset_clip_meters(&mut self) {
        let Some(driver) = self.driver.as_mut() else {
            self.meters.reset_clips();
            return;
        };
        match driver
            .controller()
            .immediate(EngineCommand::ResetClipMeters)
        {
            Ok(()) => self.meters.reset_clips(),
            Err(error) => {
                self.error = Some(format!("could not reset clip meters: {error:?}"));
            }
        }
    }

    /// Read the latest left/right output peaks and advance both master
    /// meters. Returns the peaks (0 when no driver is running).
    pub(super) fn update_master_meters(&mut self, dt: f32) -> (f32, f32) {
        let telemetry = self.driver.as_ref().map(|driver| &**driver.telemetry());
        self.meters.update_master(telemetry, dt)
    }

    /// Refill the scope trace from the newest master output when `show` is set.
    pub(super) fn refresh_master_scope(&mut self, width: usize, show: bool) {
        let driver = self.driver.as_ref().filter(|_| show);
        let telemetry = driver.map(|driver| &**driver.telemetry());
        self.meters.refresh_scope(telemetry, width);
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
        assert!(studio.meters.track(midi.id).is_idle());
    }

    #[test]
    fn a_new_project_resets_readings_and_keeps_loudness_repaint_and_scope_buffer() {
        let mut meters = MeterState::default();
        meters.tracks.insert(1, EgMeter::default());
        meters.track_rms.insert(1, EgMeter::default());
        meters.track_clips.insert(1);
        meters.master_left.update(0.7, 0.016);
        meters.master_right.update(0.7, 0.016);
        meters.master_clip = true;
        meters.scope_samples.push(0.5);
        meters.loudness.true_peak = 0.5;
        meters.needs_repaint = true;
        meters.scope_buffer[0] = 0.25;

        meters.reset_for_project();

        // Reset.
        assert!(meters.tracks.is_empty());
        assert!(meters.track_rms.is_empty());
        assert!(!meters.clipped(1));
        assert!(meters.master_idle());
        assert!(!meters.master_clipped());
        assert!(meters.scope().is_empty());
        // Kept.
        assert_eq!(meters.loudness().true_peak, 0.5);
        assert!(meters.needs_repaint());
        assert_eq!(meters.scope_buffer[0], 0.25);
    }
}
