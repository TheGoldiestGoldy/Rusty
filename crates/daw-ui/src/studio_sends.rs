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

use super::*;

/// One route of the playing graph that mixer controls move live.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LiveRoute {
    pub(super) from: u32,
    pub(super) to: u32,
    /// `(track, return)` for a send; `None` for a channel's direct path to
    /// the master (cut while only a return is soloed).
    pub(super) send: Option<(u64, u64)>,
    /// The audio track whose live input this route carries into a track that
    /// taps it. Open only while that track's MON is on.
    pub(super) tap_source: Option<u64>,
    /// The gain the graph has now: compiled, or last sent.
    pub(super) gain: f32,
    pub(super) pre_fader: bool,
    pub(super) automation_audible: Option<bool>,
    pub(super) session_audible: Option<bool>,
}

#[derive(Clone, Copy)]
pub(super) struct LivePadRoute {
    pub(super) from: u32,
    pub(super) pad: u8,
    pub(super) source: u64,
    pub(super) destination: u64,
    pub(super) audible: bool,
}

impl LiveRoute {
    pub(super) fn send_lane(self, project: &Project) -> Option<&AutomationLane> {
        let (track_id, return_id) = self.send?;
        let track = project.tracks.iter().find(|track| track.id == track_id)?;
        track.automation.iter().find(|lane| {
            lane.enabled
                && !lane.points.is_empty()
                && lane.target == AutomationTarget::Send { return_id }
        })
    }

    pub(super) fn send_audible(self, project: &Project, monitors: &InputMonitors) -> bool {
        if !self.pre_fader {
            return true;
        }
        let Some((track_id, _)) = self.send else {
            return true;
        };
        project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| {
                project.pre_fader_send_audible(track)
                    && (track.kind != TrackKind::Audio
                        || monitors.live(track)
                        || Studio::monitor_node(track_id).ok() != Some(self.from))
            })
    }
}
/// Audio, MIDI and group channels send; returns and the master never do, so
/// sends cannot loop.
pub(super) fn sends_to_returns(kind: TrackKind) -> bool {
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
pub(super) fn return_letter(name: &str, index: usize) -> String {
    match name.split_once(' ') {
        Some((letter, "Return")) if letter.chars().count() == 1 => letter.to_uppercase(),
        _ => format!("{}", index + 1),
    }
}

impl Studio {
    pub(super) fn defer_session_mixer_update(&mut self) -> bool {
        if self.driver.is_some()
            && ((self.playing && self.playback_view == View::Session)
                || !self.live_pad_routes.is_empty())
        {
            self.session_mixer_pending = true;
            return true;
        }
        false
    }

    pub(super) fn flush_session_mixer(&mut self) {
        if !self.session_mixer_pending {
            return;
        }
        let Some(mut driver) = self.driver.take() else {
            return;
        };
        let sent = self.submit_session_mixer(driver.controller());
        self.driver = Some(driver);
        self.session_mixer_pending = !sent;
    }

    pub(super) fn submit_session_mixer(&mut self, controller: &mut daw_engine::Controller) -> bool {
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
    pub(super) fn send_route_gain(
        project: &Project,
        monitors: &InputMonitors,
        track: &Track,
        return_id: u64,
        node: u32,
    ) -> f32 {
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
    pub(super) fn push_mixer_routes(&mut self) {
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
    pub(super) fn mixer_route_commands(&mut self) -> Vec<EngineCommand> {
        let cut = self.project.direct_outputs_cut();
        let master_automated = self.playing
            && self.playback_view == View::Arrangement
            && self
                .schedule
                .curves()
                .iter()
                .any(|curve| curve.node == MASTER_ID && curve.param == AutomationParam::Gain);
        let mut commands = Vec::new();
        if !master_automated {
            commands.push(EngineCommand::RampGain {
                node: MASTER_ID,
                target_gain: master_gain(&self.project.master),
                duration_frames: 128,
            });
        }
        for route in &mut self.live_routes {
            if self.playing
                && self.playback_view == View::Session
                && route.send.is_some()
                && route.pre_fader
            {
                let audible = route.send_audible(&self.project, &self.input_monitors);
                if route.session_audible != Some(audible) {
                    commands.push(EngineCommand::SetSessionSendAudible {
                        from: route.from,
                        to: route.to,
                        audible,
                    });
                    route.session_audible = Some(audible);
                }
            }
            if self.playing
                && self.playback_view == View::Arrangement
                && self.schedule.curves().iter().any(|curve| {
                    curve.node == route.from
                        && curve.param == AutomationParam::Send { to: route.to }
                })
            {
                let audible = route.send_audible(&self.project, &self.input_monitors);
                if route.pre_fader && route.automation_audible != Some(audible) {
                    commands.push(EngineCommand::GateRoute {
                        from: route.from,
                        to: route.to,
                        audible,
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
                        Self::send_route_gain(
                            &self.project,
                            &self.input_monitors,
                            track,
                            return_id,
                            route.from,
                        )
                    }),
                None if route.tap_source.is_some() => {
                    f32::from(self.project.tracks.iter().any(|track| {
                        Some(track.id) == route.tap_source && self.input_monitors.live(track)
                    }))
                }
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
            let source = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == route.source);
            let destination = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == route.destination);
            let audible = source
                .zip(destination)
                .is_some_and(|(source, destination)| {
                    self.project.drum_pad_output_audible(source, destination)
                });
            if audible != route.audible {
                commands.push(EngineCommand::SetDrumPadOutputGain {
                    from: route.from,
                    pad: route.pad,
                    gain: f32::from(audible),
                });
                route.audible = audible;
            }
        }
        commands
    }

    /// Set one send. Live: no recompile, the route glides to the new level.
    pub(super) fn set_send_level(&mut self, track_id: u64, return_id: u64, level: f32) {
        let level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        if !sends_to_returns(track.kind) {
            return;
        }
        let index = track
            .sends
            .iter()
            .position(|send| send.return_id == return_id);
        if index.is_none() && level <= 0.0 {
            return;
        }
        self.edit_project(|project| {
            let Some(track) = project.track_mut(track_id) else {
                return;
            };
            match index {
                // An off post-fader send is no send at all.
                Some(index) if level == 0.0 && !track.sends[index].pre_fader => {
                    track.sends.remove(index);
                }
                Some(index) => track.sends[index].level = level,
                None => track
                    .sends
                    .push(daw_core::TrackSend::post_fader(return_id, level)),
            }
        });
        self.automation_knob_change(track_id, AutomationTarget::Send { return_id }, level);
        self.push_mixer_routes();
    }

    /// Switch one send between post-fader and pre-fader. The route changes
    /// shape, so the graph rebuilds (other nodes keep their state).
    pub(super) fn toggle_send_pre_fader(&mut self, track_id: u64, return_id: u64) {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        if !sends_to_returns(track.kind) {
            return;
        }
        self.edit_project(|project| {
            let Some(track) = project.track_mut(track_id) else {
                return;
            };
            match track
                .sends
                .iter()
                .position(|send| send.return_id == return_id)
            {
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
        });
        self.restart_for_edit();
    }

    /// Mixer header and track menus: a new return below every track, with
    /// VOCAL REVERB fully wet, selected so its chain shows at once.
    pub(super) fn add_return_track(&mut self) {
        if self.audio_take_present() || self.midi_take_present() {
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
        self.edit_project(|project| {
            project.tracks.push(channel);
            project.keep_returns_last();
        });
        self.selected_track = Some(id);
        self.selected_tracks = vec![id];
        self.master_focus = None;
        self.status = format!("added {name}. turn a channel's send knob to feed it.");
        self.restart_for_edit();
    }

    /// The MASTER strip was clicked: its chain shows in the CHANNEL tab.
    pub(super) fn select_master(&mut self) {
        self.arrange_drag.held_channel = None;
        self.automation_selected.clear();
        self.master_focus = Some(self.selected_track);
        self.detail = Detail::Channel;
        self.status = "master: channel".into();
    }

    pub(super) fn master_selected(&self) -> bool {
        self.master_focus.is_some()
    }

    /// Whose effect chain the CHANNEL tab and Library clicks act on.
    pub(super) fn chain_owner(&self) -> Option<u64> {
        if self.master_selected() {
            Some(MASTER_CHANNEL_KEY)
        } else {
            self.selected_track
        }
    }

    /// Built-in effects of a track, or of the master for `MASTER_CHANNEL_KEY`.
    pub(super) fn effect_chain(&self, owner: u64) -> Option<&Vec<BuiltinEffect>> {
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

    pub(super) fn effect_chain_mut(&mut self, owner: u64) -> Option<&mut Vec<BuiltinEffect>> {
        if owner == MASTER_CHANNEL_KEY {
            Some(&mut self.project.master.effects)
        } else {
            self.project
                .track_mut(owner)
                .map(|track| &mut track.effects)
        }
    }

    /// A Library item dropped on the MASTER strip or the master's CHANNEL tab.
    pub(super) fn apply_master_drop(&mut self, item: LibraryItem) {
        if matches!(
            &item,
            LibraryItem::Effect(_) | LibraryItem::MasteringRecipe(_)
        ) && let Some(reason) = self.insert_lock_reason()
        {
            self.status = reason.into();
            return;
        }
        if self.audio_take_present() || self.midi_take_present() {
            self.status = "finish the take before changing devices".into();
            return;
        }
        match item {
            LibraryItem::Effect(kind) => {
                self.select_master();
                self.add_builtin_effect(kind);
            }
            LibraryItem::MasteringRecipe(recipe) => {
                self.request_recipe(recipe, Some(RecipeTarget::Master))
            }
            LibraryItem::Plugin(_) => {
                self.status =
                    "the master takes built-in effects. put plug-ins on a return or group.".into();
            }
            _ => self.status = "drop effects or a mastering chain onto the master".into(),
        }
    }

    /// The CHANNEL tab while the MASTER strip is selected.
    pub(super) fn master_channel_panel(&mut self, ui: &mut egui::Ui) {
        let mut dropped = None;
        device_strip(ui, |ui, height| {
            dropped = library_drop_on(ui, ui.max_rect(), Some(TrackKind::Master));
            egui::ScrollArea::both()
                .id_salt("master-strip")
                .animated(ui.style().animation_time > 0.0)
                .scroll_source(CHANNEL_SCROLL_SOURCE)
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
                    ui.horizontal_top(|ui| self.master_strip(ui, height));
                });
        });
        if let Some(item) = dropped {
            self.apply_master_drop(item);
        }
    }

    fn master_strip(&mut self, ui: &mut egui::Ui, height: f32) {
        let jump = self.mastering.jump_to_devices.take();
        let size = Vec2::new(MASTER_BOX_WIDTH, height);
        let (frame, ()) = device_box(ui, "master", size, None, |ui| self.master_controls(ui));
        if jump == Some(false) {
            ui.scroll_to_rect(frame.rect, Some(egui::Align::Min));
        }
        if self.recipe_panel_shown(RecipeTarget::Master) {
            let size = Vec2::new(RECIPE_BOX_WIDTH, height);
            device_box(ui, "recipe", size, None, |ui| {
                self.mastering_recipe_panel(ui, RecipeTarget::Master);
            });
        }
        if self.project.master.effects.is_empty() {
            let size = Vec2::new(260.0, height);
            eg_drop_slot(
                ui,
                size,
                self.insert_lock_reason()
                    .unwrap_or("drop an effect or a mastering chain"),
            );
        } else {
            if jump == Some(true) {
                // Bring the first device to the left edge of the strip.
                let start = Rect::from_min_size(ui.cursor().min, ui.clip_rect().size());
                ui.scroll_to_rect(start, Some(egui::Align::Min));
            }
            self.draw_effect_chain(ui, height);
        }
    }

    fn master_controls(&mut self, ui: &mut egui::Ui) {
        let mut volume = self.project.master.volume;
        device_header(ui, false, false, |ui| {
            ui.label(device_title("MASTER"));
            ui.label(
                egui::RichText::new("mix → effects → master fader · stereo out")
                    .font(eg_mono(9.0))
                    .color(EG_ASH),
            );
        });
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
            self.edit_project(|project| project.master.volume = volume);
            self.push_mixer_routes();
            self.automation_knob_change(MASTER_CHANNEL_KEY, AutomationTarget::MasterVolume, volume);
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("master-tools")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| self.mastering_master_tools(ui));
    }
}

const MASTER_BOX_WIDTH: f32 = 520.0;

/// Send knobs per row on a mixer strip, and the height of one row.
pub(super) const SEND_KNOBS_PER_ROW: usize = 4;
pub(super) const SEND_ROW_H: f32 = 44.0;

/// What a strip's send knobs asked for this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SendEdit {
    /// New linear level of the send to this return.
    Level(u64, f32),
    /// Flip this send between post-fader and pre-fader.
    TogglePre(u64),
    ShowAutomation(u64),
}

/// One small knob per return (A, B, …) above a channel's fader. The knob
/// reads in dB from -INF to 0 dB; right-click switches it to pre-fader.
pub(super) fn mixer_send_knobs(
    ui: &mut egui::Ui,
    track_id: u64,
    sends: &[daw_core::TrackSend],
    returns: &[(u64, String)],
) -> Option<SendEdit> {
    let mut edit = None;
    ui.label(
        egui::RichText::new("SENDS")
            .font(eg_mono(8.5))
            .color(EG_ASH),
    );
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
pub(super) fn master_gain(master: &daw_core::MasterChannel) -> f32 {
    if master.volume.is_finite() {
        master.volume.clamp(0.0, 4.0)
    } else {
        1.0
    }
}

#[cfg(test)]
#[path = "studio_send_return_tests.rs"]
mod send_return_tests;
