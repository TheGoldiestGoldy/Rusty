// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

impl Studio {
    pub(super) fn automation_edit_lane_mut(
        &mut self,
        owner: u64,
        index: usize,
    ) -> Option<&mut AutomationLane> {
        if self.view == View::Session
            && self.show_clip_envelopes
            && self.selected_clip == Some(owner)
        {
            return self
                .session_envelope_clip_mut(owner)?
                .envelopes
                .get_mut(index)
                .map(|envelope| &mut envelope.lane);
        }
        self.automation_lanes_mut(owner)?.get_mut(index)
    }

    pub(super) fn session_clip_envelopes(
        &self,
        track: &Track,
        clip: &Clip,
    ) -> Vec<SessionEnvelope> {
        clip.envelopes
            .iter()
            .filter_map(|envelope| {
                if !envelope.lane.enabled || envelope.lane.points.is_empty() {
                    return None;
                }
                let target = envelope.lane.target;
                let (node, param, _) = self.session_envelope_target(track, target)?;
                Some(SessionEnvelope::new(node, param, envelope.clone()))
            })
            .collect()
    }

    /// The endpoints are the same track/device/return ownership used for
    /// arrangement lanes. Slot instruments and their effects use the Session
    /// instance, while Audio insert tracks still use the common insert bus.
    pub(super) fn session_envelope_target(
        &self,
        track: &Track,
        target: AutomationTarget,
    ) -> Option<(u32, AutomationParam, f32)> {
        let session_node = || match track.kind {
            TrackKind::Midi => Self::session_midi_node(track.id)
                .ok()
                .map(|node| Self::rack_midi_fader_node(track, node)),
            TrackKind::Audio if Self::audio_uses_insert_bus(track) => {
                Self::live_audio_bus_node(track.id).ok()
            }
            TrackKind::Audio => Self::track_audio_node(track.id).ok(),
            _ => None,
        };
        match target {
            AutomationTarget::Volume => {
                Some((session_node()?, AutomationParam::Gain, track.volume))
            }
            AutomationTarget::Pan => Some((session_node()?, AutomationParam::Pan, track.pan)),
            AutomationTarget::Send { return_id } => {
                let from = session_node()?;
                let destination = self.project.returns().find(|track| track.id == return_id)?;
                let to = Self::return_node(destination.id).ok()?;
                let to = if rack_uses_expanded_graph(destination) {
                    Self::rack_audio_input(to)
                } else {
                    to
                };
                Some((
                    from,
                    AutomationParam::Send { to },
                    Self::send_route_gain(
                        &self.project,
                        &self.input_monitors,
                        track,
                        return_id,
                        from,
                    ),
                ))
            }
            AutomationTarget::MasterVolume => Some((
                MASTER_ID,
                AutomationParam::Gain,
                master_gain(&self.project.master),
            )),
            AutomationTarget::MasterDevice { device_uid, param } => {
                let info = self.device_automation_info(MASTER_CHANNEL_KEY, target)?;
                let manual = self
                    .project
                    .master
                    .effects
                    .iter()
                    .find(|effect| effect.uid == device_uid && effect.enabled)?
                    .param_values()
                    .get(usize::from(param))
                    .copied()?;
                Some((
                    MASTER_ID,
                    AutomationParam::NativeEffect {
                        device: device_uid,
                        param,
                    },
                    info.normalize(manual),
                ))
            }
            AutomationTarget::DeviceParam { device_uid, param } => {
                if let Some(value) = Self::rack_control_value(track, device_uid, param) {
                    return Some((
                        Self::rack_control_node(track, device_uid, param, true)?,
                        AutomationParam::NativeEffect {
                            device: device_uid,
                            param,
                        },
                        value,
                    ));
                }
                let info = self.device_automation_info(track.id, target)?;
                let manual = if let Some(instrument) = track
                    .instrument
                    .as_ref()
                    .filter(|instrument| instrument.uid == device_uid)
                {
                    daw_core::params::instrument_param_value(instrument, param)?
                } else if let Some(effect) = track
                    .midi_effects
                    .iter()
                    .find(|effect| effect.uid == device_uid && effect.enabled)
                {
                    effect.value(usize::from(param))
                } else {
                    track
                        .effects
                        .iter()
                        .find(|effect| effect.uid == device_uid && effect.enabled)?
                        .param_values()
                        .get(usize::from(param))
                        .copied()?
                };
                Some((
                    if track.kind == TrackKind::Midi && Self::instrument_rack(track).is_some() {
                        let node = Self::session_midi_node(track.id).ok()?;
                        if track
                            .midi_effects
                            .iter()
                            .any(|effect| effect.uid == device_uid)
                        {
                            node
                        } else {
                            GraphBuilder::rack_insert_node(node, device_uid)
                        }
                    } else if track.kind == TrackKind::Audio && !track.has_interleaved_effects() {
                        Self::track_audio_node(track.id).ok()?
                    } else {
                        session_node()?
                    },
                    AutomationParam::NativeEffect {
                        device: device_uid,
                        param,
                    },
                    info.normalize(manual),
                ))
            }
            AutomationTarget::PluginParam {
                insert_uid,
                param_id,
            } => {
                track
                    .live_inserts
                    .iter()
                    .find(|insert| insert.uid == insert_uid && insert.enabled)?;
                Some((
                    session_node()?,
                    AutomationParam::Plugin {
                        insert: insert_uid,
                        param: param_id,
                    },
                    self.plugin_param_now(track.id, insert_uid, param_id)
                        .map_or(0.0, |param| param.value as f32),
                ))
            }
        }
    }

    pub(super) fn session_envelope_clip_mut(&mut self, owner: u64) -> Option<&mut Clip> {
        if self.view != View::Session
            || !self.show_clip_envelopes
            || self.detail != Detail::Clip
            || self.selected_clip != Some(owner)
        {
            return None;
        }
        self.project.tracks.iter_mut().find_map(|track| {
            track
                .session_slots
                .values_mut()
                .find(|clip| clip.id == owner)
        })
    }

    pub(super) fn selected_envelope(
        &self,
        owner: u64,
        index: usize,
    ) -> Option<(&Clip, &ClipEnvelope)> {
        if self.view != View::Session || !self.show_clip_envelopes || self.detail != Detail::Clip {
            return None;
        }
        let (_, clip) = self.selected_clip_pair()?;
        (clip.id == owner).then_some((clip, clip.envelopes.get(index)?))
    }

    pub(super) fn session_envelope_phase(&self, clip: &Clip, envelope: &ClipEnvelope) -> i64 {
        let Some(meter) = self.session_meters.get(&clip.id) else {
            return 0;
        };
        let Some((_, cycle_anchor)) = meter.overdub_state() else {
            return 0;
        };
        let anchor = if envelope.loop_ticks.is_none() {
            cycle_anchor
        } else {
            self.tick_at_frame(meter.state().2)
        };
        self.tick_at_frame(self.playhead_frame)
            .saturating_sub(anchor)
            .rem_euclid(envelope.length(clip.duration.ticks()))
    }

    pub(super) fn session_envelope_editor(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        clip: &Clip,
    ) {
        let returns = self
            .project
            .returns()
            .map(|track| (track.id, track.name.clone()))
            .collect::<Vec<_>>();
        let mut add = None;
        ui.horizontal(|ui| {
            if let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
            {
                add = automation_track_picker(ui, track, &returns, |index| {
                    self.plugin_control(track_id, index)
                });
            }
            ui.menu_button("master", |ui| {
                eg_menu_body(ui);
                if ui.button("volume").clicked() {
                    add = Some(AutomationTarget::MasterVolume);
                    ui.close();
                }
                add = automation_effect_picker(ui, &self.project.master.effects, true).or(add);
            });
        });
        if let Some(target) = add {
            let manual = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| self.session_envelope_target(track, target))
                .map_or_else(|| target.clamp(0.0), |(_, _, manual)| manual);
            if let Some(clip) = self.session_envelope_clip_mut(clip.id)
                && !clip.envelopes.iter().any(|env| env.lane.target == target)
            {
                let mut lane = AutomationLane::new(target);
                lane.set_point(MusicalTime::ZERO, manual);
                clip.envelopes.push(ClipEnvelope {
                    lane,
                    loop_ticks: None,
                });
                let id = clip.id;
                self.session_envelope_changed(id);
            }
        }
        if clip.envelopes.is_empty() {
            ui.label("choose a parameter to draw an envelope.");
            return;
        }

        let mut edits = Vec::new();
        let mut lengths = Vec::new();
        let owner = clip.id;
        egui::ScrollArea::vertical()
            .id_salt(("clip-envelopes", owner))
            .show(ui, |ui| {
                for (index, envelope) in clip.envelopes.iter().enumerate() {
                    let length = envelope.length(clip.duration.ticks());
                    let mut linked = envelope.loop_ticks.is_none();
                    let mut ticks = length;
                    ui.horizontal(|ui| {
                        let link_changed = ui
                            .checkbox(&mut linked, "linked")
                            .help("linked", "repeat the envelope at the clip length.")
                            .changed();
                        let length_changed = ui
                            .add_enabled(
                                !linked,
                                egui::DragValue::new(&mut ticks)
                                    .range(1..=64 * PPQ)
                                    .speed(PPQ as f32 / 64.0)
                                    .suffix(" ticks"),
                            )
                            .help("length", "independent envelope length in musical ticks.")
                            .changed();
                        if link_changed || length_changed {
                            lengths.push((
                                index,
                                (!linked)
                                    .then(|| std::num::NonZeroU64::new(ticks as u64))
                                    .flatten(),
                            ));
                        }
                    });
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), AUTOMATION_LANE_H),
                        Sense::hover(),
                    );
                    let left = rect.left() + TRACK_HEADER_W.min(rect.width() * 0.4);
                    let zoom = (rect.right() - left) * PPQ as f32 / length as f32;
                    let label_owner = match envelope.lane.target {
                        AutomationTarget::MasterVolume | AutomationTarget::MasterDevice { .. } => {
                            MASTER_CHANNEL_KEY
                        }
                        _ => track_id,
                    };
                    let label = self.automation_lane_label(label_owner, envelope.lane.target);
                    let parameter = self.device_automation_info(label_owner, envelope.lane.target);
                    let selected = self
                        .automation_selected
                        .iter()
                        .filter_map(|&(id, lane, point)| {
                            (id == owner && lane == index).then_some(point)
                        })
                        .collect::<Vec<_>>();
                    let phase = self.session_envelope_phase(clip, envelope);
                    let painter = ui.painter_at(rect);
                    if let Some(edit) = automation_lane_ui(
                        ui,
                        &painter,
                        owner,
                        &envelope.lane,
                        &label,
                        index,
                        rect,
                        left,
                        zoom,
                        self.snap && length >= PPQ / 4,
                        &mut self.automation_drag,
                        parameter,
                        &selected,
                        phase,
                    ) {
                        edits.push(edit);
                    }
                }
            });
        for (index, length) in lengths {
            if let Some(clip) = self.session_envelope_clip_mut(owner)
                && let Some(lane) = clip.envelopes.get_mut(index)
            {
                lane.loop_ticks = length;
                self.session_envelope_changed(owner);
            }
        }
        for edit in edits {
            self.apply_automation_edit(edit);
        }
    }

    pub(super) fn session_envelope_changed(&mut self, clip: u64) {
        self.dirty = true;
        if self.playing && self.playback_view == View::Session {
            self.session_uncompiled_clips.insert(clip);
            self.status = "pause and play to hear the updated envelope".into();
        }
    }
}

#[cfg(test)]
mod session_clip_envelope_tests {
    use super::*;

    #[test]
    fn session_clip_envelope_editor_targets_the_clip_and_duplicate_keeps_its_own_points() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("clip envelopes", Tempo::default());
        studio.project.session = Some(daw_core::Session::default());
        let mut track = Track::new(1, "keys", TrackKind::Midi);
        let mut lane = AutomationLane::new(AutomationTarget::Pan);
        lane.set_point(MusicalTime::ZERO, -0.5);
        let clip = Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(2 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            groove: None,
            color: None,
            session_capture: None,
            take_id: None,
            envelopes: vec![ClipEnvelope {
                lane,
                loop_ticks: std::num::NonZeroU64::new(PPQ as u64),
            }],
        };
        track.session_slots.insert(1, clip);
        studio.project.tracks.push(track);
        studio.next_id = 3;
        studio.view = View::Session;
        studio.detail = Detail::Clip;
        studio.show_clip_envelopes = true;
        studio.selected_track = Some(1);
        studio.selected_clip = Some(2);
        studio.history = ProjectHistory::new(&studio.project);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            },
            |ctx| studio.detail_panel(ctx),
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(labels.contains(&"envelopes"));
        assert!(labels.contains(&"linked"));

        studio.duplicate_selected_clip();
        let copy = studio.selected_clip.unwrap();
        assert_ne!(copy, 2);
        studio.apply_automation_edit(AutomationEdit::Add {
            track: copy,
            lane: 0,
            tick: PPQ / 2,
            value: 0.9,
            hold: false,
        });
        studio.session_active.insert(1, copy);
        studio.playhead_frame = 48_000;
        let _graph = studio.compiled_graph_with_live(false).unwrap();
        studio.playhead_frame += 12_000;
        studio
            .automation_selected
            .extend([(copy, 0, 0), (copy, 0, 1)]);
        studio.copy_selected_automation_points();
        studio.paste_automation_points();
        let track = &studio.project.tracks[0];
        assert_eq!(track.session_slots[&1].envelopes[0].lane.points.len(), 1);
        assert!(track.automation.is_empty());
        let points = &track.session_slots[&2].envelopes[0].lane.points;
        assert_eq!(points.len(), 2);
        assert_eq!(points[1].time.ticks(), PPQ / 2);
        assert_eq!(points[1].value, -0.5);
        let saved = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&saved).unwrap();
        assert_eq!(
            reopened.project.tracks[0].session_slots,
            track.session_slots
        );
    }
}
