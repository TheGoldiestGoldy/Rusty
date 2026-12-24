// SPDX-License-Identifier: GPL-3.0-or-later
// The MON switch: whether an audio track's live input is returned through its
// channel. ARM only chooses what is recorded. The switch belongs to the open
// session, is never saved, and is tied to the exact input it was turned on
// for, so no other path can bring a live return back by itself.

/// The input a MON switch was turned on for.
#[derive(Clone, Debug, PartialEq)]
struct MonitoredInput {
    tap: Option<AudioInputTap>,
    id: Option<String>,
    label: Option<String>,
    channels: RecordInputChannels,
    /// The device behind the route once discovery has named it. An auto route
    /// that resolves to another device is a different input.
    device: Option<cpal::DeviceId>,
}

/// Tracks whose live input the user asked to hear.
#[derive(Debug, Default)]
struct InputMonitors(HashMap<u64, MonitoredInput>, bool);

impl InputMonitors {
    /// Whether this track's live input may reach any output, send or tap.
    /// Comparing the route here covers every way it can change, undo included.
    fn live(&self, track: &Track) -> bool {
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
fn input_monitor_key(ui: &mut egui::Ui, salt: &'static str, track: &Track, on: bool, size: Vec2) -> bool {
    let help = if track.input_tap == Some(AudioInputTap::Master) {
        "the master mix is already audible, so it has no live return."
    } else if on {
        "you hear this input through the track. click to stop hearing it. recording continues."
    } else {
        "hear this input through the track. it never changes what is recorded. use headphones near a mic."
    };
    eg_key(ui, (salt, track.id), size, "MON", on, EgKeyStyle::Toggle)
        .help("MONITOR", help)
        .clicked()
}

impl Studio {
    #[cfg(test)]
    fn input_monitored(&self, track_id: u64) -> bool {
        self.project.tracks.iter().any(|track| track.id == track_id && self.input_monitors.live(track))
    }

    fn any_input_monitored(&self) -> bool {
        self.project.tracks.iter().any(|track| self.input_monitors.live(track))
    }

    /// An audio input is open on purpose: to be recorded or to be heard.
    fn any_audio_input_wanted(&self) -> bool {
        self.any_input_monitored()
            || self.project.tracks.iter().any(|track| track.kind == TrackKind::Audio && track.armed)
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
    fn toggle_input_monitor(&mut self, track_id: u64) {
        let Some(track) = self.project.tracks.iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Audio) else { return };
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
                Some(format!("reconnect {}, or choose another input for {name}.",
                    track.record_input.as_deref().unwrap_or("an interface")))
            } else {
                None
            };
            if let Some(refusal) = refusal {
                self.error = Some(refusal);
                return;
            }
        }
        let tapped = self.input_is_tapped(track_id);
        if tapped && self.recorder.is_some() {
            self.status = "stop the take before changing its source monitoring".into();
            return;
        }
        if on {
            self.input_monitors.0.remove(&track_id);
            self.status = format!("{name} • live input off");
        } else {
            let device = self.track_capture_settings(Some(track_id)).ok().map(|(source, _)| source.id.clone());
            let track = &self.project.tracks[self.project.tracks.iter()
                .position(|track| track.id == track_id).unwrap_or_default()];
            self.input_monitors.0.insert(track_id, MonitoredInput {
                tap: track.input_tap,
                id: track.record_input_id.clone(),
                label: track.record_input.clone(),
                channels: track.record_input_channels,
                device: device.filter(|_| track.input_tap.is_none()),
            });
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
    fn clear_input_monitors(&mut self) {
        if self.input_monitors.0.is_empty() { return; }
        self.input_monitors.0.clear();
        self.push_input_monitors();
    }

    fn clear_input_monitor(&mut self, track_id: u64) {
        if self.input_monitors.0.remove(&track_id).is_some() {
            self.push_input_monitors();
        }
    }

    /// Detach the old ring before a different idle capture can write into it.
    /// A graph that is still fading out retains its old Arc and cannot hear
    /// frames from the replacement. The next graph uses the fresh ring.
    fn isolate_idle_monitor_ring(&mut self, track_id: u64) {
        if self.track_monitors.remove(&track_id).is_some() {
            self.input_monitors.1 = true;
        }
    }

    /// Rebuild the graph with MON off and the replacement ring. Do not disturb
    /// a running take or Session performance; keep the refresh pending.
    fn refresh_monitor_input_graph(&mut self) {
        if !self.input_monitors.1 || self.recorder.is_some()
            || self.midi_take.is_some() || self.session_performance.is_some()
        {
            return;
        }
        self.input_monitors.1 = false;
        if self.driver.is_some() { self.restart_for_edit(); }
    }

    /// Drop every MON whose input changed, vanished or failed. A running take
    /// keeps going; its own faults are reported by the recorder.
    fn retire_failed_input_monitors(&mut self) {
        if self.input_monitors.0.is_empty() { return; }
        let mut dropped = Vec::new();
        let mut reasons = Vec::new();
        let mut resolved = Vec::new();
        let mut changed_sources = Vec::new();
        for (&id, input) in &self.input_monitors.0 {
            let Some(track) = self.project.tracks.iter().find(|track| track.id == id)
                .filter(|track| self.input_monitors.live(track)) else {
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
            let probe_error = self.input_probes.get(&id).and_then(|probe| probe.input.as_ref().err());
            let reason = if matches!(self.capture_devices, Some((_, Ok(_)))) {
                match self.track_capture_settings(Some(id)) {
                    Err(_) => {
                        changed_sources.push(id);
                        Some(format!("{label} is not connected"))
                    }
                    Ok((source, _)) if input.device.as_ref().is_some_and(|device| *device != source.id) => {
                        changed_sources.push(id);
                        Some(format!("the automatic input is now {}", source.label))
                    }
                    Ok((source, _)) => {
                        if input.device.is_none() { resolved.push((id, source.id.clone())); }
                        probe_error.map(|error| format!("{label} stopped: {error}"))
                    }
                }
            } else {
                probe_error.map(|error| format!("{label} stopped: {error}"))
            };
            #[cfg(feature = "native-pipewire")]
            let reason = reason.or_else(|| {
                self.current_audio_driver().and_then(AudioDriver::pipewire_capture)
                    .filter(|capture| !capture.available())
                    .map(|_| format!("{label} stopped"))
            });
            if let Some(reason) = reason {
                dropped.push(id);
                reasons.push(format!("{} live input off: {reason}.", track.name));
            }
        }
        for (id, device) in resolved {
            if let Some(input) = self.input_monitors.0.get_mut(&id) { input.device = Some(device); }
        }
        if dropped.is_empty() { return; }
        for id in dropped { self.input_monitors.0.remove(&id); }
        let recording_tracks = self.recording_lane_track_ids();
        for id in changed_sources {
            if !recording_tracks.contains(&id) { self.isolate_idle_monitor_ring(id); }
        }
        self.push_input_monitors();
        if !reasons.is_empty() {
            let message = format!("{} press mon to hear it again.", reasons.join(" "));
            // Never cover a loss or save error with the milder news.
            if self.error.is_none() { self.error = Some(message); } else { self.status = message; }
        }
    }
}

#[cfg(test)]
mod input_monitor_tests {
    use super::*;

    const RATE: u32 = 48_000;
    const PRIOR: f32 = 0.25;
    const LIVE: f32 = 0.1;

    fn air() -> CaptureSource {
        CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.usb-AIR_192_6"),
            label: "AIR 192|6".into(),
            channels: 2,
        }
    }

    /// Track 1 holds a constant prior clip and records from the AIR.
    fn studio(tag: &str) -> (Studio, PathBuf, std::sync::mpsc::Sender<Result<Vec<CaptureSource>, String>>) {
        let dir = std::env::temp_dir().join(format!("rusty-mon-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("prior.wav");
        constant_wav(&wav, PRIOR);
        let mut studio = Studio::with_sample_rate(RATE);
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.project = Project::new("MON", Tempo::default());
        studio.project.metronome_enabled = false;
        studio.next_id = 100;
        studio.decode_cached(&wav).unwrap();
        let mut track = Track::new(1, "Vox", TrackKind::Audio);
        track.record_input = Some("AIR 192|6".into());
        track.record_input_id = Some("alsa_input.usb-AIR_192_6".into());
        track.record_input_channels = RecordInputChannels::Mono1;
        track.clips.push(printed_clip(10, wav, 0, PPQ));
        studio.project.tracks = vec![track];
        studio.history = ProjectHistory::new(&studio.project);
        let (sender, receiver) = std::sync::mpsc::channel();
        studio.capture_refresh = Some(receiver);
        studio.capture_devices = Some((Instant::now(), Ok(vec![air()])));
        (studio, dir, sender)
    }

    fn constant_wav(path: &Path, level: f32) {
        let mut wav = hound::WavWriter::create(path, hound::WavSpec {
            channels: 2, sample_rate: RATE, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
        }).unwrap();
        for _ in 0..2 * 24_000 { wav.write_sample(level).unwrap(); }
        wav.finalize().unwrap();
    }

    /// The settled master level while clips play and `live` enters input 1.
    fn output(studio: &mut Studio, live: f32) -> f32 {
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        let ring = studio.track_monitors.get(&1).cloned();
        let mut last = 0.0;
        for frame in 0..8_000 {
            if let Some(ring) = &ring { ring.write(StereoFrame { left: live, right: live }); }
            last = graph.render_frame(frame).left;
        }
        last
    }

    /// What the live input adds to the mix.
    fn live_return(studio: &mut Studio) -> f32 {
        output(studio, LIVE) - output(studio, 0.0)
    }

    #[test]
    fn i2_the_four_arm_and_mon_states_keep_prior_playback() {
        let (mut studio, dir, _discovery) = studio("states");
        for armed in [false, true] {
            studio.project.tracks[0].armed = armed;
            assert_eq!(output(&mut studio, LIVE), PRIOR, "armed={armed}: earlier clip only");
            studio.toggle_input_monitor(1);
            assert!(studio.error.is_none(), "{:?}", studio.error);
            let heard = output(&mut studio, LIVE);
            assert!((heard - PRIOR - LIVE).abs() < 1e-4, "armed={armed}: live once, got {heard}");
            assert_eq!(armed_audio_track_ids(&studio.project), if armed { vec![1] } else { vec![] },
                "MON never changes what is recorded");
            studio.toggle_input_monitor(1);
            assert_eq!(output(&mut studio, LIVE), PRIOR);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_no_send_insert_mute_or_solo_path_bypasses_mon() {
        let (mut studio, dir, _discovery) = studio("paths");
        studio.project.tracks[0].armed = true;
        studio.project.tracks.push(Track::new(3, "Other", TrackKind::Audio));
        studio.project.tracks.push(Track::new(2, "Return", TrackKind::Return));
        for pre_fader in [false, true] {
            for (volume, insert) in [(1.0, false), (0.0, false), (1.0, true), (0.0, true)] {
                for (muted, other_solo) in [(false, false), (true, false), (false, true)] {
                    let track = &mut studio.project.tracks[0];
                    track.sends = vec![daw_core::TrackSend { return_id: 2, level: 1.0, pre_fader }];
                    track.volume = volume;
                    track.muted = muted;
                    track.effects = if insert { vec![BuiltinEffect::new(BuiltinEffectKind::Utility)] } else { vec![] };
                    studio.project.tracks[1].solo = other_solo;
                    let case = format!("pre={pre_fader} volume={volume} insert={insert} muted={muted} solo={other_solo}");
                    assert_eq!(live_return(&mut studio), 0.0, "MON off leaked: {case}");
                    studio.toggle_input_monitor(1);
                    let heard = live_return(&mut studio);
                    studio.toggle_input_monitor(1);
                    let silent = muted || other_solo;
                    let direct = if silent { 0.0 } else { volume };
                    let send = if silent { 0.0 } else if pre_fader { 1.0 } else { volume };
                    assert!((heard - LIVE * (direct + send)).abs() < 1e-3, "{case}: {heard}");
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_a_track_tapping_the_input_track_hears_it_only_through_both_switches() {
        for stage in [TrackTapStage::PreFx, TrackTapStage::PostFx, TrackTapStage::PostMixer] {
            let (mut studio, dir, _discovery) = studio("tap");
            let mut listener = Track::new(2, "Listener", TrackKind::Audio);
            listener.armed = true;
            listener.input_tap = Some(AudioInputTap::Track { track_id: 1, stage });
            studio.project.tracks.push(listener);
            studio.project.tracks[0].armed = true;
            assert_eq!(live_return(&mut studio), 0.0, "{stage:?}");
            studio.toggle_input_monitor(2);
            assert_eq!(live_return(&mut studio), 0.0, "{stage:?}: the source's MON is off");
            studio.toggle_input_monitor(1);
            assert!((live_return(&mut studio) - 2.0 * LIVE).abs() < 1e-3, "{stage:?}: itself and its tap");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Press MON without letting the app open an output of its own, which
    /// would compile a fresh graph and hide a stale one.
    fn press(studio: &mut Studio, track: u64) {
        let routes = studio.live_routes.clone();
        studio.toggle_input_monitor(track);
        studio.driver = None;
        studio.live_routes = routes;
    }

    /// MON changes on one graph that keeps running, as during playback or a
    /// take: every step applies the same live commands the driver gets.
    #[test]
    fn i2_a_running_graph_follows_mon_through_a_tap_without_a_rebuild() {
        for stage in [TrackTapStage::PreFx, TrackTapStage::PostFx, TrackTapStage::PostMixer] {
            for insert in [false, true] {
                let (mut studio, dir, _discovery) = studio(&format!("tap-run-{stage:?}-{insert}"));
                studio.project.tracks[0].clips.clear();
                if insert { studio.project.tracks[0].effects = vec![BuiltinEffect::new(BuiltinEffectKind::Utility)]; }
                for (id, source) in [(2, 1), (3, 2)] {
                    let mut listener = Track::new(id, "Listener", TrackKind::Audio);
                    listener.input_tap = Some(AudioInputTap::Track { track_id: source, stage });
                    studio.project.tracks.push(listener);
                }
                let mut graph = studio.compiled_graph().unwrap();
                let ring = Arc::clone(&studio.track_monitors[&1]);
                let mut frame = 0;
                let mut heard = |studio: &mut Studio| {
                    for command in studio.mixer_fader_commands().into_iter().chain(studio.mixer_route_commands()) {
                        match command {
                            EngineCommand::RampGain { node, target_gain, .. } => graph.set_gain(node, target_gain),
                            EngineCommand::SetRouteGain { from, to, gain } => graph.set_route_gain(from, to, gain),
                            EngineCommand::SetPan { .. } => {}
                            other => panic!("unexpected live command {other:?}"),
                        }
                    }
                    let mut last = 0.0;
                    for _ in 0..12_000 {
                        ring.write(StereoFrame { left: LIVE, right: LIVE });
                        last = graph.render_midi_frame(frame).left;
                        frame += 1;
                    }
                    last
                };
                let mut check = |studio: &mut Studio, copies: f32, step: &str| {
                    let level = heard(studio);
                    if copies == 0.0 { assert_eq!(level, 0.0, "{stage:?} insert={insert}: {step}"); }
                    else { assert!((level - copies * LIVE).abs() < 1e-3, "{stage:?} insert={insert}: {step}: {level}"); }
                };
                check(&mut studio, 0.0, "all off");
                press(&mut studio, 2);
                press(&mut studio, 3);
                check(&mut studio, 0.0, "listeners alone");
                studio.midi_take = Some(MidiTake::new(1, 0, RATE, daw_core::TempoMap::default()));
                press(&mut studio, 1);
                check(&mut studio, 3.0, "source on during a midi take");
                press(&mut studio, 1);
                check(&mut studio, 0.0, "source off during a midi take");
                studio.midi_take = None;
                press(&mut studio, 2);
                press(&mut studio, 1);
                check(&mut studio, 1.0, "the chain is cut in the middle");
                press(&mut studio, 2);
                check(&mut studio, 3.0, "all on");
                studio.capture_devices = Some((Instant::now(), Ok(Vec::new())));
                studio.retire_failed_input_monitors();
                check(&mut studio, 0.0, "the source's input is gone");
                assert!(studio.input_monitored(2), "only the lost input turns off");
                fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn i2_a_new_input_on_a_tapped_track_stays_silent_until_asked() {
        let (mut studio, dir, _discovery) = studio("tap-route");
        let mut listener = Track::new(2, "Listener", TrackKind::Audio);
        listener.input_tap = Some(AudioInputTap::Track { track_id: 1, stage: TrackTapStage::PreFx });
        studio.project.tracks.push(listener);
        studio.toggle_input_monitor(1);
        studio.toggle_input_monitor(2);
        studio.driver = None;
        let _graph = studio.compiled_graph().unwrap();
        studio.apply_track_input(1, InputChoice::Source {
            id: "alsa_input.usb-AIR_192_6".into(), label: "AIR 192|6".into(), channels: InputChannelMap::Mono(1),
        });
        let to = Studio::tap_input_node(2).unwrap();
        let from = Studio::monitor_node(1).unwrap();
        assert!(studio.mixer_route_commands().iter().any(|command| matches!(command,
            EngineCommand::SetRouteGain { from: a, to: b, gain } if (*a, *b, *gain) == (from, to, 0.0))));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_a_recorded_session_performance_never_moves_the_monitor() {
        use daw_core::session_capture::{CapturedMixerAction, CapturedMixerChannel, CapturedSessionMix, CapturedSessionMixerEvent};
        let (mut studio, dir, _discovery) = studio("performance");
        studio.project.tracks[0].clips[0].session_capture = Some(daw_core::session_capture::CapturedSessionClip {
            loop_ticks: std::num::NonZeroU64::new(PPQ as u64).unwrap(), phase_ticks: 0, launch_age_ticks: 0,
            start_offset_ns: 0, end_offset_ns: 0, cue: daw_core::session_capture::CapturedSessionCue::Initial, follow_stop: false,
            source_clip: 10, opening_audio: None,
        });
        let event = |channel, gain| CapturedSessionMixerEvent {
            tick: MusicalTime::ZERO, offset_ns: 0, channel, action: CapturedMixerAction::Volume { gain, ramp_ns: 0 },
        };
        // A song saved before MON existed can hold monitor gains.
        studio.project.session_mixes.push(CapturedSessionMix { clips: vec![10], events: vec![
            event(CapturedMixerChannel::Monitor(1), 1.0), event(CapturedMixerChannel::Track(1), 0.5),
        ] });
        let commands = studio.performance_mixer_commands(&[]);
        let monitor = Studio::monitor_node(1).unwrap();
        assert_eq!(commands.len(), 1, "only the clip fader replays: {commands:?}");
        assert!(!commands.iter().any(|(_, command)| matches!(command, EngineCommand::SetGain { node, .. } if *node == monitor)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_a_muted_key_still_drives_the_detector_in_both_mon_states() {
        let (mut studio, dir, _discovery) = studio("key");
        let pad = dir.join("pad.wav");
        constant_wav(&pad, 0.5);
        studio.decode_cached(&pad).unwrap();
        let mut target = Track::new(2, "Pad", TrackKind::Audio);
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.sidechain = Some(daw_core::SidechainConfig::new(1));
        comp.sidechain.as_mut().unwrap().key_gain_db = 12.0;
        target.effects.push(comp);
        target.clips.push(printed_clip(20, pad, 0, PPQ));
        studio.project.tracks.push(target);
        let key_clips = std::mem::take(&mut studio.project.tracks[0].clips);
        let open = output(&mut studio, 0.0);
        studio.project.tracks[0].clips = key_clips;
        studio.project.tracks[0].muted = true;
        for mon in [false, true] {
            if mon { studio.toggle_input_monitor(1); }
            let ducked = output(&mut studio, 0.0);
            assert!(ducked < open * 0.95, "MON {mon}: the muted key no longer ducks ({ducked} vs {open})");
            // Silence the pad: anything left is the key leaking.
            studio.project.tracks[1].clips[0].duration = MusicalTime::from_ticks(1);
            assert_eq!(output(&mut studio, LIVE), 0.0, "MON {mon}: key or live input leaked");
            studio.project.tracks[1].clips[0].duration = MusicalTime::from_ticks(PPQ);
        }
        // Unmuted with MON on, the live key is heard once.
        studio.project.tracks[0].muted = false;
        studio.project.tracks[1].muted = true;
        assert!((live_return(&mut studio) - LIVE).abs() < 1e-3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_mon_starts_off_on_new_duplicated_and_opened_tracks_and_is_never_saved() {
        let (mut studio, dir, _discovery) = studio("defaults");
        studio.toggle_input_monitor(1);
        assert!(studio.input_monitored(1));
        assert!(!daw_core::project_to_json(&studio.project, true).map(String::from_utf8).unwrap().unwrap().contains("monitor"));
        studio.apply_track_action(TrackAction::DuplicateChannel(1));
        let copy = studio.selected_track.unwrap();
        assert!(copy != 1 && !studio.input_monitored(copy));
        studio.add_audio_track();
        assert!(!studio.input_monitored(studio.selected_track.unwrap()));

        // Another project may reuse the ID, the input and the arm state.
        let mut same = studio.project.clone();
        same.tracks[0].armed = true;
        let media = studio.media.clone();
        assert!(studio.install_project_at(None, same, media, Vec::new()));
        assert!(studio.project.tracks[0].armed && !studio.any_input_monitored());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_replacing_the_route_turns_mon_off_and_undo_does_not_turn_it_on() {
        let (mut studio, dir, _discovery) = studio("route");
        let choice = |channel| InputChoice::Source {
            id: "alsa_input.usb-AIR_192_6".into(), label: "AIR 192|6".into(),
            channels: InputChannelMap::Mono(channel),
        };
        studio.toggle_input_monitor(1);
        studio.apply_track_input(1, choice(1));
        assert!(!studio.input_monitored(1));
        studio.apply_track_input(1, choice(0));
        assert!(!studio.input_monitored(1), "the old route must not bring MON back");

        // A route changed by another path, such as undo, is silent at once.
        studio.toggle_input_monitor(1);
        studio.project.tracks[0].record_input_channels = RecordInputChannels::Mono2;
        assert_eq!(live_return(&mut studio), 0.0);
        studio.retire_failed_input_monitors();
        studio.project.tracks[0].record_input_channels = RecordInputChannels::Mono1;
        assert!(!studio.input_monitored(1));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_a_vanished_failed_or_substituted_input_turns_mon_off_until_asked() {
        let other = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.other"),
            label: "Other".into(), channels: 2,
        };
        let (mut studio, dir, _discovery) = studio("vanish");
        studio.project.tracks[0].armed = true;
        studio.toggle_input_monitor(1);
        studio.capture_devices = Some((Instant::now(), Ok(vec![other.clone()])));
        studio.retire_failed_input_monitors();
        assert!(!studio.input_monitored(1));
        assert_eq!(studio.error.as_deref(),
            Some("Vox live input off: AIR 192|6 is not connected. press mon to hear it again."));
        assert!(studio.project.tracks[0].armed, "MON never changes arm");
        studio.error = None;
        studio.toggle_input_monitor(1);
        assert!(!studio.input_monitored(1));
        assert_eq!(studio.error.take().as_deref(), Some("reconnect AIR 192|6, or choose another input for Vox."));
        studio.capture_devices = Some((Instant::now(), Ok(vec![air(), other.clone()])));
        studio.retire_failed_input_monitors();
        assert!(!studio.input_monitored(1), "a returned input stays silent");

        // The open stream fails while the device is still listed.
        studio.toggle_input_monitor(1);
        studio.input_probes.insert(1, InputProbe {
            source_id: air().id, channels: InputChannelMap::Mono(0), rate: RATE,
            input: Err("stream ended".into()), attempted_at: Instant::now(),
        });
        studio.retire_failed_input_monitors();
        assert!(!studio.input_monitored(1));
        assert!(studio.error.take().unwrap().contains("stream ended"));
        studio.input_probes.clear();

        // An auto route that resolves to another device is another input.
        studio.project.tracks[0].record_input = None;
        studio.project.tracks[0].record_input_id = None;
        studio.toggle_input_monitor(1);
        assert!(studio.input_monitored(1));
        studio.capture_devices = Some((Instant::now(), Ok(vec![other])));
        studio.retire_failed_input_monitors();
        assert!(!studio.input_monitored(1));
        assert!(studio.error.take().unwrap().contains("now Other"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i2_losing_the_stream_or_changing_the_driver_turns_every_mon_off() {
        for change_driver in [false, true] {
            let (mut studio, dir, _discovery) = studio("loss");
            studio.backend = Backend::PulseAudio;
            studio.toggle_input_monitor(1);
            assert!(studio.input_monitored(1));
            if change_driver { studio.set_backend(Backend::Alsa); } else { studio.stop_after_stream_failure(); }
            assert!(!studio.any_input_monitored(), "driver change: {change_driver}");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn i2_staged_auto_device_change_retires_mon_before_rebinding() {
        let (mut studio, dir, discovery) = studio("staged-auto");
        studio.project.tracks[0].record_input = None;
        studio.project.tracks[0].record_input_id = None;
        studio.project.tracks[0].armed = true;
        studio.selected_track = Some(1);
        studio.toggle_input_monitor(1);
        assert!(studio.input_monitored(1));
        studio.note_auto_inputs();
        let mut old_graph = studio.compiled_graph_with_live(false).unwrap();
        let old_ring = Arc::clone(&studio.track_monitors[&1]);
        let other = CaptureSource {
            id: cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.other"),
            label: "Other".into(),
            channels: 2,
        };
        // Discovery completes after MON was enabled, but before this poll.
        discovery.send(Ok(vec![other.clone()])).unwrap();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| studio.poll_track_input(ctx));
        assert_eq!(studio.track_capture_settings(Some(1)).unwrap().0.id, other.id);
        assert!(!studio.input_monitored(1), "MON must turn off in the same poll before the replacement can feed audio");
        let replacement_ring = &studio.track_monitors[&1];
        assert!(!Arc::ptr_eq(&old_ring, replacement_ring), "the fading graph must never share the replacement producer's ring");
        // This graph deliberately never receives the new zero-gain command.
        // Even a still-open MON on the old graph cannot hear the new input.
        let mut heard = 0.0;
        for frame in 0..8_000 {
            replacement_ring.write(StereoFrame { left: LIVE, right: LIVE });
            heard = old_graph.render_frame(frame).left;
        }
        assert!((heard - PRIOR).abs() < 1e-4, "replacement audio reached the old graph: {heard}");
        assert!(studio.auto_input_changed(&[1]), "Record still requires confirmation");
        assert!(!studio.auto_input_changed(&[1]));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn i3_successful_missing_input_retires_idle_probe_but_failed_discovery_does_not() {
        for missing_channel in [false, true] {
            let (mut studio, dir, discovery) = studio("staged-missing");
            studio.project.tracks[0].armed = true;
            studio.selected_track = Some(1);
            if missing_channel {
                studio.project.tracks[0].record_input_channels = RecordInputChannels::Mono2;
            }
            let channels = InputChannelMap::Mono(usize::from(missing_channel));
            studio.input_probes.insert(1, InputProbe {
                source_id: air().id,
                channels,
                rate: RATE,
                input: Err("existing probe".into()),
                attempted_at: Instant::now(),
            });
            let ctx = egui::Context::default();
            discovery.send(Err("enumeration failed".into())).unwrap();
            let _ = ctx.run(egui::RawInput::default(), |ctx| studio.poll_track_input(ctx));
            assert!(studio.input_probes.contains_key(&1), "failed discovery is not proof of disconnection");

            let (sender, receiver) = std::sync::mpsc::channel();
            studio.capture_refresh = Some(receiver);
            let mut other = air();
            if missing_channel {
                other.channels = 1;
            } else {
                // A same-label source must never substitute for the saved id.
                other.id = cpal::DeviceId::new(cpal::HostId::PulseAudio, "alsa_input.other");
            }
            sender.send(Ok(vec![other])).unwrap();
            let _ = ctx.run(egui::RawInput::default(), |ctx| studio.poll_track_input(ctx));
            assert!(studio.track_capture_settings(Some(1)).is_err());
            assert!(!studio.input_probes.contains_key(&1), "successful discovery proved the old route unavailable");
            assert!(matches!(studio.track_input_status(1), TrackInputStatus::Unavailable(_)));
            assert_eq!(studio.project.tracks[0].record_input_id.as_deref(), Some("alsa_input.usb-AIR_192_6"));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Writes the owner's Queue 02 test song through the app's own save code.
    #[test]
    #[ignore = "writes a test project; set RUSTY_Q02_PROJECT_DIR"]
    fn write_q02_test_project() {
        let folder = PathBuf::from(std::env::var("RUSTY_Q02_PROJECT_DIR").unwrap());
        let staging = std::env::temp_dir().join(format!("rusty-q02-{}", std::process::id()));
        fs::create_dir_all(&staging).unwrap();
        let wav = staging.join("Prior playback.wav");
        // Eight bars at 120 bpm: one soft decaying note per beat, peak -18 dBFS.
        let mut writer = hound::WavWriter::create(&wav, hound::WavSpec {
            channels: 2, sample_rate: RATE, bits_per_sample: 24, sample_format: hound::SampleFormat::Int,
        }).unwrap();
        let beat = RATE as usize / 2;
        for index in 0..32 * beat {
            let hz = [220.0_f32, 261.63, 329.63, 392.0][index / beat % 4];
            let at = (index % beat) as f32 / RATE as f32;
            let level = 0.125 * (at * 400.0).min(1.0) * (-at * 7.0).exp() * (1.0 - at * 2.0);
            let sample = (level * (std::f32::consts::TAU * hz * at).sin() * 8_388_607.0) as i32;
            writer.write_sample(sample).unwrap();
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();

        let mut studio = Studio::with_project(RATE, Studio::empty_project());
        studio.view = View::Arrangement;
        studio.project.name = "Q02 test".into();
        studio.project.metronome_enabled = false;
        studio.project.tracks.clear();
        studio.add_audio_track();
        let first = studio.next_id;
        studio.next_id += 4;
        let track = &mut studio.project.tracks[0];
        track.name = "Prior playback".into();
        for part in 0..4 { // Just over a minute.
            let start = part as i64 * 32 * PPQ;
            track.clips.push(printed_clip(first + part, wav.clone(), start, start + 32 * PPQ));
        }
        studio.decode_cached(&wav).unwrap();
        let path = project_folder_target(&folder.join("Q02 test.rusty")).unwrap();
        studio.start_save_with_media(path.clone(), true);
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        fs::remove_dir_all(&staging).unwrap();

        // Reopen without the staging folder, through the app's load code.
        let mut reopened = Studio::with_project(RATE, Studio::empty_project());
        assert!(reopened.open_project_for_viewing(path.clone()), "{:?}", reopened.error);
        assert!(reopened.error.is_none(), "{:?}", reopened.error);
        let track = &reopened.project.tracks[0];
        assert!(!track.armed && track.record_input.is_none() && track.record_input_id.is_none());
        assert_eq!(track.clips.len(), 4);
        let sources = track_audio_sources(track);
        let media = reopened.media.get(sources.iter().next().unwrap()).unwrap();
        assert_eq!(media.frames(), 32 * beat as u64);
        println!("wrote {}", path.display());
    }
}
