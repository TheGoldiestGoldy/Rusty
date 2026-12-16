// SPDX-License-Identifier: GPL-3.0-or-later
// MIDI learn, controller mappings and hardware MIDI output. The mapping model
// lives in daw-core (`midi_map`); this file connects it to settings, the
// selected track's live parameter path and the transport.

/// Per-port routing flags from Settings > DEVICES. Persisted as one text line
/// per port so an ALSA port name survives a reconnect; `sync` is stored for
/// the clock slice (420), which owns clock input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MidiPortSetting {
    track: bool,
    remote: bool,
    sync: bool,
}

impl MidiPortSetting {
    fn line(self, port: &str) -> String {
        let flag = |on: bool| if on { "1" } else { "0" };
        format!(
            "{port}\t{}\t{}\t{}\n",
            flag(self.track),
            flag(self.remote),
            flag(self.sync)
        )
    }
}

/// One pending MIDI-learn capture: the target a hardware control will drive,
/// and the row being re-learned (None creates a new mapping).
#[derive(Clone)]
struct MidiLearnArm {
    target: MidiTarget,
    edit: Option<usize>,
    global: bool,
}

const MIDI_PORTS_FILE: &str = "midi-ports";
const MIDI_GLOBAL_MAPPINGS_FILE: &str = "midi-global-mappings.json";

/// Split a stored port line into its name and flags. A name may contain
/// spaces; tabs are the separator.
fn parse_midi_port_line(line: &str) -> Option<(String, MidiPortSetting)> {
    let mut fields = line.split('\t');
    let port = fields.next()?.trim_end();
    if port.is_empty() {
        return None;
    }
    let flag = |value: Option<&str>| value.is_some_and(|value| value.trim() == "1");
    Some((
        port.to_owned(),
        MidiPortSetting {
            track: flag(fields.next()),
            remote: flag(fields.next()),
            sync: flag(fields.next()),
        },
    ))
}

fn load_midi_ports(dir: Option<&Path>) -> BTreeMap<String, MidiPortSetting> {
    read_pref(dir, MIDI_PORTS_FILE)
        .map(|text| text.lines().filter_map(parse_midi_port_line).collect())
        .unwrap_or_default()
}

fn load_global_midi_mappings(dir: Option<&Path>) -> Vec<MidiMapping> {
    read_pref(dir, MIDI_GLOBAL_MAPPINGS_FILE)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

enum MidiMappingAction {
    Param(AutomationTarget, f32),
    Transport(TransportAction),
}

impl Studio {
    fn save_midi_ports(&mut self) {
        let mut text = String::new();
        for (port, setting) in &self.midi_ports {
            text.push_str(&setting.line(port));
        }
        if let Err(error) = write_pref(self.settings.config_dir.as_deref(), MIDI_PORTS_FILE, &text) {
            self.error = Some(format!("save midi port settings: {error}"));
        }
    }

    fn save_global_midi_mappings(&mut self) {
        let Ok(text) = serde_json::to_string_pretty(&self.midi_global_mappings) else {
            return;
        };
        if let Err(error) =
            write_pref(self.settings.config_dir.as_deref(), MIDI_GLOBAL_MAPPINGS_FILE, &text)
        {
            self.error = Some(format!("save global midi mappings: {error}"));
        }
    }

    fn midi_port_setting(&self, port: &str) -> MidiPortSetting {
        self.midi_ports.get(port).copied().unwrap_or_default()
    }

    fn midi_set_port_flag(&mut self, port: &str, track: bool, remote: bool, sync: bool) {
        let source_changed = self.midi_port_setting(port).sync != sync;
        if source_changed {
            if sync {
                for setting in self.midi_ports.values_mut() { setting.sync = false; }
            }
            self.reset_incoming_clock();
            for (name, flag) in &self.clock_flags {
                flag.store(sync && name == port, Ordering::Release);
            }
            for receiver in self.clock_receivers.values() {
                for _ in receiver.try_iter().take(256) {}
            }
            self.midi_last_scan = None;
        }
        self.midi_ports.insert(port.to_owned(), MidiPortSetting { track, remote, sync });
        self.save_midi_ports();
        if let Some(flag) = self.midi_port_track_flags.get(port) {
            flag.store(track, Ordering::Release);
        }
        if !track && !remote && !sync {
            self.midi_disconnect_port(port, false);
        }
        self.midi_sync_connections();
    }

    /// True when some input is available for playing or recording: an open
    /// port with Track enabled, or the computer keyboard.
    fn midi_keyboard_available(&self) -> bool {
        self.midi_port_track_flags
            .values()
            .any(|flag| flag.load(Ordering::Acquire))
            || self.computer_keyboard
    }

    /// Hardware output route for a MIDI track, if configured.
    fn midi_track_out(&self, track_id: u64) -> Option<MidiOutRoute> {
        self.project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Midi)?
            .midi_out
            .clone()
    }

    /// Send one live message to the track's external instrument. Opened on
    /// demand and closed when the route is removed; a failed send drops the
    /// port so the next UI frame can reopen it.
    fn midi_send_hardware(&mut self, route: &MidiOutRoute, event: MidiInputEvent) -> bool {
        self.midi_send_to(&route.port, route.channel, event)
    }

    fn midi_send_to(&mut self, port: &str, channel: u8, event: MidiInputEvent) -> bool {
        if port.is_empty() {
            return false;
        }
        if !self.midi_outputs.contains_key(port) {
            let opened = (|| -> Result<MidiOutputConnection, String> {
                let output = midir::MidiOutput::new("Rusty MIDI output")
                    .map_err(|error| error.to_string())?;
                let port = output
                    .ports()
                    .into_iter()
                    .find(|candidate| output.port_name(candidate).ok().as_deref() == Some(port))
                    .ok_or_else(|| format!("midi output port not found: {port}"))?;
                output
                    .connect(&port, "Rusty external instrument")
                    .map_err(|error| error.to_string())
            })();
            match opened {
                Ok(connection) => {
                    self.midi_outputs.insert(port.to_owned(), connection);
                }
                Err(error) => {
                    self.error = Some(format!("midi output: {error}"));
                    return false;
                }
            }
        }
        let Some(output) = self.midi_outputs.get_mut(port) else {
            return false;
        };
        let channel = channel.min(15);
        let bytes: Vec<u8> = match event {
            MidiInputEvent::NoteOn { note, velocity, .. } => {
                vec![0x90 | channel, note & 127, velocity & 127]
            }
            MidiInputEvent::NoteOff { note, .. } => vec![0x80 | channel, note & 127, 0],
            MidiInputEvent::ControlChange { controller, value, .. } => {
                vec![0xb0 | channel, controller & 127, value & 127]
            }
            MidiInputEvent::PitchBend { value, .. } => {
                vec![0xe0 | channel, (value & 127) as u8, ((value >> 7) & 127) as u8]
            }
            MidiInputEvent::PolyPressure { note, value, .. } => vec![0xa0 | channel, note, value],
            MidiInputEvent::ChannelPressure { value, .. } => vec![0xd0 | channel, value & 127],
            MidiInputEvent::Sustain { value, .. } => vec![0xb0 | channel, 64, value & 127],
            MidiInputEvent::AllNotesOff { .. } => vec![0xb0 | channel, 123, 0],
            MidiInputEvent::ProgramChange { program, .. } => vec![0xc0 | channel, program & 127],
        };
        if output.send(&bytes).is_err() {
            self.midi_outputs.remove(port);
            return false;
        }
        true
    }

    /// Panic every channel of one external instrument (channel 0 notes used by
    /// live throw; a route owns the whole port for safety).
    fn midi_panic_output(&mut self, port: &str) {
        if let Some(mut output) = self.midi_outputs.remove(port) {
            for channel in 0..16u8 {
                let _ = output.send(&[0x80 | channel, 0, 0]);
                let _ = output.send(&[0xb0 | channel, 123, 0]);
            }
        }
        self.midi_external_held
            .retain(|_, (output, _)| output != port);
    }

    /// Stop every note on every external instrument, on project close.
    fn midi_close_outputs(&mut self) {
        let ports: Vec<String> = self.midi_outputs.keys().cloned().collect();
        for port in ports {
            self.midi_panic_output(&port);
        }
        self.midi_external_held.clear();
    }

    /// The current normalized value of a mapping target on the selected track.
    fn midi_param_value(&self, target: AutomationTarget) -> Option<f32> {
        let track = self
            .selected_track
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id));
        match target {
            AutomationTarget::Volume => Some((track?.volume / 2.0).clamp(0.0, 1.0)),
            AutomationTarget::Pan => Some(((track?.pan + 1.0) / 2.0).clamp(0.0, 1.0)),
            AutomationTarget::Send { return_id } => Some(
                track?
                    .sends
                    .iter()
                    .find(|send| send.return_id == return_id)
                    .map_or(0.0, |send| send.clamped_level()),
            ),
            AutomationTarget::MasterVolume => {
                Some((self.project.master.volume / 4.0).clamp(0.0, 1.0))
            }
            AutomationTarget::DeviceParam { device_uid, param } => {
                if let Some(owner) = self.rack_control_owner(device_uid) {
                    return Self::rack_control_value(owner, device_uid, param);
                }
                let track = track?;
                if let Some(effect) = track.effects.iter().find(|effect| effect.uid == device_uid) {
                    let info = daw_core::params::effect_param_info(effect.kind, param)?;
                    return Some(info.normalize(effect.param_values()[usize::from(param)]));
                }
                let instrument = track.instrument.as_ref()?;
                if instrument.uid != device_uid {
                    return None;
                }
                let info = daw_core::params::instrument_param_info(instrument, param)?;
                let value = instrument
                    .native_params
                    .as_ref()
                    .and_then(|values| values.get(usize::from(param)))
                    .copied()
                    .unwrap_or(info.default);
                Some(info.normalize(value))
            }
            AutomationTarget::MasterDevice { device_uid, param } => {
                let effect = self
                    .project
                    .master
                    .effects
                    .iter()
                    .find(|effect| effect.uid == device_uid)?;
                let info = daw_core::params::effect_param_info(effect.kind, param)?;
                Some(info.normalize(effect.param_values()[usize::from(param)]))
            }
            AutomationTarget::PluginParam { insert_uid, param_id } => {
                let track_id = self.selected_track?;
                self.plugin_param_now(track_id, insert_uid, param_id)
                    .map(|param| param.value as f32)
            }
        }
    }

    fn midi_apply_param(&mut self, target: AutomationTarget, normalized: f32) {
        let value = normalized.clamp(0.0, 1.0);
        match target {
            AutomationTarget::Volume => {
                let Some(id) = self.selected_track else { return };
                let Some(track) = self.project.track_mut(id) else { return };
                track.volume = value * 2.0;
                self.dirty = true;
                self.volume_changed(id);
            }
            AutomationTarget::Pan => {
                let Some(id) = self.selected_track else { return };
                let Some(track) = self.project.track_mut(id) else { return };
                track.pan = value * 2.0 - 1.0;
                self.dirty = true;
                self.volume_changed(id);
            }
            AutomationTarget::Send { return_id } => {
                let Some(id) = self.selected_track else { return };
                let Some(track) = self.project.track_mut(id) else { return };
                if let Some(send) = track.sends.iter_mut().find(|send| send.return_id == return_id) {
                    send.level = value;
                } else {
                    track.sends.push(daw_core::TrackSend::post_fader(return_id, value));
                }
                self.dirty = true;
                self.push_mixer_routes();
            }
            AutomationTarget::MasterVolume => {
                self.project.master.volume = value * 4.0;
                self.dirty = true;
                self.update_mixer_faders();
            }
            AutomationTarget::DeviceParam { device_uid, param } => {
                if let Some(owner) = self.rack_control_owner(device_uid).map(|track| track.id) {
                    self.set_rack_control(owner, device_uid, param, value);
                    return;
                }
                let Some(id) = self.selected_track else { return };
                let mut native_update: Option<(u64, u16, f32)> = None;
                let Some(track) = self.project.track_mut(id) else { return };
                // Before the edit, so a structural value (GATE lookahead)
                // takes the rebuild path instead of only the live banks.
                let before = effect_chain_structure(&track.effects);
                if let Some(effect) = track.effects.iter_mut().find(|effect| effect.uid == device_uid) {
                    let Some(info) = daw_core::params::effect_param_info(effect.kind, param) else {
                        return;
                    };
                    effect.set_param_value(param, info.denormalize(value));
                } else if let Some(instrument) = track.instrument.as_ref()
                    && instrument.uid == device_uid
                    && let Some(info) = daw_core::params::instrument_param_info(instrument, param)
                {
                    native_update = Some((device_uid, info.index, info.denormalize(value)));
                } else {
                    return;
                }
                if let Some((device_uid, param, stored)) = native_update {
                    let track = self.project.track_mut(id).unwrap();
                    let Some(instrument) = track.instrument.as_mut() else { return };
                    if instrument.uid != device_uid {
                        return;
                    }
                    let info = daw_core::params::instrument_param_info(instrument, param);
                    let default = info.map_or(stored, |info| info.default);
                    let mut values = instrument.native_params.clone().unwrap_or_default();
                    values.resize(usize::from(param) + 1, default);
                    values[usize::from(param)] = stored;
                    self.set_native_values(id, &values, None);
                } else {
                    self.effect_chain_edited(id, &before);
                }
            }
            AutomationTarget::MasterDevice { device_uid, param } => {
                let before = effect_chain_structure(&self.project.master.effects);
                if let Some(effect) =
                    self.project.master.effects.iter_mut().find(|effect| effect.uid == device_uid)
                {
                    let Some(info) = daw_core::params::effect_param_info(effect.kind, param) else {
                        return;
                    };
                    effect.set_param_value(param, info.denormalize(value));
                }
                self.effect_chain_edited(MASTER_CHANNEL_KEY, &before);
            }
            AutomationTarget::PluginParam { insert_uid, param_id } => {
                let Some(id) = self.selected_track else { return };
                let Some(track) = self.project.tracks.iter().find(|track| track.id == id) else {
                    return;
                };
                let Some(index) =
                    track.live_inserts.iter().position(|insert| insert.uid == insert_uid)
                else {
                    return;
                };
                if let Some(control) = self.plugin_control(id, index) {
                    let _ = control.set_param(param_id, f64::from(value));
                    self.dirty = true;
                }
            }
        }
    }

    /// Decode a remote-enabled port's message into mappings. Called on the UI
    /// thread; the value reaches the live parameter banks, so dispatch itself
    /// never touches the audio callback.
    fn midi_remote_event(&mut self, port: &str, event: MidiInputEvent) {
        if !self.midi_port_setting(port).remote {
            return;
        }
        let (control, raw, channel) = match event {
            MidiInputEvent::ControlChange { channel, controller, value } => {
                (MidiControl::Cc(controller), value, channel)
            }
            MidiInputEvent::NoteOn { channel, note, velocity } => {
                (MidiControl::Note(note), velocity, channel)
            }
            MidiInputEvent::NoteOff { channel, note } => (MidiControl::Note(note), 0, channel),
            _ => return,
        };
        // A learn arm claims the next control before mappings run, so the
        // learned control cannot trigger its old destination.
        if let Some(arm) = self.midi_learn.take() {
            self.midi_learn_capture(arm, port, control, channel);
            self.status = format!("midi learned {} on {port}", control.label());
            return;
        }
        let project = self.project.midi_mappings.clone();
        let globals = self.midi_global_mappings.clone();
        let mut actions = Vec::new();
        for (global, mappings) in [(false, &project), (true, &globals)] {
            for (index, mapping) in mappings.iter().enumerate() {
                if !mapping.matches(port, channel, control) {
                    continue;
                }
                if let Some(action) = self.midi_mapping_action(global, index, mapping, raw) {
                    actions.push(action);
                }
            }
        }
        for action in actions {
            match action {
                MidiMappingAction::Param(target, value) => self.midi_apply_param(target, value),
                MidiMappingAction::Transport(action) => self.midi_transport_action(action),
            }
        }
    }

    fn midi_mapping_action(
        &mut self,
        global: bool,
        index: usize,
        mapping: &MidiMapping,
        raw: u8,
    ) -> Option<MidiMappingAction> {
        let key = (global, index);
        let mut state = self.midi_mapping_states.get(&key).copied().unwrap_or_default();
        let outcome = match mapping.target {
            MidiTarget::Transport(action) => mapping
                .pressed(raw, &mut state)
                .then_some(MidiMappingAction::Transport(action)),
            MidiTarget::Param(target) => {
                let current = self.midi_param_value(target).unwrap_or(0.0);
                mapping
                    .value(raw, current, &mut state)
                    .map(|value| MidiMappingAction::Param(target, value))
            }
        };
        self.midi_mapping_states.insert(key, state);
        outcome
    }

    fn midi_transport_action(&mut self, action: TransportAction) {
        match action {
            TransportAction::Play => self.start_playback(),
            TransportAction::Stop => self.stop_playback(),
            TransportAction::Record => self.toggle_recording(),
            TransportAction::Loop => self.toggle_arrangement_loop(),
            TransportAction::Tap => {
                let now = Instant::now();
                self.tap_tempo(now);
            }
            TransportAction::Metronome => {
                self.project.metronome_enabled = !self.project.metronome_enabled;
                self.dirty = true;
                self.ramp_metronome();
            }
            TransportAction::SceneLaunch(scene) => self.session_launch_scene(u64::from(scene)),
            TransportAction::ClipSlotLaunch(slot) => {
                let scene = u64::from(slot);
                if let Some(track_id) = self.selected_track
                    && let Some(clip) = self.project.tracks.iter()
                        .find(|track| track.id == track_id)
                        .and_then(|track| track.session_slots.get(&scene))
                        .map(|clip| clip.id)
                {
                    self.session_launch_clip(track_id, clip);
                }
            }
            TransportAction::TrackArm(id) => self.toggle_arm(id),
            TransportAction::TrackMute(id) => {
                if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                    self.status = "end arrangement recording before changing a routed drum mix".into();
                    return;
                }
                if let Some(track) = self.project.track_mut(id) {
                    track.muted = !track.muted;
                    self.dirty = true;
                    self.update_mixer_faders();
                }
            }
            TransportAction::TrackSolo(id) => {
                if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                    self.status = "end arrangement recording before changing a routed drum mix".into();
                    return;
                }
                if let Some(track) = self.project.track_mut(id) {
                    track.solo = !track.solo;
                    self.dirty = true;
                    self.update_mixer_faders();
                }
            }
            TransportAction::TrackSelect(id) => {
                if self.project.tracks.iter().any(|track| track.id == id) {
                    self.selected_track = Some(id);
                }
            }
            TransportAction::NextMarker => self.step_marker(1),
            TransportAction::PrevMarker => self.step_marker(-1),
        }
    }

    fn midi_learn_capture(
        &mut self,
        arm: MidiLearnArm,
        port: &str,
        control: MidiControl,
        channel: u8,
    ) {
        if arm.global {
            self.midi_global_mappings.push(MidiMapping {
                port: port.to_owned(),
                channel: Some(channel),
                control,
                mode: MidiLearnMode::for_control(control),
                min: 0.0,
                max: 1.0,
                takeover: MidiTakeover::Jump,
                target: arm.target,
            });
            self.save_global_midi_mappings();
            return;
        }
        match arm.edit {
            Some(index) => {
                if let Some(mapping) = self.project.midi_mappings.get_mut(index) {
                    mapping.port = port.to_owned();
                    mapping.channel = Some(channel);
                    mapping.control = control;
                    mapping.mode = MidiLearnMode::for_control(control);
                    self.dirty = true;
                }
            }
            None => {
                self.project.midi_mappings.push(MidiMapping {
                    port: port.to_owned(),
                    channel: Some(channel),
                    control,
                    mode: MidiLearnMode::for_control(control),
                    min: 0.0,
                    max: 1.0,
                    takeover: MidiTakeover::Pickup,
                    target: arm.target,
                });
                self.dirty = true;
                self.midi_mapping_states.clear();
            }
        }
    }

    /// The MIDI mappings window. Targets use the automation space, so a
    /// learned control drives the same normalized parameter as a lane.
    fn midi_mappings_window(&mut self, ctx: &egui::Context) {
        if !self.midi_mappings_panel {
            return;
        }
        let mut open = true;
        let mut arm_mixer = false;
        let mut arm_device = false;
        let mut arm_transport = None;
        let mut arm_global = false;
        let mut apply_template = false;
        let mut learn_row = None;
        let mut remove_row = None;
        let mut remove_global = None;
        let mut edit_mode: Option<(usize, MidiLearnMode)> = None;
        let mut edit_takeover: Option<(usize, MidiTakeover)> = None;
        let mut retarget: Option<(usize, AutomationTarget)> = None;
        let selected = self.selected_track;
        let rows: Vec<(usize, String, MidiLearnMode, MidiTakeover, Option<AutomationTarget>)> =
            self.project
                .midi_mappings
                .iter()
                .enumerate()
                .map(|(index, mapping)| {
                    let param = match mapping.target {
                        MidiTarget::Param(target) => Some(target),
                        MidiTarget::Transport(_) => None,
                    };
                    (index, mapping.describe(), mapping.mode, mapping.takeover, param)
                })
                .collect();
        let global_rows: Vec<(usize, String)> = self
            .midi_global_mappings
            .iter()
            .enumerate()
            .map(|(index, mapping)| (index, mapping.describe()))
            .collect();
        let armed_label = self.midi_learn.as_ref().map(|arm| match arm.target {
            MidiTarget::Transport(action) => action.label(),
            MidiTarget::Param(target) => target.label().to_owned(),
        });
        eg_window("midi mappings")
            .open(&mut open)
            .default_width(720.0)
            .show(ctx, |ui| {
                ui.small("ctrl+m shows this panel. arm a target, then move a control on a port with remote enabled.")
                    .help("MIDI LEARN", "mappings use the same normalized parameter space as automation. pickup waits for a hardware move to cross the current value.");
                ui.horizontal_wrapped(|ui| {
                    if ui.button(eg_legend("+ MAP MIXER")).help("MAP", "arm the selected track's volume for the next hardware control.").clicked() {
                        arm_mixer = true;
                    }
                    if ui.button(eg_legend("+ MAP DEVICE")).help("MAP", "arm the selected track's first device parameter.").clicked() {
                        arm_device = true;
                    }
                    ui.menu_button(eg_legend("+ TRANSPORT"), |ui| { eg_menu_body(ui);
                        for action in TransportAction::TRANSPORT {
                            if ui.button(action.label()).clicked() {
                                arm_transport = Some(action);
                                ui.close();
                            }
                        }
                    });
                    if ui.button(eg_legend("GENERIC 8+8")).help("TEMPLATE", "map 8 knobs to the selected track's device, 8 faders to its mixer and transport pads.").clicked() {
                        apply_template = true;
                    }
                });
                ui.separator();
                eg_group_row(ui, "project mappings", None);
                if rows.is_empty() {
                    ui.weak("no project mappings yet.");
                }
                for (index, describe, mode, takeover, param) in &rows {
                    ui.horizontal(|ui| {
                        ui.monospace(describe);
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("learn source").help("LEARN", "replace this mapping's hardware control.").clicked() {
                            learn_row = Some(*index);
                        }
                        let mut next_mode = *mode;
                        egui::ComboBox::from_id_salt(("midi_mode", *index))
                            .selected_text(mode.label())
                            .show_ui(ui, |ui| { eg_menu_body(ui);
                                for choice in MidiLearnMode::ALL {
                                    if ui.selectable_label(next_mode == choice, choice.label()).clicked() {
                                        next_mode = choice;
                                    }
                                }
                            });
                        if next_mode != *mode {
                            edit_mode = Some((*index, next_mode));
                        }
                        let mut next_takeover = *takeover;
                        egui::ComboBox::from_id_salt(("midi_takeover", *index))
                            .selected_text(takeover.label())
                            .show_ui(ui, |ui| { eg_menu_body(ui);
                                for choice in MidiTakeover::ALL {
                                    if ui.selectable_label(next_takeover == choice, choice.label()).clicked() {
                                        next_takeover = choice;
                                    }
                                }
                            });
                        if next_takeover != *takeover {
                            edit_takeover = Some((*index, next_takeover));
                        }
                        if let Some(target) = param {
                            ui.monospace(target.label());
                            for choice in [AutomationTarget::Volume, AutomationTarget::Pan] {
                                if target != &choice
                                    && ui.small_button(choice.label()).help("RETARGET", "point this mapping at another mixer parameter.").clicked()
                                {
                                    retarget = Some((*index, choice));
                                }
                            }
                        }
                        if ui.small_button("delete").help("DELETE", "remove this mapping.").clicked() {
                            remove_row = Some(*index);
                        }
                    });
                    ui.separator();
                }
                eg_group_row(ui, "global transport mappings", None);
                ui.small("saved in the app so transport pads work with every project.");
                for (index, describe) in &global_rows {
                    ui.horizontal(|ui| {
                        ui.monospace(describe);
                        if ui.small_button("delete").help("DELETE", "remove this app-level mapping.").clicked() {
                            remove_global = Some(*index);
                        }
                    });
                }
                if ui.button("arm global transport pad").help("LEARN", "map the next control to play in every project.").clicked() {
                    arm_global = true;
                }
                ui.separator();
                if let Some(label) = &armed_label {
                    ui.colored_label(EG_EMBER, format!("waiting for control · {label} · move it on a remote port"));
                }
                if let Some(arm) = self.midi_learn.clone()
                    && let MidiTarget::Param(_) = arm.target
                {
                    ui.horizontal_wrapped(|ui| {
                        ui.small("target:");
                        for target in [
                            AutomationTarget::Volume,
                            AutomationTarget::Pan,
                            AutomationTarget::MasterVolume,
                        ] {
                            if ui.small_button(target.label()).clicked() {
                                self.midi_learn = Some(MidiLearnArm {
                                    target: MidiTarget::Param(target),
                                    edit: arm.edit,
                                    global: arm.global,
                                });
                            }
                        }
                        if let Some(target) = selected.and_then(|id| self.midi_first_device_target(id))
                            && ui.small_button(target.label()).help("DEVICE", "first device parameter of the selected track.").clicked()
                        {
                            self.midi_learn = Some(MidiLearnArm {
                                target: MidiTarget::Param(target),
                                edit: arm.edit,
                                global: arm.global,
                            });
                        }
                    });
                }
            });
        self.midi_mappings_panel = open;
        if arm_mixer {
            self.midi_learn = Some(MidiLearnArm {
                target: MidiTarget::Param(AutomationTarget::Volume),
                edit: None,
                global: false,
            });
            self.status = "move a control on a remote port to map the selected track's volume".into();
        }
        if arm_device {
            if let Some(target) = selected.and_then(|id| self.midi_first_device_target(id)) {
                self.midi_learn = Some(MidiLearnArm {
                    target: MidiTarget::Param(target),
                    edit: None,
                    global: false,
                });
                self.status = "move a control on a remote port to map the device parameter".into();
            } else {
                self.error = Some("the selected track has no mappable device".into());
            }
        }
        if let Some(action) = arm_transport {
            self.midi_learn = Some(MidiLearnArm {
                target: MidiTarget::Transport(action),
                edit: None,
                global: false,
            });
            self.status = format!("move a control to map {}", action.label());
        }
        if arm_global {
            self.midi_learn = Some(MidiLearnArm {
                target: MidiTarget::Transport(TransportAction::Play),
                edit: None,
                global: true,
            });
            self.status = "move a control to map global play".into();
        }
        if apply_template {
            self.apply_generic_midi_template();
        }
        if let Some(index) = learn_row
            && let Some(mapping) = self.project.midi_mappings.get(index)
        {
            self.midi_learn = Some(MidiLearnArm {
                target: mapping.target,
                edit: Some(index),
                global: false,
            });
            self.status = "move a control on a remote port to replace the learned source".into();
        }
        if let Some((index, mode)) = edit_mode
            && let Some(mapping) = self.project.midi_mappings.get_mut(index)
        {
            mapping.mode = mode;
            self.dirty = true;
            self.midi_mapping_states.clear();
        }
        if let Some((index, takeover)) = edit_takeover
            && let Some(mapping) = self.project.midi_mappings.get_mut(index)
        {
            mapping.takeover = takeover;
            self.dirty = true;
        }
        if let Some((index, target)) = retarget
            && let Some(mapping) = self.project.midi_mappings.get_mut(index)
        {
            mapping.target = MidiTarget::Param(target);
            self.dirty = true;
        }
        if let Some(index) = remove_row {
            self.project.midi_mappings.remove(index);
            self.dirty = true;
            self.midi_mapping_states.clear();
        }
        if let Some(index) = remove_global {
            self.midi_global_mappings.remove(index);
            self.save_global_midi_mappings();
            self.midi_mapping_states.clear();
        }
    }

    /// First exposed parameter of the selected track's first device.
    fn midi_first_device_target(&self, track_id: u64) -> Option<AutomationTarget> {
        let track = self.project.tracks.iter().find(|track| track.id == track_id)?;
        if let Some(effect) = track.effects.iter().find(|effect| effect.enabled)
            && let Some(info) = daw_core::params::effect_param_infos(effect.kind).next()
        {
            return Some(AutomationTarget::DeviceParam {
                device_uid: effect.uid,
                param: info.index,
            });
        }
        let instrument = track
            .instrument
            .as_ref()
            .filter(|instrument| instrument.native_device().is_some())?;
        let info = daw_core::params::instrument_param_info(instrument, 0)?;
        Some(AutomationTarget::DeviceParam {
            device_uid: instrument.uid,
            param: info.index,
        })
    }

    fn apply_generic_midi_template(&mut self) {
        let Some(track_id) = self.selected_track else {
            self.error = Some("select a midi track before applying the controller template".into());
            return;
        };
        let port = self
            .midi_ports
            .iter()
            .find(|(_, setting)| setting.remote)
            .map(|(port, _)| port.clone())
            .unwrap_or_default();
        let track = self.project.tracks.iter().find(|track| track.id == track_id);
        let mut device_params = Vec::new();
        if let Some(track) = track {
            if let Some(effect) = track.effects.iter().find(|effect| effect.enabled) {
                device_params.extend(
                    daw_core::params::effect_param_infos(effect.kind)
                        .take(8)
                        .map(|info| (effect.uid, info.index)),
                );
            } else if let Some(instrument) = track.instrument.as_ref()
                && instrument.native_params.is_some()
            {
                for param in 0..8u16 {
                    if let Some(info) = daw_core::params::instrument_param_info(instrument, param) {
                        device_params.push((instrument.uid, info.index));
                    }
                }
            }
        }
        let mut mixer = vec![AutomationTarget::Volume, AutomationTarget::Pan];
        for return_id in self.project.returns().map(|track| track.id).take(6) {
            mixer.push(AutomationTarget::Send { return_id });
        }
        let template =
            daw_core::midi_map::generic_controller_template(&port, &device_params, &mixer);
        self.project.midi_mappings.extend(template);
        self.dirty = true;
        self.midi_mapping_states.clear();
        self.status = if port.is_empty() {
            "generic controller mapped to any port; enable a remote input for live use".into()
        } else {
            format!("generic controller mapped on {port}")
        };
    }

    fn midi_learn_shortcut(&mut self, ctx: &egui::Context) {
        let toggle = ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::COMMAND, egui::Key::M)
        });
        if toggle {
            self.midi_mappings_panel = !self.midi_mappings_panel;
        }
    }
}

#[cfg(test)]
mod midi_map_ui_tests {
    use super::*;

    fn studio() -> Studio {
        Studio::with_sample_rate(48_000)
    }

    fn selected_midi_track(studio: &Studio) -> u64 {
        studio.project.tracks.iter()
            .find(|track| track.kind == TrackKind::Midi)
            .expect("demo has a MIDI track")
            .id
    }

    fn volume_mapping(port: &str, channel: Option<u8>) -> MidiMapping {
        MidiMapping {
            port: port.into(),
            channel,
            control: MidiControl::Cc(7),
            mode: MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Jump,
            target: MidiTarget::Param(AutomationTarget::Volume),
        }
    }

    fn cc(channel: u8, value: u8) -> MidiInputEvent {
        MidiInputEvent::ControlChange { channel, controller: 7, value }
    }

    #[test]
    fn a_remote_cc_tracks_the_selected_track_volume() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert("Keys".into(), MidiPortSetting { remote: true, ..Default::default() });
        studio.project.midi_mappings.push(volume_mapping("Keys", None));
        studio.midi_remote_event("Keys", cc(3, 127));
        let track = studio.project.tracks.iter().find(|track| track.id == id).unwrap();
        assert_eq!(track.volume, 2.0);
        studio.midi_remote_event("Keys", cc(3, 0));
        let track = studio.project.tracks.iter().find(|track| track.id == id).unwrap();
        assert_eq!(track.volume, 0.0);
    }

    #[test]
    fn mappings_ignore_other_ports_and_channels() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert("Keys".into(), MidiPortSetting { remote: true, ..Default::default() });
        studio.project.midi_mappings.push(volume_mapping("Keys", Some(2)));
        studio.midi_remote_event("Keys", cc(3, 127));
        assert_eq!(studio.project.tracks.iter().find(|track| track.id == id).unwrap().volume, 1.0);
        studio.midi_remote_event("Other", cc(2, 127));
        assert_eq!(studio.project.tracks.iter().find(|track| track.id == id).unwrap().volume, 1.0);
        studio.midi_remote_event("Keys", cc(2, 127));
        assert_eq!(studio.project.tracks.iter().find(|track| track.id == id).unwrap().volume, 2.0);
        // A port without REMOTE is ignored even with a matching mapping.
        studio.midi_ports.insert("Keys".into(), MidiPortSetting { track: true, ..Default::default() });
        studio.midi_remote_event("Keys", cc(2, 0));
        assert_eq!(studio.project.tracks.iter().find(|track| track.id == id).unwrap().volume, 2.0);
    }

    #[test]
    fn learning_captures_the_next_remote_control_on_its_port_and_channel() {
        let mut studio = studio();
        studio.midi_ports.insert("Keys".into(), MidiPortSetting { remote: true, ..Default::default() });
        studio.midi_learn = Some(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Pan),
            edit: None,
            global: false,
        });
        studio.midi_remote_event("Keys", cc(5, 64));
        assert_eq!(studio.project.midi_mappings.len(), 1);
        let mapping = &studio.project.midi_mappings[0];
        assert_eq!(mapping.port, "Keys");
        assert_eq!(mapping.channel, Some(5));
        assert_eq!(mapping.control, MidiControl::Cc(7));
        assert_eq!(mapping.target, MidiTarget::Param(AutomationTarget::Pan));
        assert!(studio.midi_learn.is_none());
        // The learned control does not also write its target on the same message.
        assert_eq!(studio.project.tracks.iter()
            .find(|track| track.kind == TrackKind::Midi).unwrap().pan, 0.0);
    }

    #[test]
    fn a_transport_mapping_presses_once_per_button_edge() {
        let mut studio = studio();
        studio.midi_ports.insert("Pads".into(), MidiPortSetting { remote: true, ..Default::default() });
        studio.midi_global_mappings.push(MidiMapping {
            port: "Pads".into(),
            channel: None,
            control: MidiControl::Note(36),
            mode: MidiLearnMode::Toggle,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Jump,
            target: MidiTarget::Transport(TransportAction::Metronome),
        });
        let enabled = studio.project.metronome_enabled;
        let on = MidiInputEvent::NoteOn { channel: 0, note: 36, velocity: 100 };
        let off = MidiInputEvent::NoteOff { channel: 0, note: 36 };
        studio.midi_remote_event("Pads", on);
        assert_ne!(studio.project.metronome_enabled, enabled);
        studio.midi_remote_event("Pads", on);
        assert_ne!(studio.project.metronome_enabled, enabled, "held pad does not repeat");
        studio.midi_remote_event("Pads", off);
        studio.midi_remote_event("Pads", on);
        assert_eq!(studio.project.metronome_enabled, enabled);
    }

    /// Latency of the graph a rebuild would publish and of the export graph.
    fn compiled_latency(studio: &mut Studio) -> (Option<u64>, u64) {
        let live = studio.compiled_graph_with_live(true).unwrap().node_output_latency(MASTER_ID);
        let export = studio.compiled_plugin_export_graph().unwrap().latency_frames;
        (live, export)
    }

    fn gate_mapping(device_uid: u64, master: bool, param: u16, cc: u8) -> MidiMapping {
        let target = if master {
            AutomationTarget::MasterDevice { device_uid, param }
        } else {
            AutomationTarget::DeviceParam { device_uid, param }
        };
        MidiMapping {
            port: "Keys".into(),
            channel: None,
            control: MidiControl::Cc(cc),
            mode: MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Jump,
            target: MidiTarget::Param(target),
        }
    }

    fn mapped(cc: u8, value: u8) -> MidiInputEvent {
        MidiInputEvent::ControlChange { channel: 0, controller: cc, value }
    }

    /// A MIDI-mapped GATE lookahead is structural: it must reach the live
    /// graph through the existing off-callback rebuild, on a track and on
    /// the master, while ordinary mapped knobs stay on the live banks.
    #[test]
    fn mapped_gate_lookahead_rebuilds_live_delay_on_track_and_master() {
        let lookahead = daw_core::EffectParam::GateLookahead as u16;
        let threshold = daw_core::EffectParam::Threshold as u16;
        for master in [false, true] {
            for (enabled, wet) in [(true, 1.0), (true, 0.0), (false, 1.0)] {
                let case = format!("master {master} enabled {enabled} wet {wet}");
                let mut studio = studio();
                let id = selected_midi_track(&studio);
                studio.selected_track = Some(id);
                studio.project.metronome_enabled = false;
                let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
                gate.enabled = enabled;
                gate.wet = wet;
                let uid = gate.uid;
                if master {
                    studio.project.master.effects.push(gate);
                } else {
                    studio.project.track_mut(id).unwrap().effects.push(gate);
                }
                studio.midi_ports.insert(
                    "Keys".into(),
                    MidiPortSetting { remote: true, ..Default::default() },
                );
                studio.project.midi_mappings.push(gate_mapping(uid, master, lookahead, 20));
                studio.project.midi_mappings.push(gate_mapping(uid, master, threshold, 21));
                studio.compiled_graph().unwrap();
                studio.fx_rebuild_pending = false;
                let gate = |studio: &Studio| {
                    let effects = if master {
                        &studio.project.master.effects
                    } else {
                        &studio.project.tracks.iter().find(|t| t.id == id).unwrap().effects
                    };
                    effects.iter().find(|effect| effect.uid == uid).unwrap().clone()
                };
                let expected = |ms: f32| if enabled { (48_000.0 * ms / 1000.0) as u64 } else { 0 };
                assert_eq!(compiled_latency(&mut studio), (Some(0), 0), "{case}");
                // 0 -> 5 -> 5 (repeated) -> 0 ms; 5 ms is 240 frames at 48 kHz.
                for (value, ms, rebuild) in [(127, 5.0, true), (127, 5.0, false), (0, 0.0, true)] {
                    studio.midi_remote_event("Keys", mapped(20, value));
                    assert_eq!(gate(&studio).dynamics.gate_lookahead, ms, "{case}: stored");
                    assert_eq!(
                        studio.fx_rebuild_pending, rebuild,
                        "{case}: {ms} ms must {}request the rebuild",
                        if rebuild { "" } else { "not " }
                    );
                    studio.fx_rebuild_pending = false;
                    let latency = expected(ms);
                    assert_eq!(compiled_latency(&mut studio), (Some(latency), latency), "{case}");
                }
                // An ordinary mapped knob stays live: bank updated, no rebuild.
                studio.midi_remote_event("Keys", mapped(21, 64));
                assert!(!studio.fx_rebuild_pending, "{case}: threshold is live");
                if enabled {
                    let key = (if master { MASTER_CHANNEL_KEY } else { id }, uid);
                    assert_eq!(
                        studio.effect_params[&key].get(usize::from(threshold)),
                        gate(&studio).param_values()[usize::from(threshold)],
                        "{case}: threshold reached the live bank"
                    );
                }
                assert_eq!(studio.project.midi_mappings.len(), 2, "{case}: mappings kept");
            }
        }
    }

    #[test]
    fn port_flags_round_trip_through_the_config_file() {
        let dir = std::env::temp_dir().join(format!("rusty-midi-ports-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut ports = BTreeMap::new();
        ports.insert("Keys with spaces".to_owned(), MidiPortSetting { track: true, remote: true, sync: false });
        ports.insert("Pads".to_owned(), MidiPortSetting { track: false, remote: true, sync: true });
        let mut text = String::new();
        for (port, setting) in &ports {
            text.push_str(&setting.line(port));
        }
        write_pref(Some(&dir), MIDI_PORTS_FILE, &text).unwrap();
        assert_eq!(load_midi_ports(Some(&dir)), ports);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnect_detaches_without_leaving_held_notes() {
        let mut studio = studio();
        studio.midi_ports.insert("Keys".into(), MidiPortSetting { track: true, ..Default::default() });
        studio.midi_port_targets.insert("Keys".into(), Arc::new(Mutex::new([(88, 8); 16])));
        studio.midi_held.insert((0, 60), 88);
        studio.midi_disconnect_port("Keys", true);
        assert!(studio.midi_held.is_empty());
        assert!(!studio.midi_port_targets.contains_key("Keys"));
        assert!(!studio.midi_connections.contains_key("Keys"));
    }

    #[test]
    fn closing_outputs_clears_external_note_ownership() {
        let mut studio = studio();
        studio.midi_external_held.insert(
            (Arc::from("Keys"), 0, 60),
            ("Synth".into(), 2),
        );
        studio.midi_close_outputs();
        assert!(studio.midi_external_held.is_empty());
    }

    #[test]
    fn project_mappings_survive_save_and_reload() {
        let mut project = Project::new("Mapped", Tempo::default());
        project.midi_mappings.push(volume_mapping("Keys", Some(1)));
        let json = serde_json::to_string(&project).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back.midi_mappings, project.midi_mappings);
        // A project written before mappings existed loads with an empty list.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("midi_mappings");
        let old: Project = serde_json::from_value(value).unwrap();
        assert!(old.midi_mappings.is_empty());
    }
}
