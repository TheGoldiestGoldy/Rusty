// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

pub(super) struct SessionMixCapture {
    pub(super) reader: SessionMixerTrace,
    pub(super) channels: HashMap<u32, CapturedMixerChannel>,
    pub(super) routes: HashMap<(u32, u32), Option<u64>>,
    pub(super) events: Vec<SessionMixerTransition>,
}

impl SessionMixCapture {
    pub(super) fn drain(&mut self) -> bool {
        self.reader.drain(&mut self.events, MAX_MIXER_EVENTS)
    }

    pub(super) fn resolved(
        &self,
        command: EngineCommand,
        rate: u32,
    ) -> Option<(CapturedMixerChannel, CapturedMixerAction)> {
        use CapturedMixerAction as Action;
        let (node, action) = match command {
            EngineCommand::SetGain { node, gain } => (node, Action::Volume { gain, ramp_ns: 0 }),
            EngineCommand::RampGain {
                node,
                target_gain,
                duration_frames,
            } => (
                node,
                Action::Volume {
                    gain: target_gain,
                    ramp_ns: u64::from(duration_frames) * 1_000_000_000 / u64::from(rate),
                },
            ),
            EngineCommand::SetPan { node, pan } => (node, Action::Pan(pan)),
            EngineCommand::SetSessionFaderAudible { node, audible } => {
                (node, Action::Audible(audible))
            }
            EngineCommand::SetRouteGain { from, to, gain } => (
                from,
                Action::Route {
                    return_id: *self.routes.get(&(from, to))?,
                    gain,
                    instant: false,
                },
            ),
            EngineCommand::AutomateRouteGain {
                from,
                to,
                gain,
                frames: 0,
            } => (
                from,
                Action::Route {
                    return_id: *self.routes.get(&(from, to))?,
                    gain,
                    instant: true,
                },
            ),
            EngineCommand::SetSessionSendAudible { from, to, audible } => (
                from,
                Action::RouteAudible {
                    return_id: (*self.routes.get(&(from, to))?)?,
                    audible,
                },
            ),
            _ => return None,
        };
        Some((*self.channels.get(&node)?, action))
    }
}

impl Studio {
    pub(super) fn begin_session_mix_capture(&mut self) -> Option<SessionMixCapture> {
        let mut reader = self.session_mix_reader.take()?;
        reader.reset();
        let routes = self
            .live_routes
            .iter()
            .map(|route| {
                (
                    (route.from, route.to),
                    route.send.map(|(_, return_id)| return_id),
                )
            })
            .collect();
        let mut channels = HashMap::from([(MASTER_ID, CapturedMixerChannel::Master)]);
        for track in &self.project.tracks {
            use CapturedMixerChannel as Channel;
            let ids = match track.kind {
                TrackKind::Midi => [
                    (Self::track_midi_node(track.id), Channel::Track(track.id)),
                    (
                        Self::session_midi_node(track.id),
                        Channel::SessionMidi(track.id),
                    ),
                ],
                // MON belongs to the open session, so a performance never
                // records the live return.
                TrackKind::Audio => {
                    if let Ok(node) = Self::track_audio_node(track.id) {
                        channels.insert(node, Channel::Track(track.id));
                    }
                    if Self::audio_uses_insert_bus(track)
                        && let Ok(node) = Self::live_audio_bus_node(track.id)
                    {
                        channels.insert(node, Channel::AudioInsert(track.id));
                    }
                    continue;
                }
                TrackKind::Group => {
                    if let Ok(node) = Self::group_node(track.id) {
                        channels.insert(node, Channel::Group(track.id));
                    }
                    continue;
                }
                TrackKind::Return => {
                    if let Ok(node) = Self::return_node(track.id) {
                        channels.insert(node, Channel::Return(track.id));
                    }
                    continue;
                }
                TrackKind::Master => continue,
            };
            for (id, channel) in ids {
                if let Ok(id) = id {
                    channels.insert(id, channel);
                }
            }
        }
        Some(SessionMixCapture {
            reader,
            channels,
            routes,
            events: Vec::new(),
        })
    }

    pub(super) fn captured_mix(
        &self,
        trace: &SessionMixCapture,
        clips: Vec<u64>,
        end: u64,
    ) -> Result<CapturedSessionMix, &'static str> {
        let mut events = Vec::new();
        for event in trace.events.iter().filter(|event| event.frame < end) {
            let Some((channel, action)) = trace.resolved(event.command, self.sample_rate) else {
                continue;
            };
            let tick = self.tick_at_frame(event.frame);
            events.push(CapturedSessionMixerEvent {
                tick: MusicalTime::from_ticks(tick),
                offset_ns: self.performance_frame_offset(event.frame, tick),
                channel,
                action,
            });
        }
        let total = self
            .project
            .session_mixes
            .iter()
            .map(|mix| mix.events.len())
            .sum::<usize>();
        if total.saturating_add(events.len()) > MAX_MIXER_EVENTS {
            return Err("arrangement mixer recording limit reached");
        }
        Ok(CapturedSessionMix { clips, events })
    }

    pub(super) fn performance_mixer_commands(
        &self,
        routes: &[LiveRoute],
    ) -> Vec<(u64, EngineCommand)> {
        if self.project.session_mixes.is_empty() {
            return Vec::new();
        }
        let clips = self
            .project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.session_capture.is_some())
            .map(|clip| clip.id)
            .collect::<HashSet<_>>();
        let mut commands = Vec::new();
        for mix in self
            .project
            .session_mixes
            .iter()
            .filter(|mix| mix.clips.iter().any(|clip| clips.contains(clip)))
        {
            for event in &mix.events {
                let Some(node) = self.performance_mixer_node(event.channel) else {
                    continue;
                };
                use CapturedMixerAction as Action;
                let command = match event.action {
                    Action::Volume { gain, ramp_ns: 0 } => EngineCommand::SetGain { node, gain },
                    Action::Volume { gain, ramp_ns } => EngineCommand::RampGain {
                        node,
                        target_gain: gain,
                        duration_frames: ((u128::from(ramp_ns) * u128::from(self.sample_rate)
                            + 500_000_000)
                            / 1_000_000_000)
                            .min(u128::from(u32::MAX))
                            as u32,
                    },
                    Action::Pan(pan) => EngineCommand::SetPan { node, pan },
                    Action::Audible(audible) => {
                        EngineCommand::SetSessionFaderAudible { node, audible }
                    }
                    Action::Route {
                        return_id,
                        gain,
                        instant,
                    } => {
                        let Some(to) = Self::performance_route_to(routes, node, return_id) else {
                            continue;
                        };
                        if instant {
                            EngineCommand::AutomateRouteGain {
                                from: node,
                                to,
                                gain,
                                frames: 0,
                            }
                        } else {
                            EngineCommand::SetRouteGain {
                                from: node,
                                to,
                                gain,
                            }
                        }
                    }
                    Action::RouteAudible { return_id, audible } => {
                        let Some(to) = Self::performance_route_to(routes, node, Some(return_id))
                        else {
                            continue;
                        };
                        EngineCommand::SetSessionSendAudible {
                            from: node,
                            to,
                            audible,
                        }
                    }
                };
                commands.push((
                    self.performance_frame_at(event.tick.ticks(), event.offset_ns),
                    command,
                ));
            }
        }
        commands
    }

    fn performance_mixer_node(&self, channel: CapturedMixerChannel) -> Option<u32> {
        use CapturedMixerChannel as Channel;
        let track = match channel {
            Channel::Master => return Some(MASTER_ID),
            Channel::Track(track)
            | Channel::SessionMidi(track)
            | Channel::Monitor(track)
            | Channel::AudioInsert(track)
            | Channel::Group(track)
            | Channel::Return(track) => track,
        };
        let kind = self
            .project
            .tracks
            .iter()
            .find(|source| source.id == track)?
            .kind;
        match (channel, kind) {
            (Channel::Track(id), TrackKind::Midi) => Self::track_midi_node(id).ok(),
            (Channel::Track(id), TrackKind::Audio) => Self::track_audio_node(id).ok(),
            (Channel::SessionMidi(id), TrackKind::Midi) => Self::session_midi_node(id).ok(),
            // Saved by older versions. Only MON may open or close a live return.
            (Channel::Monitor(_), _) => None,
            (Channel::AudioInsert(id), TrackKind::Audio) => Self::live_audio_bus_node(id).ok(),
            (Channel::Group(id), TrackKind::Group) => Self::group_node(id).ok(),
            (Channel::Return(id), TrackKind::Return) => Self::return_node(id).ok(),
            _ => None,
        }
    }

    fn performance_route_to(
        routes: &[LiveRoute],
        from: u32,
        return_id: Option<u64>,
    ) -> Option<u32> {
        routes
            .iter()
            .find(|route| route.from == from && route.send.map(|(_, id)| id) == return_id)
            .map(|route| route.to)
    }
}
