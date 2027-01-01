// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const MAX_SESSION_PERFORMANCE_EVENTS: usize = 2 * daw_core::session::MAX_ARRANGEMENT_CLIPS;

pub(super) struct SessionPerformanceCapture {
    pub(super) ticket: u32,
    pub(super) telemetry: Arc<daw_engine::engine::EngineTelemetry>,
    pub(super) graph_swaps: u64,
    pub(super) awaiting_fresh_graph: bool,
    pub(super) interrupted_end: Option<u64>,
    pub(super) tracks: Vec<TracedSessionTrack>,
    pub(super) mix: Option<SessionMixCapture>,
    pub(super) ending: bool,
    pub(super) return_to_arrangement: bool,
    pub(super) failure: Option<&'static str>,
}

pub(super) struct TracedSessionTrack {
    pub(super) id: u64,
    pub(super) reader: SessionTraceReader,
    material: HashMap<u64, Clip>,
    pub(super) events: Vec<SessionTransition>,
}

pub(super) struct PendingPerformanceScene {
    pub(super) ticket: u32,
    pub(super) frame: u64,
    pub(super) scene: Option<u64>,
    pub(super) map: daw_core::TempoMap,
    pub(super) meters: Vec<(u32, daw_core::TimeSignature)>,
}

pub(super) struct PerformedClip {
    pub(super) clip: u64,
    pub(super) cue: SessionTransition,
    pub(super) end: (u64, i64),
    pub(super) follow_stop: bool,
}

impl SessionPerformanceCapture {
    pub(super) fn bounds(&self) -> Option<(u64, Option<u64>)> {
        (self.telemetry.session_trace_ticket.load(Ordering::Acquire) == self.ticket)
            .then(|| self.telemetry.session_trace_start.load(Ordering::Relaxed))?
            .checked_sub(1)
            .map(|start| {
                let end = self
                    .telemetry
                    .session_trace_end
                    .load(Ordering::Acquire)
                    .checked_sub(1)
                    .or(self.interrupted_end);
                (start, end)
            })
    }

    fn graph_changed(&self) -> bool {
        !self.awaiting_fresh_graph
            && self.telemetry.graph_swaps.load(Ordering::Acquire) != self.graph_swaps
    }

    pub(super) fn drain(&mut self, bounds: Option<(u64, Option<u64>)>) -> Result<(), &'static str> {
        if bounds.is_some() {
            self.graph_swaps = self
                .telemetry
                .session_trace_graph_swaps
                .load(Ordering::Relaxed);
            self.awaiting_fresh_graph = false;
            if self
                .telemetry
                .session_trace_live_input
                .load(Ordering::Acquire)
            {
                return Err(
                    "arrangement recording interrupted by live audio or midi input. record the input into a session slot first, then stop and press Record in Session.",
                );
            }
            if self
                .telemetry
                .session_trace_opening_rejected
                .load(Ordering::Relaxed)
            {
                return Err(
                    "this performance already has playing notes or effect tails. stop, then press Record in Session to start a new take.",
                );
            }
        }
        if self.graph_changed() && bounds.is_none_or(|(_, end)| end.is_none())
            || bounds.is_some() && self.telemetry.session_trace_invalid.load(Ordering::Acquire)
        {
            return Err("arrangement recording interrupted by a playback change");
        }
        if self.mix.as_mut().is_some_and(|mix| !mix.drain()) {
            return Err("arrangement recording filled its mixer event buffer");
        }
        let mut total = self
            .tracks
            .iter()
            .map(|track| track.events.len())
            .sum::<usize>();
        for track in &mut self.tracks {
            let from = track.events.len();
            if !track.reader.drain(
                &mut track.events,
                from + MAX_SESSION_PERFORMANCE_EVENTS.saturating_sub(total),
            ) {
                return Err("arrangement recording filled its event buffer");
            }
            total += track.events.len() - from;
            for clip in track.events[from..].iter().filter_map(|event| event.clip) {
                if !track.material.contains_key(&clip) {
                    return Err("a recorded session clip was removed or replaced during capture");
                }
            }
        }
        Ok(())
    }
}

impl TracedSessionTrack {
    pub(super) fn placements(&self, end: (u64, i64)) -> Vec<PerformedClip> {
        let mut placements = Vec::new();
        let mut pending = None;
        for &event in self.events.iter().filter(|event| event.frame < end.0) {
            if event.kind == SessionTransitionKind::OpeningTail {
                if let (Some(clip), Some(audio)) = (event.clip, event.opening_audio) {
                    let fade_frames = if audio.falling {
                        audio.voice_gain
                    } else {
                        audio.track_gate
                    };
                    let end_frame = event
                        .frame
                        .saturating_add(u64::from(fade_frames))
                        .min(end.0);
                    placements.push(PerformedClip {
                        clip,
                        cue: event,
                        end: (end_frame, event.tick),
                        follow_stop: false,
                    });
                }
                continue;
            }
            if let Some((clip, cue)) = pending.take() {
                placements.push(PerformedClip {
                    clip,
                    cue,
                    end: (event.frame, event.tick),
                    follow_stop: event.clip.is_none()
                        && event.kind == SessionTransitionKind::Follow,
                });
            }
            pending = event.clip.map(|clip| (clip, event));
        }
        if let Some((clip, cue)) = pending {
            placements.push(PerformedClip {
                clip,
                cue,
                end,
                follow_stop: false,
            });
        }
        placements
    }
}

impl Studio {
    /// Tracks that can receive a Session performance: those with slot clips.
    /// The exact set is only known once the performance has played.
    fn performance_overlap_message(
        &self,
        track: &Track,
        from_tick: i64,
        to_tick: Option<i64>,
    ) -> Option<String> {
        let clip = track
            .clips
            .iter()
            .filter(|clip| {
                let start = clip.start.ticks();
                let end = start.saturating_add(clip.duration.ticks());
                end > from_tick && to_tick.is_none_or(|to| start < to)
            })
            .min_by_key(|clip| clip.start.ticks())?;
        let (bar, _) = daw_core::meter::bar_and_offset_of_tick(
            &self.project.meter_changes,
            self.project.time_signature,
            clip.start.ticks().max(from_tick),
        );
        Some(format!(
            "'{}' already has arrangement clips at bar {}. clear them or choose another range before recording the session.",
            track.name,
            bar + 1,
        ))
    }

    /// Refuse a performance that would layer over existing Arrangement clips
    /// (the replay would then no longer equal the Session output).
    pub(super) fn performance_start_blocked(&mut self, start_frame: u64) -> bool {
        let from = self.tick_at_frame(start_frame);
        let message = self
            .project
            .tracks
            .iter()
            .filter(|track| !track.session_slots.is_empty())
            .find_map(|track| self.performance_overlap_message(track, from, None));
        if let Some(message) = message {
            self.error = Some(message);
            return true;
        }
        false
    }

    /// Recorded Session clips carry loop phase, fade state and mixer events
    /// tied to the take. Editing them would replay something that was never
    /// performed, so the edit is refused with a plain message.
    pub(super) fn captured_clip_edit_blocked(
        &mut self,
        action: &str,
        ids: impl IntoIterator<Item = u64>,
    ) -> bool {
        let ids: HashSet<u64> = ids.into_iter().collect();
        let hit = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .any(|clip| ids.contains(&clip.id) && clip.session_capture.is_some());
        if hit {
            self.error = Some(format!(
                "recorded session clips can't be {action} yet. delete the clip and record the performance again."
            ));
        }
        hit
    }

    pub(super) fn captured_time_edit_blocked(&mut self, action: &str, from_tick: i64) -> bool {
        let hit = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .any(|clip| {
                clip.session_capture.is_some()
                    && clip.start.ticks().saturating_add(clip.duration.ticks()) > from_tick
            });
        if hit {
            self.error = Some(format!(
                "recorded session clips are in the way, so time can't be {action} there yet. delete them and record the performance again."
            ));
        }
        hit
    }

    pub(super) fn queue_performance_scene(&mut self, scene: Option<u64>, boundary: Option<u64>) {
        use daw_engine::session::{
            SessionClock, SessionLaunch, SessionSceneClockUpdate, TrackLaunch,
        };
        if self.pending_performance_scene.is_some() {
            self.status = "a scene is already queued".into();
            return;
        }
        let Some(driver) = self.driver.as_mut() else {
            return;
        };
        let telemetry = driver.telemetry();
        let now = telemetry.project_frame.load(Ordering::Acquire);
        let lead = telemetry
            .live_clock()
            .map_or(1024, |clock| clock.latency.max(512) * 2);
        let earliest = now.saturating_add(lead);
        let meters = &self.project.meter_changes;
        let meter = self.project.time_signature;
        let rate = self.sample_rate;
        let Ok(clock) = SessionClock::with_meter(&self.project.tempo_map, rate, meter, meters)
        else {
            self.error = Some("invalid session clock".into());
            return;
        };
        let grid = self
            .project
            .session
            .as_ref()
            .map_or(LaunchGrid::None, |session| session.quantization);
        let candidate = boundary.unwrap_or_else(|| clock.recording_boundary_after(earliest, grid));
        let mut tick = clock.tick_at_frame(candidate);
        if clock.frame(tick) < earliest {
            tick = tick.saturating_add(1);
        }
        let frame = clock.frame(tick);
        let mut project = self.project.clone();
        if let Some(scene) = scene {
            project.apply_scene_at(scene, tick);
        }
        let new_boundary = project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(tick), rate);
        if frame <= now || new_boundary != Ok(frame) {
            self.error = Some("scene tempo change could not preserve the current clock".into());
            return;
        }
        let mut launch = SessionLaunch::new(0);
        for (index, track) in self.project.tracks.iter().enumerate() {
            if matches!(track.kind, TrackKind::Midi | TrackKind::Audio) {
                launch.tracks[index] = scene
                    .and_then(|scene| track.session_slots.get(&scene))
                    .map_or(TrackLaunch::Stop, |clip| TrackLaunch::Clip(clip.id));
            }
        }
        let ticket = telemetry
            .session_scene_applied
            .load(Ordering::Acquire)
            .max(telemetry.session_scene_rejected.load(Ordering::Acquire))
            .saturating_add(1);
        let Ok(update) = SessionSceneClockUpdate::new(
            ticket,
            frame,
            tick,
            launch,
            &project.tempo_map,
            rate,
            meter,
            &project.meter_changes,
        ) else {
            self.error = Some("invalid scene clock".into());
            return;
        };
        if driver.controller().schedule_session_scene(update).is_err() {
            self.error = Some("session queue full. retry the scene launch.".into());
            return;
        }
        self.pending_performance_scene = Some(PendingPerformanceScene {
            ticket,
            frame,
            scene,
            map: project.tempo_map,
            meters: project.meter_changes,
        });
    }

    pub(super) fn poll_performance_scene(&mut self) {
        let Some(pending) = self.pending_performance_scene.take() else {
            return;
        };
        let telemetry = self
            .driver
            .as_ref()
            .map(|driver| driver.telemetry())
            .or_else(|| {
                self.parked_driver
                    .as_ref()
                    .map(|parked| parked.driver.telemetry())
            })
            .or_else(|| {
                self.session_performance
                    .as_ref()
                    .map(|take| &take.telemetry)
            });
        let Some(telemetry) = telemetry else { return };
        if telemetry.session_scene_applied.load(Ordering::Acquire) == pending.ticket {
            self.dirty |= self.project.tempo_map != pending.map
                || self.project.meter_changes != pending.meters;
            self.project.tempo_map = pending.map;
            self.project.meter_changes = pending.meters;
            self.session_scene = pending.scene.map(|scene| (scene, pending.frame));
        } else if telemetry.session_scene_rejected.load(Ordering::Acquire) == pending.ticket {
            self.error = Some("scene missed its playback boundary. retry the launch.".into());
        } else {
            self.pending_performance_scene = Some(pending);
        }
    }

    pub(super) fn performance_clips<'a>(&self, track: &'a Track) -> Vec<&'a Clip> {
        let mut clips = track
            .clips
            .iter()
            .filter(|clip| clip.session_capture.is_some())
            .collect::<Vec<_>>();
        clips.sort_by_key(|clip| {
            let capture = clip.session_capture.as_ref().unwrap();
            let order = match capture.cue {
                CapturedSessionCue::Initial => 0,
                CapturedSessionCue::OpeningTail => 1,
                _ => 2,
            };
            (
                self.performance_frame_at(clip.start.ticks(), capture.start_offset_ns),
                order,
                clip.id,
            )
        });
        clips
    }

    pub(super) fn performance_audio_voice(
        &self,
        track: &Track,
        clip: &Clip,
        live_media: &mut PreparedLiveMedia,
        resident_pcm: &HashMap<PathBuf, Arc<[StereoFrame]>>,
        stream_live: bool,
        stream_offline: bool,
    ) -> Result<daw_engine::session::SessionVoice, String> {
        use daw_engine::session::SessionVoice;
        let envelopes = self.session_clip_envelopes(track, clip);
        let voice = SessionVoice::new(clip);
        let ClipKind::Audio(audio) = &clip.kind else {
            return Ok(voice);
        };
        let Some(prepared) = self.media.get(&audio.source) else {
            return Ok(voice.with_envelopes(envelopes));
        };
        let placement = self.session_audio_placement(clip, audio);
        let pcm = match prepared.asset.as_ref() {
            AudioAsset::Streamed(_) if stream_live => {
                return live_media
                    .session
                    .remove(&clip.id)
                    .map(|voice| voice.with_envelopes(envelopes))
                    .ok_or_else(|| "missing prepared session performance voice".into());
            }
            AudioAsset::Streamed(asset) if stream_offline => {
                let source =
                    daw_engine::OfflineLaneClip::new(placement, asset, audio.source.clone())
                        .map_err(|error| format!("{}: {error}", audio.source.display()))?;
                return Ok(voice.with_offline_audio(source).with_envelopes(envelopes));
            }
            AudioAsset::Resident(asset) => Arc::clone(&asset.frames),
            AudioAsset::Streamed(_) => resident_pcm
                .get(&audio.source)
                .cloned()
                .ok_or_else(|| "missing prepared session performance audio".to_owned())?,
        };
        Ok(voice
            .with_audio(Source::LoopedSamples {
                frames: pcm,
                start_frame: placement.start_frame,
                loop_frames: placement
                    .end_frame
                    .saturating_sub(placement.start_frame)
                    .max(1),
                source_offset_frames: placement.source_offset_frames,
                gain: placement.gain,
                fade_in_frames: placement.fade_in_frames,
                fade_out_frames: placement.fade_out_frames,
                play: placement.play,
            })
            .with_envelopes(envelopes))
    }

    pub(super) fn begin_arrangement_performance(&mut self) {
        if !self.recording_output_clock_available() {
            return;
        }
        let start = self.midi_transport_frame();
        if self.performance_start_blocked(start) {
            return;
        }
        if !self.session_uncompiled_clips.is_empty() {
            self.status = "pause and play to record the updated session".into();
            return;
        }
        let Some(mut driver) = self.driver.take() else {
            return;
        };
        self.prepare_arrangement_performance(&mut driver, false);
        self.driver = Some(driver);
    }

    pub(super) fn prepare_arrangement_performance(
        &mut self,
        driver: &mut AudioDriver,
        fresh: bool,
    ) -> bool {
        if self.session_trace_readers.is_empty() || self.session_performance.is_some() {
            self.status = "add a session clip before recording the performance".into();
            return false;
        }
        if !fresh && !driver.controller().graph_swap_settled() {
            self.status = "audio graph is loading. retry arrangement record.".into();
            return false;
        }
        let telemetry = Arc::clone(driver.telemetry());
        let Some(ticket) = telemetry
            .session_trace_ticket
            .load(Ordering::Acquire)
            .checked_add(1)
        else {
            self.error = Some("restart playback before another arrangement recording".into());
            return false;
        };
        for (_, reader) in &mut self.session_trace_readers {
            reader.reset();
        }
        let graph_swaps = telemetry.graph_swaps.load(Ordering::Acquire);
        let mix = self.begin_session_mix_capture();
        let start = if fresh {
            EngineCommand::PlayAndBeginSessionTrace { ticket }
        } else {
            EngineCommand::BeginSessionTrace { ticket }
        };
        if driver.controller().immediate(start).is_err() {
            self.session_mix_reader = mix.map(|mix| mix.reader);
            self.error = Some("arrangement record queue is full. try again.".into());
            return false;
        }
        let mut tracks = Vec::new();
        for (id, reader) in std::mem::take(&mut self.session_trace_readers) {
            let material = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .map_or_else(HashMap::new, |track| {
                    track
                        .session_slots
                        .values()
                        .map(|clip| (clip.id, clip.clone()))
                        .collect()
                });
            tracks.push(TracedSessionTrack {
                id,
                reader,
                material,
                events: Vec::new(),
            });
        }
        self.session_performance = Some(SessionPerformanceCapture {
            ticket,
            graph_swaps,
            telemetry,
            tracks,
            mix,
            ending: false,
            return_to_arrangement: false,
            failure: None,
            awaiting_fresh_graph: fresh,
            interrupted_end: None,
        });
        self.status = "recording session to arrangement".into();
        true
    }

    pub(super) fn end_arrangement_performance(&mut self) {
        let Some(take) = self.session_performance.as_mut() else {
            return;
        };
        if take.ending {
            return;
        }
        let Some(driver) = self.driver.as_mut() else {
            return;
        };
        if driver
            .controller()
            .immediate(EngineCommand::EndSessionTrace {
                ticket: take.ticket,
            })
            .is_err()
        {
            self.error = Some("arrangement record queue is full. try again.".into());
            return;
        }
        take.ending = true;
    }

    pub(super) fn poll_arrangement_performance(&mut self) {
        let Some(take) = self.session_performance.take() else {
            return;
        };
        let transport_stopped = take
            .telemetry
            .session_trace_stop_ack
            .load(Ordering::Acquire)
            == take.ticket;
        let bounds = take.bounds();
        self.complete_or_poll_arrangement_performance(take, bounds, transport_stopped);
    }

    fn complete_or_poll_arrangement_performance(
        &mut self,
        mut take: SessionPerformanceCapture,
        bounds: Option<(u64, Option<u64>)>,
        transport_stopped: bool,
    ) {
        let ended = bounds.and_then(|(start, end)| end.map(|end| (start, end)));
        if take.failure.is_none() {
            take.failure = take.drain(bounds).err();
        }
        let stopped = take.interrupted_end.is_some() || take.graph_changed();
        if !stopped && !transport_stopped && ended.is_none() {
            let failed = take.failure.is_some();
            self.session_performance = Some(take);
            if failed {
                self.end_arrangement_performance();
            }
            return;
        }
        self.recovery.note_take_ended();
        if let Some(message) = take.failure {
            self.error = Some(message.into());
        } else if let Some((start, end)) = ended {
            match self.publish_arrangement_performance(&take, start, end) {
                Ok(count) => {
                    self.status = format!("recorded {count} performance clips to arrangement")
                }
                Err(error) => self.error = Some(error),
            }
        } else {
            self.error =
                Some("arrangement recording ended before the audio callback confirmed it".into());
        }
        if self.playing && !stopped {
            self.session_trace_readers = take
                .tracks
                .into_iter()
                .map(|track| (track.id, track.reader))
                .collect();
            self.session_mix_reader = take.mix.map(|mix| mix.reader);
            if take.return_to_arrangement {
                self.back_to_arrangement();
            }
        } else if !self.playing && take.interrupted_end.is_none() {
            self.start_midi_monitor();
        }
    }

    pub(super) fn finish_session_performance_after_stream_loss(&mut self) {
        let Some(take) = self.session_performance.as_mut() else {
            return;
        };
        // Some backends can finish a callback after stream teardown starts.
        // Freeze one matching-ticket bound for validation and publication.
        take.interrupted_end = Some(take.telemetry.project_frame.load(Ordering::Acquire));
        let bounds = take.bounds();
        // A launched scene persists even if the recording ended earlier.
        // Scene updates retain the tempo map before their launch boundary.
        self.poll_performance_scene();
        if let Some(take) = self.session_performance.take() {
            self.complete_or_poll_arrangement_performance(take, bounds, false);
        }
    }

    fn publish_arrangement_performance(
        &mut self,
        take: &SessionPerformanceCapture,
        start: u64,
        end: u64,
    ) -> Result<usize, String> {
        if end <= start {
            return Err("empty arrangement recording".into());
        }
        let end_tick = self.tick_at_frame(end);
        let mut count = 0;
        let remaining = daw_core::session::MAX_ARRANGEMENT_CLIPS.saturating_sub(
            self.project
                .tracks
                .iter()
                .map(|track| track.clips.len())
                .sum(),
        );
        let mut next = self.next_id;
        let mut compiled = Vec::new();
        for track in &take.tracks {
            let Some((index, destination)) = self
                .project
                .tracks
                .iter()
                .enumerate()
                .find(|(_, source)| source.id == track.id)
            else {
                return Err("a recorded session track was removed during capture".into());
            };
            let placements = track.placements((end, end_tick));
            if placements.is_empty() {
                continue;
            }
            if destination.frozen.is_some() {
                return Err(format!(
                    "unfreeze '{}' before recording its session clips to arrangement",
                    destination.name
                ));
            }
            if let Some(message) = placements.iter().find_map(|placement| {
                let tick = placement.cue.tick.max(0);
                self.performance_overlap_message(
                    destination,
                    tick,
                    Some(placement.end.1.max(tick.saturating_add(1))),
                )
            }) {
                return Err(message);
            }
            let mut clips = Vec::new();
            for placement in placements {
                count += 1;
                if count > remaining {
                    return Err("arrangement clip limit reached".into());
                }
                let mut clip = track.material[&placement.clip].clone();
                let tick = placement.cue.tick.max(0);
                let out_tick = placement.end.1.max(tick.saturating_add(1));
                let loop_ticks = NonZeroU64::new(clip.session_loop_ticks() as u64).unwrap();
                let cue = match placement.cue.kind {
                    SessionTransitionKind::Initial => CapturedSessionCue::Initial,
                    SessionTransitionKind::OpeningTail => CapturedSessionCue::OpeningTail,
                    SessionTransitionKind::Launch => CapturedSessionCue::Launch,
                    SessionTransitionKind::Follow => CapturedSessionCue::Follow,
                    SessionTransitionKind::Repeat => CapturedSessionCue::Repeat,
                    SessionTransitionKind::Stop => {
                        return Err("invalid arrangement recording event".into());
                    }
                };
                clip.session_capture = Some(CapturedSessionClip {
                    loop_ticks,
                    phase_ticks: placement
                        .cue
                        .tick
                        .saturating_sub(placement.cue.anchor_tick)
                        .max(0) as u64,
                    launch_age_ticks: placement
                        .cue
                        .tick
                        .saturating_sub(placement.cue.launch_tick)
                        .max(0) as u64,
                    start_offset_ns: self.performance_frame_offset(placement.cue.frame, tick),
                    end_offset_ns: self.performance_frame_offset(placement.end.0, out_tick),
                    cue,
                    follow_stop: placement.follow_stop,
                    source_clip: placement.clip,
                    opening_audio: placement.cue.opening_audio,
                });
                clip.id = next;
                clip.start = MusicalTime::from_ticks(tick);
                clip.duration = MusicalTime::from_ticks(out_tick - tick);
                clip.take_id = None;
                next = next.checked_add(1).ok_or("project id space exhausted")?;
                clips.push(clip);
            }
            compiled.push((index, clips));
        }
        if count == 0 {
            return Err("no session clips played during arrangement recording".into());
        }
        if let Some(trace) = &take.mix {
            let ids = compiled
                .iter()
                .flat_map(|(_, clips)| clips.iter().map(|clip| clip.id))
                .collect();
            let mix = self.captured_mix(trace, ids, end)?;
            if !mix.events.is_empty() {
                self.project.session_mixes.push(mix);
            }
        }
        for (index, clips) in compiled {
            self.project.tracks[index].clips.extend(clips);
        }
        self.next_id = next;
        self.dirty = true;
        Ok(count)
    }

    pub(super) fn performance_frame_offset(&self, frame: u64, tick: i64) -> i64 {
        let delta = i128::from(frame) - i128::from(self.tick_to_frame(tick));
        i64::try_from(delta * 1_000_000_000 / i128::from(self.sample_rate)).unwrap_or(0)
    }

    pub(super) fn performance_frame_at(&self, tick: i64, ns: i64) -> u64 {
        let numerator = i128::from(ns) * i128::from(self.sample_rate);
        let offset = ((numerator + numerator.signum() * 500_000_000) / 1_000_000_000) as i64;
        self.tick_to_frame(tick).saturating_add_signed(offset)
    }

    pub(super) fn performance_replay_cues(&self, clips: &[&Clip]) -> Vec<SessionReplayCue> {
        let mut cues = Vec::new();
        for (index, clip) in clips.iter().enumerate() {
            let capture = clip.session_capture.as_ref().expect("only captured clips");
            let tick = clip.start.ticks();
            let frame = self.performance_frame_at(tick, capture.start_offset_ns);
            let stop_tick = tick.saturating_add(clip.duration.ticks());
            let stop = self.performance_frame_at(stop_tick, capture.end_offset_ns);
            cues.push(SessionReplayCue {
                frame,
                tick,
                clip: Some(clip.id),
                source_clip: capture.source_clip,
                phase_ticks: capture.phase(),
                launch_age_ticks: capture.launch_age(),
                opening_audio: capture.opening_audio,
                kind: match capture.cue {
                    CapturedSessionCue::Initial => SessionTransitionKind::Initial,
                    CapturedSessionCue::OpeningTail => SessionTransitionKind::OpeningTail,
                    CapturedSessionCue::Launch => SessionTransitionKind::Launch,
                    CapturedSessionCue::Follow => SessionTransitionKind::Follow,
                    CapturedSessionCue::Repeat => SessionTransitionKind::Repeat,
                },
            });
            if capture.cue == CapturedSessionCue::OpeningTail {
                continue;
            }
            let continues = clips[index + 1..]
                .iter()
                .find(|next| {
                    next.session_capture.as_ref().unwrap().cue != CapturedSessionCue::OpeningTail
                })
                .is_some_and(|next| {
                    let next_capture = next.session_capture.as_ref().unwrap();
                    self.performance_frame_at(next.start.ticks(), next_capture.start_offset_ns)
                        == stop
                });
            if capture.follow_stop || !continues {
                cues.push(SessionReplayCue {
                    frame: stop,
                    tick: stop_tick,
                    clip: None,
                    source_clip: 0,
                    phase_ticks: 0,
                    launch_age_ticks: 0,
                    opening_audio: None,
                    kind: if capture.follow_stop {
                        SessionTransitionKind::Follow
                    } else {
                        SessionTransitionKind::Stop
                    },
                });
            }
        }
        cues
    }
}

#[cfg(test)]
#[path = "studio_session_performance_tests.rs"]
pub(super) mod session_performance_tests;
