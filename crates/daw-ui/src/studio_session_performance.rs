// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::session_capture::{CapturedSessionClip, CapturedSessionCue};
use daw_engine::session::{
    SessionReplayCue, SessionTraceReader, SessionTransition, SessionTransitionKind,
};
use std::num::NonZeroU64;

const MAX_SESSION_PERFORMANCE_EVENTS: usize = 2 * daw_core::session::MAX_ARRANGEMENT_CLIPS;

struct SessionPerformanceCapture {
    ticket: u32,
    telemetry: Arc<daw_engine::engine::EngineTelemetry>,
    graph_swaps: u64,
    awaiting_fresh_graph: bool,
    interrupted_end: Option<u64>,
    tracks: Vec<TracedSessionTrack>,
    mix: Option<SessionMixCapture>,
    ending: bool,
    return_to_arrangement: bool,
    failure: Option<&'static str>,
}

struct TracedSessionTrack {
    id: u64,
    reader: SessionTraceReader,
    material: HashMap<u64, Clip>,
    events: Vec<SessionTransition>,
}

struct PendingPerformanceScene {
    ticket: u32,
    frame: u64,
    scene: Option<u64>,
    map: daw_core::TempoMap,
    meters: Vec<(u32, daw_core::TimeSignature)>,
}

struct PerformedClip {
    clip: u64,
    cue: SessionTransition,
    end: (u64, i64),
    follow_stop: bool,
}

impl SessionPerformanceCapture {
    fn bounds(&self) -> Option<(u64, Option<u64>)> {
        (self.telemetry.session_trace_ticket.load(Ordering::Acquire) == self.ticket)
            .then(|| self.telemetry.session_trace_start.load(Ordering::Relaxed))?
            .checked_sub(1)
            .map(|start| {
                let end = self.telemetry.session_trace_end.load(Ordering::Acquire)
                    .checked_sub(1)
                    .or(self.interrupted_end);
                (start, end)
            })
    }

    fn graph_changed(&self) -> bool {
        !self.awaiting_fresh_graph && self.telemetry.graph_swaps.load(Ordering::Acquire) != self.graph_swaps
    }

    fn drain(&mut self, bounds: Option<(u64, Option<u64>)>) -> Result<(), &'static str> {
        if bounds.is_some() {
            self.graph_swaps = self.telemetry.session_trace_graph_swaps.load(Ordering::Relaxed);
            self.awaiting_fresh_graph = false;
            if self.telemetry.session_trace_live_input.load(Ordering::Acquire) {
                return Err("arrangement recording interrupted by live audio or midi input. record the input into a session slot first, then stop and press Record in Session.");
            }
            if self.telemetry.session_trace_opening_rejected.load(Ordering::Relaxed) {
                return Err("this performance already has playing notes or effect tails. stop, then press Record in Session to start a new take.");
            }
        }
        if self.graph_changed()
                && bounds.is_none_or(|(_, end)| end.is_none())
            || bounds.is_some() && self.telemetry.session_trace_invalid.load(Ordering::Acquire)
        {
            return Err("arrangement recording interrupted by a playback change");
        }
        if self.mix.as_mut().is_some_and(|mix| !mix.drain()) {
            return Err("arrangement recording filled its mixer event buffer");
        }
        let mut total = self.tracks.iter().map(|track| track.events.len()).sum::<usize>();
        for track in &mut self.tracks {
            let from = track.events.len();
            if !track.reader.drain(&mut track.events, from + MAX_SESSION_PERFORMANCE_EVENTS.saturating_sub(total)) {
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
    fn placements(&self, end: (u64, i64)) -> Vec<PerformedClip> {
        let mut placements = Vec::new();
        let mut pending = None;
        for &event in self.events.iter().filter(|event| event.frame < end.0) {
            if event.kind == SessionTransitionKind::OpeningTail {
                if let (Some(clip), Some(audio)) = (event.clip, event.opening_audio) {
                    let fade_frames = if audio.falling { audio.voice_gain } else { audio.track_gate };
                    let end_frame = event.frame.saturating_add(u64::from(fade_frames)).min(end.0);
                    placements.push(PerformedClip {
                        clip, cue: event, end: (end_frame, event.tick), follow_stop: false,
                    });
                }
                continue;
            }
            if let Some((clip, cue)) = pending.take() {
                placements.push(PerformedClip {
                    clip,
                    cue,
                    end: (event.frame, event.tick),
                    follow_stop: event.clip.is_none() && event.kind == SessionTransitionKind::Follow,
                });
            }
            pending = event.clip.map(|clip| (clip, event));
        }
        if let Some((clip, cue)) = pending {
            placements.push(PerformedClip { clip, cue, end, follow_stop: false });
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
        let clip = track.clips.iter().filter(|clip| {
            let start = clip.start.ticks();
            let end = start.saturating_add(clip.duration.ticks());
            end > from_tick && to_tick.is_none_or(|to| start < to)
        }).min_by_key(|clip| clip.start.ticks())?;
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
    fn performance_start_blocked(&mut self, start_frame: u64) -> bool {
        let from = self.tick_at_frame(start_frame);
        let message = self.project.tracks.iter()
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
    fn captured_clip_edit_blocked(&mut self, action: &str, ids: impl IntoIterator<Item = u64>) -> bool {
        let ids: HashSet<u64> = ids.into_iter().collect();
        let hit = self.project.tracks.iter().flat_map(|track| &track.clips)
            .any(|clip| ids.contains(&clip.id) && clip.session_capture.is_some());
        if hit {
            self.error = Some(format!(
                "recorded session clips can't be {action} yet. delete the clip and record the performance again."
            ));
        }
        hit
    }

    fn captured_time_edit_blocked(&mut self, action: &str, from_tick: i64) -> bool {
        let hit = self.project.tracks.iter().flat_map(|track| &track.clips).any(|clip| {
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

    fn queue_performance_scene(&mut self, scene: Option<u64>, boundary: Option<u64>) {
        use daw_engine::session::{SessionClock, SessionLaunch, SessionSceneClockUpdate, TrackLaunch};
        if self.pending_performance_scene.is_some() {
            self.status = "a scene is already queued".into();
            return;
        }
        let Some(driver) = self.driver.as_mut() else { return };
        let telemetry = driver.telemetry();
        let now = telemetry.project_frame.load(Ordering::Acquire);
        let lead = telemetry.live_clock().map_or(1024, |clock| clock.latency.max(512) * 2);
        let earliest = now.saturating_add(lead);
        let meters = &self.project.meter_changes;
        let meter = self.project.time_signature;
        let rate = self.sample_rate;
        let Ok(clock) = SessionClock::with_meter(&self.project.tempo_map, rate, meter, meters) else {
            self.error = Some("invalid session clock".into());
            return;
        };
        let grid = self.project.session.as_ref().map_or(LaunchGrid::None, |session| session.quantization);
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
        let new_boundary = project.tempo_map.sample_frame_at(MusicalTime::from_ticks(tick), rate);
        if frame <= now || new_boundary != Ok(frame) {
            self.error = Some("scene tempo change could not preserve the current clock".into());
            return;
        }
        let mut launch = SessionLaunch::new(0);
        for (index, track) in self.project.tracks.iter().enumerate() {
            if matches!(track.kind, TrackKind::Midi | TrackKind::Audio) {
                launch.tracks[index] = scene.and_then(|scene| track.session_slots.get(&scene))
                    .map_or(TrackLaunch::Stop, |clip| TrackLaunch::Clip(clip.id));
            }
        }
        let ticket = telemetry.session_scene_applied.load(Ordering::Acquire)
            .max(telemetry.session_scene_rejected.load(Ordering::Acquire)).saturating_add(1);
        let Ok(update) = SessionSceneClockUpdate::new(ticket, frame, tick, launch,
            &project.tempo_map, rate, meter, &project.meter_changes) else {
            self.error = Some("invalid scene clock".into());
            return;
        };
        if driver.controller().schedule_session_scene(update).is_err() {
            self.error = Some("session queue full. retry the scene launch.".into());
            return;
        }
        self.pending_performance_scene = Some(PendingPerformanceScene {
            ticket, frame, scene, map: project.tempo_map, meters: project.meter_changes,
        });
    }

    fn poll_performance_scene(&mut self) {
        let Some(pending) = self.pending_performance_scene.take() else { return };
        let telemetry = self.driver.as_ref().map(|driver| driver.telemetry())
            .or_else(|| self.parked_driver.as_ref().map(|parked| parked.driver.telemetry()))
            .or_else(|| self.session_performance.as_ref().map(|take| &take.telemetry));
        let Some(telemetry) = telemetry else { return };
        if telemetry.session_scene_applied.load(Ordering::Acquire) == pending.ticket {
            self.dirty |= self.project.tempo_map != pending.map || self.project.meter_changes != pending.meters;
            self.project.tempo_map = pending.map;
            self.project.meter_changes = pending.meters;
            self.session_scene = pending.scene.map(|scene| (scene, pending.frame));
        } else if telemetry.session_scene_rejected.load(Ordering::Acquire) == pending.ticket {
            self.error = Some("scene missed its playback boundary. retry the launch.".into());
        } else {
            self.pending_performance_scene = Some(pending);
        }
    }

    fn performance_clips<'a>(&self, track: &'a Track) -> Vec<&'a Clip> {
        let mut clips = track.clips.iter().filter(|clip| clip.session_capture.is_some()).collect::<Vec<_>>();
        clips.sort_by_key(|clip| {
            let capture = clip.session_capture.as_ref().unwrap();
            let order = match capture.cue {
                CapturedSessionCue::Initial => 0,
                CapturedSessionCue::OpeningTail => 1,
                _ => 2,
            };
            (self.performance_frame_at(clip.start.ticks(), capture.start_offset_ns), order, clip.id)
        });
        clips
    }

    fn performance_audio_voice(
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
        let ClipKind::Audio(audio) = &clip.kind else { return Ok(voice) };
        let Some(prepared) = self.media.get(&audio.source) else {
            return Ok(voice.with_envelopes(envelopes));
        };
        let placement = self.session_audio_placement(clip, audio);
        let pcm = match prepared.asset.as_ref() {
            AudioAsset::Streamed(_) if stream_live => {
                return live_media.session.remove(&clip.id)
                    .map(|voice| voice.with_envelopes(envelopes))
                    .ok_or_else(|| "missing prepared session performance voice".into());
            }
            AudioAsset::Streamed(asset) if stream_offline => {
                let source = daw_engine::OfflineLaneClip::new(placement, asset, audio.source.clone())
                    .map_err(|error| format!("{}: {error}", audio.source.display()))?;
                return Ok(voice.with_offline_audio(source).with_envelopes(envelopes));
            }
            AudioAsset::Resident(asset) => Arc::clone(&asset.frames),
            AudioAsset::Streamed(_) => resident_pcm.get(&audio.source).cloned()
                .ok_or_else(|| "missing prepared session performance audio".to_owned())?,
        };
        Ok(voice.with_audio(Source::LoopedSamples {
            frames: pcm,
            start_frame: placement.start_frame,
            loop_frames: placement.end_frame.saturating_sub(placement.start_frame).max(1),
            source_offset_frames: placement.source_offset_frames,
            gain: placement.gain,
            fade_in_frames: placement.fade_in_frames,
            fade_out_frames: placement.fade_out_frames,
            play: placement.play,
        }).with_envelopes(envelopes))
    }

    fn begin_arrangement_performance(&mut self) {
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
        let Some(mut driver) = self.driver.take() else { return };
        self.prepare_arrangement_performance(&mut driver, false);
        self.driver = Some(driver);
    }

    fn prepare_arrangement_performance(&mut self, driver: &mut AudioDriver, fresh: bool) -> bool {
        if self.session_trace_readers.is_empty() || self.session_performance.is_some() {
            self.status = "add a session clip before recording the performance".into();
            return false;
        }
        if !fresh && !driver.controller().graph_swap_settled() {
            self.status = "audio graph is loading. retry arrangement record.".into();
            return false;
        }
        let telemetry = Arc::clone(driver.telemetry());
        let Some(ticket) = telemetry.session_trace_ticket.load(Ordering::Acquire).checked_add(1) else {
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
            let material = self.project.tracks.iter().find(|track| track.id == id)
                .map_or_else(HashMap::new, |track| {
                    track.session_slots.values().map(|clip| (clip.id, clip.clone())).collect()
                });
            tracks.push(TracedSessionTrack { id, reader, material, events: Vec::new() });
        }
        self.session_performance = Some(SessionPerformanceCapture {
            ticket, graph_swaps, telemetry, tracks, mix, ending: false, return_to_arrangement: false, failure: None,
            awaiting_fresh_graph: fresh,
            interrupted_end: None,
        });
        self.status = "recording session to arrangement".into();
        true
    }

    fn end_arrangement_performance(&mut self) {
        let Some(take) = self.session_performance.as_mut() else { return };
        if take.ending {
            return;
        }
        let Some(driver) = self.driver.as_mut() else { return };
        if driver.controller().immediate(EngineCommand::EndSessionTrace { ticket: take.ticket }).is_err() {
            self.error = Some("arrangement record queue is full. try again.".into());
            return;
        }
        take.ending = true;
    }

    fn poll_arrangement_performance(&mut self) {
        let Some(take) = self.session_performance.take() else { return };
        let transport_stopped = take.telemetry.session_trace_stop_ack.load(Ordering::Acquire) == take.ticket;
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
        if let Some(message) = take.failure {
            self.error = Some(message.into());
        } else if let Some((start, end)) = ended {
            match self.publish_arrangement_performance(&take, start, end) {
                Ok(count) => self.status = format!("recorded {count} performance clips to arrangement"),
                Err(error) => self.error = Some(error),
            }
        } else {
            self.error = Some("arrangement recording ended before the audio callback confirmed it".into());
        }
        if self.playing && !stopped {
            self.session_trace_readers = take.tracks.into_iter().map(|track| (track.id, track.reader)).collect();
            self.session_mix_reader = take.mix.map(|mix| mix.reader);
            if take.return_to_arrangement {
                self.back_to_arrangement();
            }
        } else if !self.playing && take.interrupted_end.is_none() {
            self.start_midi_monitor();
        }
    }

    fn finish_session_performance_after_stream_loss(&mut self) {
        let Some(take) = self.session_performance.as_mut() else { return };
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
            self.project.tracks.iter().map(|track| track.clips.len()).sum(),
        );
        let mut next = self.next_id;
        let mut compiled = Vec::new();
        for track in &take.tracks {
            let Some((index, destination)) = self.project.tracks.iter().enumerate()
                .find(|(_, source)| source.id == track.id) else {
                return Err("a recorded session track was removed during capture".into());
            };
            let placements = track.placements((end, end_tick));
            if placements.is_empty() {
                continue;
            }
            if destination.frozen.is_some() {
                return Err(format!("unfreeze '{}' before recording its session clips to arrangement", destination.name));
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
                    SessionTransitionKind::Stop => return Err("invalid arrangement recording event".into()),
                };
                clip.session_capture = Some(CapturedSessionClip {
                    loop_ticks,
                    phase_ticks: placement.cue.tick.saturating_sub(placement.cue.anchor_tick).max(0) as u64,
                    launch_age_ticks: placement.cue.tick.saturating_sub(placement.cue.launch_tick).max(0) as u64,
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
            let ids = compiled.iter().flat_map(|(_, clips)| clips.iter().map(|clip| clip.id)).collect();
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

    fn performance_frame_offset(&self, frame: u64, tick: i64) -> i64 {
        let delta = i128::from(frame) - i128::from(self.tick_to_frame(tick));
        i64::try_from(delta * 1_000_000_000 / i128::from(self.sample_rate)).unwrap_or(0)
    }

    fn performance_frame_at(&self, tick: i64, ns: i64) -> u64 {
        let numerator = i128::from(ns) * i128::from(self.sample_rate);
        let offset = ((numerator + numerator.signum() * 500_000_000) / 1_000_000_000) as i64;
        self.tick_to_frame(tick).saturating_add_signed(offset)
    }

    fn performance_replay_cues(&self, clips: &[&Clip]) -> Vec<SessionReplayCue> {
        let mut cues = Vec::new();
        for (index, clip) in clips.iter().enumerate() {
            let capture = clip.session_capture.as_ref().expect("only captured clips");
            let tick = clip.start.ticks();
            let frame = self.performance_frame_at(tick, capture.start_offset_ns);
            let stop_tick = tick.saturating_add(clip.duration.ticks());
            let stop = self.performance_frame_at(stop_tick, capture.end_offset_ns);
            cues.push(SessionReplayCue {
                frame, tick, clip: Some(clip.id), source_clip: capture.source_clip,
                phase_ticks: capture.phase(), launch_age_ticks: capture.launch_age(),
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
            let continues = clips[index + 1..].iter().find(|next| {
                next.session_capture.as_ref().unwrap().cue != CapturedSessionCue::OpeningTail
            }).is_some_and(|next| {
                let next_capture = next.session_capture.as_ref().unwrap();
                self.performance_frame_at(next.start.ticks(), next_capture.start_offset_ns) == stop
            });
            if capture.follow_stop || !continues {
                cues.push(SessionReplayCue {
                    frame: stop, tick: stop_tick, clip: None, source_clip: 0,
                    phase_ticks: 0, launch_age_ticks: 0, opening_audio: None,
                    kind: if capture.follow_stop { SessionTransitionKind::Follow } else { SessionTransitionKind::Stop },
                });
            }
        }
        cues
    }
}

#[cfg(test)]
mod session_performance_tests {
    use super::*;
    use daw_core::{load_project_bytes, project_to_json};
    use daw_engine::session::{SessionLaunch, TrackLaunch};

    pub(super) fn h02_pending_session_capture() -> Studio {
        h02_session_capture_with_renderer().0
    }

    fn h02_session_capture_with_renderer() -> (Studio, daw_engine::Controller, daw_engine::RenderEngine) {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Performance", Tempo::default());
        let mut track = Track::new(1, "Instrument", TrackKind::Midi);
        let mut clip = captured_midi_clip(2, 0, PPQ);
        clip.session_capture = None;
        track.session_slots.insert(1, clip.clone());
        studio.project.tracks.push(track);
        studio.next_id = 3;
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;

        let (mut control, mut renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        control.immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 }).unwrap();
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(2);
        control.launch_session(launch).unwrap();
        renderer.process_interleaved(&mut [0.0; 1024 * 2], 2);
        let (id, reader) = studio.session_trace_readers.pop().unwrap();
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1,
            telemetry: Arc::clone(control.telemetry()),
            graph_swaps: 0,
            awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: vec![TracedSessionTrack {
                id,
                reader,
                material: [(2, clip)].into(),
                events: Vec::new(),
            }],
            mix: None,
            ending: false,
            return_to_arrangement: false,
            failure: None,
        });
        (studio, control, renderer)
    }

    #[test]
    fn a_track_and_remote_cc_records_the_mapped_fader_without_discarding_the_take() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Mapped performance", Tempo::default());
        let mut track = Track::new(1, "MIDI", TrackKind::Midi);
        track.volume = 0.25;
        track.session_slots.insert(1, Clip {
            id: 2, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 60, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
                velocity: 127, muted: false,
            }])),
            scale_override: None, groove: None, color: None, session_capture: None,
            envelopes: Vec::new(), take_id: None,
        });
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;
        let port = Arc::<str>::from("Performance controller");
        studio.midi_ports.insert(port.to_string(), MidiPortSetting { track: true, remote: true, sync: false });
        studio.project.midi_mappings.push(MidiMapping {
            port: port.to_string(), channel: Some(0), control: MidiControl::Cc(7),
            mode: MidiLearnMode::Absolute, min: 0.0, max: 1.0, takeover: MidiTakeover::Jump,
            target: MidiTarget::Param(AutomationTarget::Volume),
        });

        let graph = studio.compiled_graph().unwrap();
        let mut mix = studio.begin_session_mix_capture().unwrap();
        let (mut control, mut renderer) = daw_engine::create_engine(graph);
        control.immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 }).unwrap();
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(2);
        control.launch_session(launch).unwrap();
        let now = live_clock_ns();
        let mut output = [0.0; 257 * 2];
        renderer.process_interleaved_at(&mut output, 2, now);
        assert!(output.iter().any(|sample| sample.abs() > 0.001), "the slot is playing");

        let shared = LiveMidiShared::default();
        *shared.sender.lock().unwrap() = Some(control.live_midi_sender());
        let settings = studio.midi_port_setting(&port);
        let node = Studio::track_midi_node(1).unwrap();
        let mut router = LiveMidiRouter::with_port(shared, port.clone(),
            Arc::new(std::sync::Mutex::new([(node, 1); 16])), Arc::new(AtomicBool::new(settings.track)));
        let event = MidiInputEvent::ControlChange { channel: 0, controller: 7, value: 100 };
        let routed = router.route(event, now);
        assert!(routed.delivered && routed.node == Some(node));
        studio.apply_routed_midi(routed);
        studio.midi_remote_event(&port, event);
        let gain = studio.project.tracks[0].volume;
        assert!(gain > 0.25);
        assert!(studio.submit_session_mixer(&mut control));
        let next_callback = now + (257_u64 * 1_000_000_000).div_ceil(48_000);
        renderer.process_interleaved_at(&mut output, 2, next_callback);
        assert_eq!(control.telemetry().session_trace_end.load(Ordering::Acquire), 0);
        assert!(!control.telemetry().session_trace_live_input.load(Ordering::Relaxed));
        assert!(mix.drain());
        assert!(mix.events.iter().any(|event| matches!(event.command,
            EngineCommand::RampGain { node, target_gain, .. }
                if node == Studio::session_midi_node(1).unwrap() && target_gain == gain
        )));
    }

    #[test]
    fn arrangement_capture_started_mid_clip_reopens_and_exports_exact_samples() {
        assert_opening_audio_replays(false, false);
    }

    #[test]
    fn arrangement_capture_started_mid_crossfade_reopens_and_exports_both_voices() {
        assert_opening_audio_replays(true, false);
    }

    #[test]
    fn seeking_into_the_opening_crossfade_keeps_its_gain_across_a_short_loop_wrap() {
        assert_opening_audio_replays(true, true);
    }

    fn assert_opening_audio_replays(crossfade: bool, short_loop: bool) {
        const RATE: u32 = 48_000;
        let temp = std::env::temp_dir().join(format!(
            "rusty-opening-capture-{}-{crossfade}-{short_loop}", std::process::id(),
        ));
        fs::create_dir(&temp).unwrap();
        let mut studio = Studio::with_sample_rate(RATE);
        studio.media_loader = MediaLoader::new(temp.join("cache"), false);
        studio.project = Project::new("Live capture", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        for (scene, sign) in [(1, 1_i16), (2, -1_i16)] {
            let path = temp.join(format!("scene-{scene}.wav"));
            let mut wav = hound::WavWriter::create(&path, hound::WavSpec {
                channels: 1, sample_rate: RATE, bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            }).unwrap();
            for frame in 0..24_000 {
                wav.write_sample(sign * (6000 + (frame % 227) as i16 * 45)).unwrap();
            }
            wav.finalize().unwrap();
            let mut audio = AudioClip::new(path);
            audio.fade_in_ms = 3;
            audio.fade_out_ms = 5;
            track.session_slots.insert(scene, Clip {
                id: scene + 1, start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(if scene == 2 && short_loop { 2 } else { PPQ }),
                kind: ClipKind::Audio(audio), scale_override: None, groove: None, color: None,
                envelopes: Vec::new(), session_capture: None, take_id: None,
            });
        }
        studio.project.tracks.push(track);
        studio.next_id = 4;
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;
        let graph = studio.compiled_graph().unwrap();
        let material = studio.project.tracks[0].session_slots.values()
            .map(|clip| (clip.id, clip.clone())).collect();
        let (mut control, mut renderer) = daw_engine::create_engine(graph);
        control.immediate(EngineCommand::Play).unwrap();
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(2);
        control.launch_session(launch).unwrap();
        // Begin the take at a sub-tick sample. The longer pre-roll also
        // puts the first clip near the end of its original loop.
        renderer.process_interleaved(&mut vec![0.0; 23_731 * 2], 2);
        if crossfade {
            launch.tracks[0] = TrackLaunch::Clip(3);
            control.launch_session(launch).unwrap();
            renderer.process_interleaved(&mut [0.0; 31 * 2], 2);
        }
        control.immediate(EngineCommand::BeginSessionTrace { ticket: 1 }).unwrap();
        let mut live = vec![0.0; 800 * 2];
        renderer.process_interleaved(&mut live, 2);
        control.immediate(EngineCommand::EndSessionTrace { ticket: 1 }).unwrap();
        renderer.process_interleaved(&mut [0.0; 8], 2);
        let [(id, reader)] = std::mem::take(&mut studio.session_trace_readers).try_into().ok().unwrap();
        let mut capture = SessionPerformanceCapture {
            ticket: 1, telemetry: Arc::clone(control.telemetry()), graph_swaps: 0, awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: vec![TracedSessionTrack {id, reader, material, events: Vec::new()}],
            mix: None, ending: true, return_to_arrangement: false, failure: None,
        };
        let (start, end) = capture.bounds().unwrap();
        let end = end.unwrap();
        capture.drain(capture.bounds()).unwrap();
        assert_eq!(
            studio.publish_arrangement_performance(&capture, start, end).unwrap(),
            1 + usize::from(crossfade),
        );
        studio.project.tracks[0].session_slots.clear();
        let bytes = project_to_json(&studio.project, true).unwrap();
        studio.project = load_project_bytes(&bytes).unwrap().project;
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        let (mut control, mut renderer) = daw_engine::create_engine(
            studio.compiled_graph_with_live(false).unwrap(),
        );
        control.immediate(EngineCommand::Play).unwrap();
        let mut playback = vec![0.0; end as usize * 2];
        for block in playback.chunks_mut(131 * 2) {
            renderer.process_interleaved(block, 2);
        }
        assert!(live[0].abs() > 0.001);
        let assert_recorded_samples = |output: &[f32]| {
            let replayed = &output[start as usize * 2..end as usize * 2];
            let mismatch = live.iter().zip(replayed).position(|(live, replayed)| live != replayed);
            assert_eq!(mismatch.map(|i| (i / 2, live[i], replayed[i])), None);
        };
        assert_recorded_samples(&playback);

        if crossfade {
            let frame = start + if short_loop { 37 } else { 17 };
            let (mut control, mut renderer) = daw_engine::create_engine(
                studio.compiled_graph_with_live(false).unwrap(),
            );
            control.immediate(EngineCommand::Seek { project_frame: frame }).unwrap();
            control.immediate(EngineCommand::Play).unwrap();
            let mut sought = [0.0; 257 * 2];
            renderer.process_interleaved(&mut sought, 2);
            let want = &playback[frame as usize * 2..frame as usize * 2 + sought.len()];
            let mismatch = sought.iter().zip(want).position(|(sought, want)| sought != want);
            assert_eq!(mismatch.map(|i| (i / 2, sought[i], want[i])), None);
        }

        // Force the normal streamed export reader on the same saved clip
        // material. This must honor both voices' independent loop positions.
        studio.media.clear();
        studio.media_loader = MediaLoader::new(temp.join("cache"), true).with_resident_threshold(0);
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        assert!(studio.media.values().all(|asset| matches!(asset.asset.as_ref(), AudioAsset::Streamed(_))));
        let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        let mut output = Vec::new();
        stream_export(compiled, &schedule, 0, end, false, |block| {
            output.extend_from_slice(block);
            Ok(())
        }).unwrap();
        assert_recorded_samples(&output);
        fs::remove_dir_all(temp).unwrap();
    }

    fn captured_midi_clip(id: u64, start: i64, duration: i64) -> Clip {
        Clip {
            id,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(duration),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: Some(CapturedSessionClip {
                loop_ticks: NonZeroU64::new(duration as u64).unwrap(),
                phase_ticks: 0,
                launch_age_ticks: 0,
                start_offset_ns: 0,
                end_offset_ns: 0,
                cue: CapturedSessionCue::Initial,
                follow_stop: false,
                source_clip: 99,
                opening_audio: None,
            }),
            take_id: None,
            groove: None,
            color: None,
        }
    }

    #[test]
    fn capture_start_is_refused_over_existing_arrangement_clips_and_names_the_bar() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Overlap", Tempo::default());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        track.session_slots.insert(1, captured_midi_clip(2, 0, PPQ));
        let mut plain = captured_midi_clip(3, 4 * PPQ, 4 * PPQ);
        plain.session_capture = None;
        track.clips.push(plain);
        let mut other = Track::new(5, "No slots", TrackKind::Midi);
        let mut blocker = captured_midi_clip(6, 0, 8 * PPQ);
        blocker.session_capture = None;
        other.clips.push(blocker);
        studio.project.tracks = vec![track, other];
        let before = studio.project.clone();

        // The clip at bar 2 is after the start: refused, naming bar 2.
        assert!(studio.performance_start_blocked(0));
        assert_eq!(
            studio.error.as_deref(),
            Some("'Keys' already has arrangement clips at bar 2. clear them or choose another range before recording the session.")
        );
        // Starting at or after the clip's end is allowed.
        studio.error = None;
        let after = studio.tick_to_frame(8 * PPQ);
        assert!(!studio.performance_start_blocked(after));
        assert!(studio.error.is_none());
        assert_eq!(studio.project, before);
    }

    #[test]
    fn recorded_session_clips_refuse_edits_that_would_replay_something_unperformed() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Captured edits", Tempo::default());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        track.clips.push(captured_midi_clip(2, PPQ, 4 * PPQ));
        studio.project.tracks = vec![track];
        let before = studio.project.clone();
        let captured = studio.project.tracks[0].clips[0].clone();
        let refused = |studio: &Studio, word: &str| {
            assert!(
                studio.error.as_deref().is_some_and(|error| error.contains(word)
                    && error.contains("record the performance again")),
                "{:?}",
                studio.error
            );
            assert_eq!(studio.project, before);
        };

        studio.apply_clip_trim(2, ClipTrimEdge::Right, -PPQ);
        refused(&studio, "trimmed");
        studio.error = None;
        studio.insert_clip_copies(vec![(1, captured)], 4 * PPQ, true);
        refused(&studio, "copied or pasted");
        studio.error = None;
        assert!(studio.captured_clip_edit_blocked("split", [2]));
        refused(&studio, "split");
        studio.error = None;
        studio.time_selection = Some((2 * PPQ, 3 * PPQ));
        assert!(!studio.insert_time_selection());
        refused(&studio, "inserted");
        studio.error = None;
        assert!(!studio.delete_time_selection());
        refused(&studio, "deleted");
        // A range entirely after the captured clip is still editable.
        studio.error = None;
        assert!(!studio.captured_time_edit_blocked("inserted", 5 * PPQ));
        assert!(studio.error.is_none());
    }

    #[test]
    fn h02_audio_settings_preserve_session_capture_through_finalization() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Performance", Tempo::default());
        let mut track = Track::new(1, "Instrument", TrackKind::Midi);
        let mut clip = captured_midi_clip(2, 0, PPQ);
        clip.session_capture = None;
        track.session_slots.insert(1, clip.clone());
        studio.project.tracks.push(track);
        studio.next_id = 3;
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;
        studio.backend = Backend::PulseAudio;
        studio.settings.preferred_sample_rate = None;
        studio.buffer_frames = 128;
        let (mut control, mut renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        control.immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 }).unwrap();
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(2);
        control.launch_session(launch).unwrap();
        renderer.process_interleaved(&mut [0.0; 1024], 2);
        let (id, reader) = studio.session_trace_readers.pop().unwrap();
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1, telemetry: Arc::clone(control.telemetry()), graph_swaps: 0, awaiting_fresh_graph: false,
            tracks: vec![TracedSessionTrack {id, reader, material: [(2, clip)].into(), events: Vec::new()}],
            mix: None, ending: false, return_to_arrangement: false, failure: None,
            interrupted_end: None,
        });
        studio.set_backend(Backend::Alsa);
        assert_eq!(studio.backend, Backend::PulseAudio);
        assert!(studio.error.take().unwrap().contains("finish the take"));
        studio.set_preferred_sample_rate(Some(44_100));
        assert_eq!(studio.settings.preferred_sample_rate, None);
        assert!(studio.error.take().unwrap().contains("finish the take"));
        studio.set_buffer_frames(512);
        assert_eq!(studio.buffer_frames, 128);
        assert!(studio.error.take().unwrap().contains("finish the take"));
        assert!(studio.session_performance.is_some() && studio.playing);
        control.immediate(EngineCommand::EndSessionTrace { ticket: 1 }).unwrap();
        renderer.process_interleaved(&mut [0.0; 8], 2);
        studio.poll_arrangement_performance();
        assert!(studio.session_performance.is_none());
        assert_eq!(studio.project.tracks[0].clips.len(), 1, "{:?}", studio.error);
        assert!(studio.project.tracks[0].clips[0].session_capture.is_some());
    }

    #[test]
    fn h02_output_loss_publishes_pending_session_capture_once_and_restores_it() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Performance", Tempo::default());
        let mut track = Track::new(1, "Instrument", TrackKind::Midi);
        let mut clip = captured_midi_clip(2, 0, PPQ);
        clip.session_capture = None;
        track.session_slots.insert(1, clip.clone());
        studio.project.tracks.push(track);
        studio.next_id = 3;
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;

        let (mut control, mut renderer) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        control.immediate(EngineCommand::PlayAndBeginSessionTrace { ticket: 1 }).unwrap();
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(2);
        control.launch_session(launch).unwrap();
        renderer.process_interleaved(&mut [0.0; 1024 * 2], 2);
        let (id, reader) = studio.session_trace_readers.pop().unwrap();
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1,
            telemetry: Arc::clone(control.telemetry()),
            graph_swaps: 0,
            awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: vec![TracedSessionTrack {
                id,
                reader,
                material: [(2, clip)].into(),
                events: Vec::new(),
            }],
            mix: None,
            ending: false,
            return_to_arrangement: false,
            failure: None,
        });

        studio.stop_after_stream_failure();
        studio.stop_after_stream_failure();

        assert!(studio.session_performance.is_none());
        assert!(!studio.playing);
        assert_eq!(studio.project.tracks[0].clips.len(), 1, "{:?}", studio.error);
        assert!(studio.project.tracks[0].clips[0].session_capture.is_some());
        assert!(studio.status.contains("recorded 1 performance clips to arrangement"));
        assert!(studio.error.is_none());

        let bytes = project_to_json(&studio.project, true).unwrap();
        let restored = load_project_bytes(&bytes).unwrap().project;
        assert_eq!(restored.tracks[0].clips.len(), 1);
        assert!(restored.tracks[0].clips[0].session_capture.is_some());
    }

    #[test]
    fn h02_output_loss_applies_acknowledged_scene_clock_before_publication() {
        const RATE: u32 = 48_000;
        let mut studio = h02_pending_session_capture();
        let telemetry = Arc::clone(&studio.session_performance.as_ref().unwrap().telemetry);
        let end_frame = telemetry.project_frame.load(Ordering::Acquire);
        let mut scene_map = studio.project.tempo_map.clone();
        scene_map
            .insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap())
            .unwrap();
        let expected_end_tick = scene_map.tick_at_frame(end_frame, RATE).unwrap();
        let meters = vec![(0, daw_core::TimeSignature::new(3, 4).unwrap())];
        studio.pending_performance_scene = Some(PendingPerformanceScene {
            ticket: 7,
            frame: 0,
            scene: Some(2),
            map: scene_map.clone(),
            meters: meters.clone(),
        });
        telemetry.session_scene_applied.store(7, Ordering::Release);

        studio.stop_after_stream_failure();

        assert!(studio.session_performance.is_none());
        assert!(studio.pending_performance_scene.is_none());
        assert_eq!(studio.project.tempo_map, scene_map);
        assert_eq!(studio.project.meter_changes, meters);
        assert_eq!(studio.session_scene, Some((2, 0)));
        let clip = &studio.project.tracks[0].clips[0];
        assert_eq!(clip.start.ticks() + clip.duration.ticks(), expected_end_tick);
    }

    #[test]
    fn h02_output_loss_discards_unacknowledged_scene_clock_before_publication() {
        const RATE: u32 = 48_000;
        let mut studio = h02_pending_session_capture();
        let telemetry = Arc::clone(&studio.session_performance.as_ref().unwrap().telemetry);
        let end_frame = telemetry.project_frame.load(Ordering::Acquire);
        let old_map = studio.project.tempo_map.clone();
        let expected_end_tick = old_map.tick_at_frame(end_frame, RATE).unwrap();
        let mut queued_map = old_map.clone();
        queued_map
            .insert(MusicalTime::ZERO, Tempo::from_bpm(60.0).unwrap())
            .unwrap();
        let queued_meters = vec![(0, daw_core::TimeSignature::new(3, 4).unwrap())];
        studio.pending_performance_scene = Some(PendingPerformanceScene {
            ticket: 7,
            frame: 0,
            scene: Some(2),
            map: queued_map,
            meters: queued_meters,
        });

        studio.stop_after_stream_failure();

        assert!(studio.session_performance.is_none());
        assert!(studio.pending_performance_scene.is_none());
        assert_eq!(studio.project.tempo_map, old_map);
        assert!(studio.project.meter_changes.is_empty());
        assert!(studio.session_scene.is_none());
        let clip = &studio.project.tracks[0].clips[0];
        assert_eq!(clip.start.ticks() + clip.duration.ticks(), expected_end_tick);
    }

    #[test]
    fn h02_pulse_auto_watchdog_finalizes_take_before_rate_probe_and_restart() {
        use std::cell::Cell;

        let mut studio = h02_pending_session_capture();
        studio.backend = Backend::PulseAudio;
        studio.settings.preferred_sample_rate = None;
        let probed = Cell::new(false);
        let restarted = Cell::new(false);
        let (rate_changed, had_session_take) = studio.restart_after_pulse_auto_stall(
            |studio| {
                assert!(studio.session_performance.is_none());
                assert_eq!(studio.project.tracks[0].clips.len(), 1);
                assert!(studio.status.contains("recorded 1 performance clips"));
                assert_eq!(studio.sample_rate, 48_000);
                probed.set(true);
                44_100
            },
            |studio| {
                assert!(probed.get());
                assert!(studio.session_performance.is_none());
                assert_eq!(studio.project.tracks[0].clips.len(), 1);
                assert_eq!(studio.audio_health.server_rate, Some(44_100));
                restarted.set(true);
            },
        );

        assert!(rate_changed);
        assert!(had_session_take);
        assert!(restarted.get());
    }

    #[test]
    fn h02_output_loss_keeps_scene_applied_after_trace_end() {
        use daw_core::session::{SceneSetting, Session};
        use daw_engine::session::SessionSceneClockUpdate;

        const RATE: u32 = 48_000;
        const SCENE_TICKET: u32 = 7;
        let (mut studio, mut control, mut renderer) = h02_session_capture_with_renderer();
        let telemetry = Arc::clone(control.telemetry());
        let old_map = studio.project.tempo_map.clone();
        let scene_tick = 96;
        let scene_frame = old_map.sample_frame_at(MusicalTime::from_ticks(scene_tick), RATE).unwrap();
        let mut scene_project = studio.project.clone();
        scene_project.session = Some(Session {
            scene_settings: vec![SceneSetting {
                scene: 2,
                tempo: Some(Tempo::from_bpm(60.0).unwrap()),
                time_signature: Some(daw_core::TimeSignature::new(3, 4).unwrap()),
                ..SceneSetting::default()
            }],
            ..Session::default()
        });
        assert!(scene_project.apply_scene_at(2, scene_tick));
        let update = SessionSceneClockUpdate::new(
            SCENE_TICKET, scene_frame, scene_tick, SessionLaunch::new(0),
            &scene_project.tempo_map, RATE, scene_project.time_signature, &scene_project.meter_changes,
        ).unwrap();
        control.schedule_session_scene(update).unwrap();
        studio.pending_performance_scene = Some(PendingPerformanceScene {
            ticket: SCENE_TICKET,
            frame: scene_frame,
            scene: Some(2),
            map: scene_project.tempo_map.clone(),
            meters: scene_project.meter_changes.clone(),
        });
        control.immediate(EngineCommand::EndSessionTrace { ticket: 1 }).unwrap();
        renderer.process_interleaved(&mut [0.0; 2048 * 2], 2);
        let trace_end = telemetry.session_trace_end.load(Ordering::Acquire).checked_sub(1).unwrap();
        assert!(trace_end < scene_frame);
        assert!(telemetry.project_frame.load(Ordering::Acquire) > scene_frame);
        assert_eq!(telemetry.session_scene_applied.load(Ordering::Acquire), SCENE_TICKET);
        let expected_end_tick = old_map.tick_at_frame(trace_end, RATE).unwrap();
        drop(renderer);

        studio.stop_after_stream_failure();

        assert!(studio.session_performance.is_none());
        assert!(studio.pending_performance_scene.is_none());
        assert_eq!(studio.project.tempo_map, scene_project.tempo_map);
        assert_eq!(studio.project.meter_changes, scene_project.meter_changes);
        assert_eq!(studio.session_scene, Some((2, scene_frame)));
        let clip = &studio.project.tracks[0].clips[0];
        assert_eq!(clip.start.ticks() + clip.duration.ticks(), expected_end_tick);
    }

    #[test]
    fn h02_pulse_auto_watchdog_does_not_restore_an_old_error_after_publication() {
        for rate in [44_100, 48_000] {
            let mut studio = h02_pending_session_capture();
            studio.error = Some("arrangement record queue is full. try again.".into());
            let expected_restart = rate != studio.sample_rate;
            let restarted = std::cell::Cell::new(false);

            let (rate_changed, had_session_take) = studio.restart_after_pulse_auto_stall(
                |_| rate,
                |studio| {
                    restarted.set(true);
                    studio.error = None;
                },
            );

            assert!(had_session_take);
            assert_eq!(rate_changed, expected_restart);
            assert_eq!(restarted.get(), expected_restart);
            assert!(studio.error.is_none());
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
            assert!(studio.status.contains("recorded 1 performance clips") || expected_restart);
        }
    }

    #[test]
    fn h02_pulse_auto_watchdog_keeps_a_failed_publication_across_restart() {
        let mut studio = h02_pending_session_capture();
        studio.backend = Backend::PulseAudio;
        studio.settings.preferred_sample_rate = None;
        studio.project.tracks[0].clips.push(captured_midi_clip(9, 0, PPQ));

        let (rate_changed, had_session_take) = studio.restart_after_pulse_auto_stall(
            |_| 44_100,
            |studio| {
                // A successful reopen clears the transient error and status.
                studio.error = None;
                studio.status = "audio clock changed: rebuilding graph at new rate".into();
            },
        );

        assert!(rate_changed);
        assert!(had_session_take);
        let error = studio.error.as_deref().unwrap_or_default();
        assert!(error.contains("already has arrangement clips"), "{error}");
    }

    #[test]
    fn stopped_monitor_keeps_the_driver_parked_until_arrangement_capture_finishes() {
        let mut studio = Studio::with_sample_rate(48_000);
        let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1,
            telemetry: Arc::clone(control.telemetry()),
            graph_swaps: 0, awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: Vec::new(),
            mix: None,
            ending: true,
            return_to_arrangement: false,
            failure: None,
        });
        // Acquiring a monitor graph resets MIDI routing before touching the
        // device, so the sentinel detects entry without a hardware stream.
        studio.computer_keyboard_held.insert(egui::Key::A, (60, 100, 1));
        studio.start_monitor_driver();
        assert_eq!(studio.computer_keyboard_held.get(&egui::Key::A), Some(&(60, 100, 1)));
        assert!(studio.driver.is_none());
        assert!(studio.session_performance.is_some());
    }

    #[test]
    fn arrangement_reopens_with_the_performed_slot_material_and_exact_samples() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Performance", Tempo::default());
        let mut track = Track::new(1, "Instrument", TrackKind::Midi);
        let path = std::env::temp_dir().join(format!("rusty-session-performance-{}.wav", std::process::id()));
        let mut wav = hound::WavWriter::create(&path, hound::WavSpec {
            channels: 1, sample_rate: 48_000, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }).unwrap();
        for frame in 0..24_000 {
            wav.write_sample((frame % 211) as i16 * 20 - 2100).unwrap();
        }
        wav.finalize().unwrap();
        let mut audio = Track::new(4, "Audio", TrackKind::Audio);
        let mut source = AudioClip::new(path.clone());
        source.fade_in_ms = 3;
        source.fade_out_ms = 4;
        audio.session_slots.insert(1, Clip {
            id: 5, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(source), scale_override: None, groove: None, color: None,
            envelopes: Vec::new(), session_capture: None, take_id: None,
        });
        audio.frozen = Some(daw_core::FrozenRender { path: path.clone(), frames: 24_000 });
        let mut unplayed = Track::new(6, "Unplayed frozen track", TrackKind::Audio);
        unplayed.frozen = Some(daw_core::FrozenRender { path: path.with_extension("missing"), frames: 1 });
        unplayed.session_slots.insert(1, Clip { id: 7, ..audio.session_slots[&1].clone() });
        for (scene, pitch) in [(1, 60), (2, 67)] {
            let duration = MusicalTime::from_ticks(PPQ);
            let mut envelope = AutomationLane::new(AutomationTarget::Volume);
            envelope.set_point(MusicalTime::ZERO, 0.1);
            envelope.set_point(MusicalTime::from_ticks(PPQ / 4), 0.6);
            track.session_slots.insert(scene, Clip {
                id: scene + 1,
                start: MusicalTime::ZERO,
                duration,
                kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                    step: Default::default(),
                    pitch, start: MusicalTime::ZERO, duration, velocity: 127, muted: false,
                }])),
                scale_override: None,
                envelopes: vec![daw_core::ClipEnvelope { lane: envelope, loop_ticks: None }],
                take_id: None, groove: None, color: None, session_capture: None,
            });
        }
        studio.project.tracks.push(track);
        studio.project.tracks.push(audio);
        studio.project.tracks.push(unplayed);
        studio.selected_track = Some(6);
        studio.next_id = 8;
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;
        let graph = studio.compiled_graph().unwrap();
        let mix = studio.begin_session_mix_capture();
        let (mut control, mut renderer) = daw_engine::create_engine(graph);
        control.immediate(EngineCommand::Play).unwrap();
        control.immediate(EngineCommand::BeginSessionTrace { ticket: 1 }).unwrap();
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(2);
        launch.tracks[1] = TrackLaunch::Clip(5);
        control.launch_session(launch).unwrap();
        let mut live = vec![0.0; 2571 * 2];
        renderer.process_interleaved(&mut live[..683 * 2], 2);
        studio.project.master.volume = 0.6;
        studio.project.tracks[0].pan = -0.5;
        assert!(studio.submit_session_mixer(&mut control));
        launch.tracks[0] = TrackLaunch::Clip(3);
        launch.tracks[1] = TrackLaunch::Keep;
        control.launch_session(launch).unwrap();
        renderer.process_interleaved(&mut live[683 * 2..1439 * 2], 2);
        launch.tracks[0] = TrackLaunch::Stop;
        launch.tracks[1] = TrackLaunch::Stop;
        control.launch_session(launch).unwrap();
        renderer.process_interleaved(&mut live[1439 * 2..], 2);
        control.immediate(EngineCommand::EndSessionTrace { ticket: 1 }).unwrap();
        renderer.process_interleaved(&mut [0.0; 8], 2);
        let mut capture = SessionPerformanceCapture {
            ticket: 1, telemetry: Arc::clone(control.telemetry()),
            graph_swaps: 0, awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: studio.session_trace_readers.drain(..).map(|(id, reader)| TracedSessionTrack {
                id, reader,
                material: studio.project.tracks.iter().find(|track| track.id == id).unwrap()
                    .session_slots.values().map(|clip| (clip.id, clip.clone())).collect(),
                events: Vec::new(),
            }).collect(),
            mix, ending: true, return_to_arrangement: false, failure: None,
        };
        let (start, end) = capture.bounds().unwrap();
        capture.drain(capture.bounds()).unwrap();
        let end = end.unwrap();
        let before = studio.project.clone();
        assert_eq!(
            studio.publish_arrangement_performance(&capture, start, end).unwrap_err(),
            "unfreeze 'Audio' before recording its session clips to arrangement",
        );
        assert_eq!(studio.project, before);
        assert_eq!(studio.next_id, 8);
        studio.project.tracks[1].frozen = None;
        assert_eq!(studio.publish_arrangement_performance(&capture, start, end).unwrap(), 3);
        // A second take over the same span (identical or different) layers
        // clips and breaks replay equality, so it is refused with nothing
        // written; the same holds for each destination kind on its own.
        let published = studio.project.clone();
        let next = studio.next_id;
        let message = studio.publish_arrangement_performance(&capture, start, end).unwrap_err();
        assert!(
            message.starts_with("'Instrument' already has arrangement clips at bar 1. clear them"),
            "{message}"
        );
        assert_eq!((&studio.project, studio.next_id), (&published, next));
        let midi_clips = std::mem::take(&mut studio.project.tracks[0].clips);
        let message = studio.publish_arrangement_performance(&capture, start, end).unwrap_err();
        assert!(message.starts_with("'Audio' already has arrangement clips"), "{message}");
        studio.project.tracks[0].clips = midi_clips;
        assert_eq!((&studio.project, studio.next_id), (&published, next));
        assert!(studio.project.tracks[2].frozen.is_some() && studio.project.tracks[2].clips.is_empty());
        assert!(studio.project.session_mixes[0].events.iter().any(|event| matches!(
            event.action, CapturedMixerAction::Pan(-0.5)
        )));
        for track in &mut studio.project.tracks {
            track.session_slots.clear();
        }
        let bytes = project_to_json(&studio.project, true).unwrap();
        studio.project = load_project_bytes(&bytes).unwrap().project;
        studio.view = View::Arrangement;
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut control, mut renderer) = daw_engine::create_engine(graph);
        control.immediate(EngineCommand::Play).unwrap();
        let mut playback = vec![0.0; live.len()];
        for block in playback.chunks_mut(131 * 2) {
            renderer.process_interleaved(block, 2);
        }
        assert!(live.iter().any(|sample| sample.abs() > 0.001));
        let difference = live.iter().zip(&playback).position(|(a, b)| a != b);
        assert_eq!(difference.map(|at| (at / 2, live[at], playback[at])), None);

        let compiled = studio.compiled_plugin_export_graph().unwrap();
        let mut output = Vec::new();
        stream_export(compiled, &schedule, 0, (live.len() / 2) as u64, false, |block| {
            output.extend_from_slice(block);
            Ok(())
        }).unwrap();
        assert_eq!(output, live);
        fs::remove_file(path).unwrap();
    }
}
