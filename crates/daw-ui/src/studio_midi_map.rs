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

/// A unique mapping can move while learn is armed. For identical copies,
/// keep the selected slot only while the project mapping list is unchanged.
#[derive(Clone)]
enum MidiEditRow {
    Unique(MidiMapping),
    Duplicate {
        index: usize,
        snapshot: std::sync::Arc<[MidiMapping]>,
    },
}

impl MidiEditRow {
    fn capture(rows: &[MidiMapping], index: usize) -> Self {
        let original = &rows[index];
        if rows
            .iter()
            .enumerate()
            .any(|(i, m)| i != index && m == original)
        {
            Self::Duplicate {
                index,
                snapshot: rows.into(),
            }
        } else {
            Self::Unique(original.clone())
        }
    }
}

/// One pending MIDI-learn capture. None creates a new mapping.
#[derive(Clone)]
struct MidiLearnArm {
    target: MidiTarget,
    edit: Option<MidiEditRow>,
    global: bool,
}

/// A learned control that already drives an existing mapping. Nothing is
/// remapped until the user replaces, adds alongside, or cancels.
#[derive(Clone)]
struct MidiLearnConflict {
    arm: MidiLearnArm,
    port: String,
    channel: u8,
    control: MidiControl,
    /// Each mapping the captured control drove when captured, with its scope.
    existing: Vec<(bool, MidiMapping)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MidiConflictChoice {
    Replace,
    AddAlongside,
    Cancel,
}

const MIDI_PORTS_FILE: &str = "midi-ports";
const MIDI_GLOBAL_MAPPINGS_FILE: &str = "midi-global-mappings.json";

/// Split a stored port line into its stable name and flags. A name may
/// contain spaces; tabs are the separator. Older files were saved with the
/// transient ALSA `client:port` suffix, so it is removed here and duplicate
/// lines for one saved identity are merged conservatively in `load_midi_ports`.
fn parse_midi_port_line(line: &str) -> Option<(String, MidiPortSetting)> {
    let mut fields = line.split('\t');
    let raw_port = fields.next()?.trim_end();
    let port = daw_core::midi_map::stable_midi_port_name(raw_port);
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

/// Load saved Track/Remote/Sync flags by stable port identity. When legacy
/// files contain several lines for one identity (each old reconnect added a
/// new `client:port`), keep only flags every line enabled: a stale line can
/// never re-enable a flag the user later turned off.
fn load_midi_ports(dir: Option<&Path>) -> BTreeMap<String, MidiPortSetting> {
    let mut merged: BTreeMap<String, MidiPortSetting> = BTreeMap::new();
    let Some(text) = read_pref(dir, MIDI_PORTS_FILE) else {
        return merged;
    };
    for (port, setting) in text.lines().filter_map(parse_midi_port_line) {
        merged
            .entry(port)
            .and_modify(|current| {
                current.track &= setting.track;
                current.remote &= setting.remote;
                current.sync &= setting.sync;
            })
            .or_insert(setting);
    }
    merged
}

fn load_global_midi_mappings(dir: Option<&Path>) -> Vec<MidiMapping> {
    read_pref(dir, MIDI_GLOBAL_MAPPINGS_FILE)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Copy only the field written by a mapping. A different value on entry
/// means the active gesture owns that parameter. Never copy a whole channel
/// or effect, which could include changes from a concurrent gesture.
fn project_mapped_control(
    start: &mut ProjectSnapshot,
    previous: &ProjectSnapshot,
    live: &Project,
    owner: u64,
    target: AutomationTarget,
) {
    fn effect_param(
        start: &mut [BuiltinEffect],
        previous: &[BuiltinEffect],
        live: &[BuiltinEffect],
        uid: u64,
        param: u16,
    ) {
        let Some(base) = start.iter_mut().find(|e| e.uid == uid) else {
            return;
        };
        let matching = |e: &&BuiltinEffect| e.uid == uid && e.kind == base.kind;
        let Some(old) = previous.iter().find(matching) else {
            return;
        };
        let Some(new) = live.iter().find(matching) else {
            return;
        };
        let index = usize::from(param);
        if daw_core::params::effect_param_info(base.kind, param).is_some()
            && base.param_values()[index] == old.param_values()[index]
            && old.param_values()[index] != new.param_values()[index]
        {
            base.set_param_value(param, new.param_values()[index]);
        }
    }

    match target {
        AutomationTarget::MasterVolume => {
            if start.master().volume == previous.master().volume {
                start.master_mut().volume = live.master.volume;
            }
            return;
        }
        AutomationTarget::MasterDevice { device_uid, param } => {
            effect_param(
                &mut start.master_mut().effects,
                &previous.master().effects,
                &live.master.effects,
                device_uid,
                param,
            );
            return;
        }
        _ => {}
    }
    let Some(old) = previous.tracks().find(|t| t.id == owner) else {
        return;
    };
    let Some(new) = live.tracks.iter().find(|t| t.id == owner) else {
        return;
    };
    let Some(base) = start.track_mut(owner) else {
        return;
    };
    match target {
        AutomationTarget::Volume if base.volume == old.volume => base.volume = new.volume,
        AutomationTarget::Pan if base.pan == old.pan => base.pan = new.pan,
        AutomationTarget::Send { return_id } => {
            let level = |t: &Track| {
                t.sends
                    .iter()
                    .find(|s| s.return_id == return_id)
                    .map(|s| s.level)
            };
            if level(base) == level(old)
                && let Some(value) = level(new)
            {
                if let Some(send) = base.sends.iter_mut().find(|s| s.return_id == return_id) {
                    send.level = value;
                } else {
                    base.sends
                        .push(daw_core::TrackSend::post_fader(return_id, value));
                }
            }
        }
        AutomationTarget::DeviceParam { device_uid, param } => {
            if let Some(rack) = base.racks.iter_mut().find_map(|r| r.rack_mut(device_uid)) {
                if rack.control_value(param) == Studio::rack_control_value(old, device_uid, param)
                    && let Some(value) = Studio::rack_control_value(new, device_uid, param)
                {
                    rack.set_control_value(param, value);
                }
            } else if let Some(instrument) =
                base.instrument.as_mut().filter(|i| i.uid == device_uid)
            {
                let Some(old) = old
                    .instrument
                    .as_ref()
                    .filter(|i| i.uid == device_uid && i.bank == instrument.bank)
                else {
                    return;
                };
                let Some(new) = new
                    .instrument
                    .as_ref()
                    .filter(|i| i.uid == device_uid && i.bank == instrument.bank)
                else {
                    return;
                };
                let n = usize::from(param);
                let Some(values) = new.native_params.as_ref().filter(|v| v.len() > n) else {
                    return;
                };
                if instrument.native_params == old.native_params {
                    instrument.native_params = Some(values.clone());
                } else if let Some(dst) =
                    instrument.native_params.as_mut().and_then(|v| v.get_mut(n))
                    && Some(&*dst) == old.native_params.as_ref().and_then(|v| v.get(n))
                {
                    *dst = values[n];
                }
            } else {
                effect_param(
                    &mut base.effects,
                    &old.effects,
                    &new.effects,
                    device_uid,
                    param,
                );
            }
        }
        _ => {}
    }
}

enum MidiMappingAction {
    Param(AutomationTarget, f32),
    Transport(TransportAction),
}

#[cfg(test)]
thread_local! {
    static TEST_HARDWARE_SINK: std::cell::RefCell<
        Option<Vec<(String, u8, MidiInputEvent)>>,
    > = const { std::cell::RefCell::new(None) };
    /// Test-only send failures keyed by stable port name.
    static TEST_HARDWARE_FAIL: std::cell::RefCell<std::collections::BTreeSet<String>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
}

#[cfg(test)]
fn test_hardware_begin() {
    TEST_HARDWARE_SINK.with(|sink| {
        *sink.borrow_mut() = Some(Vec::new());
    });
    TEST_HARDWARE_FAIL.with(|fails| fails.borrow_mut().clear());
}

#[cfg(test)]
fn test_hardware_take() -> Vec<(String, u8, MidiInputEvent)> {
    TEST_HARDWARE_SINK.with(|sink| sink.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
fn test_hardware_fail_port(port: &str, fail: bool) {
    TEST_HARDWARE_FAIL.with(|fails| {
        let mut fails = fails.borrow_mut();
        if fail {
            fails.insert(port.to_owned());
        } else {
            fails.remove(port);
        }
    });
}

impl Studio {
    fn save_midi_ports(&mut self) {
        let mut text = String::new();
        for (port, setting) in &self.midi_ports {
            text.push_str(&setting.line(port));
        }
        if let Err(error) = write_pref(self.settings.config_dir.as_deref(), MIDI_PORTS_FILE, &text)
        {
            self.error = Some(format!("save midi port settings: {error}"));
        }
    }

    fn save_global_midi_mappings(&mut self) {
        let Ok(text) = serde_json::to_string_pretty(&self.midi_global_mappings) else {
            return;
        };
        if let Err(error) = write_pref(
            self.settings.config_dir.as_deref(),
            MIDI_GLOBAL_MAPPINGS_FILE,
            &text,
        ) {
            self.error = Some(format!("save global midi mappings: {error}"));
        }
    }

    fn midi_port_setting(&self, port: &str) -> MidiPortSetting {
        let stable = daw_core::midi_map::stable_midi_port_name(port);
        self.midi_ports.get(stable).copied().unwrap_or_default()
    }

    fn midi_set_port_flag(&mut self, port: &str, track: bool, remote: bool, sync: bool) {
        let port = daw_core::midi_map::stable_midi_port_name(port).to_owned();
        let source_changed = self.midi_port_setting(&port).sync != sync;
        if source_changed {
            if sync {
                for setting in self.midi_ports.values_mut() {
                    setting.sync = false;
                }
            }
            self.reset_incoming_clock();
            for (live, flag) in &self.clock_flags {
                flag.store(
                    sync && daw_core::midi_map::stable_midi_port_name(live) == port,
                    Ordering::Release,
                );
            }
            for receiver in self.clock_receivers.values() {
                for _ in receiver.try_iter().take(256) {}
            }
            self.midi_last_scan = None;
        }
        self.midi_ports.insert(
            port.clone(),
            MidiPortSetting {
                track,
                remote,
                sync,
            },
        );
        self.save_midi_ports();
        // Live connections carry the transient address; update and close the
        // ones whose stable identity is this port.
        for (live, flag) in &self.midi_port_track_flags {
            if daw_core::midi_map::stable_midi_port_name(live) == port {
                flag.store(track, Ordering::Release);
            }
        }
        if !track && !remote && !sync {
            let matching: Vec<String> = self
                .midi_connections
                .keys()
                .filter(|live| daw_core::midi_map::stable_midi_port_name(live) == port)
                .cloned()
                .collect();
            for live in matching {
                self.midi_disconnect_port(&live, false);
            }
        }
        // An explicit toggle applies now, not after the periodic hotplug wait.
        self.midi_last_scan = None;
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

    fn midi_output_recovery_pending(&self, port: &str) -> bool {
        let stable = daw_core::midi_map::stable_midi_port_name(port);
        self.midi_pending_output_panics.contains(stable)
    }

    fn midi_schedule_output_panic_retry(&mut self) {
        let now = std::time::Instant::now();
        let deadline = now + std::time::Duration::from_millis(50);
        self.midi_output_panic_retry_at = Some(match self.midi_output_panic_retry_at {
            Some(existing) => existing.min(deadline),
            None => deadline,
        });
    }

    fn midi_send_to(&mut self, port: &str, channel: u8, event: MidiInputEvent) -> bool {
        let stable = daw_core::midi_map::stable_midi_port_name(port);
        if stable.is_empty() {
            return false;
        }
        #[cfg(test)]
        if TEST_HARDWARE_SINK.with(|sink| sink.borrow().is_some()) {
            if TEST_HARDWARE_FAIL.with(|fails| fails.borrow().contains(stable)) {
                return false;
            }
            TEST_HARDWARE_SINK.with(|sink| {
                if let Some(events) = sink.borrow_mut().as_mut() {
                    events.push((port.to_owned(), channel, event));
                }
            });
            return true;
        }
        let key = stable.to_owned();
        if !self.midi_outputs.contains_key(&key) {
            let opened = (|| -> Result<MidiOutputConnection, String> {
                let output = midir::MidiOutput::new("Rusty MIDI output")
                    .map_err(|error| error.to_string())?;
                // The saved route names the stable identity; ALSA renumbers the
                // output's `client:port` address across reconnects. Refuse an
                // ambiguous name rather than send notes to another instrument.
                let matches: Vec<_> = output
                    .ports()
                    .into_iter()
                    .filter(|candidate| {
                        output.port_name(candidate).ok().is_some_and(|name| {
                            daw_core::midi_map::stable_midi_port_name(&name) == stable
                        })
                    })
                    .collect();
                let port = match matches.as_slice() {
                    [only] => only,
                    [] => return Err(format!("midi output port not found: {stable}")),
                    _ => {
                        return Err(format!(
                            "several midi output ports are named {stable}; cannot choose safely"
                        ));
                    }
                };
                output
                    .connect(port, "Rusty external instrument")
                    .map_err(|error| error.to_string())
            })();
            match opened {
                Ok(connection) => {
                    self.midi_outputs.insert(key.clone(), connection);
                }
                Err(error) => {
                    self.error = Some(format!("midi output: {error}"));
                    return false;
                }
            }
        }
        let Some(output) = self.midi_outputs.get_mut(&key) else {
            return false;
        };
        let channel = channel.min(15);
        let bytes: Vec<u8> = match event {
            MidiInputEvent::NoteOn { note, velocity, .. } => {
                vec![0x90 | channel, note & 127, velocity & 127]
            }
            MidiInputEvent::NoteOff { note, .. } => vec![0x80 | channel, note & 127, 0],
            MidiInputEvent::ControlChange {
                controller, value, ..
            } => {
                vec![0xb0 | channel, controller & 127, value & 127]
            }
            MidiInputEvent::PitchBend { value, .. } => {
                vec![
                    0xe0 | channel,
                    (value & 127) as u8,
                    ((value >> 7) & 127) as u8,
                ]
            }
            MidiInputEvent::PolyPressure { note, value, .. } => vec![0xa0 | channel, note, value],
            MidiInputEvent::ChannelPressure { value, .. } => vec![0xd0 | channel, value & 127],
            MidiInputEvent::Sustain { value, .. } => vec![0xb0 | channel, 64, value & 127],
            MidiInputEvent::AllNotesOff { .. } => vec![0xb0 | channel, 123, 0],
            MidiInputEvent::ProgramChange { program, .. } => vec![0xc0 | channel, program & 127],
        };
        if output.send(&bytes).is_err() {
            self.midi_outputs.remove(&key);
            return false;
        }
        true
    }

    /// Panic every channel of one external instrument (channel 0 notes used by
    /// live throw; a route owns the whole port for safety). Pedal-up precedes
    /// All Notes Off / All Sound Off so a pedal-held voice cannot survive on an
    /// instrument that honours sustain during channel-mode messages. Failed
    /// release obligations stay retained for retry rather than being forgotten.
    fn midi_panic_output(&mut self, port: &str) {
        let stable = daw_core::midi_map::stable_midi_port_name(port).to_owned();
        if stable.is_empty() {
            return;
        }
        let held_notes: Vec<(u8, u8)> = self
            .midi_external_held
            .iter()
            .filter_map(|((_, _, note), (output, channel))| {
                (daw_core::midi_map::stable_midi_port_name(output) == stable
                    && *note != EXTERNAL_SUSTAIN_KEY)
                    .then_some((*channel, *note))
            })
            .collect();
        let has_obligation = self.midi_outputs.contains_key(&stable)
            || !held_notes.is_empty()
            || self
                .midi_external_held
                .values()
                .any(|(output, _)| daw_core::midi_map::stable_midi_port_name(output) == stable)
            || self.midi_pending_output_panics.contains(&stable);
        if !has_obligation {
            return;
        }
        let mut delivered = true;
        'channels: for channel in 0..16u8 {
            let mut events = vec![MidiInputEvent::Sustain { channel, value: 0 }];
            for &(out_channel, note) in &held_notes {
                if out_channel == channel {
                    events.push(MidiInputEvent::NoteOff { channel, note });
                }
            }
            events.push(MidiInputEvent::AllNotesOff { channel });
            events.push(MidiInputEvent::ControlChange {
                channel,
                controller: 120,
                value: 0,
            });
            for event in events {
                if !self.midi_send_to(&stable, channel, event) {
                    delivered = false;
                    break 'channels;
                }
            }
        }
        if delivered {
            self.midi_outputs.remove(&stable);
            self.midi_external_held.retain(|_, (output, _)| {
                daw_core::midi_map::stable_midi_port_name(output) != stable
            });
            self.midi_pending_output_panics.remove(&stable);
            if self.midi_pending_output_panics.is_empty() {
                self.midi_output_panic_retry_at = None;
            }
        } else {
            self.midi_pending_output_panics.insert(stable);
            self.midi_schedule_output_panic_retry();
        }
    }

    /// Register an ordinary hardware release/pedal/CC121 send failure for
    /// emergency retry on the original output.
    fn midi_schedule_output_panic(&mut self, port: &str) {
        let stable = daw_core::midi_map::stable_midi_port_name(port);
        if stable.is_empty() {
            return;
        }
        self.midi_pending_output_panics.insert(stable.to_owned());
        self.midi_schedule_output_panic_retry();
    }

    fn midi_retry_output_panics(&mut self) {
        if self.midi_pending_output_panics.is_empty() {
            self.midi_output_panic_retry_at = None;
            return;
        }
        if self
            .midi_output_panic_retry_at
            .is_some_and(|at| std::time::Instant::now() < at)
        {
            return;
        }
        self.midi_output_panic_retry_at = None;
        let ports: Vec<String> = self.midi_pending_output_panics.iter().cloned().collect();
        for port in ports {
            self.midi_panic_output(&port);
        }
    }

    /// Stop every note on every external instrument, on project close.
    fn midi_close_outputs(&mut self) {
        let mut ports: std::collections::BTreeSet<String> =
            self.midi_outputs.keys().cloned().collect();
        for (output, _) in self.midi_external_held.values() {
            ports.insert(daw_core::midi_map::stable_midi_port_name(output).to_owned());
        }
        ports.extend(self.midi_pending_output_panics.iter().cloned());
        ports.retain(|port| !port.is_empty());
        for port in ports {
            self.midi_panic_output(&port);
        }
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
            AutomationTarget::PluginParam {
                insert_uid,
                param_id,
            } => {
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
                let Some(id) = self.selected_track else {
                    return;
                };
                let Some(track) = self.project.track_mut(id) else {
                    return;
                };
                track.volume = value * 2.0;
                self.dirty = true;
                self.volume_changed(id);
            }
            AutomationTarget::Pan => {
                let Some(id) = self.selected_track else {
                    return;
                };
                let Some(track) = self.project.track_mut(id) else {
                    return;
                };
                track.pan = value * 2.0 - 1.0;
                self.dirty = true;
                self.volume_changed(id);
            }
            AutomationTarget::Send { return_id } => {
                let Some(id) = self.selected_track else {
                    return;
                };
                let Some(track) = self.project.track_mut(id) else {
                    return;
                };
                if let Some(send) = track
                    .sends
                    .iter_mut()
                    .find(|send| send.return_id == return_id)
                {
                    send.level = value;
                } else {
                    track
                        .sends
                        .push(daw_core::TrackSend::post_fader(return_id, value));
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
                let Some(id) = self.selected_track else {
                    return;
                };
                let mut native_update: Option<(u64, u16, f32)> = None;
                let Some(track) = self.project.track_mut(id) else {
                    return;
                };
                // Before the edit, so a structural value (GATE lookahead)
                // takes the rebuild path instead of only the live banks.
                let before = effect_chain_structure(&track.effects);
                if let Some(effect) = track
                    .effects
                    .iter_mut()
                    .find(|effect| effect.uid == device_uid)
                {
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
                    let Some(instrument) = track.instrument.as_mut() else {
                        return;
                    };
                    if instrument.uid != device_uid {
                        return;
                    }
                    let info = daw_core::params::instrument_param_info(instrument, param);
                    let default = info.map_or(stored, |info| info.default);
                    let mut values = instrument.native_params.clone().unwrap_or_default();
                    if values.len() <= usize::from(param) {
                        values.resize(usize::from(param) + 1, default);
                    }
                    values[usize::from(param)] = stored;
                    self.set_native_values(id, &values, None);
                } else {
                    self.effect_chain_edited(id, &before);
                }
            }
            AutomationTarget::MasterDevice { device_uid, param } => {
                let before = effect_chain_structure(&self.project.master.effects);
                if let Some(effect) = self
                    .project
                    .master
                    .effects
                    .iter_mut()
                    .find(|effect| effect.uid == device_uid)
                {
                    let Some(info) = daw_core::params::effect_param_info(effect.kind, param) else {
                        return;
                    };
                    effect.set_param_value(param, info.denormalize(value));
                }
                self.effect_chain_edited(MASTER_CHANNEL_KEY, &before);
            }
            AutomationTarget::PluginParam {
                insert_uid,
                param_id,
            } => {
                let Some(id) = self.selected_track else {
                    return;
                };
                let Some(track) = self.project.tracks.iter().find(|track| track.id == id) else {
                    return;
                };
                let Some(index) = track
                    .live_inserts
                    .iter()
                    .position(|insert| insert.uid == insert_uid)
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
            MidiInputEvent::ControlChange {
                channel,
                controller,
                value,
            } => (MidiControl::Cc(controller), value, channel),
            // Sustain is decoded separately for the note router, and is still
            // CC64 for mappings: a pedal can be learned and drive a parameter.
            MidiInputEvent::Sustain { channel, value } => (MidiControl::Cc(64), value, channel),
            MidiInputEvent::NoteOn {
                channel,
                note,
                velocity,
            } => (MidiControl::Note(note), velocity, channel),
            MidiInputEvent::NoteOff { channel, note } => (MidiControl::Note(note), 0, channel),
            _ => return,
        };
        // A learn arm claims the next control before mappings run, so the
        // learned control cannot also trigger its old destination.
        if let Some(arm) = self.midi_learn.take() {
            self.midi_learn_capture(arm, port, control, channel);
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
                MidiMappingAction::Param(target, value) => {
                    let owner = match target {
                        AutomationTarget::MasterVolume | AutomationTarget::MasterDevice { .. } => {
                            Some(MASTER_CHANNEL_KEY)
                        }
                        AutomationTarget::DeviceParam { device_uid, .. } => self
                            .rack_control_owner(device_uid)
                            .map(|t| t.id)
                            .or(self.selected_track),
                        // A live plugin message doesn't write a project field here.
                        AutomationTarget::PluginParam { .. } => None,
                        _ => self.selected_track,
                    };
                    if let Some(owner) = owner {
                        self.history.mapped_controls.insert((owner, target));
                    }
                    self.midi_apply_param(target, value);
                }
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
        let mut state = self
            .midi_mapping_states
            .get(&key)
            .copied()
            .unwrap_or_default();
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
                let enabled = self.project.metronome_enabled;
                self.set_metronome_enabled(!enabled);
            }
            TransportAction::SceneLaunch(scene) => self.session_launch_scene(u64::from(scene)),
            TransportAction::ClipSlotLaunch(slot) => {
                let scene = u64::from(slot);
                if let Some(track_id) = self.selected_track
                    && let Some(clip) = self
                        .project
                        .tracks
                        .iter()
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
                    self.status =
                        "end arrangement recording before changing a routed drum mix".into();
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
                    self.status =
                        "end arrangement recording before changing a routed drum mix".into();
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

    /// Cancel rather than redirect a pending edit when its identity is ambiguous.
    fn midi_edit_row_index(&self, arm: &MidiLearnArm) -> Result<Option<usize>, ()> {
        let rows = &self.project.midi_mappings;
        match &arm.edit {
            None => Ok(None),
            Some(MidiEditRow::Duplicate { index, snapshot }) => (rows.as_slice()
                == snapshot.as_ref())
            .then_some(Some(*index))
            .ok_or(()),
            Some(MidiEditRow::Unique(original)) => {
                let mut matches = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, mapping)| *mapping == original);
                let (index, _) = matches.next().ok_or(())?;
                matches.next().is_none().then_some(Some(index)).ok_or(())
            }
        }
    }

    /// Mappings that currently listen to the captured source, in both scopes.
    fn midi_source_matches(
        &self,
        port: &str,
        channel: u8,
        control: MidiControl,
        edit_row: Option<usize>,
    ) -> Vec<(bool, MidiMapping)> {
        let mut existing = Vec::new();
        for (index, mapping) in self.project.midi_mappings.iter().enumerate() {
            if Some(index) == edit_row {
                continue;
            }
            if mapping.matches(port, channel, control) {
                existing.push((false, mapping.clone()));
            }
        }
        for mapping in &self.midi_global_mappings {
            if mapping.matches(port, channel, control) {
                existing.push((true, mapping.clone()));
            }
        }
        existing
    }

    fn midi_learn_capture(
        &mut self,
        arm: MidiLearnArm,
        port: &str,
        control: MidiControl,
        channel: u8,
    ) {
        // Learn binds the control to the port's stable identity: the live
        // ALSA address is transient and changes when the device reconnects.
        let port = daw_core::midi_map::stable_midi_port_name(port).to_owned();
        let edit_row = match self.midi_edit_row_index(&arm) {
            Ok(row) => row,
            Err(()) => {
                self.status =
                    "midi learn canceled: the mapping being changed is no longer there".into();
                return;
            }
        };
        // A captured control that already drives a mapping must not silently
        // remap or double-trigger the user's existing choice.
        let existing = self.midi_source_matches(&port, channel, control, edit_row);
        if !existing.is_empty() {
            let source = format!("{port} · CH {} · {}", channel + 1, control.label());
            self.midi_learn_conflict = Some(MidiLearnConflict {
                arm,
                port,
                channel,
                control,
                existing,
            });
            self.status =
                format!("midi learn conflict on {source}: replace, add alongside or cancel");
            return;
        }
        self.midi_apply_learn(arm, port, channel, control, false, edit_row);
    }

    /// Apply the row resolved before any conflict removals.
    fn midi_apply_learn(
        &mut self,
        arm: MidiLearnArm,
        port: String,
        channel: u8,
        control: MidiControl,
        keep_existing: bool,
        edit_row: Option<usize>,
    ) {
        if arm.global {
            self.midi_global_mappings.push(MidiMapping {
                port: port.clone(),
                channel: Some(channel),
                control,
                mode: MidiLearnMode::for_control(control),
                min: 0.0,
                max: 1.0,
                takeover: MidiTakeover::Jump,
                target: arm.target,
            });
            self.save_global_midi_mappings();
        } else {
            match edit_row {
                Some(index) => {
                    if let Some(mapping) = self.project.midi_mappings.get_mut(index) {
                        mapping.port = port.clone();
                        mapping.channel = Some(channel);
                        mapping.control = control;
                        mapping.mode = MidiLearnMode::for_control(control);
                        self.dirty = true;
                    }
                }
                None => {
                    self.project.midi_mappings.push(MidiMapping {
                        port: port.clone(),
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
        if !keep_existing {
            self.midi_mapping_states.clear();
        }
        let target = match arm.target {
            MidiTarget::Transport(action) => action.label(),
            MidiTarget::Param(param) => param.label().to_owned(),
        };
        self.midi_learn_confirmed = Some(format!(
            "{} · CH {} · {} → {}",
            port,
            channel + 1,
            control.label(),
            target
        ));
        self.status = format!("midi learned {} on {port} → {target}", control.label());
    }

    /// Resolve a pending learn conflict explicitly. Existing mappings never
    /// change until the replace choice is selected. Replace recomputes matches
    /// against the current mapping lists, so deleting, adding or reordering
    /// rows while the conflict is shown can never remove an unrelated row.
    fn midi_resolve_conflict(&mut self, choice: MidiConflictChoice) {
        let Some(conflict) = self.midi_learn_conflict.take() else {
            return;
        };
        if choice == MidiConflictChoice::Cancel {
            self.status = "midi learn canceled; existing mappings unchanged".into();
            return;
        }
        let Ok(edit_row) = self.midi_edit_row_index(&conflict.arm) else {
            self.status = "midi learn canceled: mapping changed or ambiguous".into();
            return;
        };
        let mut destination = edit_row;
        if choice == MidiConflictChoice::Replace {
            let mut project_rows: Vec<usize> = self
                .project
                .midi_mappings
                .iter()
                .enumerate()
                .filter(|(index, mapping)| {
                    Some(*index) != edit_row
                        && mapping.matches(&conflict.port, conflict.channel, conflict.control)
                })
                .map(|(index, _)| index)
                .collect();
            let mut global_rows: Vec<usize> = self
                .midi_global_mappings
                .iter()
                .enumerate()
                .filter(|(_, mapping)| {
                    mapping.matches(&conflict.port, conflict.channel, conflict.control)
                })
                .map(|(index, _)| index)
                .collect();
            project_rows.sort_unstable();
            global_rows.sort_unstable();
            // Remove later rows first so earlier indices stay valid.
            for index in project_rows.iter().rev() {
                if *index < self.project.midi_mappings.len() {
                    self.project.midi_mappings.remove(*index);
                    self.dirty = true;
                }
            }
            for index in global_rows.iter().rev() {
                if *index < self.midi_global_mappings.len() {
                    self.midi_global_mappings.remove(*index);
                }
            }
            if !global_rows.is_empty() {
                self.save_global_midi_mappings();
            }
            destination =
                edit_row.map(|index| index - project_rows.partition_point(|&i| i < index));
        }
        self.midi_apply_learn(
            conflict.arm,
            conflict.port,
            conflict.channel,
            conflict.control,
            choice == MidiConflictChoice::AddAlongside,
            destination,
        );
    }

    /// Forget every mapping in one scope. Project rows are undoable project
    /// state; global rows live in the app settings file.
    fn midi_unlearn_all(&mut self, global: bool) {
        if global {
            if !self.midi_global_mappings.is_empty() {
                self.midi_global_mappings.clear();
                self.save_global_midi_mappings();
            }
        } else if !self.project.midi_mappings.is_empty() {
            self.project.midi_mappings.clear();
            self.dirty = true;
        }
        self.midi_mapping_states.clear();
        self.status = if global {
            "unlearned every global mapping".into()
        } else {
            "unlearned every project mapping".into()
        };
    }

    /// Arm a target for MIDI learn. Arming again replaces any previous wait or
    /// unresolved conflict, and clears the last-learned confirmation.
    fn midi_arm_target(&mut self, arm: MidiLearnArm) {
        self.midi_learn_conflict = None;
        self.midi_learn_confirmed = None;
        self.midi_learn = Some(arm);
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
        let mut arm_global_action = None;
        let mut apply_template = false;
        let mut learn_row = None;
        let mut remove_row = None;
        let mut remove_global = None;
        let mut unlearn_project = false;
        let mut unlearn_global = false;
        let mut cancel_arm = false;
        let mut resolve_conflict = None;
        let mut edit_mode: Option<(usize, MidiLearnMode)> = None;
        let mut edit_takeover: Option<(usize, MidiTakeover)> = None;
        let mut retarget: Option<(usize, AutomationTarget)> = None;
        let selected = self.selected_track;
        let conflict_info = self.midi_learn_conflict.as_ref().map(|conflict| {
            let source = format!(
                "{} · CH {} · {}",
                conflict.port,
                conflict.channel + 1,
                conflict.control.label()
            );
            let existing: Vec<String> = conflict
                .existing
                .iter()
                .map(|(global, mapping)| {
                    format!(
                        "{} ({})",
                        mapping.target_label(),
                        if *global { "global" } else { "project" }
                    )
                })
                .collect();
            (source, existing)
        });
        let rows: Vec<(
            usize,
            String,
            MidiLearnMode,
            MidiTakeover,
            Option<AutomationTarget>,
        )> = self
            .project
            .midi_mappings
            .iter()
            .enumerate()
            .map(|(index, mapping)| {
                let param = match mapping.target {
                    MidiTarget::Param(target) => Some(target),
                    MidiTarget::Transport(_) => None,
                };
                (
                    index,
                    mapping.describe(),
                    mapping.mode,
                    mapping.takeover,
                    param,
                )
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
                if let Some((source, existing)) = &conflict_info {
                    ui.colored_label(EG_AMBER, format!("conflict · {source} already drives {}", existing.join(", ")));
                    ui.small("choose what happens; nothing changes until you pick.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("replace existing").help("REPLACE", "unlearn the existing mapping(s) and use this control for the new target.").clicked() {
                            resolve_conflict = Some(MidiConflictChoice::Replace);
                        }
                        if ui.button("add alongside").help("ADD ALONGSIDE", "keep the existing mapping(s) and add this one too.").clicked() {
                            resolve_conflict = Some(MidiConflictChoice::AddAlongside);
                        }
                        if ui.button("cancel").help("CANCEL", "leave every mapping as it was.").clicked() {
                            resolve_conflict = Some(MidiConflictChoice::Cancel);
                        }
                    });
                    ui.separator();
                } else if let Some(confirmed) = &self.midi_learn_confirmed {
                    ui.label(egui::RichText::new(format!("learned · {confirmed}")).font(eg_mono(9.5)).color(EG_EMBER));
                }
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
                ui.small("saved inside this project.");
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
                        if ui.small_button("unlearn").help("UNLEARN", "remove this mapping from the project.").clicked() {
                            remove_row = Some(*index);
                        }
                    });
                    ui.separator();
                }
                if !rows.is_empty()
                    && ui.small_button("unlearn all project mappings").help("UNLEARN ALL", "remove every mapping saved in this project. global mappings stay.")
                        .clicked()
                {
                    unlearn_project = true;
                }
                eg_group_row(ui, "global transport mappings", None);
                ui.small("saved in the app so transport pads work with every project.");
                for (index, describe) in &global_rows {
                    ui.horizontal(|ui| {
                        ui.monospace(describe);
                        if ui.small_button("unlearn").help("UNLEARN", "remove this app-level mapping.").clicked() {
                            remove_global = Some(*index);
                        }
                    });
                }
                ui.menu_button(eg_legend("+ GLOBAL TRANSPORT"), |ui| { eg_menu_body(ui);
                    for action in TransportAction::TRANSPORT {
                        if ui.button(action.label()).clicked() {
                            arm_global_action = Some(action);
                            ui.close();
                        }
                    }
                }).response.help("GLOBAL TRANSPORT", "map the next hardware control to a transport action in every project.");
                if !global_rows.is_empty()
                    && ui.small_button("unlearn all global mappings").help("UNLEARN ALL", "remove every app-level mapping. project mappings stay.")
                        .clicked()
                {
                    unlearn_global = true;
                }
                ui.separator();
                if let Some(label) = &armed_label {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(EG_EMBER, format!("waiting for control · {label} · move it on a remote port"));
                        if ui.small_button("cancel").help("CANCEL", "stop waiting for a control.").clicked() {
                            cancel_arm = true;
                        }
                    });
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
                                self.midi_arm_target(MidiLearnArm {
                                    target: MidiTarget::Param(target),
                                    edit: arm.edit.clone(),
                                    global: arm.global,
                                });
                            }
                        }
                        if let Some(target) = selected.and_then(|id| self.midi_first_device_target(id))
                            && ui.small_button(target.label()).help("DEVICE", "first device parameter of the selected track.").clicked()
                        {
                            self.midi_arm_target(MidiLearnArm {
                                target: MidiTarget::Param(target),
                                edit: arm.edit.clone(),
                                global: arm.global,
                            });
                        }
                    });
                }
            });
        self.midi_mappings_panel = open;
        if let Some(choice) = resolve_conflict {
            self.midi_resolve_conflict(choice);
        }
        if cancel_arm {
            self.midi_learn = None;
            self.midi_learn_conflict = None;
            self.status = "midi learn canceled; mappings unchanged".into();
        }
        if unlearn_project {
            self.midi_unlearn_all(false);
        }
        if unlearn_global {
            self.midi_unlearn_all(true);
        }
        if arm_mixer {
            self.midi_arm_target(MidiLearnArm {
                target: MidiTarget::Param(AutomationTarget::Volume),
                edit: None,
                global: false,
            });
            self.status =
                "move a control on a remote port to map the selected track's volume".into();
        }
        if arm_device {
            if let Some(target) = selected.and_then(|id| self.midi_first_device_target(id)) {
                self.midi_arm_target(MidiLearnArm {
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
            self.midi_arm_target(MidiLearnArm {
                target: MidiTarget::Transport(action),
                edit: None,
                global: false,
            });
            self.status = format!("move a control to map {}", action.label());
        }
        if let Some(action) = arm_global_action {
            self.midi_arm_target(MidiLearnArm {
                target: MidiTarget::Transport(action),
                edit: None,
                global: true,
            });
            self.status = format!("move a control to map global {}", action.label());
        }
        if apply_template {
            self.apply_generic_midi_template();
        }
        if let Some(index) = learn_row
            && let Some(mapping) = self.project.midi_mappings.get(index).cloned()
        {
            self.midi_arm_target(MidiLearnArm {
                target: mapping.target,
                edit: Some(MidiEditRow::capture(&self.project.midi_mappings, index)),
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
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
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
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id);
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
        let toggle =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::M));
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
        studio
            .project
            .tracks
            .iter()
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
        MidiInputEvent::ControlChange {
            channel,
            controller: 7,
            value,
        }
    }

    #[test]
    fn a_remote_cc_tracks_the_selected_track_volume() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio
            .project
            .midi_mappings
            .push(volume_mapping("Keys", None));
        studio.midi_remote_event("Keys", cc(3, 127));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.volume, 2.0);
        studio.midi_remote_event("Keys", cc(3, 0));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.volume, 0.0);
    }

    #[test]
    fn mappings_ignore_other_ports_and_channels() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio
            .project
            .midi_mappings
            .push(volume_mapping("Keys", Some(2)));
        studio.midi_remote_event("Keys", cc(3, 127));
        assert_eq!(
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .unwrap()
                .volume,
            1.0
        );
        studio.midi_remote_event("Other", cc(2, 127));
        assert_eq!(
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .unwrap()
                .volume,
            1.0
        );
        studio.midi_remote_event("Keys", cc(2, 127));
        assert_eq!(
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .unwrap()
                .volume,
            2.0
        );
        // A port without REMOTE is ignored even with a matching mapping.
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio.midi_remote_event("Keys", cc(2, 0));
        assert_eq!(
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .unwrap()
                .volume,
            2.0
        );
    }

    #[test]
    fn learning_captures_the_next_remote_control_on_its_port_and_channel() {
        let mut studio = studio();
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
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
        assert_eq!(
            studio
                .project
                .tracks
                .iter()
                .find(|track| track.kind == TrackKind::Midi)
                .unwrap()
                .pan,
            0.0
        );
    }

    #[test]
    fn a_transport_mapping_presses_once_per_button_edge() {
        let mut studio = studio();
        studio.midi_ports.insert(
            "Pads".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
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
        let on = MidiInputEvent::NoteOn {
            channel: 0,
            note: 36,
            velocity: 100,
        };
        let off = MidiInputEvent::NoteOff {
            channel: 0,
            note: 36,
        };
        studio.midi_remote_event("Pads", on);
        assert_ne!(studio.project.metronome_enabled, enabled);
        studio.midi_remote_event("Pads", on);
        assert_ne!(
            studio.project.metronome_enabled, enabled,
            "held pad does not repeat"
        );
        studio.midi_remote_event("Pads", off);
        studio.midi_remote_event("Pads", on);
        assert_eq!(studio.project.metronome_enabled, enabled);
    }

    /// Latency of the graph a rebuild would publish and of the export graph.
    fn compiled_latency(studio: &mut Studio) -> (Option<u64>, u64) {
        let live = studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID);
        let export = studio
            .compiled_plugin_export_graph()
            .unwrap()
            .latency_frames;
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
        MidiInputEvent::ControlChange {
            channel: 0,
            controller: cc,
            value,
        }
    }

    #[test]
    fn disjoint_midi_frames_preserve_the_drag_and_earlier_save_snapshot() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_global_mappings.clear();
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        let return_id = 90_000;
        studio
            .project
            .tracks
            .push(Track::new(return_id, "A Return", TrackKind::Return));
        let threshold = daw_core::EffectParam::Threshold as u16;
        let gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
        let master_gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
        let preset = &BuiltinKind::Fm.presets()[0];
        let instrument =
            BuiltinInstrument::native(BuiltinKind::Fm.bank(), preset.name, preset.values.to_vec());
        studio.project.midi_mappings.extend([
            MidiMapping {
                target: MidiTarget::Param(AutomationTarget::Pan),
                ..volume_mapping("Keys", None)
            },
            MidiMapping {
                target: MidiTarget::Param(AutomationTarget::Send { return_id }),
                control: MidiControl::Cc(8),
                ..volume_mapping("Keys", None)
            },
            gate_mapping(gate.uid, false, threshold, 9),
            gate_mapping(master_gate.uid, true, threshold, 10),
            gate_mapping(instrument.uid, false, 0, 11),
        ]);
        studio.project.master.effects.push(master_gate);
        let track = studio.project.track_mut(id).unwrap();
        track.effects.push(gate);
        track.instrument = Some(instrument);
        let initial = studio.project.clone();
        let mut expected = vec![initial.clone()];
        studio.history = ProjectHistory::new(&initial);
        let selection = studio.editor_selection();
        studio.project.master.volume = 1.53;
        studio.project.track_mut(id).unwrap().volume = 0.39;
        studio
            .history
            .observe(&mut studio.project, selection.clone(), true);
        let in_flight = studio.history.snapshot(&mut studio.project);
        let saved = studio.project.clone();
        for raw in [17, 91] {
            for cc in 7..=11 {
                studio.midi_remote_event("Keys", mapped(cc, raw));
            }
            studio.finish_mapped_controls();
            assert!(studio.history.pending.is_some());
            let mut midi_only = studio.project.clone();
            midi_only.master.volume = initial.master.volume;
            let track = midi_only.track_mut(id).unwrap();
            track.volume = initial.tracks.iter().find(|t| t.id == id).unwrap().volume;
            assert_eq!(
                track
                    .sends
                    .iter()
                    .find(|s| s.return_id == return_id)
                    .unwrap()
                    .level,
                f32::from(raw) / 127.0
            );
            let native = track
                .instrument
                .as_ref()
                .unwrap()
                .native_params
                .as_ref()
                .unwrap();
            assert_eq!(&native[1..], &preset.values[1..]);
            assert_ne!(
                midi_only.master.effects,
                expected.last().unwrap().master.effects
            );
            expected.push(midi_only);
        }
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        assert_eq!(studio.history.position(), 3);
        expected.push(studio.project.clone());
        for project in expected[..3].iter().rev() {
            studio
                .history
                .undo(&mut studio.project, selection.clone())
                .unwrap();
            assert_eq!(&studio.project, project);
        }
        for project in &expected[1..] {
            studio
                .history
                .redo(&mut studio.project, selection.clone())
                .unwrap();
            assert_eq!(&studio.project, project);
        }
        assert_eq!(in_flight.to_project(), saved);
    }

    #[test]
    fn held_fader_still_owns_its_midi_mapping_after_crossing_the_start() {
        let mut studio = studio();
        studio.midi_global_mappings.clear();
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio.project.midi_mappings.push(MidiMapping {
            target: MidiTarget::Param(AutomationTarget::MasterVolume),
            ..volume_mapping("Keys", None)
        });
        let initial = studio.project.clone();
        studio.history = ProjectHistory::new(&initial);
        let selection = studio.editor_selection();
        for value in [1.73, initial.master.volume] {
            studio.project.master.volume = value;
            studio
                .history
                .observe(&mut studio.project, selection.clone(), true);
        }
        studio.midi_remote_event("Keys", mapped(7, 127));
        studio.finish_mapped_controls();
        assert_eq!(studio.history.position(), 0);
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        assert_eq!(studio.project.master.volume, 4.0);
        assert_eq!(studio.history.position(), 1);
        studio.history.undo(&mut studio.project, selection).unwrap();
        assert_eq!(studio.project, initial);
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
                    MidiPortSetting {
                        remote: true,
                        ..Default::default()
                    },
                );
                studio
                    .project
                    .midi_mappings
                    .push(gate_mapping(uid, master, lookahead, 20));
                studio
                    .project
                    .midi_mappings
                    .push(gate_mapping(uid, master, threshold, 21));
                studio.compiled_graph().unwrap();
                studio.fx_rebuild_pending = false;
                let gate = |studio: &Studio| {
                    let effects = if master {
                        &studio.project.master.effects
                    } else {
                        &studio
                            .project
                            .tracks
                            .iter()
                            .find(|t| t.id == id)
                            .unwrap()
                            .effects
                    };
                    effects
                        .iter()
                        .find(|effect| effect.uid == uid)
                        .unwrap()
                        .clone()
                };
                let expected = |ms: f32| {
                    if enabled {
                        (48_000.0 * ms / 1000.0) as u64
                    } else {
                        0
                    }
                };
                assert_eq!(compiled_latency(&mut studio), (Some(0), 0), "{case}");
                // 0 -> 5 -> 5 (repeated) -> 0 ms; 5 ms is 240 frames at 48 kHz.
                for (value, ms, rebuild) in [(127, 5.0, true), (127, 5.0, false), (0, 0.0, true)] {
                    studio.midi_remote_event("Keys", mapped(20, value));
                    assert_eq!(gate(&studio).dynamics.gate_lookahead, ms, "{case}: stored");
                    assert_eq!(
                        studio.fx_rebuild_pending,
                        rebuild,
                        "{case}: {ms} ms must {}request the rebuild",
                        if rebuild { "" } else { "not " }
                    );
                    studio.fx_rebuild_pending = false;
                    let latency = expected(ms);
                    assert_eq!(
                        compiled_latency(&mut studio),
                        (Some(latency), latency),
                        "{case}"
                    );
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
                assert_eq!(
                    studio.project.midi_mappings.len(),
                    2,
                    "{case}: mappings kept"
                );
            }
        }
    }

    #[test]
    fn legacy_port_file_loads_by_stable_identity_and_preserves_opt_outs() {
        let dir =
            std::env::temp_dir().join(format!("rusty-midi-ports-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MIDI_PORTS_FILE),
            "UX18 virtual A:Keys 128:0\t1\t0\t0\n\
             UX18 virtual A:Keys 129:0\t1\t0\t0\n\
             UX18 virtual B:Keys 128:0\t1\t1\t1\n\
             UX18 virtual B:Keys 130:0\t0\t0\t0\n",
        )
        .unwrap();
        let loaded = load_midi_ports(Some(&dir));
        assert_eq!(
            loaded.get("UX18 virtual A:Keys"),
            Some(&MidiPortSetting {
                track: true,
                remote: false,
                sync: false
            }),
            "both lines enabled track: the user policy follows the renumbered device"
        );
        assert_eq!(
            loaded.get("UX18 virtual B:Keys"),
            Some(&MidiPortSetting::default()),
            "a stale enabled line can never re-enable an opt-out"
        );
        assert!(!loaded.keys().any(|key| key.contains("128:0")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn toggling_writes_the_stable_port_and_applies_after_renumbering() {
        let dir =
            std::env::temp_dir().join(format!("rusty-midi-ports-toggle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings.config_dir = Some(dir.clone());
        studio.midi_set_port_flag("UX18 virtual A:Keys 128:0", true, false, false);
        let text = std::fs::read_to_string(dir.join(MIDI_PORTS_FILE)).unwrap();
        assert_eq!(text, "UX18 virtual A:Keys\t1\t0\t0\n");
        let reloaded = load_midi_ports(Some(&dir));
        assert!(reloaded.get("UX18 virtual A:Keys").unwrap().track);
        assert!(!reloaded.get("UX18 virtual A:Keys").unwrap().remote);
        // The reconnected device with a new ALSA address sees the policy.
        studio.midi_set_port_flag("UX18 virtual A:Keys 133:1", false, false, false);
        let text = std::fs::read_to_string(dir.join(MIDI_PORTS_FILE)).unwrap();
        assert_eq!(text, "UX18 virtual A:Keys\t0\t0\t0\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn learned_and_reconnected_controls_map_through_the_stable_identity() {
        let mut studio = Studio::with_sample_rate(48_000);
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "UX18 virtual A:Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio.midi_learn = Some(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Pan),
            edit: None,
            global: false,
        });
        studio.midi_remote_event("UX18 virtual A:Keys 128:0", cc(3, 64));
        assert_eq!(studio.project.midi_mappings.len(), 1);
        assert_eq!(studio.project.midi_mappings[0].port, "UX18 virtual A:Keys");
        assert_eq!(studio.project.midi_mappings[0].channel, Some(3));
        // The newly learned mapping takes over by pickup: a move away from the
        // current pan is ignored until the control crosses it.
        studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 127));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.pan, 0.0, "pickup does not jump");
        studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 0));
        studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 64));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert!(
            track.pan > 0.0,
            "crossing the current value tracks, pan={}",
            track.pan
        );
        // A project saved by older code carried the live address; it still matches.
        studio.project.midi_mappings[0].port = "UX18 virtual A:Keys 127:0".into();
        studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 0));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.pan, -1.0);
        // A different controller with a similar name does not reach the mapping.
        studio.midi_remote_event("UX18 virtual B:Keys 133:1", cc(3, 127));
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.pan, -1.0);
    }

    #[test]
    fn sustain_pedal_can_be_learned_and_drives_a_parameter_as_cc64() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "Pedals".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Volume),
            edit: None,
            global: false,
        });
        studio.midi_remote_event(
            "Pedals 12:0",
            MidiInputEvent::Sustain {
                channel: 4,
                value: 127,
            },
        );
        assert_eq!(studio.project.midi_mappings.len(), 1);
        let mapping = &studio.project.midi_mappings[0];
        assert_eq!(mapping.control, MidiControl::Cc(64));
        assert_eq!(mapping.port, "Pedals");
        assert_eq!(mapping.channel, Some(4));
        assert!(
            studio
                .midi_learn_confirmed
                .as_ref()
                .unwrap()
                .contains("CC64")
        );
        // Newly learned project mappings take over by pickup.
        studio.midi_remote_event(
            "Pedals 12:0",
            MidiInputEvent::Sustain {
                channel: 4,
                value: 0,
            },
        );
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.volume, 1.0, "pickup waits for a crossing");
        studio.midi_remote_event(
            "Pedals 12:0",
            MidiInputEvent::Sustain {
                channel: 4,
                value: 64,
            },
        );
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert!(track.volume > 1.0, "crossing starts tracking the pedal");
        studio.midi_remote_event(
            "Pedals 12:0",
            MidiInputEvent::Sustain {
                channel: 4,
                value: 127,
            },
        );
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.volume, 2.0);
        studio.midi_remote_event(
            "Pedals 12:0",
            MidiInputEvent::Sustain {
                channel: 4,
                value: 0,
            },
        );
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap();
        assert_eq!(track.volume, 0.0);
    }

    #[test]
    fn learning_a_used_control_requires_an_explicit_conflict_choice() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio
            .project
            .midi_mappings
            .push(volume_mapping("Keys", None));
        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Pan),
            edit: None,
            global: false,
        });
        studio.midi_remote_event("Keys", cc(3, 64));
        assert_eq!(
            studio.project.midi_mappings.len(),
            1,
            "existing mapping is untouched"
        );
        assert_eq!(
            studio.project.midi_mappings[0].target,
            MidiTarget::Param(AutomationTarget::Volume)
        );
        let conflict = studio
            .midi_learn_conflict
            .clone()
            .expect("conflict surfaced");
        assert_eq!(conflict.existing.len(), 1);
        assert!(!conflict.existing[0].0, "project mapping");
        assert_eq!(
            conflict.existing[0].1.target,
            MidiTarget::Param(AutomationTarget::Volume)
        );
        studio.midi_resolve_conflict(MidiConflictChoice::Cancel);
        assert!(studio.midi_learn_conflict.is_none());
        assert_eq!(studio.project.midi_mappings.len(), 1);

        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Pan),
            edit: None,
            global: false,
        });
        studio.midi_remote_event("Keys", cc(3, 64));
        studio.midi_resolve_conflict(MidiConflictChoice::AddAlongside);
        assert_eq!(studio.project.midi_mappings.len(), 2);
        assert!(
            studio
                .project
                .midi_mappings
                .iter()
                .any(|m| m.target == MidiTarget::Param(AutomationTarget::Volume))
        );
        assert!(
            studio
                .project
                .midi_mappings
                .iter()
                .any(|m| m.target == MidiTarget::Param(AutomationTarget::Pan))
        );

        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::MasterVolume),
            edit: None,
            global: false,
        });
        studio.midi_remote_event("Keys", cc(3, 64));
        assert_eq!(
            studio.midi_learn_conflict.as_ref().unwrap().existing.len(),
            2
        );
        studio.midi_resolve_conflict(MidiConflictChoice::Replace);
        assert_eq!(studio.project.midi_mappings.len(), 1);
        assert_eq!(
            studio.project.midi_mappings[0].target,
            MidiTarget::Param(AutomationTarget::MasterVolume)
        );
    }

    #[test]
    fn replace_conflict_recomputes_rows_after_an_earlier_mapping_is_unlearned() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        let make = |controller: u8, target: AutomationTarget| MidiMapping {
            port: "Keys".into(),
            channel: None,
            control: MidiControl::Cc(controller),
            mode: MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Jump,
            target: MidiTarget::Param(target),
        };
        studio
            .project
            .midi_mappings
            .push(make(1, AutomationTarget::Volume));
        studio
            .project
            .midi_mappings
            .push(make(7, AutomationTarget::Pan));
        studio
            .project
            .midi_mappings
            .push(make(8, AutomationTarget::MasterVolume));
        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Volume),
            edit: None,
            global: false,
        });
        studio.midi_remote_event("Keys", cc(3, 64));
        assert!(studio.midi_learn_conflict.is_some());
        // While the conflict is pending, unlearn the first row. A stored
        // index would now point at the unrelated CC8 MasterVolume mapping.
        studio.project.midi_mappings.remove(0);
        assert_eq!(studio.project.midi_mappings.len(), 2);
        studio.midi_resolve_conflict(MidiConflictChoice::Replace);
        assert_eq!(studio.project.midi_mappings.len(), 2);
        let controls: Vec<(u8, MidiTarget)> = studio
            .project
            .midi_mappings
            .iter()
            .map(|m| {
                (
                    match m.control {
                        MidiControl::Cc(n) => n,
                        _ => 99,
                    },
                    m.target,
                )
            })
            .collect();
        assert!(
            controls.contains(&(8, MidiTarget::Param(AutomationTarget::MasterVolume))),
            "the unrelated mapping survives: {controls:?}"
        );
        assert_eq!(
            controls
                .iter()
                .filter(|(cc, target)| *cc == 7
                    && *target == MidiTarget::Param(AutomationTarget::Volume))
                .count(),
            1,
            "the new mapping is added: {controls:?}"
        );
        assert!(
            !controls.contains(&(7, MidiTarget::Param(AutomationTarget::Pan))),
            "the conflicting CC7 mapping is replaced, not left double-triggering: {controls:?}"
        );
    }

    #[test]
    fn relearn_second_identical_mapping_preserves_first() {
        let mut studio = studio();
        let original = volume_mapping("Keys", None);
        studio.project.midi_mappings = vec![original.clone(), original.clone()];
        let arm = MidiLearnArm {
            target: original.target,
            edit: Some(MidiEditRow::capture(&studio.project.midi_mappings, 1)),
            global: false,
        };
        studio.midi_learn_capture(arm, "Keys", MidiControl::Cc(9), 2);
        assert_eq!(studio.project.midi_mappings[0], original);
        assert_eq!(studio.project.midi_mappings[1].control, MidiControl::Cc(9));
    }

    #[test]
    fn duplicate_relearn_resolves_before_removing_conflicts_or_cancels_on_list_changes() {
        for choice in [
            MidiConflictChoice::Replace,
            MidiConflictChoice::AddAlongside,
        ] {
            for changed in [false, true] {
                let mut studio = studio();
                let original = volume_mapping("Keys", None);
                let mut other = original.clone();
                other.control = MidiControl::Cc(9);
                studio.project.midi_mappings =
                    vec![other.clone(), original.clone(), original.clone()];
                let arm = MidiLearnArm {
                    target: original.target,
                    edit: Some(MidiEditRow::capture(&studio.project.midi_mappings, 2)),
                    global: false,
                };
                studio.midi_learn_capture(arm, "Keys", other.control, 2);
                assert!(studio.midi_learn_conflict.is_some());
                if changed {
                    studio.project.midi_mappings.remove(1);
                }
                let before = studio.project.midi_mappings.clone();
                studio.midi_resolve_conflict(choice);
                let rows = &studio.project.midi_mappings;
                if changed {
                    assert_eq!(*rows, before);
                } else {
                    let offset = usize::from(choice == MidiConflictChoice::AddAlongside);
                    assert_eq!(rows.len(), 2 + offset);
                    assert_eq!(rows[offset], original);
                    assert_eq!(rows[1 + offset].control, other.control);
                    assert_eq!(rows[1 + offset].channel, Some(2));
                }
            }
        }
    }

    #[test]
    fn relearn_row_is_found_by_value_after_an_earlier_row_is_removed_while_waiting() {
        let mut studio = studio();
        let id = selected_midi_track(&studio);
        studio.selected_track = Some(id);
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        let first = volume_mapping("Keys", None);
        let mut second = volume_mapping("Keys", None);
        second.control = MidiControl::Cc(9);
        second.target = MidiTarget::Param(AutomationTarget::Pan);
        studio.project.midi_mappings.push(first);
        studio.project.midi_mappings.push(second.clone());
        studio.midi_arm_target(MidiLearnArm {
            target: second.target,
            edit: Some(MidiEditRow::capture(&studio.project.midi_mappings, 1)),
            global: false,
        });
        // The armed row was second; removing the first row makes index 1 out
        // of range. The row is found by its original value and updated.
        studio.project.midi_mappings.remove(0);
        studio.midi_remote_event("Keys", cc(2, 100));
        assert!(studio.midi_learn_conflict.is_none());
        assert_eq!(studio.project.midi_mappings.len(), 1);
        let mapping = &studio.project.midi_mappings[0];
        assert_eq!(mapping.target, MidiTarget::Param(AutomationTarget::Pan));
        assert_eq!(mapping.control, MidiControl::Cc(7));
        assert_eq!(mapping.channel, Some(2));
    }

    #[test]
    fn global_transport_learn_saves_in_the_app_file_and_conflicts_across_scopes() {
        let dir = std::env::temp_dir().join(format!("rusty-midi-global-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut studio = studio();
        studio.settings.config_dir = Some(dir.clone());
        studio.midi_ports.insert(
            "Pads".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Transport(TransportAction::Play),
            edit: None,
            global: true,
        });
        studio.midi_remote_event(
            "Pads 12:0",
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 36,
                velocity: 100,
            },
        );
        assert!(studio.project.midi_mappings.is_empty());
        assert_eq!(studio.midi_global_mappings.len(), 1);
        assert_eq!(studio.midi_global_mappings[0].port, "Pads");
        assert_eq!(
            studio.midi_global_mappings[0].target,
            MidiTarget::Transport(TransportAction::Play)
        );
        assert_eq!(
            load_global_midi_mappings(Some(&dir)),
            studio.midi_global_mappings
        );

        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Param(AutomationTarget::Volume),
            edit: None,
            global: false,
        });
        studio.midi_remote_event(
            "Pads 12:0",
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 36,
                velocity: 100,
            },
        );
        assert_eq!(
            studio.midi_learn_conflict.as_ref().unwrap().existing.len(),
            1
        );
        assert!(
            studio.midi_learn_conflict.as_ref().unwrap().existing[0].0,
            "global mapping"
        );
        studio.midi_resolve_conflict(MidiConflictChoice::Replace);
        assert!(studio.midi_global_mappings.is_empty());
        assert_eq!(load_global_midi_mappings(Some(&dir)), Vec::new());
        assert_eq!(studio.project.midi_mappings.len(), 1);
        assert_eq!(
            studio.project.midi_mappings[0].target,
            MidiTarget::Param(AutomationTarget::Volume)
        );

        studio.midi_arm_target(MidiLearnArm {
            target: MidiTarget::Transport(TransportAction::Stop),
            edit: None,
            global: true,
        });
        studio.midi_remote_event(
            "Pads 12:0",
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 37,
                velocity: 100,
            },
        );
        assert_eq!(studio.midi_global_mappings.len(), 1);
        assert_eq!(
            load_global_midi_mappings(Some(&dir)),
            studio.midi_global_mappings
        );
        studio.midi_unlearn_all(true);
        assert!(studio.midi_global_mappings.is_empty());
        assert_eq!(
            studio.project.midi_mappings.len(),
            1,
            "project scope untouched"
        );
        studio.midi_unlearn_all(false);
        assert!(studio.project.midi_mappings.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn port_flags_round_trip_through_the_config_file() {
        let dir = std::env::temp_dir().join(format!("rusty-midi-ports-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut ports = BTreeMap::new();
        ports.insert(
            "Keys with spaces".to_owned(),
            MidiPortSetting {
                track: true,
                remote: true,
                sync: false,
            },
        );
        ports.insert(
            "Pads".to_owned(),
            MidiPortSetting {
                track: false,
                remote: true,
                sync: true,
            },
        );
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
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio
            .midi_port_targets
            .insert("Keys".into(), Arc::new(Mutex::new([(88, 8); 16])));
        studio.midi_held.insert((Arc::from("Keys"), 0, 60), 88);
        studio.midi_disconnect_port("Keys", true);
        assert!(studio.midi_held.is_empty());
        assert!(!studio.midi_port_targets.contains_key("Keys"));
        assert!(!studio.midi_connections.contains_key("Keys"));
    }

    #[test]
    fn closing_outputs_clears_external_note_ownership() {
        let mut studio = studio();
        test_hardware_begin();
        studio
            .midi_external_held
            .insert((Arc::from("Keys"), 0, 60), ("Synth".into(), 2));
        studio.midi_close_outputs();
        assert!(studio.midi_external_held.is_empty());
        assert!(studio.midi_pending_output_panics.is_empty());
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
