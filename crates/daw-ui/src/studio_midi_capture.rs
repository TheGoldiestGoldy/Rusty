// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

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
    pub(super) fn capture_message(&mut self, event: CapturedMidi, frame: u64) -> bool {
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
    pub(super) fn handle_midi_capture_shortcut(&mut self, ctx: &egui::Context) {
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

    pub(super) fn midi_capture_track(&self) -> Option<u64> {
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

    pub(super) fn capture_recent_midi(&mut self, now_ns: u64) {
        if self.audio_take_present() || self.midi_take_present() {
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
#[path = "studio_midi_capture_tests.rs"]
mod midi_capture_tests;
