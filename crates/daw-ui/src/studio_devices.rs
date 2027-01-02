// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceTab {
    Instrument,
    Lnf1,
    /// Rusty built-in instruments (studio_native_devices.rs).
    Native,
    Hardware,
}

pub(super) const BUILTIN_EFFECTS: [BuiltinEffectKind; 24] = [
    BuiltinEffectKind::Eq3,
    BuiltinEffectKind::Eq8,
    BuiltinEffectKind::Compressor,
    BuiltinEffectKind::Gate,
    BuiltinEffectKind::Transient,
    BuiltinEffectKind::Glue,
    BuiltinEffectKind::Multiband,
    BuiltinEffectKind::DeEss,
    BuiltinEffectKind::VocalReverb,
    BuiltinEffectKind::GuitarReverb,
    BuiltinEffectKind::Delay,
    BuiltinEffectKind::Filter,
    BuiltinEffectKind::Saturator,
    BuiltinEffectKind::Limiter,
    BuiltinEffectKind::Bitcrusher,
    BuiltinEffectKind::Chorus,
    BuiltinEffectKind::Flanger,
    BuiltinEffectKind::Phaser,
    BuiltinEffectKind::AutoPan,
    BuiltinEffectKind::Utility,
    BuiltinEffectKind::Convolution,
    BuiltinEffectKind::PlateHall,
    BuiltinEffectKind::Spectrum,
    BuiltinEffectKind::Tuner,
];

pub(super) const MIDI_FX_DEVICES: [MidiEffectKind; 7] = MidiEffectKind::ALL;
pub(super) const EQ3_BANDS: [&str; 3] = ["LOW", "MID", "HIGH"];
pub(super) const EQ3_BAND_HELP: &str = "0 dB is flat. double-click resets.";

pub(super) fn effect_description(kind: BuiltinEffectKind) -> &'static str {
    match kind {
        BuiltinEffectKind::Gate => "open on a hit or a separate key signal.",
        BuiltinEffectKind::Transient => "shape the attack and sustain of a hit.",
        BuiltinEffectKind::Glue => "compress a bus and blend it with the original.",
        BuiltinEffectKind::Multiband => "compress or expand lows, mids and highs independently.",
        BuiltinEffectKind::DeEss => "tame sibilance or listen to the upper band.",
        BuiltinEffectKind::Eq3 => "three-band eq: low, mid and high gain.",
        BuiltinEffectKind::Eq8 => "eight bell filters at fixed frequencies with draggable gains.",
        BuiltinEffectKind::VocalReverb => "room for vocals with mix, decay and damping.",
        BuiltinEffectKind::GuitarReverb => "room for guitar with mix, decay and damping.",
        BuiltinEffectKind::Compressor => "evens out levels. can be keyed from another track.",
        BuiltinEffectKind::Delay => "tempo-synced echo with feedback filters and ping-pong.",
        BuiltinEffectKind::Filter => {
            "resonant low, high, band or notch filter with a song-synced lfo."
        }
        BuiltinEffectKind::Saturator => "warmth and grit: soft, hard or tape curve.",
        BuiltinEffectKind::Limiter => {
            "limits sample peaks at this insert. check the exported file for true peaks."
        }
        BuiltinEffectKind::Bitcrusher => "lo-fi: fewer bits and a lower sample rate.",
        BuiltinEffectKind::Chorus => "stereo chorus with two to four modulated delay voices.",
        BuiltinEffectKind::Flanger => "swept short delay with feedback and a through-zero option.",
        BuiltinEffectKind::Phaser => "two to twelve swept all-pass stages with feedback.",
        BuiltinEffectKind::AutoPan => "moves the level or the balance in time with the song.",
        BuiltinEffectKind::Utility => "gain, balance, width, mono, phase, swap and a dc filter.",
        BuiltinEffectKind::Convolution => "reverb shaped by an impulse response.",
        BuiltinEffectKind::PlateHall => "modulated plate and hall reverb.",
        BuiltinEffectKind::Spectrum => "frequency levels on a logarithmic scale.",
        BuiltinEffectKind::Tuner => "note and cents for one pitch from 50 Hz to 2 kHz.",
    }
}

pub(super) fn midi_fx_display(kind: MidiEffectKind, param: u16, value: f32) -> String {
    use MidiEffectKind::*;
    let index = value.round().max(0.0) as usize;
    let choice = match (kind, param) {
        (Arp, 0) | (NoteLength, 1) => daw_core::params::MIDI_FX_DIVISION_NAMES.get(index).copied(),
        (Arp, 1) => [
            "up", "down", "up-down", "down-up", "converge", "diverge", "played", "random", "chord",
        ]
        .get(index)
        .copied(),
        (Arp, 9) => ["played", "fixed", "decay"].get(index).copied(),
        (Arp, 10) | (NoteLength, 4) => ["Free", "Sync"].get(index).copied(),
        (Arp, 12) => ["off", "note", "beat"].get(index).copied(),
        (Scale, 0) => [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ]
        .get(index)
        .copied(),
        (Scale, 1) => [
            "Chromatic",
            "Major",
            "Natural minor",
            "Harmonic minor",
            "Melodic minor",
            "Dorian",
            "Phrygian",
            "Lydian",
            "Mixolydian",
            "Locrian",
            "Major pentatonic",
            "Minor pentatonic",
            "Blues",
        ]
        .get(index)
        .copied(),
        (Scale, 2) => ["skip", "fold"].get(index).copied(),
        (Random, 3) => ["random", "alternate"].get(index).copied(),
        _ => None,
    };
    // ARP clock 0 is sync; NOTE LEN clock 0 is free. Preserve both append-only contracts.
    if kind == Arp && param == 10 {
        return if index == 0 { "Sync" } else { "Free" }.into();
    }
    if let Some(label) = choice {
        return label.into();
    }
    match daw_core::params::midi_effect_param_info(kind, param).map(|p| p.unit) {
        Some(daw_core::params::ParamUnit::Boolean) => if index == 0 { "off" } else { "on" }.into(),
        Some(daw_core::params::ParamUnit::Choice) => format!("{value:.0}"),
        Some(daw_core::params::ParamUnit::Percent) => format!("{:.0}%", value * 100.0),
        Some(daw_core::params::ParamUnit::Milliseconds) => format!("{value:.1} ms"),
        Some(daw_core::params::ParamUnit::Semitones) => format!("{value:+.0} st"),
        _ => format!("{value:.2}"),
    }
}

const LNF1_FACE: &str = "lnf1";

fn device_window_id() -> egui::Id {
    egui::Id::new("studio_devices_window")
}

/// Whether this is the Devices window, on any of its pages: each face keeps a
/// size of its own, and so an id.
pub(super) fn is_device_window(id: egui::Id) -> bool {
    let window = device_window_id();
    let kinds = BuiltinKind::ALL.into_iter().map(Some).chain([None]);
    id == window
        || id == window.with(LNF1_FACE)
        || kinds.into_iter().any(|kind| id == window.with(kind))
}

impl Studio {
    pub(super) fn can_add_effect(&self) -> bool {
        self.insert_lock_reason().is_none()
            && self
                .chain_owner()
                .and_then(|id| self.effect_chain(id))
                .is_some_and(|effects| effects.len() < 8)
    }

    /// Add a built-in effect to the selected channel: a track, a return, or
    /// the master when the MASTER strip is selected.
    pub(super) fn add_builtin_effect(&mut self, kind: BuiltinEffectKind) {
        self.add_builtin_effect_at(kind, DeviceInsertPosition::Auto);
    }

    pub(super) fn add_builtin_effect_at(
        &mut self,
        kind: BuiltinEffectKind,
        position: DeviceInsertPosition,
    ) {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return;
        }
        if self.can_add_effect()
            && let Some(id) = self.chain_owner()
        {
            let before = position.before();
            let mut order = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .filter(|track| {
                    position != DeviceInsertPosition::Auto || track.device_chain.is_some()
                })
                .map(Track::resolved_device_chain);
            if let Some(before) = before
                && !order
                    .as_ref()
                    .is_some_and(|order| order.effects.contains(&before))
            {
                self.status = "the target card is no longer in this chain".into();
                return;
            }
            let effect = BuiltinEffect::new(kind);
            if let Some(order) = &mut order {
                order.insert_effect(TrackEffectRef::Builtin(effect.uid), before);
            }
            if let Some(track) = self.project.track_mut(id) {
                track.device_chain = order;
                track.effects.push(effect);
            } else if let Some(effects) = self.effect_chain_mut(id) {
                effects.push(effect);
            }
            self.dirty = true;
            self.fx_rebuild_pending = true;
            self.arrange_drag.held_channel = None;
            self.detail = Detail::Channel;
        } else if self.selected_track.is_none() {
            self.status = "select a track first, or drag the effect onto one".into();
        } else if !self.audio_take_present() && !self.midi_take_present() {
            self.status = "this track already has eight effects".into();
        }
    }

    fn can_add_midi_effect(&self) -> bool {
        !self.audio_take_present()
            && !self.midi_take_present()
            && self
                .selected_track
                .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
                .is_some_and(|track| track.kind == TrackKind::Midi && track.midi_effects.len() < 7)
    }

    pub(super) fn add_midi_effect(&mut self, kind: MidiEffectKind) {
        if self.selected_track.is_none() {
            self.add_midi_track();
        }
        if self.can_add_midi_effect()
            && let Some(id) = self.selected_track
            && let Some(track) = self.project.tracks.iter_mut().find(|track| track.id == id)
        {
            let effect = MidiEffect::new(kind);
            self.midi_fx_editor.reveal = Some((id, effect.uid));
            track.midi_effects.push(effect);
            self.dirty = true;
            self.fx_rebuild_pending = true;
            self.arrange_drag.held_channel = None;
            self.detail = Detail::Channel;
        } else if self.selected_track.is_none() {
            self.status = "select a midi track first, or drag the effect onto one".into();
        } else if !self.audio_take_present() && !self.midi_take_present() {
            self.status = "this midi track already has seven midi effects".into();
        }
    }

    pub(super) fn device_window(&self, screen: Rect) -> egui::Window<'static> {
        let window = eg_window("devices & plug-ins").resizable(true);
        let id = device_window_id();
        if !matches!(self.device_tab, DeviceTab::Native | DeviceTab::Lnf1) {
            return window.id(id).default_size(Vec2::new(720., 450.));
        }
        let kind = self
            .displayed_channel()
            .and_then(|id| self.project.tracks.iter().find(|t| t.id == id))
            .and_then(|t| t.instrument.as_ref())
            .and_then(|device| BuiltinKind::from_bank(&device.bank));
        let preferred = match (self.device_tab, kind) {
            (DeviceTab::Native, Some(BuiltinKind::June)) => Vec2::new(864., 400.),
            (DeviceTab::Native, Some(BuiltinKind::Ladder)) => Vec2::new(820., 400.),
            (DeviceTab::Native, Some(BuiltinKind::Tines)) => Vec2::new(820., 400.),
            (DeviceTab::Native, Some(_)) if screen.width() < 1080. => Vec2::new(660., 556.),
            (DeviceTab::Native, Some(_)) => Vec2::new(1040., 400.),
            (DeviceTab::Lnf1, _) => Vec2::new(956., 480.),
            _ => Vec2::new(720., 450.),
        };
        let size = preferred.min((screen.size() - Vec2::new(36., 84.)).max(Vec2::ZERO));
        // Reopening restores this instrument's resize, never another face's.
        let face = if self.device_tab == DeviceTab::Lnf1 {
            id.with(LNF1_FACE)
        } else {
            id.with(kind)
        };
        window
            .id(face)
            .default_size(size)
            .default_pos(screen.center() - size * 0.5 - Vec2::new(8., 24.))
    }

    pub(super) fn device_editor_compact(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
        ui.horizontal(|ui| {
            eg_tab(ui, &mut self.device_tab, DeviceTab::Instrument, "instrument")
                .help("INSTRUMENT", 
                    "soundfont rack: bank, preset, tone, keyboard.",
                );
            eg_tab(ui, &mut self.device_tab, DeviceTab::Lnf1, eg_legend("LNF-1"))
                .help("LNF-1", "native two-mode piano. original engine, no bundled samples.");
            eg_tab(ui, &mut self.device_tab, DeviceTab::Native, "built-in")
                .help("BUILT-IN", "rusty's built-in instruments: PNO-1 piano, EPN-1 electric piano, Rusty Tines 73, SYN-1 poly synth, FM-1 synth and LDR-3 ladder synth.");
            eg_tab(ui, &mut self.device_tab, DeviceTab::Hardware, "audio / midi")
                .help("AUDIO / MIDI", "choose the microphone and the midi interface.");
        });
        ui.separator();
        if self.device_tab != DeviceTab::Hardware {
            self.device_track_selector(ui);
        }
        if matches!(self.device_tab, DeviceTab::Native | DeviceTab::Lnf1)
            && let Some(track) = self
                .displayed_channel()
                .filter(|&id| id != MASTER_CHANNEL_KEY)
        {
            self.native_instrument_automation_menu(ui, track);
        }
        let native = matches!(self.device_tab, DeviceTab::Native | DeviceTab::Lnf1);
        let ladder = self.device_tab == DeviceTab::Native
            && self
                .displayed_channel()
                .and_then(|id| self.project.tracks.iter().find(|t| t.id == id))
                .and_then(|t| t.instrument.as_ref())
                .is_some_and(|device| device.bank == daw_core::LDR3_BANK);
        let room = ui.available_size();
        egui::ScrollArea::new([native, true])
            .id_salt("slate_device_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if native {
                    ui.set_width(ui.available_width().max(540.));
                }
                match self.device_tab {
                    DeviceTab::Instrument => self.instrument_device_editor(ui),
                    DeviceTab::Lnf1 => self.draw_lnf1_device(ui),
                    DeviceTab::Native if ladder => {
                        let design = Vec2::new(800., 270.);
                        let zoom = (room.x / design.x).min(room.y / design.y).max(0.75);
                        let (rect, _) = ui.allocate_exact_size(design * zoom, Sense::hover());
                        scaled_device(ui, rect, zoom, |face| self.draw_native_device(face));
                    }
                    DeviceTab::Native => self.draw_native_device(ui),
                    DeviceTab::Hardware => self.draw_hardware_controls(ui),
                }
            });
    }

    pub(super) fn draw_hardware_controls(&mut self, ui: &mut egui::Ui) {
        self.audio_output_controls(ui);
        ui.add_space(8.0);
        self.draw_hardware_inputs(ui, false);
    }

    /// Recording input of the armed or selected Audio track and the MIDI
    /// input device. Also shown in Settings > DEVICES.
    pub(super) fn draw_hardware_inputs(&mut self, ui: &mut egui::Ui, in_settings: bool) {
        let recording_active = self.audio_take_present();
        eg_group_row(ui, "audio recording", None);

        let audio_tracks = self
            .project
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Audio)
            .map(|track| (track.id, track.name.clone()))
            .collect::<Vec<_>>();
        // Recording happens from the track's own arm button and the transport
        // REC key. This panel only chooses the input of the armed (or
        // selected) Audio track; there is no separate "record to" setting.
        let active_recording_track = self.recorder.as_ref().map(|recording| recording.track_id);
        let target_track = active_recording_track
            .or_else(|| {
                record_target_track(&self.project.tracks, self.selected_track)
                    .filter(|id| audio_tracks.iter().any(|(track_id, _)| track_id == id))
            })
            .or_else(|| {
                self.selected_track
                    .filter(|id| audio_tracks.iter().any(|(track_id, _)| track_id == id))
            });
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("TRACK").size(10.0).color(STUDIO_DIM));
            ui.label(
                target_track
                    .and_then(|id| audio_tracks.iter().find(|(track_id, _)| *track_id == id))
                    .map_or("select an audio track", |(_, name)| name.as_str()),
            );
        });

        if let Some(track_id) = target_track
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.input_tap.is_some())
        {
            self.track_input_dropdown(ui, track_id);
            return;
        }

        if !recording_active {
            self.capture_device_cache();
            repaint::poll(ui.ctx(), Duration::from_secs(2));
        }
        let (devices, discovery_error) =
            match self.capture_devices.as_ref().map(|(_, result)| result) {
                Some(Ok(devices)) => (devices.as_slice(), None),
                Some(Err(error)) => (&[][..], Some(error.clone())),
                None => (&[][..], None),
            };
        let (mut input_id, mut input_label, mut channels) = target_track
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
            .map(|track| {
                (
                    track.record_input_id.clone(),
                    track.record_input.clone(),
                    self.live_input_channels(track),
                )
            })
            .unwrap_or_default();
        let auto_label = "auto — prefer air 192|6, then first physical input";
        let resolved_input =
            select_track_capture_source(input_id.as_deref(), input_label.as_deref(), devices).ok();
        let selected_label = if input_id.is_none() && input_label.is_none() {
            auto_label.to_owned()
        } else if let Some(source) = resolved_input {
            source.label.clone()
        } else {
            input_label
                .clone()
                .unwrap_or_else(|| "selected input unavailable".into())
        };
        let mut changed = false;
        let mut route_changed = false;
        let input = ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("INPUT").size(10.0).color(STUDIO_DIM));
            ui.add_enabled_ui(!recording_active && target_track.is_some(), |ui| {
                egui::ComboBox::from_id_salt("mic_input_choice")
                    .width(330.0)
                    .selected_text(&selected_label)
                    .show_ui(ui, |ui| {
                        eg_menu_body(ui);
                        if ui
                            .selectable_label(
                                input_id.is_none() && input_label.is_none(),
                                auto_label,
                            )
                            .clicked()
                        {
                            input_id = None;
                            input_label = None;
                            changed = true;
                            route_changed = true;
                        }
                        for source in devices {
                            let is_selected =
                                input_id.as_deref() == Some(source.saved_id().as_ref());
                            let label = if devices
                                .iter()
                                .filter(|other| other.label == source.label)
                                .nth(1)
                                .is_some()
                            {
                                format!("{} ({})", source.label, source.id.id())
                            } else {
                                source.label.clone()
                            };
                            if ui.selectable_label(is_selected, label).clicked() {
                                input_id = Some(source.saved_id().into_owned());
                                input_label = Some(source.label.clone());
                                changed = true;
                                route_changed = true;
                            }
                        }
                    })
                    .response
                    .help("INPUT", "this input is saved on the selected audio track.");
            });
        });
        let selected_source =
            select_track_capture_source(input_id.as_deref(), input_label.as_deref(), devices).ok();
        let physical_channels = selected_source.map_or(0, |source| source.channels);
        let choices = InputChannelMap::options(physical_channels).collect::<Vec<_>>();
        if changed
            && !channels
                .for_source(physical_channels)
                .supported_by(physical_channels)
            && let Some(&first) = choices.first()
        {
            channels = first;
        }
        let channel_row = ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("CHANNELS").size(10.0).color(STUDIO_DIM));
            ui.add_enabled_ui(
                !recording_active && target_track.is_some() && !choices.is_empty(),
                |ui| {
                    egui::ComboBox::from_id_salt("mic_input_channels")
                        .width(153.0)
                        .selected_text(channels.for_source(physical_channels).menu_label())
                        .show_ui(ui, |ui| {
                            eg_menu_body(ui);
                            for &choice in &choices {
                                if ui
                                    .selectable_label(
                                        channels.for_source(physical_channels) == choice,
                                        choice.menu_label(),
                                    )
                                    .clicked()
                                {
                                    channels = choice;
                                    changed = true;
                                    route_changed = true;
                                }
                            }
                        })
                        .response
                        .help(
                            "CHANNELS",
                            "physical channels recorded on this audio track.",
                        );
                },
            );
        });
        let source_count = devices.len();
        let missing_selected_input =
            selected_source.is_none() && (input_id.is_some() || input_label.is_some());
        let unsupported_channels = selected_source.is_some()
            && !channels
                .for_source(physical_channels)
                .supported_by(physical_channels);
        if changed && let Some(track) = target_track.and_then(|id| self.project.track_mut(id)) {
            track.record_input_id.clone_from(&input_id);
            track.record_input.clone_from(&input_label);
            if let Some(legacy) = channels.legacy() {
                track.record_input_channels = legacy;
                self.session_input_channels.remove(&track.id);
            } else {
                self.session_input_channels.insert(track.id, channels);
            }
            self.dirty = true;
            self.status = format!(
                "{} • {}",
                track.name,
                channels.for_source(physical_channels).menu_label()
            );
        }
        if let Some(track_id) = target_track {
            let active = self
                .recorder
                .as_ref()
                .filter(|take| take.track_id == track_id)
                .and_then(|take| take.input_stream.as_ref());
            let meter = self
                .input_probes
                .get(&track_id)
                .and_then(|probe| probe.input.as_ref().ok())
                .filter(|input| input.clock.last_buffer_ns.load(Ordering::Acquire) != u64::MAX)
                .map(|input| &input.stream);
            if let Some(stream) = active.or(meter) {
                let path = stream.jack_route().map(|route| route.peer_label());
                let name = match path.as_deref() {
                    Some("") => Some("awaiting manual jack connections"),
                    Some(ports) => Some(ports),
                    None => selected_source.map(|selected| selected.id.id()),
                };
                if let Some(name) = name {
                    ui.label(format!("actual input · {name}"));
                }
            }
        }

        if !recording_active && let Some(error) = discovery_error {
            ui.colored_label(
                RECORDING_RED,
                format!("cannot query recording inputs: {error}"),
            );
        } else if !recording_active && source_count == 0 {
            ui.colored_label(
                RECORDING_RED,
                "no recording inputs found. connect or enable an interface, then return here.",
            );
        } else if !recording_active && missing_selected_input {
            ui.colored_label(
                RECORDING_RED,
                "the saved input is unavailable. choose another input before recording.",
            );
        } else if !recording_active && unsupported_channels {
            ui.colored_label(RECORDING_RED, "choose a channel available on this input.");
        } else if target_track.is_none() {
            ui.weak(
                "select an audio track to choose its input. arm it in its header, then press rec.",
            );
        }

        if changed && let Some(id) = target_track {
            self.clear_input_monitor(id);
        }
        ui.weak("arm a track to record its input. press mon to hear it through the channel.");
        if let Some(recording) = self.recorder.as_ref() {
            ui.colored_label(
                RECORDING_RED,
                recording_elapsed(recording.progress_frames, self.sample_rate),
            );
            ui.small(format!(
                "alignment estimate: first buffer {:.2} ms after arm • output delay {:.2} ms • take start frame {} • {} dropped",
                recording.alignment.first_buffer_ms(self.sample_rate),
                recording.alignment.output_delay_ms(self.sample_rate),
                recording.start_frame,
                recording.dropped.load(Ordering::Relaxed),
            )).help("INPUT", 
                "estimated from pulseaudio capture timing and the output stream's reported delay. not an acoustic round-trip measurement.");
        }
        if let Some(take) = &self.midi_take {
            ui.colored_label(
                ACCENT_BRIGHT,
                format!("recording midi · {} completed notes", take.notes.len()),
            );
        }
        if route_changed && let Some(track_id) = target_track {
            self.clear_track_capture_recovery(track_id);
        }
        if in_settings {
            self.settings_anchor(ui, "audio input", input.response.rect);
            self.settings_anchor(ui, "channels", channel_row.response.rect);
        }
        ui.separator();
        self.midi_device_editor(ui, in_settings);
    }

    pub(super) fn device_track_selector(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("TRACK").size(10.0).color(STUDIO_DIM));
            let channel = self.displayed_channel();
            let master = channel == Some(MASTER_CHANNEL_KEY);
            let title = if master {
                "Master"
            } else {
                channel
                    .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
                    .map_or("choose a track", |track| track.name.as_str())
            };
            let mut selected = None;
            egui::ComboBox::from_id_salt("slate_fx_track")
                .width(235.0)
                .selected_text(title)
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
                    if ui.selectable_label(master, "Master").clicked() {
                        selected = Some(RecipeTarget::Master);
                    }
                    for track in &self.project.tracks {
                        let current = channel == Some(track.id);
                        if ui.selectable_label(current, &track.name).clicked() {
                            selected = Some(RecipeTarget::Track(track.id));
                        }
                    }
                })
                .response
                .help(
                    "TRACK",
                    "choose Master or the track whose effects you are editing.",
                );
            match selected {
                Some(RecipeTarget::Master) => self.select_master(),
                Some(RecipeTarget::Track(id)) => {
                    self.arrange_drag.held_channel = None;
                    self.selected_track = Some(id);
                    self.selected_tracks = vec![id];
                    self.master_focus = None;
                }
                None => {}
            }
            if self.displayed_channel() == Some(MASTER_CHANNEL_KEY)
                && !self.project.master.effects.is_empty()
            {
                for (devices, label) in [(false, "audition"), (true, "devices")] {
                    if ui
                        .small_button(label)
                        .help(
                            "MASTER",
                            "jump to the master controls or the editable inserts.",
                        )
                        .clicked()
                    {
                        self.mastering.jump_to_devices = Some(devices);
                    }
                }
            }
        });
    }

    /// Master's effects, with their gaps, as part of a device strip.
    pub(super) fn draw_effect_chain(&mut self, ui: &mut egui::Ui, height: f32) {
        let Some(id) = self.displayed_channel() else {
            ui.weak("select a track to add audio effects.");
            return;
        };
        let indices: Vec<_> = (0..self.effect_chain(id).map_or(0, Vec::len)).collect();
        self.draw_effect_cards(ui, id, &indices, Some(height));
    }

    pub(super) fn draw_effect_cards(
        &mut self,
        ui: &mut egui::Ui,
        id: u64,
        indices: &[usize],
        // The height of the strip these cards get boxes in. The channel
        // draws the box of a track's effect itself.
        strip: Option<f32>,
    ) {
        let in_channel = strip.is_none();
        let Some(effects) = self.effect_chain(id) else {
            return;
        };
        let structure_before = effect_chain_structure(effects);
        let master = id == MASTER_CHANNEL_KEY;
        // Channel invokes this for one card at a time. Only keyed faces need
        // routing choices, and only for the slots that this call draws.
        let key_choices: HashMap<_, _> = indices
            .iter()
            .copied()
            .filter(|&index| {
                !master
                    && effects.get(index).is_some_and(|effect| {
                        matches!(
                            effect.kind,
                            BuiltinEffectKind::Compressor
                                | BuiltinEffectKind::Gate
                                | BuiltinEffectKind::Transient
                                | BuiltinEffectKind::Glue
                                | BuiltinEffectKind::Multiband
                                | BuiltinEffectKind::DeEss
                        )
                    })
            })
            .map(|index| (index, sidechain_choices(&self.project, id, index)))
            .collect();
        let effect_uids: Vec<_> = indices
            .iter()
            .filter_map(|&index| effects.get(index).map(|effect| (index, effect.uid)))
            .collect();
        let mut changed = false;
        let mut operation: Option<(usize, usize)> = None;
        // Only the master draws its boxes here. The channel strip draws the
        // box of a track's effect, and selects and removes it.
        let (_, selected) = self.selected_devices(ui.ctx());
        let remove_lock = self.device_lock(id);
        let mut picked = None;
        let mut removed = None;
        let mut menu_row = None;
        let mut master_move = None;
        let mut swap = None;
        let armed_effect = self.armed_effect(id);
        let mut native_lane = None;
        let mut gesture_reports: Vec<(u64, u16, f32)> = Vec::new();
        let mut touched_controls: Vec<(u64, AutomationTarget)> = Vec::new();
        let mut preset_action = None;
        let mut impulse_load = None;
        let mut impulse_error = None;
        let can_load_wav = self.project_path.is_some()
            && self.read_only.is_none()
            && self.spatial_ui.load.is_none();
        let analyzing = self.driver.is_some();
        let analysis_node = self.preferred_analysis_node(id);
        let mut analysis_readers = std::mem::take(&mut self.spatial_ui.readers);
        let sample_rate = self.sample_rate;
        let gain_reduction = self.track_gain_reduction_db(id);
        let key_level = self.track_key_level(id);
        let channel = in_channel
            .then(|| self.project.tracks.iter().find(|track| track.id == id))
            .flatten();
        let signal_order = channel.map(|track| track.resolved_device_chain().effects);
        let groupable = channel.is_some_and(track_accepts_native_rack_groups);
        let lock = self.insert_lock_reason();
        let editing = lock.is_none();
        // Preset strip state per card, read before the chain is borrowed.
        self.ensure_presets_loaded();
        let mut preset_infos: HashMap<usize, PresetStripInfo> = HashMap::new();
        for (index, uid) in effect_uids {
            if let Some(info) = self.preset_info(PresetTarget::Effect { track: id, uid }, editing) {
                preset_infos.insert(index, info);
            }
        }
        if let Some(chain) = self.effect_chain_mut(id) {
            let height = strip.unwrap_or(DEVICE_HEIGHT);
            let mut draw_cards = |ui: &mut egui::Ui| {
                for (column, &index) in indices.iter().enumerate() {
                    let Some(effect) = chain.get_mut(index) else {
                        continue;
                    };
                    let card_uid = effect.uid;
                    if master {
                        let before = Some(TrackEffectRef::Builtin(card_uid));
                        let gap = channel_gap(ui, height, false);
                        if editing
                            && let Some(TrackEffectRef::Builtin(uid)) =
                                channel_move_target(ui, gap, id, before)
                        {
                            master_move = Some((uid, Some(card_uid)));
                        }
                    } else if column > 0 {
                        ui.label(egui::RichText::new("→").font(eg_mono(14.0)).color(EG_ASH));
                    }
                    let card_kind = effect.kind;
                    let role = match card_kind {
                        BuiltinEffectKind::Eq3 => "three-band equalizer",
                        BuiltinEffectKind::Compressor => "compressor",
                        BuiltinEffectKind::Limiter => "sample limiter",
                        BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner => "measures only",
                        _ => "effect",
                    };
                    let values_before = effect.param_values();
                    let origin = effect
                        .mastering_recipe
                        .map(|recipe| recipe.def())
                        .filter(|def| def.modules.iter().any(|module| module.kind == card_kind));
                    let mut card = |ui: &mut egui::Ui| {
                        device_header(ui, in_channel, true, |ui| {
                            if !in_channel && indices.len() > 1 {
                                let sense = if editing {
                                    Sense::drag()
                                } else {
                                    Sense::hover()
                                };
                                let (grip, response) =
                                    ui.allocate_exact_size(Vec2::new(16.0, 24.0), sense);
                                eg_glyph_icon(
                                    ui.painter(),
                                    grip.shrink(2.0),
                                    if editing {
                                        EgGlyph::Grip
                                    } else {
                                        EgGlyph::Lock
                                    },
                                    EG_ASH,
                                );
                                if editing {
                                    response.dnd_set_drag_payload(ChannelEffectDrag {
                                        track: id,
                                        effect: TrackEffectRef::Builtin(card_uid),
                                    });
                                    response.on_hover_cursor(egui::CursorIcon::Grab).help(
                                        "DEVICE POSITION",
                                        "drag to a gap to change the order of Master effects.",
                                    );
                                } else if let Some(reason) = lock {
                                    response.help("INSERTS LOCKED", reason);
                                }
                            }
                            let number = signal_order
                                .as_ref()
                                .and_then(|order| {
                                    order
                                        .iter()
                                        .position(|slot| *slot == TrackEffectRef::Builtin(card_uid))
                                })
                                .unwrap_or(index)
                                + 1;
                            ui.label(
                                egui::RichText::new(format!("{number:02}"))
                                    .font(eg_mono(11.0))
                                    .color(EG_ASH),
                            );
                            ui.add_space(3.0);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_enabled_ui(editing, |ui| {
                                let label = if effect.enabled { "on" } else { "bypass" };
                                if eg_key(ui, ("fx-power", id, card_uid), Vec2::new(56.0, 22.0),
                                    label, effect.enabled, EgKeyStyle::Toggle)
                                    .help("POWER", "turn this effect on, or bypass it.").clicked()
                                {
                                    effect.enabled = !effect.enabled;
                                    changed = true;
                                }
                                if eg_key(ui, ("fx-swap", id, card_uid), Vec2::new(48.0, 22.0),
                                    "swap", armed_effect == Some(card_uid), EgKeyStyle::Toggle)
                                    .help("HOT-SWAP", "replace this effect in place: press swap, then click library effects. each click is one undo step. press again to stop.")
                                    .clicked()
                                {
                                    swap = Some(card_uid);
                                }
                            });
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let title = device_title(card_kind.label());
                                let about = format!("{role}: {}", effect_description(card_kind));
                                let hint = if groupable {
                                    " select it to group it, and hold shift to select a range."
                                } else {
                                    ""
                                };
                                ui.add(egui::Label::new(title).truncate())
                                    .help(card_kind.label(), format!("{about}{hint}"));
                            });
                        });
                        });
                        if !editing {
                            ui.disable();
                        }
                        // Keep the title and actions stationary even for wide editors.
                        let lane_actions: &[(daw_core::EffectParam, &str)] = match effect.kind {
                            BuiltinEffectKind::Filter => &[
                                (daw_core::EffectParam::Cutoff, "show cutoff automation"),
                                (
                                    daw_core::EffectParam::Resonance,
                                    "show resonance automation",
                                ),
                            ],
                            BuiltinEffectKind::Bitcrusher => {
                                &[(daw_core::EffectParam::Wet, "show wet automation")]
                            }
                            BuiltinEffectKind::Chorus
                            | BuiltinEffectKind::Flanger
                            | BuiltinEffectKind::Phaser => &[
                                (daw_core::EffectParam::Wet, "show mix automation"),
                                (daw_core::EffectParam::LfoDepth, "show depth automation"),
                            ],
                            BuiltinEffectKind::AutoPan => &[
                                (daw_core::EffectParam::LfoDepth, "show depth automation"),
                                (daw_core::EffectParam::LfoHz, "show rate automation"),
                            ],
                            _ => &[],
                        };
                        ui.horizontal(|ui| {
                            if let Some(info) = preset_infos.get(&index) {
                                ui.menu_button("presets", |ui| {
                                    ui.set_width(280.0);
                                    if let Some(action) = preset_strip_ui(ui, info) {
                                        preset_action = Some(action);
                                    }
                                })
                                .response
                                .help(
                                    "PRESETS",
                                    "browse, save, favourite or compare two settings.",
                                );
                            }
                            ui.menu_button("automation", |ui| {
                                eg_menu_body(ui);
                                for &(param, label) in lane_actions {
                                    if ui.button(label).clicked() {
                                        native_lane = Some((effect.uid, param as u16));
                                        ui.close();
                                    }
                                }
                                for info in daw_core::params::effect_param_infos(effect.kind) {
                                    if lane_actions
                                        .iter()
                                        .any(|(param, _)| *param as u16 == info.index)
                                    {
                                        continue;
                                    }
                                    if !daw_engine::effects::supports_native_effect_automation(
                                        effect.kind,
                                        info.index,
                                    ) {
                                        continue;
                                    }
                                    if effect.kind != BuiltinEffectKind::DeEss
                                        && (daw_core::EffectParam::KeyGain as u16
                                            ..=daw_core::EffectParam::KeyListen as u16)
                                            .contains(&info.index)
                                        && effect.sidechain.is_none()
                                    {
                                        continue;
                                    }
                                    if ui.button(info.name).clicked() {
                                        native_lane = Some((effect.uid, info.index));
                                        ui.close();
                                    }
                                }
                            })
                            .response
                            .help(
                                "DEVICE AUTOMATION",
                                "choose another parameter to show its arrangement lane.",
                            );
                            if !in_channel {
                                for (delta, glyph, hint) in [
                                    (-1, "◀", "move earlier in the chain."),
                                    (1, "▶", "move later in the chain."),
                                ] {
                                    let to = column
                                        .checked_add_signed(delta)
                                        .and_then(|col| indices.get(col))
                                        .copied();
                                    if ui
                                        .add_enabled(
                                            to.is_some(),
                                            egui::Button::new(glyph).min_size(Vec2::splat(20.0)),
                                        )
                                        .help("DEVICE ORDER", hint)
                                        .clicked()
                                    {
                                        operation = to.map(|to| (index, to));
                                    }
                                }
                            }
                            if let Some(def) = origin {
                                let name = egui::RichText::new(def.name)
                                    .font(eg_ui(12.0))
                                    .color(EG_ASH);
                                ui.add(egui::Label::new(name).truncate()).help(
                                    "MASTERING CHAIN",
                                    format!("this device came with {}.", def.name),
                                );
                            }
                        });
                        ui.add_space(3.0);
                        device_scroll(ui, ("fx-face", id, card_uid), |ui| match effect.kind {
                            BuiltinEffectKind::Eq3 => {
                                let stage = fx_stage(ui);
                                fx_dials(ui, 3, |ui| {
                                    for (band, label) in EQ3_BANDS.into_iter().enumerate() {
                                        let gain = &mut effect.gains_db[band];
                                        changed |= eg_device_knob(
                                            ui,
                                            ("eq3", id, index, band),
                                            &label.to_ascii_lowercase(),
                                            gain,
                                            -24.0..=24.0,
                                            0.0,
                                            |v| format!("{v:+.1} dB"),
                                            EQ3_BAND_HELP,
                                        );
                                    }
                                });
                                paint_fx_stage(ui, stage, effect);
                            }
                            BuiltinEffectKind::Eq8 => {
                                let overlay = &mut effect.spatial.eq_overlay;
                                changed |= ui.toggle_value(overlay, "spectrum").changed();
                                let reader = analysis_readers
                                    .get_mut(&card_uid)
                                    .and_then(|readers| {
                                        select_analysis_reader(readers, analysis_node)
                                    })
                                    .and_then(|reader| {
                                        reader.show(ui, *overlay && analyzing && effect.enabled)
                                    });
                                let measured = reader
                                    .and_then(|reader| reader.spectrum(0.0, 0.55, false))
                                    .map(|(bins, _)| bins);
                                changed |= draw_eq8_curve(
                                    ui,
                                    &mut effect.gains_db,
                                    sample_rate,
                                    id,
                                    index,
                                    measured,
                                );
                                ui.small("band gain (dB)    ·    fixed q 1.1");
                                ui.horizontal_wrapped(|ui| {
                                    for (i, hz) in daw_engine::effects::EQ8_HZ.iter().enumerate() {
                                        ui.vertical(|ui| {
                                            ui.label(
                                                egui::RichText::new(format!("{hz} Hz"))
                                                    .size(9.0)
                                                    .color(STUDIO_DIM),
                                            );
                                            changed |= ui
                                                .add(
                                                    egui::DragValue::new(&mut effect.gains_db[i])
                                                        .range(-24.0..=24.0)
                                                        .speed(0.15)
                                                        .fixed_decimals(1)
                                                        .suffix(" dB"),
                                                )
                                                .help(
                                                    "EQ BAND",
                                                    "gain of the bell at this frequency.",
                                                )
                                                .changed();
                                        });
                                    }
                                });
                            }
                            BuiltinEffectKind::Gate
                            | BuiltinEffectKind::Transient
                            | BuiltinEffectKind::Glue
                            | BuiltinEffectKind::Multiband
                            | BuiltinEffectKind::DeEss => {
                                let (edited, show_key) = draw_dynamics(ui, effect, master);
                                changed |= edited;
                                if show_key {
                                    changed |= Studio::draw_comp_key_row(
                                        ui,
                                        key_choices.get(&index).map_or(&[][..], Vec::as_slice),
                                        id,
                                        index,
                                        &mut effect.sidechain,
                                        key_level,
                                        effect.enabled,
                                    );
                                }
                            }
                            BuiltinEffectKind::Compressor => {
                                let defaults = daw_core::BuiltinEffect::new(effect.kind);
                                let stage = fx_stage(ui);
                                fx_dials(ui, 4, |ui| {
                                    changed |= eg_device_knob(
                                        ui,
                                        ("comp-thresh", id, index),
                                        "threshold",
                                        &mut effect.threshold_db,
                                        -60.0..=0.0,
                                        defaults.threshold_db,
                                        |v| format!("{v:.0} dB"),
                                        "compression starts here. double-click resets.",
                                    );
                                    changed |= eg_device_knob(
                                        ui,
                                        ("comp-ratio", id, index),
                                        "ratio",
                                        &mut effect.ratio,
                                        1.0..=20.0,
                                        defaults.ratio,
                                        |v| format!("{v:.1}:1"),
                                        "squash above the threshold. double-click resets.",
                                    );
                                    changed |= eg_device_knob(
                                        ui,
                                        ("comp-attack", id, index),
                                        "attack",
                                        &mut effect.attack_ms,
                                        0.1..=200.0,
                                        defaults.attack_ms,
                                        |v| format!("{v:.1} ms"),
                                        "how fast it clamps down. double-click resets.",
                                    );
                                    changed |= eg_device_knob(
                                        ui,
                                        ("comp-release", id, index),
                                        "release",
                                        &mut effect.release_ms,
                                        5.0..=2000.0,
                                        defaults.release_ms,
                                        |v| format!("{v:.0} ms"),
                                        "how fast it lets go. double-click resets.",
                                    );
                                });
                                paint_fx_stage(ui, stage, effect);
                                ui.horizontal(|ui| {
                                    fx_meter(ui, card_uid, gain_reduction, effect.enabled);
                                    ui.menu_button("makeup", |ui| {
                                        changed |= eg_device_knob(
                                            ui,
                                            ("comp-makeup", id, index),
                                            "makeup",
                                            &mut effect.makeup_db,
                                            0.0..=24.0,
                                            defaults.makeup_db,
                                            |v| format!("+{v:.1} dB"),
                                            "gain after compression. double-click resets.",
                                        );
                                    })
                                    .response
                                    .help("MAKEUP", "adjust gain after compression.");
                                    if !master {
                                        ui.menu_button("sidechain", |ui| {
                                            changed |= Studio::draw_comp_key_row(
                                                ui,
                                                key_choices
                                                    .get(&index)
                                                    .map_or(&[][..], Vec::as_slice),
                                                id,
                                                index,
                                                &mut effect.sidechain,
                                                key_level,
                                                effect.enabled,
                                            );
                                        })
                                        .response
                                        .help(
                                            "SIDECHAIN",
                                            "choose the track driving the detector.",
                                        );
                                    }
                                });
                            }
                            BuiltinEffectKind::Delay
                            | BuiltinEffectKind::Filter
                            | BuiltinEffectKind::Saturator
                            | BuiltinEffectKind::Limiter
                            | BuiltinEffectKind::Bitcrusher
                            | BuiltinEffectKind::Chorus
                            | BuiltinEffectKind::Flanger
                            | BuiltinEffectKind::Phaser
                            | BuiltinEffectKind::AutoPan => {
                                changed |= draw_beat_fx(
                                    ui,
                                    effect,
                                    id,
                                    index,
                                    gain_reduction,
                                    sample_rate,
                                );
                            }
                            BuiltinEffectKind::Utility => {
                                changed |= draw_utility(ui, effect, id, index);
                            }
                            BuiltinEffectKind::Convolution => {
                                let old_shape = (effect.spatial.size, effect.spatial.trim);
                                let edit = draw_convolution(ui, effect, id, can_load_wav);
                                changed |= edit.changed;
                                if edit.load_wav {
                                    impulse_load = Some(card_uid);
                                }
                                if old_shape != (effect.spatial.size, effect.spatial.trim)
                                    && let Some(path) = effect.spatial.response.path()
                                    && let Err(error) = daw_engine::spatial::convolution_memory(
                                        daw_engine::spatial::IrSource::Wav(path),
                                        sample_rate,
                                        effect.spatial.size,
                                        effect.spatial.trim,
                                    )
                                {
                                    (effect.spatial.size, effect.spatial.trim) = old_shape;
                                    impulse_error = Some(error.to_string());
                                }
                            }
                            BuiltinEffectKind::PlateHall => changed |= draw_plate_hall(ui, effect),
                            BuiltinEffectKind::Spectrum => {
                                let reader = analysis_readers
                                    .get_mut(&card_uid)
                                    .and_then(|readers| {
                                        select_analysis_reader(readers, analysis_node)
                                    })
                                    .and_then(|reader| {
                                        reader.show(ui, analyzing && effect.enabled)
                                    });
                                changed |= draw_spectrum(ui, &mut effect.spatial.spectrum, reader);
                            }
                            BuiltinEffectKind::Tuner => {
                                let reader = analysis_readers
                                    .get_mut(&card_uid)
                                    .and_then(|readers| {
                                        select_analysis_reader(readers, analysis_node)
                                    })
                                    .and_then(|reader| {
                                        reader.show(ui, analyzing && effect.enabled)
                                    });
                                draw_tuner(ui, reader.and_then(AnalysisReader::pitch));
                            }
                            BuiltinEffectKind::VocalReverb | BuiltinEffectKind::GuitarReverb => {
                                changed |= draw_reverb(ui, effect, id, index);
                            }
                        });
                    };
                    if in_channel {
                        ui.push_id(("insert", id, card_uid), |ui| card(ui));
                    } else {
                        let size = Vec2::new(effect_box_width(card_kind), height);
                        let device = StripDevice::Insert(TrackEffectRef::Builtin(card_uid));
                        let chosen = Some(selected.contains(&device));
                        let (frame, ()) =
                            device_box(ui, ("insert", id, card_uid), size, chosen, card);
                        let lit = selected.contains(&device);
                        if let Some(click) = box_click(ui, &frame, None)
                            && (click == BoxClick::Face || !lit)
                        {
                            picked = Some((device, click));
                        }
                        // A right-click highlights what its menu is about.
                        let opens = frame.secondary_clicked();
                        if !lit && opens {
                            picked = Some((device, BoxClick::Control));
                        }
                        let rows = BoxMenuRows {
                            kind: "effect",
                            name: card_kind.label(),
                            several: if lit { selected.len() } else { 1 },
                            on: Some(effect.enabled),
                            can_group: false,
                            lock: remove_lock,
                        };
                        if let Some(row) = box_menu(&frame, None, opens, rows) {
                            menu_row = Some((device, row));
                        }
                        if device_close(ui, device, frame.rect, remove_lock) {
                            removed = Some(device);
                        }
                    }
                    // Report the knobs this card moved to the automation gesture
                    // recorder, in the lane's normalized (0..=1) domain. Every
                    // changed effect parameter also belongs to the active gesture
                    // transaction until the pointer is released, including after a
                    // drag returns to the starting value.
                    let values_after = effect.param_values();
                    for (bank, (before, after)) in
                        values_before.iter().zip(&values_after).enumerate()
                    {
                        if before == after {
                            continue;
                        }
                        let Some(info) =
                            daw_core::params::effect_param_info(card_kind, bank as u16)
                        else {
                            continue;
                        };
                        let target = if master {
                            AutomationTarget::MasterDevice {
                                device_uid: card_uid,
                                param: info.index,
                            }
                        } else {
                            AutomationTarget::DeviceParam {
                                device_uid: card_uid,
                                param: info.index,
                            }
                        };
                        touched_controls.push((id, target));
                        if daw_engine::effects::supports_native_effect_automation(
                            card_kind,
                            bank as u16,
                        ) {
                            gesture_reports.push((card_uid, info.index, info.normalize(*after)));
                        }
                    }
                }
                if master {
                    let gap = channel_gap(ui, height, true);
                    if editing
                        && let Some(TrackEffectRef::Builtin(uid)) =
                            channel_move_target(ui, gap, id, None)
                    {
                        master_move = Some((uid, None));
                    }
                }
            };
            if in_channel {
                draw_cards(ui);
            } else {
                ui.horizontal_top(draw_cards);
            }
            if let Some((uid, before)) = master_move {
                changed |= move_master_insert(chain, uid, before);
            }
        }
        self.spatial_ui.readers = analysis_readers;
        if let Some(error) = impulse_error {
            self.error = Some(error);
        }
        if let Some(uid) = impulse_load {
            self.start_impulse_load(id, uid);
        }
        if let Some(action) = preset_action {
            self.apply_preset_action(action);
        }
        if changed {
            // A knob or structural edit no longer matches the loaded preset.
            let uids: Vec<u64> = self
                .effect_chain(id)
                .map(|effects| effects.iter().map(|effect| effect.uid).collect())
                .unwrap_or_default();
            for uid in uids {
                self.presets.current.remove(&(id, uid));
            }
        }
        if let Some(uid) = swap {
            self.toggle_effect_swap(id, uid);
        }
        if let Some((index, to)) = operation {
            let refs = self.effect_chain_mut(id).map(|chain| {
                let moved = TrackEffectRef::Builtin(chain[index].uid);
                let other = TrackEffectRef::Builtin(chain[to].uid);
                chain.swap(index, to);
                (moved, other)
            });
            if let Some((moved, other)) = refs
                && let Some(order) = self
                    .project
                    .track_mut(id)
                    .and_then(|track| track.device_chain.as_mut())
            {
                for entry in &mut order.effects {
                    if *entry == moved {
                        *entry = other;
                    } else if *entry == other {
                        *entry = moved;
                    }
                }
            }
            changed = true;
        }
        if changed {
            // Knobs go to the live parameter banks; only structural edits
            // rebuild (studio_live_params.rs).
            self.effect_chain_edited(id, &structure_before);
        }
        let pointer_drag_active = ui.ctx().input(|input| {
            input.pointer.any_down()
                && !input.key_pressed(egui::Key::Escape)
                && !input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::PointerButton { pressed: false, .. }))
        });
        if pointer_drag_active {
            for (owner, target) in touched_controls {
                self.history.gesture_faders.insert((owner, target));
            }
        }
        for (uid, param, normalized) in gesture_reports {
            let target = if master {
                AutomationTarget::MasterDevice {
                    device_uid: uid,
                    param,
                }
            } else {
                AutomationTarget::DeviceParam {
                    device_uid: uid,
                    param,
                }
            };
            self.automation_knob_change(id, target, normalized);
        }
        if let Some((uid, param)) = native_lane {
            self.show_native_effect_lane_index(ui.ctx(), id, uid, param);
        }
        if let Some(picked) = picked {
            let order: Vec<_> = self
                .effect_chain(id)
                .into_iter()
                .flatten()
                .map(|effect| TrackEffectRef::Builtin(effect.uid))
                .collect();
            self.click_device(ui.ctx(), id, picked, &order);
        }
        if let Some(device) = removed {
            self.remove_devices(id, &[device]);
        }
        if let Some((device, row)) = menu_row {
            self.box_menu_action(ui.ctx(), id, device, row);
        }
    }

    /// Effect knobs own same-target MIDI only while their drag is held. A TAP
    /// burst, keyboard capture or LATCH hold can keep the History transaction
    /// pending after release; retire effect-pointer ownership whenever egui
    /// ends the drag: no pointer buttons remain down, any pointer button is
    /// released even with another press in the frame, or Escape cancels the
    /// drag while held. Automation ownership remains covered by
    /// `automation_gesture`.
    pub(super) fn release_effect_pointer_ownership(&mut self, ctx: &egui::Context) {
        let drag_ended = ctx.input(|input| {
            !input.pointer.any_down()
                || input.key_pressed(egui::Key::Escape)
                || input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::PointerButton { pressed: false, .. }))
        });
        if !drag_ended {
            return;
        }
        self.history.gesture_faders.retain(|(_, target)| {
            !matches!(
                target,
                AutomationTarget::MasterDevice { .. } | AutomationTarget::DeviceParam { .. }
            )
        });
    }
}

// EQ8 has eight fixed-frequency bells. Its response comes from the DSP coefficients.
fn draw_eq8_curve(
    ui: &mut egui::Ui,
    gains: &mut [f32; 8],
    rate: u32,
    track_id: u64,
    effect_index: usize,
    spectrum: Option<&[f32]>,
) -> bool {
    use daw_engine::effects::{EQ8_HZ, eq8_response_db};
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 148.0), Sense::hover());
    let plot = Rect::from_min_max(
        rect.min + Vec2::new(33.0, 12.0),
        rect.max - Vec2::new(10.0, 22.0),
    );
    if !plot.is_positive() {
        return false;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 5.0, INK_0);
    let log_min = 30.0_f32.ln();
    let log_range = 16_000.0_f32.ln() - log_min;
    let x_of = |hz: f32| plot.left() + (hz.ln() - log_min) / log_range * plot.width();
    let y_of = |db: f32| plot.center().y - db.clamp(-24.0, 24.0) * plot.height() / 48.0;
    if let Some(bins) = spectrum {
        draw_spectrum_trace(&painter, plot, bins, rate, (-90.0, 0.0), EG_COBALT);
    }
    for db in [-24, -12, 0, 12, 24] {
        let y = y_of(db as f32);
        painter.hline(
            plot.x_range(),
            y,
            Stroke::new(0.8_f32, if db == 0 { STUDIO_DIM } else { STUDIO_BORDER }),
        );
        painter.text(
            Pos2::new(plot.left() - 5.0, y),
            egui::Align2::RIGHT_CENTER,
            format!("{db:+}"),
            FontId::proportional(10.0),
            STUDIO_DIM,
        );
    }
    let mut changed = false;
    for (band, &hz) in EQ8_HZ.iter().enumerate() {
        let x = x_of(hz);
        painter.vline(x, plot.y_range(), Stroke::new(0.7_f32, STUDIO_BORDER));
        let label = if hz >= 1000.0 {
            format!("{:.1}k", hz / 1000.0)
        } else {
            format!("{hz:.0}")
        };
        painter.text(
            Pos2::new(x, plot.bottom() + 6.0),
            egui::Align2::CENTER_TOP,
            label,
            FontId::proportional(10.0),
            STUDIO_DIM,
        );
        let handle = Pos2::new(x, y_of(gains[band]));
        let response = ui
            .interact(
                Rect::from_center_size(handle, Vec2::splat(22.0)),
                ui.id().with(("eq8_band", track_id, effect_index, band)),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let mut gain = gains[band];
        if response.double_clicked() {
            gain = 0.0;
        } else if response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            gain = ((plot.center().y - pos.y) * 48.0 / plot.height()).clamp(-24.0, 24.0);
        }
        if gain != gains[band] {
            gains[band] = gain;
            changed = true;
        }
        response.help(
            "EQ BAND",
            format!("{hz:.0} Hz at {gain:+.1} dB. drag for gain, double-click resets."),
        );
    }
    let steps = (plot.width() / 2.0).ceil().max(1.0) as usize;
    let points = (0..=steps)
        .map(|i| {
            let fraction = i as f32 / steps as f32;
            let hz = (log_min + fraction * log_range).exp();
            Pos2::new(
                plot.left() + fraction * plot.width(),
                y_of(eq8_response_db(gains, hz, rate)),
            )
        })
        .collect::<Vec<_>>();
    painter.add(egui::Shape::line(
        points,
        Stroke::new(1.6_f32, ACCENT_BRIGHT),
    ));
    for (&hz, &db) in EQ8_HZ.iter().zip(gains.iter()) {
        painter.circle(
            Pos2::new(x_of(hz), y_of(db)),
            4.8,
            ACCENT_BRIGHT,
            Stroke::new(1.1_f32, INK_0),
        );
    }
    changed
}

#[cfg(test)]
mod eq8_interaction_tests {
    use super::*;

    #[test]
    fn dragging_a_handle_changes_only_that_gain_and_empty_plot_clicks_are_inert() {
        let ctx = eg_test_context();
        let mut gains = [0.0; 8];
        let mut render = |events: Vec<egui::Event>| {
            let mut bounds = Rect::NOTHING;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 240.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        bounds = Rect::from_min_size(
                            ui.cursor().min,
                            Vec2::new(ui.available_width(), 148.0),
                        );
                        draw_eq8_curve(ui, &mut gains, 48_000, 1, 0, None);
                    });
                },
            );
            (bounds, gains)
        };
        let (bounds, _) = render(vec![]);
        let plot = Rect::from_min_max(
            bounds.min + Vec2::new(33.0, 12.0),
            bounds.max - Vec2::new(10.0, 22.0),
        );
        let x = plot.left() + (350.0_f32 / 30.0).ln() / (16_000.0_f32 / 30.0).ln() * plot.width();
        let handle = Pos2::new(x, plot.center().y);
        let event = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let empty = handle - Vec2::new(0.0, 27.0);
        render(vec![egui::Event::PointerMoved(empty), event(empty, true)]);
        assert_eq!(render(vec![event(empty, false)]).1, [0.0; 8]);
        render(vec![egui::Event::PointerMoved(handle), event(handle, true)]);
        // Cross another band's x coordinate while held. The originally grabbed handle keeps ownership.
        let end = empty + Vec2::new(100.0, 0.0);
        render(vec![egui::Event::PointerMoved(end)]);
        let edited = render(vec![event(end, false)]).1;
        assert!(edited[3] > 10.0);
        assert_eq!(edited.iter().filter(|g| **g != 0.0).count(), 1);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a private PulseAudio server with a synthetic input and output"]
fn hardware_panel_and_playback_survive_repeated_input_discovery() {
    use std::sync::atomic::Ordering;

    let expected_source = "qa_synthetic_input";
    for _ in 0..75 {
        let sources = Studio::available_input_devices().unwrap();
        assert!(
            sources
                .iter()
                .any(|source| source.id.id() == expected_source)
        );
        assert!(
            sources
                .iter()
                .all(|source| !source.id.id().ends_with(".monitor"))
        );
    }

    let mut studio = Studio::with_sample_rate(44_100);
    studio.add_audio_track();
    let ctx = eg_test_context();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| studio.draw_hardware_controls(ui));
    });
    assert!(
        studio.capture_refresh.is_some() || studio.capture_devices.is_some(),
        "drawing the panel must start input discovery"
    );
    studio.capture_devices_now();
    let sources = studio.capture_devices.as_ref().unwrap().1.as_ref().unwrap();
    assert!(
        sources
            .iter()
            .any(|source| source.id.id() == expected_source)
    );

    studio.start_playback();
    let driver = studio.driver.as_ref().expect("demo opened its output");
    assert_eq!(driver.info().device, "Null Output");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let telemetry = driver.telemetry();
        let peak = f32::from_bits(telemetry.output_peak_bits.load(Ordering::Relaxed));
        let position = telemetry.project_frame.load(Ordering::Relaxed);
        if peak > 0.0 && position >= 4_410 {
            assert!(position < 176_400, "demo advanced too far: {position}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "demo did not render audible samples"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Labelled dark knob for a device parameter in `range`, with value readout.
/// Double-click returns to `default`. Returns true when the value changed.
#[allow(clippy::too_many_arguments)]
pub(super) fn eg_device_knob(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    format: impl Fn(f32) -> String,
    hover: &str,
) -> bool {
    let (min, max) = (*range.start(), *range.end());
    let span = (max - min).max(f32::EPSILON);
    let mut changed = false;
    let color = eg_next_control_color(ui);
    ui.push_id(id_salt, |ui| {
        // A fixed-width column: a centred layout would otherwise claim the
        // whole row and push the next knob (and a resizable window) outward.
        ui.allocate_ui_with_layout(
            Vec2::new(58.0, 84.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.set_width(58.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(egui::RichText::new(label).font(eg_ui(11.0)).color(EG_BONE));
                let mut normal = ((*value - min) / span).clamp(0.0, 1.0);
                let response = eg_knob_wired(ui, &mut normal, 38.0, false, color);
                if response.double_clicked() {
                    *value = default.clamp(min, max);
                    changed = true;
                } else if response.changed() {
                    *value = (min + normal * span).clamp(min, max);
                    changed = true;
                }
                // The readout follows the value while the knob turns.
                if response.hovered() || response.dragged() {
                    response.help(
                        &label.to_uppercase(),
                        format!("{} · {hover}", format(*value)),
                    );
                } else {
                    response.on_hover_text(hover);
                }
                ui.label(
                    egui::RichText::new(format(*value))
                        .font(eg_mono(10.0))
                        .color(color),
                );
            },
        );
    });
    changed
}

impl Studio {
    /// Deepest compressor gain reduction (dB) on any of the track's graph
    /// nodes in the latest audio block. 0 when nothing is playing.
    pub(super) fn track_gain_reduction_db(&self, track_id: u64) -> f32 {
        let Some(driver) = self.driver.as_ref() else {
            return 0.0;
        };
        let nodes = if track_id == MASTER_CHANNEL_KEY {
            vec![MASTER_ID]
        } else if let Some(track) = self.project.tracks.iter().find(|t| t.id == track_id) {
            Self::track_meter_nodes(track, self.playback_view)
        } else {
            return 0.0;
        };
        let telemetry = driver.telemetry();
        nodes
            .into_iter()
            .filter_map(|node| telemetry.node_gain_reduction.peak_of(node))
            .filter(|db| db.is_finite())
            .fold(0.0_f32, f32::max)
    }
}

/// Needle ballistics: rises in about 30 ms, falls in about 300 ms, like the
/// segment meters. Keeps repainting only while the needle is moving.
pub(super) fn eg_spring_needle(ctx: &egui::Context, id: egui::Id, target_db: f32) -> f32 {
    let dt = repaint::frame_time(ctx);
    let previous: f32 = ctx.data(|d| d.get_temp(id)).unwrap_or(0.0);
    let tau = if target_db > previous { 0.03 } else { 0.3 };
    let next = previous + (target_db - previous) * (1.0 - (-dt / tau).exp());
    let next = if (next - target_db).abs() < 0.01 {
        target_db
    } else {
        next
    };
    ctx.data_mut(|d| d.insert_temp(id, next));
    if next != target_db {
        repaint::motion(ctx);
    }
    next
}

/// Needle position on the VU arc for a gain reduction in dB: 0 at the right
/// end, 20 dB at the left. Compressed so small reductions stay readable.
fn eg_vu_fraction(reduction_db: f32) -> f32 {
    (reduction_db.clamp(0.0, 20.0) / 20.0).powf(0.6)
}

/// Gain-reduction VU (FX-08): dot-matrix backdrop, scale, glowing needle.
pub(super) fn eg_gain_reduction_vu(
    painter: &egui::Painter,
    rect: Rect,
    reduction_db: f32,
    enabled: bool,
) {
    eg_lcd_backdrop(painter, rect);
    let pivot = Pos2::new(rect.center().x, rect.bottom() - 10.0);
    let radius = rect.height() - 26.0;
    // Arc from 150 degrees (left, max reduction) to 30 degrees (right, none).
    let angle_of = |fraction: f32| (150.0 - 120.0 * (1.0 - fraction)).to_radians();
    let at = |angle: f32, r: f32| pivot + Vec2::new(angle.cos(), -angle.sin()) * r;
    let arc: Vec<Pos2> = (0..=40)
        .map(|i| at(angle_of(i as f32 / 40.0), radius))
        .collect();
    painter.add(egui::Shape::line(arc, Stroke::new(1.0_f32, EG_LINE2)));
    for db in [0.0_f32, 1.0, 3.0, 6.0, 10.0, 20.0] {
        let angle = angle_of(eg_vu_fraction(db));
        let major = db == 0.0 || db >= 6.0 || db == 3.0;
        painter.line_segment(
            [
                at(angle, radius),
                at(angle, radius - if major { 7.0 } else { 4.0 }),
            ],
            Stroke::new(1.0_f32, if db >= 10.0 { EG_AMBER } else { EG_ASH }),
        );
        if major {
            painter.text(
                at(angle, radius + 8.0),
                egui::Align2::CENTER_CENTER,
                format!("{db:.0}"),
                eg_mono(8.0),
                EG_ASH,
            );
        }
    }
    let angle = angle_of(eg_vu_fraction(reduction_db));
    let color = if enabled { EG_EMBER } else { EG_SMOKE };
    eg_glow_line(
        painter,
        [at(angle, 6.0), at(angle, radius - 2.0)],
        1.5,
        color,
    );
    painter.circle_filled(pivot, 4.0, EG_GRAPHITE);
    painter.circle_stroke(pivot, 4.0, Stroke::new(1.0_f32, EG_LINE2));
    painter.text(
        rect.left_top() + Vec2::new(8.0, 8.0),
        egui::Align2::LEFT_TOP,
        "GR · DB",
        eg_mono(7.5),
        Color32::from_rgb(106, 53, 24),
    );
    painter.text(
        rect.right_top() + Vec2::new(-8.0, 8.0),
        egui::Align2::RIGHT_TOP,
        format!("-{reduction_db:.1}"),
        eg_mono(10.0),
        if enabled { EG_EMBER } else { EG_SMOKE },
    );
    eg_scanlines(painter, rect);
}

#[cfg(test)]
mod compressor_device_tests {
    use super::*;

    #[test]
    fn vu_scale_is_monotonic_and_bounded() {
        assert_eq!(eg_vu_fraction(0.0), 0.0);
        assert_eq!(eg_vu_fraction(20.0), 1.0);
        assert_eq!(eg_vu_fraction(40.0), 1.0);
        assert_eq!(eg_vu_fraction(-3.0), 0.0);
        let mut last = 0.0;
        for db in 1..=20 {
            let f = eg_vu_fraction(db as f32);
            assert!(f > last);
            last = f;
        }
    }

    #[test]
    fn compressor_is_offered_and_saved_with_its_settings() {
        assert!(BUILTIN_EFFECTS.contains(&BuiltinEffectKind::Compressor));
        let mut studio = Studio::with_sample_rate(48_000);
        let id = studio.project.tracks[0].id;
        studio.selected_track = Some(id);
        studio.add_builtin_effect(BuiltinEffectKind::Compressor);
        let track = studio.project.tracks.iter().find(|t| t.id == id).unwrap();
        let comp = track.effects.last().unwrap();
        assert_eq!(comp.kind, BuiltinEffectKind::Compressor);
        assert_eq!((comp.threshold_db, comp.ratio), (-18.0, 4.0));
        // No driver: the meter reads zero rather than stale values.
        assert_eq!(studio.track_gain_reduction_db(id), 0.0);
        // Effects saved before the compressor existed load with defaults.
        let json = r#"{"kind":"VocalReverb","enabled":true,"gains_db":[0,0,0,0,0,0,0,0],"wet":0.2,"decay_s":1.5,"tone":0.5}"#;
        let old: daw_core::BuiltinEffect = serde_json::from_str(json).unwrap();
        assert_eq!(old.ratio, 4.0);
        assert_eq!(old.makeup_db, 0.0);
    }
}
