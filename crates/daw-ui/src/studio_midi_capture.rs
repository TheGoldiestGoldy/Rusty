// SPDX-License-Identifier: GPL-3.0-or-later

/// Keep the latest continuous passage for this track. A seek, loop wrap,
/// stream-rate change, or play/stop transition ends a passage.
fn same_midi_capture_passage(earlier: CapturePosition, later: CapturePosition) -> bool {
    match (earlier, later) {
        (CapturePosition::Stopped, CapturePosition::Stopped) => true,
        (
            CapturePosition::Playing {
                clock_origin: first_origin,
                sample_rate: first_rate,
                seek_revision: first_seek,
                ..
            },
            CapturePosition::Playing {
                clock_origin: last_origin,
                sample_rate: last_rate,
                seek_revision: last_seek,
                ..
            },
        ) => first_rate == last_rate && first_seek == last_seek && first_origin == last_origin,
        _ => false,
    }
}

fn recent_midi_passage(events: &[CapturedMidi]) -> &[CapturedMidi] {
    let Some(last_start) = events.iter().rposition(|event| !event.is_release()) else {
        return &[];
    };
    let same_passage =
        |pair: &[CapturedMidi]| same_midi_capture_passage(pair[0].position, pair[1].position);
    let start = events[..=last_start]
        .windows(2)
        .rposition(|pair| !same_passage(pair))
        .map_or(0, |index| index + 1);
    let end = events[last_start..]
        .windows(2)
        .position(|pair| !same_passage(pair))
        .map_or(events.len(), |index| last_start + index + 1);
    let passage = &events[start..end];
    let leading_releases = passage
        .iter()
        .take_while(|event| event.is_release())
        .count();
    &passage[leading_releases..]
}

/// A stopped performance has no beat reference. Use the median inter-onset
/// interval when at least three onsets support a reasonably regular pulse.
/// Group chord notes (and keyboard scan jitter) into one onset.
fn midi_capture_tempo(events: &[CapturedMidi]) -> Option<Tempo> {
    let mut last_onset: Option<u64> = None;
    let mut intervals = Vec::new();
    for event in events
        .iter()
        .filter(|event| matches!(event.message, LiveMidiMessage::NoteOn(..)))
    {
        if let Some(last) = last_onset {
            let interval = event.time_ns.saturating_sub(last);
            if interval < 50_000_000 {
                continue;
            }
            intervals.push(interval);
        }
        last_onset = Some(event.time_ns);
    }
    if intervals.len() < 2 {
        return None;
    }
    intervals.sort_unstable();
    let median = intervals[intervals.len() / 2];
    if !(250_000_000..=1_500_000_000).contains(&median) {
        return None;
    }
    let consistent = intervals
        .iter()
        .filter(|interval| interval.abs_diff(median) <= median / 5)
        .count();
    if consistent * 3 < intervals.len() * 2 {
        return None;
    }
    let bpm = (600_000_000_000.0 / median as f64).round() / 10.0;
    Tempo::from_bpm(bpm).ok()
}

impl MidiTake {
    /// A release for an unrelated track is harmless and does not add trailing silence.
    fn capture_message(&mut self, event: CapturedMidi, frame: u64) -> bool {
        let port = event.port;
        let channel = event.channel;
        let effective_hint = event.effective_channel;
        let restore = event.restore;
        match event.message {
            LiveMidiMessage::NoteOn(note, velocity) => {
                return self.note_on_from_port_with_channel(
                    channel,
                    note,
                    velocity,
                    frame,
                    port,
                    effective_hint,
                );
            }
            LiveMidiMessage::NoteOff(note) => {
                if !self.holds_port_note(&port, channel, note) {
                    return false;
                }
                self.note_off_from_port(channel, note, frame, &port);
            }
            LiveMidiMessage::ChannelPanic | LiveMidiMessage::Panic => {
                let global = event.message == LiveMidiMessage::Panic;
                let key = (channel, Some(Arc::clone(&port)));
                if global {
                    let mut effectives: std::collections::BTreeSet<u8> = self
                        .group_channels
                        .values()
                        .copied()
                        .filter(|effective| (1..16).contains(effective))
                        .collect();
                    effectives.extend(self.member_controllers.keys().filter_map(
                        |(effective, _)| (1..16).contains(effective).then_some(*effective),
                    ));
                    for member in 1..16u8 {
                        self.reset_member_expression(member, frame);
                    }
                    for effective in effectives {
                        self.reset_member_lanes_effective(effective, frame);
                    }
                    self.group_sustain.clear();
                } else if channel > 0 {
                    let mut effectives = Vec::new();
                    if let Some(effective) =
                        effective_hint.filter(|effective| (1..16).contains(effective))
                    {
                        effectives.push(effective);
                    }
                    if let Some(effective) = self.group_channels.get(&key).copied()
                        && !effectives.contains(&effective)
                    {
                        effectives.push(effective);
                    }
                    self.reset_member_expression_from_port(channel, frame, &port);
                    for effective in effectives {
                        self.reset_panic_lanes(frame, channel, Some(effective));
                    }
                    self.group_sustain.remove(&key);
                }
                let notes = self
                    .held
                    .keys()
                    .filter(|(held_channel, _, owner)| {
                        global
                            || (*held_channel == channel
                                && owner
                                    .as_ref()
                                    .is_some_and(|saved| saved.as_ref() == port.as_ref()))
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                let released = !notes.is_empty();
                for note_key in notes {
                    self.note_off_key(&note_key, frame);
                }
                // Panic releases controller-only sustain reservations too.
                let active_groups: std::collections::HashSet<_> = self
                    .held
                    .keys()
                    .map(|(held_channel, _, owner)| (*held_channel, owner.clone()))
                    .collect();
                self.group_channels.retain(|group, _| {
                    self.group_sustain.contains(group) || active_groups.contains(group)
                });
                // No held note means no note-off to record in the clip.
                return released;
            }
            LiveMidiMessage::Sustain(value) => {
                if self.mpe_enabled && channel > 0 {
                    let key = (channel, Some(Arc::clone(&port)));
                    let effective = if value >= 64 {
                        let Some(effective) = effective_hint
                            .filter(|effective| (1..16).contains(effective))
                            .or_else(|| self.group_channels.get(&key).copied())
                            .or_else(|| self.allocate_channel(channel, &key.1))
                        else {
                            return false;
                        };
                        self.group_channels.insert(key.clone(), effective);
                        self.group_sustain.insert(key.clone());
                        effective
                    } else {
                        self.group_sustain.remove(&key);
                        let Some(effective) = effective_hint
                            .filter(|effective| (1..16).contains(effective))
                            .or_else(|| self.group_channels.get(&key).copied())
                        else {
                            self.release_idle_group(channel, &key.1);
                            return false;
                        };
                        effective
                    };
                    self.member_controller(
                        effective,
                        ControllerTarget::Cc(64),
                        u16::from(value),
                        frame,
                    );
                    if value < 64 {
                        self.release_idle_group(channel, &key.1);
                    }
                } else {
                    self.controller(ControllerTarget::Cc(64), u16::from(value), frame);
                }
            }
            LiveMidiMessage::PitchBend(value) => {
                if self.mpe_enabled && channel > 0 {
                    self.member_expression_from_port(channel, 0, value, frame, &port);
                } else if restore {
                    self.controller_discontinuous(ControllerTarget::PitchBend, value, frame);
                } else {
                    self.controller(ControllerTarget::PitchBend, value, frame);
                }
            }
            LiveMidiMessage::ControlChange(121, _) => {
                if channel == 0 {
                    self.reset_member_expression_from_port(0, frame, &port);
                    self.reset_cc121_lanes(frame, 0, None);
                } else if self.mpe_enabled {
                    let key = (channel, Some(Arc::clone(&port)));
                    let mut effectives = Vec::new();
                    if let Some(effective) =
                        effective_hint.filter(|effective| (1..16).contains(effective))
                    {
                        effectives.push(effective);
                    }
                    if let Some(effective) = self.group_channels.get(&key).copied()
                        && !effectives.contains(&effective)
                    {
                        effectives.push(effective);
                    }
                    self.reset_member_expression_from_port(channel, frame, &port);
                    for effective in effectives {
                        self.reset_cc121_lanes(frame, channel, Some(effective));
                    }
                    self.group_sustain.remove(&key);
                    self.release_idle_group(channel, &key.1);
                } else {
                    self.reset_cc121_lanes(frame, channel, None);
                }
            }
            LiveMidiMessage::ControlChange(cc, value) => {
                if self.mpe_enabled && channel > 0 && cc == 74 {
                    self.member_expression_from_port(channel, 2, u16::from(value), frame, &port);
                } else if self.mpe_enabled && channel > 0 {
                    let Some(effective) =
                        self.capture_member_effective(channel, &port, effective_hint)
                    else {
                        return false;
                    };
                    if restore {
                        self.member_controller_restore(
                            effective,
                            ControllerTarget::Cc(cc),
                            u16::from(value),
                            frame,
                        );
                    } else {
                        self.member_controller(
                            effective,
                            ControllerTarget::Cc(cc),
                            u16::from(value),
                            frame,
                        );
                    }
                } else if restore {
                    self.controller_discontinuous(
                        ControllerTarget::Cc(cc),
                        u16::from(value),
                        frame,
                    );
                } else {
                    self.controller(ControllerTarget::Cc(cc), u16::from(value), frame);
                }
            }
            LiveMidiMessage::PolyPressure(note, value) => {
                return self.poly_pressure_from_port(channel, note, value, frame, &port);
            }
            LiveMidiMessage::ChannelPressure(value) => {
                if self.mpe_enabled && channel > 0 {
                    self.member_expression_from_port(channel, 1, u16::from(value), frame, &port);
                } else if restore {
                    self.controller_discontinuous(
                        ControllerTarget::ChannelPressure,
                        u16::from(value),
                        frame,
                    );
                } else {
                    self.controller(ControllerTarget::ChannelPressure, u16::from(value), frame);
                }
            }
        }
        true
    }
}

impl Studio {
    fn handle_midi_capture_shortcut(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::Key {
            key: egui::Key::R, pressed: true, repeat: false, modifiers, ..
        } if modifiers.command && modifiers.shift && !modifiers.alt)
            })
        }) {
            self.capture_recent_midi(live_clock_ns());
        }
    }

    fn midi_capture_track(&self) -> Option<u64> {
        if let Some(selected) = self.selected_track
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == selected && track.kind == TrackKind::Midi)
        {
            return Some(selected);
        }
        let mut armed = self
            .project
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Midi && track.armed);
        let track = armed.next()?;
        armed.next().is_none().then_some(track.id)
    }

    fn capture_recent_midi(&mut self, now_ns: u64) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.error = Some("finish the active take before using capture midi".into());
            return;
        }
        let Some(track_id) = self.midi_capture_track() else {
            self.error = Some("select a midi track or arm a single midi track to capture".into());
            return;
        };
        if !self.arrangement_tracks_unfrozen([track_id]) {
            return;
        }
        if self.clip_count() >= MAX_CLIPS {
            self.error = Some(format!("maximum {MAX_CLIPS} clips; cannot capture midi"));
            return;
        }
        let Ok(node) = Self::track_midi_node(track_id) else {
            return;
        };
        let sender = self.driver.as_ref().map(AudioDriver::live_midi_sender);
        let (mut events, now_position) = self.midi_live.capture.lock().map_or_else(
            |_| (Vec::new(), CapturePosition::Stopped),
            |capture| {
                (
                    capture.history.for_node(node, now_ns),
                    capture.position(now_ns, sender.as_ref()),
                )
            },
        );
        events.sort_by_key(|event| event.sequence);
        let events = recent_midi_passage(&events);
        let Some(first) = events.first() else {
            self.error = None;
            self.status = "play some midi notes, then use capture".into();
            return;
        };
        let stopped = first.position == CapturePosition::Stopped;
        let mut tempo_map = self.project.tempo_map.clone();
        // Existing material or an authored tempo map fixes the song grid.
        let detected = if stopped
            && !self.playing
            && self
                .project
                .tracks
                .iter()
                .all(|track| track.all_clips().next().is_none())
            && tempo_map.changes().count() == 1
        {
            midi_capture_tempo(events)
        } else {
            None
        };
        let cursor_tick = self.tick_at_frame(self.playhead_frame);
        if let Some(tempo) = detected {
            let _ = tempo_map.insert(MusicalTime::ZERO, tempo);
        }
        let (start_frame, rate) = match first.position {
            CapturePosition::Stopped => (
                tempo_map
                    .sample_frame_at(MusicalTime::from_ticks(cursor_tick), self.sample_rate)
                    .unwrap_or(self.playhead_frame),
                self.sample_rate,
            ),
            CapturePosition::Playing {
                frame, sample_rate, ..
            } => (frame, sample_rate),
        };
        let frame_at = |event: &CapturedMidi| match event.position {
            CapturePosition::Stopped => start_frame.saturating_add(ns_to_frames(
                event.time_ns.saturating_sub(first.time_ns),
                rate,
            )),
            CapturePosition::Playing { frame, .. } => frame,
        };
        let mut take = MidiTake::new(track_id, start_frame, rate, tempo_map.clone());
        take.mpe_enabled = self.midi_mpe_recording;
        // Retrospective capture replays the recorded passage from its own
        // event-time state; current live controller snapshots may be newer
        // than the note-on being reconstructed.
        if stopped {
            take.start_tick = cursor_tick;
        }
        let start = take.start_tick;
        let mut end_frame = start_frame;
        let mut prior_frame = start_frame;
        for event in events {
            let frame = frame_at(event).max(prior_frame);
            prior_frame = frame;
            if take.capture_message(event.clone(), frame) {
                end_frame = frame;
            }
        }
        if !take.held.is_empty() {
            if stopped {
                end_frame = start_frame
                    .saturating_add(ns_to_frames(now_ns.saturating_sub(first.time_ns), rate));
            } else if let CapturePosition::Playing { frame, .. } = now_position
                && same_midi_capture_passage(first.position, now_position)
            {
                end_frame = end_frame.max(frame);
            }
        }
        let (_, midi, duration) = take.finish(end_frame);
        if midi.notes.is_empty() && midi.controllers.is_empty() {
            return;
        }
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        if self.insert_midi_take_clip(track_id, start, midi, duration) {
            self.project.tempo_map = tempo_map;
            if stopped && !self.playing {
                self.playhead_frame = start_frame;
            }
            let selection = self.editor_selection();
            self.history.observe(&mut self.project, selection, false);
            self.error = None;
            self.restart_for_edit();
            self.status = detected.map_or_else(
                || "captured midi to arrangement".into(),
                |tempo| format!("captured midi to arrangement • {:.1} bpm", tempo.bpm()),
            );
        }
    }
}

#[cfg(test)]
mod midi_capture_tests {
    use super::*;

    fn keys() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Capture", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.next_id = 10;
        studio
    }

    fn riff(router: &mut LiveMidiRouter) {
        for (index, note) in [60, 64, 67].into_iter().enumerate() {
            let time = (index as u64) * 600_000_000;
            router.route(
                MidiInputEvent::NoteOn {
                    channel: 0,
                    note,
                    velocity: 98,
                },
                time,
            );
            router.route(
                MidiInputEvent::NoteOff { channel: 0, note },
                time + 150_000_000,
            );
        }
    }

    #[test]
    fn retrospective_capture_cc121_resets_member_expression() {
        let mut studio = keys();
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        router.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
            0,
        );
        router.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        router.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            150_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            300_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            300_000_000,
        );
        studio.capture_recent_midi(500_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        assert_eq!(midi.notes.len(), 2);
        let first = midi.notes.iter().find(|note| note.pitch == 60).unwrap();
        let second = midi.notes.iter().find(|note| note.pitch == 64).unwrap();
        let a = first.expression.as_ref().unwrap();
        let b = second.expression.as_ref().unwrap();
        assert_eq!(
            a.pitch.last().unwrap().value,
            8192,
            "CC121 must reset the held note's pitch curve"
        );
        assert_eq!(a.pressure.last().unwrap().value, 0);
        assert_eq!(a.timbre.last().unwrap().value, 64);
        assert_eq!(b.pitch[0].value, 8192);
        assert_eq!(b.pressure[0].value, 0);
        assert_eq!(b.timbre[0].value, 64);
        use daw_core::model::NoteExpressionKind;
        let events = a.events(first.duration.ticks());
        let pitch: Vec<u16> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pitch(value) => Some(*value),
                _ => None,
            })
            .collect();
        let reset = pitch
            .iter()
            .position(|value| *value == 8192)
            .expect("neutral pitch after reset");
        assert!(
            pitch[..reset].iter().all(|value| *value == 12_288),
            "pitch ramped before CC121: {pitch:?}"
        );
        assert!(pitch[reset..].iter().all(|value| *value == 8192));
        let pressure: Vec<u8> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pressure(value) => Some(*value),
                _ => None,
            })
            .collect();
        let reset = pressure
            .iter()
            .position(|value| *value == 0)
            .expect("neutral pressure after reset");
        assert!(
            pressure[..reset].iter().all(|value| *value == 80),
            "pressure ramped before CC121: {pressure:?}"
        );
        assert!(pressure[reset..].iter().all(|value| *value == 0));
        let timbre: Vec<u8> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Timbre(value) => Some(*value),
                _ => None,
            })
            .collect();
        let reset = timbre
            .iter()
            .position(|value| *value == 64)
            .expect("neutral timbre after reset");
        assert!(
            timbre[..reset].iter().all(|value| *value == 110),
            "timbre ramped before CC121: {timbre:?}"
        );
        assert!(timbre[reset..].iter().all(|value| *value == 64));
    }

    #[test]
    fn retrospective_capture_master_cc121_resets_poly_pressure() {
        use daw_core::model::NoteExpressionKind;
        let mut studio = keys();
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 60,
                velocity: 90,
            },
            0,
        );
        router.route(
            MidiInputEvent::PolyPressure {
                channel: 0,
                note: 60,
                value: 90,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::ControlChange {
                channel: 0,
                controller: 121,
                value: 0,
            },
            150_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 0,
                note: 60,
            },
            300_000_000,
        );
        studio.capture_recent_midi(500_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let note = midi.notes.iter().find(|note| note.pitch == 60).unwrap();
        let expression = note
            .expression
            .as_ref()
            .expect("master poly pressure expression");
        assert_eq!(
            expression.pressure.last().map(|point| point.value),
            Some(0),
            "retrospective capture CC121 must reset master-channel poly pressure"
        );
        let events = expression.events(note.duration.ticks());
        let pressures: Vec<_> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pressure(value) => Some(*value),
                _ => None,
            })
            .collect();
        let reset = pressures
            .iter()
            .position(|value| *value == 0)
            .expect("neutral master pressure after CC121");
        assert!(
            pressures[..reset].iter().all(|value| *value == 90),
            "pressure ramped before master CC121: {pressures:?}"
        );
    }

    #[test]
    fn brief201_capture_midi_rejects_frozen_arrangement_target_from_session() {
        let mut studio = keys();
        studio.view = View::Session;
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: "unused.wav".into(),
            frames: 1,
        });
        studio.sync_live_midi();
        riff(&mut LiveMidiRouter::new(studio.midi_live.clone()));
        let before = studio.project.clone();
        let undo = studio.history.undo_len();

        studio.capture_recent_midi(1_500_000_000);

        assert_eq!(studio.project, before);
        assert_eq!(studio.history.undo_len(), undo);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("unfreeze"))
        );

        studio.session_append_midi(1, 1);
        assert!(studio.project.tracks[0].session_slots.contains_key(&1));
        assert!(studio.project.tracks[0].clips.is_empty());
    }

    #[test]
    fn stopped_midi_capture_detects_tempo_and_undoes_clip_and_tempo_together() {
        let mut studio = keys();
        studio.playhead_frame = 48_000;
        studio.sync_live_midi();
        riff(&mut LiveMidiRouter::new(studio.midi_live.clone()));
        studio.capture_recent_midi(1_500_000_000);
        let clip = &studio.project.tracks[0].clips[0];
        let ClipKind::Midi(midi) = &clip.kind else {
            panic!("expected a MIDI clip")
        };
        assert_eq!(clip.start.ticks(), 2 * PPQ);
        assert_eq!(
            midi.notes
                .iter()
                .map(|note| (
                    note.pitch,
                    note.start.ticks(),
                    note.duration.ticks(),
                    note.velocity
                ))
                .collect::<Vec<_>>(),
            vec![
                (60, 0, PPQ / 4, 98),
                (64, PPQ, PPQ / 4, 98),
                (67, 2 * PPQ, PPQ / 4, 98)
            ]
        );
        assert_eq!(
            studio
                .project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .unwrap()
                .bpm(),
            100.0
        );
        studio.history_step(false);
        assert!(studio.project.tracks[0].clips.is_empty());
        assert_eq!(
            studio
                .project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .unwrap()
                .bpm(),
            120.0
        );
        studio.history_step(true);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
    }

    #[test]
    fn recent_capture_records_member_expression_and_requires_mpe_opt_in() {
        let mut studio = keys();
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        router.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 10_000,
            },
            0,
        );
        router.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        router.route(
            MidiInputEvent::NoteOn {
                channel: 2,
                note: 60,
                velocity: 91,
            },
            0,
        );
        router.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 100,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::ChannelPressure {
                channel: 2,
                value: 70,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 55,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::PitchBend {
                channel: 2,
                value: 4096,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            200_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 2,
                note: 60,
            },
            200_000_000,
        );
        // Normal UI polling leaves the current live controller snapshot at
        // the latest gesture; retrospective capture must not seed the
        // reconstructed note-on from it.
        studio.midi_mpe_pitch = [12_288; 16];
        studio.midi_mpe_pressure = [100; 16];
        studio.midi_mpe_timbre = [100; 16];
        studio.capture_recent_midi(500_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        assert_eq!(midi.notes.len(), 2);
        let first = midi.notes.iter().find(|note| note.velocity == 90).unwrap();
        let second = midi.notes.iter().find(|note| note.velocity == 91).unwrap();
        let a = first.expression.as_ref().unwrap();
        let b = second.expression.as_ref().unwrap();
        assert_eq!(a.channel, Some(1));
        assert_eq!(a.pitch[0].value, 10_000);
        assert_eq!(a.pitch.last().unwrap().value, 10_000);
        assert_eq!(a.pressure[0].value, 0);
        assert_eq!(a.timbre[0].value, 64);
        assert_eq!(a.timbre.last().unwrap().value, 100);
        assert_eq!(a.pressure.last().unwrap().value, 55);
        assert_eq!(b.channel, Some(2));
        assert_eq!(b.pitch[0].value, 8192);
        assert_eq!(b.pitch.last().unwrap().value, 4096);
        assert_eq!(b.pressure[0].value, 0);
        assert_eq!(b.pressure.last().unwrap().value, 70);
        assert_eq!(b.timbre[0].value, 64);
        assert_eq!(b.timbre.last().unwrap().value, 64);

        let mut plain = keys();
        plain.sync_live_midi();
        let mut router = LiveMidiRouter::new(plain.midi_live.clone());
        router.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        router.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 10_000,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            200_000_000,
        );
        plain.capture_recent_midi(500_000_000);
        let ClipKind::Midi(midi) = &plain.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        assert!(midi.notes[0].expression.is_none());
    }

    #[test]
    fn stopped_midi_capture_preserves_tempo_when_session_has_material() {
        let mut studio = keys();
        studio.project.tracks[0].session_slots.insert(
            5,
            Clip {
                id: 2,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Midi(MidiClip::new(Vec::new())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            },
        );
        studio.sync_live_midi();
        riff(&mut LiveMidiRouter::new(studio.midi_live.clone()));
        studio.capture_recent_midi(1_500_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        assert_eq!(midi.notes[1].start.ticks(), PPQ * 6 / 5);
        assert_eq!(
            studio
                .project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .unwrap()
                .bpm(),
            120.0
        );
    }

    #[test]
    fn playing_midi_capture_keeps_frames_across_delayed_reads_and_seeks() {
        let mut studio = keys();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(node))
            .add_node(NodeSpec::master(MASTER_ID))
            .route(node, MASTER_ID, 1.0);
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        studio.sync_live_midi();
        *studio.midi_live.sender.lock().unwrap() = Some(controller.live_midi_sender());
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        controller.immediate(EngineCommand::Play).unwrap();
        let mut output = [0.0; 480];
        engine.process_interleaved_at(&mut output, 2, 995_000_000);
        // 240 frames per 5 ms at 48 kHz. The renderer adds one buffer, so
        // these two messages land at 24,288 and 24,768 respectively.
        controller.seek_arrangement(24_000, 1).unwrap();
        engine.process_interleaved_at(&mut output, 2, 1_000_000_000);
        router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 72,
                velocity: 99,
            },
            1_001_000_000,
        );
        engine.process_interleaved_at(&mut output, 2, 1_005_000_000);
        engine.process_interleaved_at(&mut output, 2, 1_010_000_000);
        router.route(
            MidiInputEvent::NoteOff {
                channel: 0,
                note: 72,
            },
            1_011_000_000,
        );
        engine.process_interleaved_at(&mut output, 2, 1_015_000_000);
        controller.seek_arrangement(192_000, 2).unwrap();
        engine.process_interleaved_at(&mut output, 2, 1_020_000_000);
        studio.playhead_frame = 192_000;
        studio.capture_recent_midi(1_040_000_000);
        let clip = &studio.project.tracks[0].clips[0];
        let ClipKind::Midi(midi) = &clip.kind else {
            panic!("expected a MIDI clip")
        };
        let tick = |frame| studio.tick_at_frame(frame);
        assert_eq!(clip.start.ticks(), tick(24_288));
        assert_eq!(midi.notes.len(), 1);
        assert_eq!((midi.notes[0].pitch, midi.notes[0].velocity), (72, 99));
        assert_eq!(midi.notes[0].duration.ticks(), tick(24_768) - tick(24_288));
    }

    #[test]
    fn midi_capture_releases_notes_after_selection_changes_and_copies_to_armed_tracks() {
        let mut studio = keys();
        studio
            .project
            .tracks
            .push(Track::new(2, "Armed", TrackKind::Midi));
        studio
            .project
            .tracks
            .push(Track::new(3, "Other", TrackKind::Midi));
        studio.project.tracks[1].armed = true;
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 62,
                velocity: 99,
            },
            0,
        );
        studio.selected_track = Some(3);
        studio.sync_live_midi();
        router.route(
            MidiInputEvent::NoteOff {
                channel: 0,
                note: 62,
            },
            250_000_000,
        );
        studio.capture_recent_midi(500_000_000);
        assert!(studio.project.tracks[2].clips.is_empty());
        for track in [1, 2] {
            studio.selected_track = Some(track);
            studio.capture_recent_midi(500_000_000);
            let ClipKind::Midi(midi) = &studio.project.tracks[(track - 1) as usize].clips[0].kind
            else {
                panic!("expected a MIDI clip")
            };
            assert_eq!(midi.notes[0].duration.ticks(), PPQ / 2);
        }
    }

    #[test]
    fn midi_capture_uses_the_latest_loop_pass_even_when_frames_increase() {
        let event = |time_ns, frame, clock_origin| CapturedMidi {
            time_ns,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 100),
            position: CapturePosition::Playing {
                frame,
                sample_rate: 48_000,
                seek_revision: 10,
                clock_origin,
            },
            port: Arc::from("Test"),
            effective_channel: None,
            sequence: 0,
            restore: false,
            delivery_id: 0,
        };
        let events = [event(1, 200, 0), event(2, 220, 0), event(3, 250, -1000)];
        let passage = recent_midi_passage(&events);
        assert_eq!(passage.len(), 1);
        assert_eq!(passage[0].time_ns, 3);
    }

    #[test]
    fn midi_capture_shortcut_inserts_once_when_held() {
        let mut studio = keys();
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        let time = live_clock_ns();
        router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 69,
                velocity: 100,
            },
            time,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 0,
                note: 69,
            },
            time,
        );
        let ctx = eg_test_context();
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            shift: true,
            ..Default::default()
        };
        for repeat in [false, true] {
            let _ = ctx.run(
                egui::RawInput {
                    modifiers,
                    events: vec![egui::Event::Key {
                        key: egui::Key::R,
                        physical_key: None,
                        pressed: true,
                        repeat,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ctx| studio.handle_midi_capture_shortcut(ctx),
            );
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
        }
    }
    #[test]
    fn retrospective_disabled_mpe_nonzero_cc121_resets_ordinary_lanes() {
        let mut studio = keys();
        studio.midi_mpe_recording = false;
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        router.route(
            MidiInputEvent::NoteOn {
                channel: 2,
                note: 60,
                velocity: 90,
            },
            0,
        );
        router.route(
            MidiInputEvent::Sustain {
                channel: 2,
                value: 127,
            },
            50_000_000,
        );
        router.route(
            MidiInputEvent::PitchBend {
                channel: 2,
                value: 12_000,
            },
            60_000_000,
        );
        router.route(
            MidiInputEvent::ControlChange {
                channel: 2,
                controller: 121,
                value: 0,
            },
            100_000_000,
        );
        router.route(
            MidiInputEvent::NoteOff {
                channel: 2,
                note: 60,
            },
            200_000_000,
        );
        studio.capture_recent_midi(300_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let sustain = midi
            .controller(ControllerTarget::Cc(64))
            .expect("recorded sustain lane");
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
            0,
            "disabled-MPE nonzero-channel CC121 must reset sustain"
        );
        let bend = midi
            .controller(ControllerTarget::PitchBend)
            .expect("recorded bend lane");
        assert_eq!(
            ControllerTarget::PitchBend.to_raw(bend.points.last().unwrap().value),
            8192,
            "disabled-MPE nonzero-channel CC121 must reset pitch bend"
        );
    }

    #[test]
    fn retrospective_member_sustain_keeps_effective_port_channels() {
        let mut studio = keys();
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let shared = studio.midi_live.clone();
        let targets = Arc::clone(&studio.midi_live.targets);
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            10_000_000,
        );
        port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            20_000_000,
        );
        port_b.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            30_000_000,
        );
        port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            200_000_000,
        );
        port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            210_000_000,
        );
        port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            220_000_000,
        );
        port_b.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            230_000_000,
        );
        studio.capture_recent_midi(300_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let mut lanes: Vec<_> = midi
            .controllers
            .iter()
            .filter(|lane| lane.target == ControllerTarget::Cc(64))
            .collect();
        lanes.sort_by_key(|lane| lane.midi_channel);
        assert_eq!(lanes.len(), 2, "captured sustain lanes missing");
        assert_eq!(lanes[0].midi_channel, Some(1));
        assert_eq!(lanes[1].midi_channel, Some(2));
        for lane in lanes {
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.points.first().unwrap().value),
                127
            );
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.points.last().unwrap().value),
                0
            );
        }
    }

    #[test]
    fn retrospective_keeps_sustained_owner_channel_when_another_port_plays() {
        let mut studio = keys();
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let shared = studio.midi_live.clone();
        let targets = Arc::clone(&studio.midi_live.targets);
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            10_000_000,
        );
        port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            20_000_000,
        );
        port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            30_000_000,
        );
        port_b.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_000,
            },
            35_000_000,
        );
        port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            40_000_000,
        );
        port_b.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 7_000,
            },
            45_000_000,
        );
        port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            50_000_000,
        );
        studio.capture_recent_midi(60_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let a = midi
            .notes
            .iter()
            .find(|note| note.velocity == 90)
            .expect("A note");
        let b = midi
            .notes
            .iter()
            .find(|note| note.velocity == 100)
            .expect("B note");
        assert_eq!(a.expression.as_ref().unwrap().channel, Some(1));
        assert_eq!(
            b.expression.as_ref().unwrap().channel,
            Some(2),
            "B must keep the channel it received while A sustained member 1"
        );
        let lanes: Vec<_> = midi
            .controllers
            .iter()
            .filter(|lane| lane.target == ControllerTarget::Cc(64))
            .collect();
        assert_eq!(lanes.len(), 1, "only A pressed sustain: {lanes:?}");
        assert_eq!(lanes[0].midi_channel, Some(1));
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lanes[0].points.first().unwrap().value),
            127
        );
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lanes[0].points.last().unwrap().value),
            0
        );
        let bends: Vec<_> = b
            .expression
            .as_ref()
            .unwrap()
            .pitch
            .iter()
            .map(|point| point.value)
            .collect();
        assert!(
            bends.contains(&12_000) && bends.contains(&7_000),
            "{bends:?}"
        );
    }

    #[test]
    fn retrospective_controller_reservation_is_released_on_cc121_and_panic() {
        for panic in [false, true] {
            let mut studio = keys();
            studio.midi_mpe_recording = true;
            studio.sync_live_midi();
            let shared = studio.midi_live.clone();
            let targets = Arc::clone(&studio.midi_live.targets);
            let mut port_a = LiveMidiRouter::with_port(
                shared.clone(),
                "Port A".into(),
                Arc::clone(&targets),
                Arc::new(AtomicBool::new(true)),
            );
            let mut port_b = LiveMidiRouter::with_port(
                shared,
                "Port B".into(),
                targets,
                Arc::new(AtomicBool::new(true)),
            );
            // Controller-only sustain reserves member 1 before any note.
            port_a.route(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                0,
            );
            port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                10_000_000,
            );
            if panic {
                port_a.route(MidiInputEvent::AllNotesOff { channel: 1 }, 20_000_000);
            } else {
                port_a.route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 121,
                        value: 0,
                    },
                    20_000_000,
                );
            }
            port_b.route(
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 9_000,
                },
                25_000_000,
            );
            port_b.route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                30_000_000,
            );
            studio.capture_recent_midi(40_000_000);
            let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
                panic!("expected a MIDI clip")
            };
            let note = midi
                .notes
                .iter()
                .find(|note| note.pitch == 60)
                .expect("B note");
            assert_eq!(note.expression.as_ref().unwrap().channel, Some(2));
            let sustain = midi
                .controllers
                .iter()
                .find(|lane| lane.target == ControllerTarget::Cc(64))
                .expect("A sustain lane");
            assert_eq!(sustain.midi_channel, Some(1));
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(sustain.points.first().unwrap().value),
                127
            );
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
                0,
                "panic={panic}: reservation reset must return the pedal to rest"
            );
        }
    }
}
