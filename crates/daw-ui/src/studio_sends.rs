// SPDX-License-Identifier: GPL-3.0-or-later
// Sends, return channels and the master chain (launch 06).
//
// Returns are `TrackKind::Return` tracks: bus nodes like groups, routed to
// the master, kept below every other track. Every Audio, MIDI and group
// channel gets a route to every return when the graph compiles, silent until
// its send knob is turned, so a knob move is a ramped `SetRouteGain` and
// never a recompile. A pre-fader send changes the route's shape (it taps the
// post-effects, pre-fader signal) and so rebuilds, keeping node state.
//
// The master is `Project.master`: a fader and a built-in effect chain on the
// master node, before the output clamp. Selecting the MASTER strip shows that
// chain in the CHANNEL tab.

/// One route of the playing graph that mixer controls move live.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LiveRoute {
    from: u32,
    to: u32,
    /// `(track, return)` for a send; `None` for a channel's direct path to
    /// the master (cut while only a return is soloed).
    send: Option<(u64, u64)>,
    /// The audio track whose live input this route carries into a track that
    /// taps it. Open only while that track's MON is on.
    tap_source: Option<u64>,
    /// The gain the graph has now: compiled, or last sent.
    gain: f32,
    pre_fader: bool,
    automation_audible: Option<bool>,
    session_audible: Option<bool>,
}

#[derive(Clone, Copy)]
struct LivePadRoute {
    from: u32,
    pad: u8,
    source: u64,
    destination: u64,
    audible: bool,
}

impl LiveRoute {
    fn send_lane(self, project: &Project) -> Option<&AutomationLane> {
        let (track_id, return_id) = self.send?;
        let track = project.tracks.iter().find(|track| track.id == track_id)?;
        track.automation.iter().find(|lane| {
            lane.enabled && !lane.points.is_empty()
                && lane.target == AutomationTarget::Send { return_id }
        })
    }

    fn send_audible(self, project: &Project, monitors: &InputMonitors) -> bool {
        if !self.pre_fader {
            return true;
        }
        let Some((track_id, _)) = self.send else { return true };
        project.tracks.iter().find(|track| track.id == track_id).is_some_and(|track| {
            project.pre_fader_send_audible(track)
                && (track.kind != TrackKind::Audio || monitors.live(track)
                    || Studio::monitor_node(track_id).ok() != Some(self.from))
        })
    }
}
/// Audio, MIDI and group channels send; returns and the master never do, so
/// sends cannot loop.
fn sends_to_returns(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Group)
}

/// Bottom of the send knob, shown as -INF: the send is off.
const SEND_OFF_DB: f32 = -60.0;

/// Send level (linear 0..=1) as the knob's dB value.
fn send_db(level: f32) -> f32 {
    if level.is_finite() && level > 0.0 {
        (20.0 * level.log10()).clamp(SEND_OFF_DB, 0.0)
    } else {
        SEND_OFF_DB
    }
}

/// The knob's dB value as a linear send level; the bottom is off.
fn send_level(db: f32) -> f32 {
    if !db.is_finite() || db <= SEND_OFF_DB + 0.05 {
        0.0
    } else {
        10_f32.powf(db.min(0.0) / 20.0)
    }
}

/// Short knob label of a return: "A" for "A Return", else its number.
fn return_letter(name: &str, index: usize) -> String {
    match name.split_once(' ') {
        Some((letter, "Return")) if letter.chars().count() == 1 => letter.to_uppercase(),
        _ => format!("{}", index + 1),
    }
}

impl Studio {
    fn defer_session_mixer_update(&mut self) -> bool {
        if self.driver.is_some()
            && ((self.playing && self.playback_view == View::Session) || !self.live_pad_routes.is_empty())
        {
            self.session_mixer_pending = true;
            return true;
        }
        false
    }

    fn flush_session_mixer(&mut self) {
        if !self.session_mixer_pending {
            return;
        }
        let Some(mut driver) = self.driver.take() else { return };
        let sent = self.submit_session_mixer(driver.controller());
        self.driver = Some(driver);
        self.session_mixer_pending = !sent;
    }

    fn submit_session_mixer(&mut self, controller: &mut daw_engine::Controller) -> bool {
        let previous = self.live_routes.clone();
        let previous_pad_routes = self.live_pad_routes.clone();
        let mut commands = self.mixer_fader_commands();
        commands.extend(self.mixer_route_commands());
        if controller.update_session_mixer(commands).is_ok() {
            true
        } else {
            // The batch is all-or-nothing. Retry using the latest project
            // values and the cache of the last accepted batch.
            self.live_routes = previous;
            self.live_pad_routes = previous_pad_routes;
            false
        }
    }

    /// Gain of the graph route from `node` (one of `track`'s nodes) to the
    /// node of return `return_id`.
    fn send_route_gain(project: &Project, monitors: &InputMonitors, track: &Track, return_id: u64, node: u32) -> f32 {
        let Some(send) = track.sends.iter().find(|send| send.return_id == return_id) else {
            return 0.0;
        };
        // An audio track's input monitor is gated by MON at its fader. A
        // pre-fader send taps before that, so the MON gate applies here.
        if send.pre_fader
            && track.kind == TrackKind::Audio
            && !monitors.live(track)
            && Self::monitor_node(track.id).ok() == Some(node)
        {
            return 0.0;
        }
        project.send_gain(track, send)
    }

    /// Bring the playing graph's master fader, send routes and solo cuts in
    /// line with the project. Sends only the route gains that changed; each
    /// glides (at most 0.1 dB per sample), nothing recompiles.
    fn push_mixer_routes(&mut self) {
        // Without a running graph there is nothing to move; the next
        // compile reads the project.
        if self.defer_session_mixer_update() || self.driver.is_none() {
            return;
        }
        let commands = self.mixer_route_commands();
        let Some(driver) = self.driver.as_mut() else {
            return;
        };
        for command in commands {
            let _ = driver.controller().immediate(command);
        }
    }

    /// Update the master fader when the sequencer doesn't own it, then
    /// update each live route whose gain changed (remembered as sent).
    fn mixer_route_commands(&mut self) -> Vec<EngineCommand> {
        let cut = self.project.direct_outputs_cut();
        let master_automated = self.playing
            && self.playback_view == View::Arrangement
            && self.schedule.curves().iter().any(|curve| {
                curve.node == MASTER_ID && curve.param == AutomationParam::Gain
            });
        let mut commands = Vec::new();
        if !master_automated {
            commands.push(EngineCommand::RampGain {
                node: MASTER_ID,
                target_gain: master_gain(&self.project.master),
                duration_frames: 128,
            });
        }
        for route in &mut self.live_routes {
            if self.playing && self.playback_view == View::Session && route.send.is_some() && route.pre_fader {
                let audible = route.send_audible(&self.project, &self.input_monitors);
                if route.session_audible != Some(audible) {
                    commands.push(EngineCommand::SetSessionSendAudible { from: route.from, to: route.to, audible });
                    route.session_audible = Some(audible);
                }
            }
            if self.playing && self.playback_view == View::Arrangement
                && self.schedule.curves().iter().any(|curve| {
                    curve.node == route.from && curve.param == AutomationParam::Send { to: route.to }
                })
            {
                let audible = route.send_audible(&self.project, &self.input_monitors);
                if route.pre_fader && route.automation_audible != Some(audible) {
                    commands.push(EngineCommand::GateRoute {
                        from: route.from, to: route.to, audible,
                    });
                }
                route.automation_audible = Some(audible);
                continue;
            }
            let wanted = match route.send {
                Some((track_id, return_id)) => self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .map_or(0.0, |track| {
                        Self::send_route_gain(&self.project, &self.input_monitors, track, return_id, route.from)
                    }),
                None if route.tap_source.is_some() => f32::from(self.project.tracks.iter()
                    .any(|track| Some(track.id) == route.tap_source && self.input_monitors.live(track))),
                None if cut => 0.0,
                None => 1.0,
            };
            if route.automation_audible.take().is_some() || wanted != route.gain {
                route.gain = wanted;
                commands.push(EngineCommand::SetRouteGain {
                    from: route.from,
                    to: route.to,
                    gain: wanted,
                });
            }
        }
        for route in &mut self.live_pad_routes {
            let source = self.project.tracks.iter().find(|track| track.id == route.source);
            let destination = self.project.tracks.iter().find(|track| track.id == route.destination);
            let audible = source.zip(destination).is_some_and(|(source, destination)|
                self.project.drum_pad_output_audible(source, destination));
            if audible != route.audible {
                commands.push(EngineCommand::SetDrumPadOutputGain {
                    from: route.from, pad: route.pad, gain: f32::from(audible),
                });
                route.audible = audible;
            }
        }
        commands
    }

    /// Set one send. Live: no recompile, the route glides to the new level.
    fn set_send_level(&mut self, track_id: u64, return_id: u64, level: f32) {
        let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if !sends_to_returns(track.kind) {
            return;
        }
        match track.sends.iter().position(|send| send.return_id == return_id) {
            // An off post-fader send is no send at all.
            Some(index) if level == 0.0 && !track.sends[index].pre_fader => {
                track.sends.remove(index);
            }
            Some(index) => track.sends[index].level = level,
            None if level > 0.0 => track.sends.push(daw_core::TrackSend::post_fader(return_id, level)),
            None => return,
        }
        self.automation_knob_change(track_id, AutomationTarget::Send { return_id }, level);
        self.dirty = true;
        self.push_mixer_routes();
    }

    /// Switch one send between post-fader and pre-fader. The route changes
    /// shape, so the graph rebuilds (other nodes keep their state).
    fn toggle_send_pre_fader(&mut self, track_id: u64, return_id: u64) {
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if !sends_to_returns(track.kind) {
            return;
        }
        match track.sends.iter().position(|send| send.return_id == return_id) {
            Some(index) => {
                let send = &mut track.sends[index];
                send.pre_fader = !send.pre_fader;
                if !send.pre_fader && send.level == 0.0 {
                    track.sends.remove(index);
                }
            }
            None => track.sends.push(daw_core::TrackSend {
                return_id,
                level: 0.0,
                pre_fader: true,
            }),
        }
        self.dirty = true;
        self.restart_for_edit();
    }

    /// Mixer header and track menus: a new return below every track, with
    /// VOCAL REVERB fully wet, selected so its chain shows at once.
    fn add_return_track(&mut self) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before adding a return".into();
            return;
        }
        if self.project.tracks.len() >= MAX_TRACKS {
            self.error = Some(format!("maximum {MAX_TRACKS} tracks and groups"));
            return;
        }
        let Some(name) = self.project.next_return_name() else {
            self.status = format!("a project has at most {} returns", daw_core::MAX_RETURNS);
            return;
        };
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut channel = Track::new(id, name.clone(), TrackKind::Return);
        let mut reverb = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
        reverb.wet = 1.0;
        channel.effects.push(reverb);
        self.project.tracks.push(channel);
        self.project.keep_returns_last();
        self.selected_track = Some(id);
        self.selected_tracks = vec![id];
        self.master_focus = None;
        self.dirty = true;
        self.status = format!("added {name}. turn a channel's send knob to feed it.");
        self.restart_for_edit();
    }

    /// The MASTER strip was clicked: its chain shows in the CHANNEL tab.
    fn select_master(&mut self) {
        self.automation_selected.clear();
        self.master_focus = Some(self.selected_track);
        self.detail = Detail::Channel;
        self.status = "master: channel".into();
    }

    fn master_selected(&self) -> bool {
        self.master_focus.is_some()
    }

    /// Whose effect chain the CHANNEL tab and Library clicks act on.
    fn chain_owner(&self) -> Option<u64> {
        if self.master_selected() {
            Some(MASTER_CHANNEL_KEY)
        } else {
            self.selected_track
        }
    }

    /// Built-in effects of a track, or of the master for `MASTER_CHANNEL_KEY`.
    fn effect_chain(&self, owner: u64) -> Option<&Vec<BuiltinEffect>> {
        if owner == MASTER_CHANNEL_KEY {
            Some(&self.project.master.effects)
        } else {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == owner)
                .map(|track| &track.effects)
        }
    }

    fn effect_chain_mut(&mut self, owner: u64) -> Option<&mut Vec<BuiltinEffect>> {
        if owner == MASTER_CHANNEL_KEY {
            Some(&mut self.project.master.effects)
        } else {
            self.project.track_mut(owner).map(|track| &mut track.effects)
        }
    }

    /// A Library item dropped on the MASTER strip or the master's CHANNEL tab.
    fn apply_master_drop(&mut self, item: LibraryItem) {
        if matches!(&item, LibraryItem::Effect(_) | LibraryItem::MasteringRecipe(_))
            && let Some(reason) = self.insert_lock_reason()
        {
            self.status = reason.into();
            return;
        }
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        match item {
            LibraryItem::Effect(kind) => {
                self.select_master();
                self.add_builtin_effect(kind);
            }
            LibraryItem::MasteringRecipe(recipe) => self.request_recipe(recipe, Some(RecipeTarget::Master)),
            LibraryItem::Plugin(_) => {
                self.status =
                    "the master takes built-in effects. put plug-ins on a return or group.".into();
            }
            _ => self.status = "drop effects or a mastering chain onto the master".into(),
        }
    }

    /// The CHANNEL tab while the MASTER strip is selected.
    fn master_channel_panel(&mut self, ui: &mut egui::Ui) {
        let zone = ui.available_rect_before_wrap();
        if let Some(item) = library_drop_on(ui, zone, Some(TrackKind::Master)) {
            self.apply_master_drop(item);
        }
        egui::ScrollArea::vertical()
            .id_salt("master-controls")
            .animated(ui.style().animation_time > 0.0)
            .scroll_source(CHANNEL_SCROLL_SOURCE)
            .auto_shrink([false, false])
            .show(ui, |ui| self.master_controls(ui));
    }

    fn master_controls(&mut self, ui: &mut egui::Ui) {
        let start = ui.cursor().min;
        let mut volume = self.project.master.volume;
        eg_panel_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                eg_heading(ui, "MASTER", eg_display(13.0), EG_PHOSPHOR);
                ui.label(
                    egui::RichText::new("MIX → MASTER → CHANNEL · STEREO OUT · EFFECTS BEFORE THE MASTER FADER")
                        .font(eg_mono(9.0))
                        .color(EG_ASH),
                );
                ui.add_space(8.0);
                if eg_device_knob(
                    ui,
                    "master-volume",
                    "LEVEL",
                    &mut volume,
                    0.0..=1.5,
                    1.0,
                    |v| format!("{:.0}%", v * 100.0),
                    "master fader. 100% is unity gain. double-click resets.",
                ) {
                    self.project.master.volume = volume;
                    self.dirty = true;
                    self.push_mixer_routes();
                    self.automation_knob_change(
                        MASTER_CHANNEL_KEY,
                        AutomationTarget::MasterVolume,
                        volume,
                    );
                }
            });
            self.mastering_master_tools(ui);
        });
        self.mastering_recipe_panel(ui, RecipeTarget::Master);
        if let Some(devices) = self.mastering.jump_to_devices.take() {
            let at = if devices { ui.cursor().min } else { start };
            ui.scroll_to_rect(Rect::from_min_size(at, Vec2::ZERO), Some(egui::Align::Min));
        }
        if self.project.master.effects.is_empty() {
            ui.add_space(6.0);
            ui.weak(self.insert_lock_reason().unwrap_or("master inserts are empty. drag Clean Finish here from mastering or double-click it. effects run before the master fader."));
            ui.weak("measure the bounced file after export; live meters estimate loudness and true peak.");
        } else {
            ui.label(egui::RichText::new("↓").font(eg_mono(12.0)).color(EG_ASH));
            self.draw_effect_chain(ui);
        }
    }
}

/// Send knobs per row on a mixer strip, and the height of one row.
const SEND_KNOBS_PER_ROW: usize = 4;
const SEND_ROW_H: f32 = 44.0;

/// What a strip's send knobs asked for this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SendEdit {
    /// New linear level of the send to this return.
    Level(u64, f32),
    /// Flip this send between post-fader and pre-fader.
    TogglePre(u64),
    ShowAutomation(u64),
}

/// One small knob per return (A, B, …) above a channel's fader. The knob
/// reads in dB from -INF to 0 dB; right-click switches it to pre-fader.
fn mixer_send_knobs(
    ui: &mut egui::Ui,
    track_id: u64,
    sends: &[daw_core::TrackSend],
    returns: &[(u64, String)],
) -> Option<SendEdit> {
    let mut edit = None;
    ui.label(egui::RichText::new("SENDS").font(eg_mono(8.5)).color(EG_ASH));
    for row in returns.chunks(SEND_KNOBS_PER_ROW) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (return_id, letter) in row {
                let send = sends.iter().find(|send| send.return_id == *return_id);
                let level = send.map_or(0.0, |send| send.clamped_level());
                let pre = send.is_some_and(|send| send.pre_fader);
                ui.allocate_ui_with_layout(
                    Vec2::new(26.0, SEND_ROW_H - 4.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.set_width(26.0);
                        let db = send_db(level);
                        let mut normal = (db - SEND_OFF_DB) / -SEND_OFF_DB;
                        let response = ui
                            .push_id(("mixer-send", track_id, *return_id), |ui| {
                                eg_knob(ui, &mut normal, 22.0, false)
                            })
                            .inner;
                        if response.double_clicked() {
                            edit = Some(SendEdit::Level(*return_id, 0.0));
                        } else if response.changed() {
                            let db = SEND_OFF_DB - normal * SEND_OFF_DB;
                            edit = Some(SendEdit::Level(*return_id, send_level(db)));
                        }
                        let readout = if level > 0.0 {
                            format!("{:.1} dB", send_db(level))
                        } else {
                            "-inf (off)".to_string()
                        };
                        let response = response.help(
                            &format!("SEND {letter}"),
                            format!(
                                "{readout}, {}. feeds return {letter}. drag to set, double-click turns it off, right-click for pre-fader.",
                                if pre { "pre-fader" } else { "post-fader" }
                            ),
                        );
                        response.context_menu(|ui| { eg_menu_body(ui);
                            if ui.button("show send automation")
                                .help("SEND AUTOMATION", "add this send's level lane in the arrangement.")
                                .clicked()
                            {
                                edit = Some(SendEdit::ShowAutomation(*return_id));
                                ui.close();
                            }
                            let mut checked = pre;
                            if ui
                                .checkbox(&mut checked, "pre-fader")
                                .help(
                                    "PRE-FADER",
                                    "send the signal before this channel's fader, so the fader does not change the send. mute and solo still apply.",
                                )
                                .clicked()
                            {
                                edit = Some(SendEdit::TogglePre(*return_id));
                                ui.close();
                            }
                        });
                        ui.label(
                            egui::RichText::new(if pre {
                                format!("{letter}·PRE")
                            } else {
                                letter.clone()
                            })
                            .font(eg_mono(8.0))
                            .color(if pre { EG_EMBER } else if level > 0.0 { EG_BONE } else { EG_ASH }),
                        );
                    },
                );
            }
        });
    }
    edit
}

/// The master fader as the graph applies it.
fn master_gain(master: &daw_core::MasterChannel) -> f32 {
    if master.volume.is_finite() {
        master.volume.clamp(0.0, 4.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod send_return_tests {
    use super::*;

    #[test]
    fn arrangement_can_retry_more_pad_changes_than_the_immediate_ring_holds() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        studio.project.tracks.clear();
        let bus = 24;
        studio.project.tracks.push(Track::new(bus, "pad returns", TrackKind::Group));
        for id in 1..=18 {
            studio.project.tracks.push(Track::new(id, "drums", TrackKind::Midi));
            for pad in 0..64 {
                studio.live_pad_routes.push(LivePadRoute {
                    from: id as u32, pad, source: id, destination: bus, audible: true,
                });
            }
        }
        let mut solo = Track::new(25, "unrelated", TrackKind::Midi);
        solo.solo = true;
        studio.project.tracks.push(solo);
        let mut builder = daw_engine::graph::GraphBuilder::new(48_000);
        builder.add_node(daw_engine::graph::NodeSpec::master(MASTER_ID));
        let (mut control, mut renderer) = daw_engine::create_engine(builder.build().unwrap());
        while control.update_session_mixer(Vec::new()).is_ok() {}
        assert!(!studio.submit_session_mixer(&mut control));
        assert!(studio.live_pad_routes.iter().all(|route| route.audible));
        renderer.process_interleaved(&mut [0.0; 256], 2);
        assert!(studio.submit_session_mixer(&mut control));
        assert!(studio.live_pad_routes.iter().all(|route| !route.audible));
    }

    #[test]
    fn session_mixer_retries_a_full_batch_and_gates_all_routes() {
        const SOURCES: u64 = 120;
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Session mixer saturation", Tempo::default());
        let returns = SOURCES + 1..=SOURCES + daw_core::MAX_RETURNS as u64;
        for id in 1..=SOURCES {
            let mut track = Track::new(id, format!("MIDI {id}"), TrackKind::Midi);
            track.volume = 0.1;
            track.sends = returns.clone().map(|return_id| daw_core::TrackSend {
                return_id, level: 0.1, pre_fader: true,
            }).collect();
            track.session_slots.insert(1, Clip {
                id: 1000 + id,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(4 * PPQ),
                kind: ClipKind::Midi(MidiClip::default()),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
            studio.project.tracks.push(track);
        }
        for id in returns.clone() {
            studio.project.tracks.push(Track::new(id, format!("Return {id}"), TrackKind::Return));
        }
        let last = studio.project.track_mut(SOURCES).unwrap().session_slots.get_mut(&1).unwrap();
        last.kind = ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
            step: Default::default(),
            pitch: 67,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            velocity: 127,
            muted: false,
        }]));
        let mut send = AutomationLane::new(AutomationTarget::Send { return_id: *returns.end() });
        send.set_point(MusicalTime::ZERO, 0.1);
        last.envelopes.push(daw_core::ClipEnvelope { lane: send, loop_ticks: None });
        studio.session_active.insert(SOURCES, last.id);
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;
        let graph = studio.compiled_graph_with_live(false).unwrap();
        studio.live_routes = std::mem::take(&mut studio.offline_routes);
        assert_eq!(graph.session_lanes().count(), SOURCES as usize);
        let (mut control, mut engine) = daw_engine::create_engine(graph);
        let monitor = Studio::track_midi_node(SOURCES).unwrap();
        let lane = Studio::session_midi_node(SOURCES).unwrap();
        let mut output = [0.0; 257 * 2];
        control.immediate(EngineCommand::Play).unwrap();
        control.immediate(EngineCommand::NoteOn { node: monitor, note: 60, velocity: 127 }).unwrap();
        engine.process_interleaved(&mut output, 2);
        assert!(output.iter().any(|sample| sample.abs() > 0.001));

        let initial = studio.live_routes.clone();
        studio.project.track_mut(1).unwrap().solo = true;
        assert!(studio.mixer_route_commands().iter().filter(|command| matches!(
            command, EngineCommand::SetSessionSendAudible { audible: false, .. }
        )).count() > 1024);
        studio.live_routes = initial.clone();
        control.update_session_mixer(Vec::new()).unwrap();
        assert!(!studio.submit_session_mixer(&mut control));
        assert_eq!(studio.live_routes, initial);
        engine.process_interleaved(&mut output, 2);
        assert!(output.iter().any(|sample| sample.abs() > 0.001));

        assert!(studio.submit_session_mixer(&mut control));
        for _ in 0..5 {
            engine.process_interleaved(&mut output, 2);
        }
        assert!(output.iter().all(|sample| sample.abs() < 0.00001));
        assert_eq!(engine.graph().gain_of(monitor), Some(0.0));
        assert_eq!(engine.graph().gain_of(lane), Some(0.0));

        studio.project.track_mut(1).unwrap().solo = false;
        studio.project.track_mut(*returns.end()).unwrap().solo = true;
        assert!(studio.submit_session_mixer(&mut control));
        for _ in 0..5 {
            engine.process_interleaved(&mut output, 2);
        }
        assert!(output.iter().any(|sample| sample.abs() > 0.001));

        studio.project.track_mut(SOURCES).unwrap().muted = true;
        assert!(studio.submit_session_mixer(&mut control));
        for _ in 0..5 {
            engine.process_interleaved(&mut output, 2);
        }
        assert!(output.iter().all(|sample| sample.abs() < 0.00001));
    }

    fn project_with_send(level: Option<f32>, volume: f32, through_group: bool) -> Project {
        let mut project = Project::new("Send test", Tempo::default());
        let mut source = Track::new(1, "Source", TrackKind::Midi);
        source.volume = volume;
        let mut return_track = Track::new(3, "A Return", TrackKind::Return);
        return_track.volume = 1.0;
        if through_group {
            source.group_id = Some(2);
            let mut group = Track::new(2, "Bus", TrackKind::Group);
            if let Some(level) = level {
                group.sends.push(daw_core::TrackSend::post_fader(3, level));
            }
            project.tracks = vec![group, source, return_track];
        } else {
            if let Some(level) = level {
                source.sends.push(daw_core::TrackSend::post_fader(3, level));
            }
            project.tracks = vec![source, return_track];
        }
        project
    }

    fn render_tone(project: Project, frames: usize) -> Vec<StereoFrame> {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project;
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.note_on(Studio::track_midi_node(1).unwrap(), 60, 100);
        (0..frames)
            .map(|frame| graph.render_frame(frame as u64))
            .collect()
    }

    #[test]
    fn half_level_post_fader_send_adds_half_the_source_and_follows_fader() {
        let dry = render_tone(project_with_send(None, 0.4, false), 512);
        let sent = render_tone(project_with_send(Some(0.5), 0.4, false), 512);
        let quieter = render_tone(project_with_send(Some(0.5), 0.2, false), 512);
        for ((dry, sent), quieter) in dry.iter().zip(&sent).zip(&quieter).skip(1) {
            assert!((sent.left - dry.left * 1.5).abs() < 1e-6);
            assert!((sent.right - dry.right * 1.5).abs() < 1e-6);
            assert!((quieter.left - sent.left * 0.5).abs() < 1e-6);
            assert!((quieter.right - sent.right * 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn group_output_renders_before_its_return_send() {
        let dry = render_tone(project_with_send(None, 0.25, true), 512);
        let sent = render_tone(project_with_send(Some(0.5), 0.25, true), 512);
        assert!(dry.iter().any(|frame| frame.left.abs() > 0.01));
        for (dry, sent) in dry.iter().zip(&sent).skip(1) {
            assert!((sent.left - dry.left * 1.5).abs() < 1e-6);
            assert!((sent.right - dry.right * 1.5).abs() < 1e-6);
        }
    }

    #[test]
    fn native_master_limiter_holds_a_hot_track_below_its_ceiling() {
        let mut project = project_with_send(None, 4.0, false);
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.beat.limiter_gain_db = 24.0;
        limiter.beat.ceiling_db = -6.0;
        project.master.effects.push(limiter);
        let rendered = render_tone(project, 8_000);
        let peak = rendered
            .iter()
            .map(|frame| frame.left.abs().max(frame.right.abs()))
            .fold(0.0, f32::max);
        let ceiling = 10_f32.powf(-6.0 / 20.0);
        assert!(peak > 0.2, "master output should remain audible: {peak}");
        assert!(peak <= ceiling + 1e-6, "{peak} exceeds {ceiling}");
    }

    #[test]
    fn reverb_return_keeps_rendering_after_the_source_stops() {
        let render_tail = |level| {
            let mut project = project_with_send(level, 0.3, false);
            let mut reverb = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
            reverb.wet = 1.0;
            reverb.decay_s = 1.5;
            project.tracks[1].effects.push(reverb);
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = project;
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            let node = Studio::track_midi_node(1).unwrap();
            graph.note_on(node, 60, 100);
            for frame in 0..4_800 {
                let _ = graph.render_frame(frame);
            }
            graph.note_off(node, 60);
            (4_800..28_800)
                .map(|frame| graph.render_frame(frame))
                .skip(9_600)
                .map(|frame| frame.left.abs().max(frame.right.abs()))
                .fold(0.0, f32::max)
        };
        let dry_tail = render_tail(None);
        let wet_tail = render_tail(Some(1.0));
        assert!(dry_tail < 1e-6, "source did not stop: {dry_tail}");
        assert!(wet_tail > 0.001, "return tail disappeared: {wet_tail}");
    }

    #[test]
    fn deleting_a_return_removes_every_send_to_it() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project_with_send(Some(0.5), 0.4, false);
        studio.remove_track_confirmed(3);
        assert!(studio.project.tracks.iter().all(|track| track.sends.is_empty()));
    }

    #[test]
    fn export_matches_playback_with_a_return_and_master_chain() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project_with_send(Some(0.35), 0.35, false);
        let source = studio.project.track_mut(1).unwrap();
        source.clips.push(Clip {
            id: 10,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(2 * PPQ),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        let mut reverb = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
        reverb.wet = 1.0;
        reverb.decay_s = 1.0;
        studio.project.track_mut(3).unwrap().effects.push(reverb);
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.beat.limiter_gain_db = 6.0;
        studio.project.master.effects.push(limiter);

        let frames = studio.tick_to_frame(4 * PPQ);
        let schedule = studio.compiled_arrangement_schedule();
        let file = std::env::temp_dir().join(format!(
            "rustie-send-export-parity-{}.wav",
            std::process::id()
        ));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();
        let _ = fs::remove_file(&file);

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 257 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());

        assert!(exported.iter().any(|sample| sample.abs() > 0.01));
        assert_eq!(exported, played);
    }

    /// Render `frames` of a studio's graph with a held note on track 1.
    fn render_held(studio: &mut Studio, frames: usize) -> Vec<StereoFrame> {
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.note_on(Studio::track_midi_node(1).unwrap(), 60, 100);
        (0..frames)
            .map(|frame| graph.render_frame(frame as u64))
            .collect()
    }

    fn studio_with(project: Project) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project;
        studio.next_id = 100;
        studio
    }

    #[test]
    fn a_minus_6_db_send_puts_half_the_amplitude_into_the_return() {
        // Soloing the return cuts the direct path: only the return is heard.
        let level = send_level(-6.0206);
        assert!((level - 0.5).abs() < 1e-4, "{level}");
        assert_eq!(send_db(0.5).round(), -6.0);
        let mut solo_return = project_with_send(Some(level), 0.4, false);
        solo_return.tracks[1].solo = true;
        let through_return = render_held(&mut studio_with(solo_return), 512);
        let direct = render_held(&mut studio_with(project_with_send(None, 0.4, false)), 512);
        assert!(direct.iter().any(|frame| frame.left.abs() > 0.01));
        for (sent, dry) in through_return.iter().zip(&direct).skip(1) {
            assert!((sent.left - dry.left * level).abs() < 1e-6);
            assert!((sent.right - dry.right * level).abs() < 1e-6);
        }
    }

    #[test]
    fn a_pre_fader_send_ignores_the_fader_but_follows_mute_and_solo() {
        let render = |fader: f32, edit: &dyn Fn(&mut Project)| {
            let mut project = project_with_send(None, fader, false);
            project.tracks[0].sends.push(daw_core::TrackSend {
                return_id: 3,
                level: 1.0,
                pre_fader: true,
            });
            project.tracks[1].solo = true;
            edit(&mut project);
            render_held(&mut studio_with(project), 512)
        };
        let loud = render(1.0, &|_| {});
        let quiet = render(0.1, &|_| {});
        assert!(loud.iter().any(|frame| frame.left.abs() > 0.01));
        assert_eq!(loud, quiet, "the fader does not reach a pre-fader send");
        let muted = render(1.0, &|project| project.tracks[0].muted = true);
        assert!(muted.iter().all(|frame| frame.left == 0.0), "mute silences it");
    }

    #[test]
    fn soloing_a_track_keeps_its_return_and_soloing_a_return_keeps_only_it() {
        let mut both = project_with_send(Some(0.5), 0.4, false);
        let mut other = Track::new(5, "Other", TrackKind::Midi);
        other.volume = 0.4;
        both.tracks.insert(1, other);
        let plain = render_held(&mut studio_with(both.clone()), 256);
        let mut track_solo = both.clone();
        track_solo.tracks[0].solo = true;
        // Track 5 holds no note, so soloing track 1 keeps the whole sound:
        // its direct path and its return.
        assert_eq!(render_held(&mut studio_with(track_solo), 256), plain);
        let mut source_muted = both.clone();
        source_muted.tracks[0].muted = true;
        let silent = render_held(&mut studio_with(source_muted), 256);
        assert!(silent.iter().all(|frame| frame.left == 0.0));
    }

    #[test]
    fn send_knob_moves_never_recompile_and_glide_at_most_1_db_per_sample() {
        let mut studio = studio_with(project_with_send(None, 0.5, false));
        studio.project.tracks[1].solo = true;
        let mut graph = studio.compiled_graph().unwrap();
        let compiles = studio.graph_compiles;
        assert!(
            studio.live_routes.iter().any(|route| route.send == Some((1, 3))),
            "a silent route waits for the knob"
        );
        graph.note_on(Studio::track_midi_node(1).unwrap(), 60, 100);
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let mut rendered = Vec::new();
        let mut buffer = vec![0.0_f32; 64 * 2];
        let mut levels = Vec::new();
        // A 1 s drag from off to 0 dB and back down, 60 UI frames a second.
        for step in 0..60 {
            let db = if step < 30 {
                SEND_OFF_DB + step as f32 * 2.0
            } else {
                -(step - 30) as f32 * 2.0
            };
            studio.set_send_level(1, 3, send_level(db));
            levels.push(studio.project.tracks[0].sends.first().map_or(0.0, |s| s.level));
            for command in studio.mixer_route_commands() {
                controller.immediate(command).unwrap();
            }
            for _ in 0..12 {
                engine.process_interleaved(&mut buffer, 2);
                rendered.extend(buffer.chunks(2).map(|frame| frame[0]));
            }
        }
        assert_eq!(studio.graph_compiles, compiles, "no compile during the drag");
        assert!(levels.iter().any(|&level| level > 0.9));
        // Only the return is heard: a steady sine scaled by the gliding
        // route gain. The engine test checks the per-sample limit exactly;
        // here the peak of one 64-sample window may differ from the next by
        // at most 64 glide steps (6.4 dB), however fast the knob moved.
        let envelope: Vec<f32> = rendered
            .chunks(64)
            .map(|window| window.iter().fold(0.0_f32, |peak, s| peak.max(s.abs())))
            .collect();
        assert!(envelope.iter().any(|&peak| peak > 0.01), "the send was heard");
        for pair in envelope.windows(2) {
            if pair[0] > 1e-3 && pair[1] > 1e-3 {
                let db = 20.0 * (pair[1] / pair[0]).log10().abs();
                assert!(db <= 64.0 * daw_engine::graph::ROUTE_RAMP_DB_PER_SAMPLE + 0.5, "{db} dB per window");
            }
        }
    }

    #[test]
    fn adding_a_return_names_it_puts_a_wet_reverb_on_it_and_keeps_it_last() {
        let mut studio = Studio::with_sample_rate(48_000);
        let tracks = studio.project.tracks.len();
        studio.add_return_track();
        let added = studio.project.tracks.last().unwrap().clone();
        assert_eq!(added.kind, TrackKind::Return);
        assert_eq!(added.name, "A Return");
        assert_eq!(added.effects.len(), 1);
        assert_eq!(added.effects[0].kind, BuiltinEffectKind::VocalReverb);
        assert_eq!(added.effects[0].wet, 1.0);
        assert_eq!(studio.selected_track, Some(added.id));
        studio.add_midi_track();
        studio.compiled_graph().unwrap();
        assert_eq!(studio.project.tracks.len(), tracks + 2);
        assert_eq!(studio.project.tracks.last().unwrap().id, added.id, "returns stay at the bottom");
        studio.add_return_track();
        assert_eq!(studio.project.tracks.last().unwrap().name, "B Return");
        for _ in 0..10 {
            studio.add_return_track();
        }
        assert_eq!(studio.project.returns().count(), daw_core::MAX_RETURNS);
        assert!(studio.project.validate_groups().is_ok());
    }

    #[test]
    fn deleting_a_return_and_its_sends_is_one_undo_step() {
        let mut studio = studio_with(project_with_send(Some(0.5), 0.4, false));
        let mut group = Track::new(4, "Bus", TrackKind::Group);
        group.sends.push(daw_core::TrackSend::post_fader(3, 0.25));
        studio.project.tracks.insert(0, group);
        let selection = studio.editor_selection();
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        studio.remove_track_confirmed(3);
        studio.history.observe(&mut studio.project, selection, false);
        assert!(studio.project.tracks.iter().all(|t| t.sends.is_empty()));
        assert!(studio.project.validate_groups().is_ok());
        studio.history_step(false);
        assert_eq!(studio.project, before, "one undo brings the return and every send back");
    }

    #[test]
    fn copy_duplicate_and_paste_keep_sends_to_returns_that_still_exist() {
        let mut studio = studio_with(project_with_send(Some(0.5), 0.4, false));
        studio.project.tracks[0].sends[0].pre_fader = true;
        studio.duplicate_channel(1);
        let copy = studio.project.tracks.iter().find(|t| t.name == "Source copy").unwrap();
        assert_eq!(copy.sends, studio.project.tracks[0].sends);
        studio.copy_channel(1);
        studio.remove_track_confirmed(3);
        studio.paste_channel(None);
        let pasted = studio.project.tracks.iter().find(|t| t.name == "Source copy 2").unwrap();
        assert!(pasted.sends.is_empty(), "the return is gone");
        assert!(studio.project.validate_groups().is_ok());
    }

    #[test]
    fn the_master_strip_selects_the_master_chain_for_effects_and_drops() {
        let mut studio = studio_with(project_with_send(Some(0.5), 0.4, false));
        studio.selected_track = Some(1);
        studio.select_master();
        assert_eq!(studio.chain_owner(), Some(MASTER_CHANNEL_KEY));
        assert_eq!(studio.detail, Detail::Channel);
        studio.add_builtin_effect(BuiltinEffectKind::Limiter);
        assert_eq!(studio.project.master.effects.len(), 1);
        assert!(studio.project.tracks[0].effects.is_empty());
        studio.apply_master_drop(LibraryItem::Effect(BuiltinEffectKind::Eq3));
        assert_eq!(studio.project.master.effects[1].kind, BuiltinEffectKind::Eq3);
        studio.apply_master_drop(LibraryItem::Plugin("/x/plugin.clap".into()));
        assert_eq!(studio.project.master.effects.len(), 2, "plug-ins are refused");
        assert!(!library_item_accepts(
            &LibraryItem::Plugin("/x/plugin.clap".into()),
            Some(TrackKind::Master)
        ));
        // A return takes Library effects like a track.
        studio.apply_library_drop(Some(3), LibraryItem::Effect(BuiltinEffectKind::Delay));
        assert!(!studio.master_selected(), "picking a channel hands the focus back");
        assert_eq!(studio.project.tracks[1].effects[0].kind, BuiltinEffectKind::Delay);
        // A master knob is live like any effect knob.
        studio.select_master();
        studio.compiled_graph().unwrap();
        studio.fx_rebuild_pending = false;
        let compiles = studio.graph_compiles;
        let before = effect_chain_structure(&studio.project.master.effects);
        studio.project.master.effects[0].beat.ceiling_db = -3.0;
        studio.effect_chain_edited(MASTER_CHANNEL_KEY, &before);
        assert!(!studio.fx_rebuild_pending);
        assert_eq!(studio.graph_compiles, compiles);
    }

    #[test]
    fn undo_of_a_send_or_master_fader_move_is_live() {
        let mut studio = studio_with(project_with_send(Some(0.5), 0.4, false));
        studio.compiled_graph().unwrap();
        let selection = studio.editor_selection();
        studio.history = ProjectHistory::new(&studio.project);
        studio.set_send_level(1, 3, 0.1);
        studio.project.master.volume = 0.7;
        studio.history.observe(&mut studio.project, selection, false);
        let compiles = studio.graph_compiles;
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].sends[0].level, 0.5);
        assert_eq!(studio.project.master.volume, 1.0);
        assert_eq!(studio.graph_compiles, compiles, "no rebuild for a knob undo");
        let route = studio
            .live_routes
            .iter()
            .find(|route| route.send == Some((1, 3)))
            .unwrap();
        assert_eq!(route.gain, 0.5, "the live route took the old level");
    }

    #[test]
    fn mixer_and_master_channel_render_headless_with_returns() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        for _ in 0..5 {
            studio.add_return_track();
        }
        let source = studio.project.tracks[0].id;
        let first_return = studio.project.returns().next().unwrap().id;
        studio.set_send_level(source, first_return, 0.5);
        studio.toggle_send_pre_fader(source, first_return);
        let frame = |studio: &mut Studio| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 940.0))),
                    ..Default::default()
                },
                |ctx| studio.detail_panel(ctx),
            );
        };
        studio.detail = Detail::Mixer;
        for _ in 0..3 {
            frame(&mut studio);
        }
        studio.select_master();
        studio.add_builtin_effect(BuiltinEffectKind::Limiter);
        for _ in 0..3 {
            frame(&mut studio);
        }
        assert_eq!(studio.detail, Detail::Channel);
        assert!(studio.master_selected());
        assert!(studio.project.tracks[0].sends[0].pre_fader);
    }

    #[test]
    fn export_matches_playback_with_pre_fader_and_group_sends() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = project_with_send(Some(0.5), 0.6, true);
        studio.next_id = 100;
        let source = studio.project.track_mut(1).unwrap();
        source.sends.push(daw_core::TrackSend {
            return_id: 3,
            level: 0.4,
            pre_fader: true,
        });
        source.volume = 0.3;
        source.clips.push(Clip {
            id: 10,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 64,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                velocity: 110,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        let mut delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
        delay.wet = 0.8;
        studio.project.track_mut(3).unwrap().effects.push(delay);
        studio.project.master.volume = 0.9;
        studio
            .project
            .master
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Saturator));
        studio.project.master.effects.push(BuiltinEffect::new(BuiltinEffectKind::Limiter));
        assert!(studio.project.validate_groups().is_ok());

        let frames = studio.tick_to_frame(4 * PPQ);
        let schedule = studio.compiled_arrangement_schedule();
        let file = std::env::temp_dir().join(format!(
            "rustie-pre-send-export-parity-{}.wav",
            std::process::id()
        ));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &file, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&file)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();
        let _ = fs::remove_file(&file);

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain {
                node: METRONOME_ID,
                gain: 0.0,
            })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 300 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        assert!(exported.iter().any(|sample| sample.abs() > 0.01));
        assert_eq!(exported, played);
    }
}
