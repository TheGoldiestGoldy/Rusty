// SPDX-License-Identifier: GPL-3.0-or-later
// Plug-in parameter cards (launch 02A). A running CLAP/VST3 insert reports
// its parameter list through the isolated worker; the insert's card in the
// CHANNEL tab lists them with a search field. A knob sends normalized values
// through the insert's lock-free ring (never a graph rebuild); the plug-in
// answers with its own value text. The values themselves persist in the
// native state blob, captured when a gesture ends (one undo step), so the
// project never keeps a second copy of them. A wheel burst has no pointer
// release: it stays open while the wheel turns and commits once when idle.

use super::*;

/// Parameter rows the card shows before it scrolls.
const PARAM_ROW_H: f32 = 26.0;
const PARAM_LIST_H: f32 = 236.0;
/// Idle time after the last wheel notch before a wheel burst commits.
const PLUGIN_WHEEL_IDLE: Duration = Duration::from_millis(180);

/// What one parameter row asks for after it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ParamGesture {
    /// The value moved; the gesture is still going.
    Move(u32, f64),
    /// One wheel notch moved the value; the burst commits when idle.
    Wheel(u32, f64),
    /// The value moved and the gesture finished (release, click, reset).
    Commit(u32, f64),
    /// The gesture finished without a further move.
    End(u32),
    /// Right-click → Show automation.
    ShowAutomation(u32),
}

/// One in-flight wheel burst on a plug-in parameter card.
#[derive(Clone, Copy, Debug)]
pub(super) struct WheelParamGesture {
    pub(super) track_id: u64,
    pub(super) index: usize,
    uid: u64,
    pub(super) param_id: u32,
    /// Egui input time (seconds) after which the burst is idle and commits.
    pub(super) deadline: f64,
}

fn wheel_param_gesture_id() -> egui::Id {
    egui::Id::new("plugin-param-wheel-gesture")
}

/// One device's parameter search. Session state, never saved.
#[derive(Debug, Default)]
pub(super) struct ParamSearch {
    text: String,
    /// The field had keyboard focus when it was last drawn.
    focused: bool,
    /// The egui pass that last drew the field.
    shown_pass: u64,
}

/// The search field of one device. Insert uids are unique only within a
/// track, so the track id is part of it; the chain position never is.
fn param_search_id(track_id: u64, uid: u64) -> egui::Id {
    egui::Id::new(("plugin-param-search", track_id, uid))
}

/// The parameter list of one device, keyed like its search field.
fn param_list_id(track_id: u64, uid: u64) -> egui::Id {
    egui::Id::new(("plugin-param-list", track_id, uid))
}

/// What the parameter cards remember between frames. Session state, never saved.
#[derive(Debug, Default)]
pub(super) struct PluginParamUi {
    /// Each device's own search, by (track id, insert uid).
    search: HashMap<(u64, u64), ParamSearch>,
    /// "AUTOMATED" key: list only automated parameters.
    automated_only: bool,
    /// Whether an idle engine may start to load a card's parameters. The app
    /// allows it; headless tests do not.
    autoload: bool,
    /// The (track id, insert index) cards that already started the engine.
    autoload_tried: HashSet<(u64, usize)>,
    /// The parameter moved last on each track: (notice sequence, insert uid,
    /// parameter id).
    last_touch: HashMap<u64, (u64, u64, u32)>,
}

impl PluginParamUi {
    pub(super) fn allow_autoload(&mut self) {
        self.autoload = true;
    }

    #[cfg(test)]
    pub(super) fn forbid_autoload(&mut self) {
        self.autoload = false;
    }

    /// Searches and touches name the old project's devices. The "AUTOMATED"
    /// key and the load attempts belong to the window, so they stay.
    pub(super) fn reset_for_project(&mut self) {
        self.last_touch.clear();
        self.search.clear();
    }

    /// True once per card, when autoload is allowed.
    fn take_autoload(&mut self, track_id: u64, index: usize) -> bool {
        self.autoload && self.autoload_tried.insert((track_id, index))
    }

    /// Forget the searches of devices that left the project.
    fn prune_searches(&mut self, tracks: &[Track]) {
        self.search.retain(|&(track_id, uid), _| {
            tracks.iter().any(|track| {
                track.id == track_id && track.live_inserts.iter().any(|insert| insert.uid == uid)
            })
        });
    }

    /// Remember a touch unless a newer one is already known. False for a late
    /// notice from the same device, which must change nothing.
    fn note_touch(&mut self, track: u64, sequence: u64, uid: u64, id: u32) -> bool {
        if let Some(&(previous, previous_uid, _)) = self.last_touch.get(&track)
            && sequence <= previous
        {
            return previous_uid != uid;
        }
        self.last_touch.insert(track, (sequence, uid, id));
        true
    }

    /// The (insert uid, parameter id) moved last on `track` this session.
    fn last_touch(&self, track: u64) -> Option<(u64, u32)> {
        self.last_touch.get(&track).map(|&(_, uid, id)| (uid, id))
    }
}

impl Studio {
    /// The worker that runs this insert of the track's own chain.
    pub(super) fn running_flat_insert(
        &self,
        track: u64,
        index: usize,
    ) -> Option<&LivePluginRuntime> {
        let model = self.project.tracks.iter().find(|model| model.id == track)?;
        self.running_insert(track, model.live_inserts.get(index)?)
    }

    pub(super) fn running_insert(
        &self,
        track: u64,
        insert: &ClapLiveInsert,
    ) -> Option<&LivePluginRuntime> {
        running_insert(
            &self.live_plugin_runtimes,
            &self.live_plugin_controls,
            track,
            insert,
        )
    }

    /// The nonzero uid of insert `index`, unique within its track. Hand-built
    /// inserts without one get it here.
    fn param_search_uid(&mut self, track_id: u64, index: usize) -> Option<u64> {
        let at = self
            .project
            .tracks
            .iter()
            .position(|track| track.id == track_id)?;
        let inserts = &self.project.tracks[at].live_inserts;
        let uid = inserts.get(index)?.uid;
        // Don't allocate identity sets across the whole song on every card repaint.
        if uid != 0 && inserts.iter().filter(|insert| insert.uid == uid).count() == 1 {
            return Some(uid);
        }
        self.dirty |= self.project.ensure_insert_uids();
        Some(self.project.tracks[at].live_inserts[index].uid)
    }

    /// The control handle of a running insert whose worker is alive.
    pub(super) fn plugin_control(&self, track: u64, index: usize) -> Option<LivePluginControl> {
        let runtime = self.running_flat_insert(track, index)?;
        (!runtime.bridge.is_finished()).then(|| runtime.control.clone())
    }

    pub(super) fn rack_plugin_control(&self, track: u64, uid: u64) -> Option<LivePluginControl> {
        let mut control = None;
        let model = self.project.tracks.iter().find(|model| model.id == track)?;
        for rack in &model.racks {
            rack.visit_plugins(&mut |insert, _instrument| {
                if insert.uid == uid
                    && let Some(runtime) = self.running_insert(track, insert)
                    && !runtime.bridge.is_finished()
                {
                    control = Some(runtime.control.clone());
                }
            });
        }
        control
    }

    /// Poll the worker of each insert. Session lane workers may be
    /// separate instances and must not overwrite the monitor insert's state.
    pub(super) fn poll_native_plugin_edits(&mut self) {
        self.plugin_params.prune_searches(&self.project.tracks);
        let mut touches = Vec::new();
        for track in &self.project.tracks {
            let running = |insert: &ClapLiveInsert| {
                running_insert(
                    &self.live_plugin_runtimes,
                    &self.live_plugin_controls,
                    track.id,
                    insert,
                )
            };
            for (index, insert) in track.live_inserts.iter().enumerate() {
                let Some(runtime) = running(insert) else {
                    continue;
                };
                if runtime.take_notices() {
                    self.dirty = true;
                    self.plugin_starts
                        .state_announced((track.id, insert.uid), runtime);
                }
                if let Some((sequence, id)) = runtime.control.take_touched_notice() {
                    touches.push((sequence, track.id, index, id));
                }
            }
            for rack in &track.racks {
                rack.visit_plugins(&mut |insert, _instrument| {
                    let Some(runtime) = running(insert) else {
                        return;
                    };
                    let at = (track.id, insert.uid);
                    // A rack marks no knob as touched in the song.
                    if runtime.control.take_touched_notice().is_some() {
                        self.plugin_starts.set_by_hand(at);
                    }
                    if !runtime.take_notices() {
                        return;
                    }
                    self.dirty = true;
                    self.plugin_starts.state_announced(at, runtime);
                    self.presets.current.remove(
                        &PresetTarget::Rack {
                            track: track.id,
                            uid: rack.uid,
                        }
                        .key(),
                    );
                });
            }
        }
        for (sequence, track, index, id) in touches {
            self.record_plugin_touch(track, index, sequence, id);
        }
    }

    fn record_plugin_touch(&mut self, track: u64, index: usize, sequence: u64, id: u32) {
        self.dirty |= self.project.ensure_insert_uids();
        self.presets
            .current
            .remove(&(track, (1_u64 << 63) | index as u64));
        if let Some(insert) = self
            .project
            .track_mut(track)
            .and_then(|track| track.live_inserts.get_mut(index))
        {
            self.plugin_starts.set_by_hand((track, insert.uid));
            if !self
                .plugin_params
                .note_touch(track, sequence, insert.uid, id)
            {
                return;
            }
            if insert.last_touched != Some(id) {
                insert.last_touched = Some(id);
                self.dirty = true;
            }
        }
    }

    /// Keep values that moved in running workers before they are replaced.
    pub(super) fn capture_moved_plugin_states(&mut self) {
        let mut moved: Vec<u64> = self
            .live_plugin_runtimes
            .values()
            .filter(|runtime| {
                // Asking a plug-in takes the first mark away, its answer both.
                let moved = runtime.control.with_params(|table| table.dirty);
                moved == Some(true) || runtime.has_announced_state()
            })
            .map(|runtime| runtime.track)
            .collect();
        moved.sort_unstable();
        moved.dedup();
        for track in moved {
            self.capture_live_plugin_states(Some(track));
        }
    }

    pub(super) fn forget_moved_plugin_params(&self) {
        for runtime in self.live_plugin_runtimes.values() {
            runtime.control.take_params_dirty();
        }
    }

    /// Parameter section of a plug-in card: search, list, knobs.
    pub(super) fn plugin_param_section(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        index: usize,
        enabled: bool,
    ) {
        let ctx = ui.ctx().clone();
        self.flush_wheel_gesture(&ctx, false);
        let Some(control) = self.plugin_control(track_id, index) else {
            if !enabled || self.playing || self.audio_take_present() || self.driver.is_some() {
                return;
            }
            // Parameters come from the running plug-in. An idle engine starts
            // once for this card (as a MIDI keyboard would); after that, or
            // when it failed, the key retries.
            if self.plugin_params.take_autoload(track_id, index) {
                self.start_monitor_driver();
                ui.ctx().request_repaint();
            } else if eg_key(
                ui,
                ("plugin-load", track_id, index),
                Vec2::new(150.0, 20.0),
                "LOAD PARAMETERS",
                false,
                EgKeyStyle::Toggle,
            )
            .help(
                "LOAD PARAMETERS",
                "start the plug-in so its parameters show here.",
            )
            .clicked()
            {
                self.go_on_after_engine_loss();
                self.start_monitor_driver();
            }
            return;
        };
        let Some(uid) = self.param_search_uid(track_id, index) else {
            return;
        };
        let search_key = (track_id, uid);
        let search = self
            .plugin_params
            .search
            .get(&search_key)
            .map(|search| search.text.to_lowercase())
            .unwrap_or_default();
        let automated = self.automated_params(track_id, index);
        let automated_only = self.plugin_params.automated_only;
        let Some((loaded, total, rows)) = control.with_params(|table| {
            let rows: Vec<usize> = table
                .params
                .iter()
                .enumerate()
                .filter(|(_, param)| {
                    search.is_empty()
                        || param.info.name.to_lowercase().contains(&search)
                        || param.info.module.to_lowercase().contains(&search)
                })
                .filter(|(_, param)| !automated_only || automated.contains(&param.info.id))
                .map(|(at, _)| at)
                .collect();
            (table.loaded, table.params.len(), rows)
        }) else {
            return;
        };
        if !loaded {
            ui.weak("reading parameters…");
            return;
        }
        if total == 0 {
            ui.weak("this plug-in shows no parameters.");
            return;
        }
        let search_id = param_search_id(track_id, uid);
        let new_device = !self.plugin_params.search.contains_key(&search_key);
        if new_device {
            // egui may still hold undo text and focus from another project's
            // device with the same ids.
            egui::text_edit::TextEditState::default().store(&ctx, search_id);
            ctx.memory_mut(|memory| memory.surrender_focus(search_id));
        }
        let pass = ctx.cumulative_pass_nr();
        let field = self.plugin_params.search.entry(search_key).or_default();
        // egui drops the focus of a field it does not draw: a closed card, or
        // one waiting for its worker after a reorder. Give it back unless
        // something else took the keyboard meanwhile.
        if field.focused
            && field.shown_pass.saturating_add(1) < pass
            && ctx.memory(|memory| memory.focused().is_none())
        {
            ctx.memory_mut(|memory| memory.request_focus(search_id));
        }
        let mut focused = false;
        ui.horizontal(|ui| {
            focused = ui
                .add(
                    egui::TextEdit::singleline(&mut field.text)
                        .id(search_id)
                        .text_color(EG_BONE)
                        .hint_text("search parameters")
                        .desired_width(170.0),
                )
                .help(
                    "SEARCH",
                    "show only parameters whose name contains this text.",
                )
                .has_focus();
            if eg_key(
                ui,
                ("plugin-automated-only", track_id, index),
                Vec2::new(84.0, 20.0),
                "AUTOMATED",
                self.plugin_params.automated_only,
                EgKeyStyle::Toggle,
            )
            .help(
                "AUTOMATED ONLY",
                "list only parameters that have an automation lane on this track.",
            )
            .clicked()
            {
                self.plugin_params.automated_only = !self.plugin_params.automated_only;
            }
            ui.label(
                egui::RichText::new(format!("{} / {total} PARAMS", rows.len()))
                    .font(eg_mono(9.0))
                    .color(EG_ASH),
            );
        });
        if focused {
            // Only the last field typed in may take the keyboard back.
            for other in self.plugin_params.search.values_mut() {
                other.focused = false;
            }
        }
        if let Some(field) = self.plugin_params.search.get_mut(&search_key) {
            field.focused = focused;
            field.shown_pass = pass;
        }
        // The visible list polls for values the plug-in moves itself.
        // Hidden lists do not request refreshes or repaint time.
        control.request_param_refresh();
        repaint::after(ui.ctx(), repaint::MOTION);
        let mut gesture = None;
        // The list lives under its own absolute id: an instrument card's id
        // holds its chain position, which must not reach the scroll state.
        let list = egui::UiBuilder::new().id(param_list_id(track_id, uid));
        ui.scope_builder(list, |ui| {
            let scroll_salt = egui::Id::new("rows");
            if new_device {
                egui::scroll_area::State::default()
                    .store(ui.ctx(), ui.make_persistent_id(scroll_salt));
            }
            egui::ScrollArea::vertical()
                .id_salt("rows")
                .max_height(PARAM_LIST_H)
                .auto_shrink([false, true])
                .show_rows(ui, PARAM_ROW_H, rows.len(), |ui, range| {
                    let visible: Vec<daw_engine::plugin_params::PluginParam> = control
                        .with_params(|table| {
                            rows[range]
                                .iter()
                                .filter_map(|at| table.params.get(*at).cloned())
                                .collect()
                        })
                        .unwrap_or_default();
                    for param in &visible {
                        if let Some(next) = plugin_param_row(ui, track_id, index, param) {
                            gesture = Some(next);
                        }
                    }
                });
        });
        if let Some(gesture) = gesture {
            self.apply_param_gesture(&ctx, track_id, index, &control, gesture);
        }
        self.flush_wheel_gesture(&ctx, false);
    }

    /// End a wheel burst on its deadline (or immediately when another
    /// gesture/parameter takes over). One burst becomes one state capture.
    pub(super) fn flush_wheel_gesture(&mut self, ctx: &egui::Context, force: bool) {
        let id = wheel_param_gesture_id();
        let Some(pending) = ctx.data(|data| data.get_temp::<WheelParamGesture>(id)) else {
            return;
        };
        let now = ctx.input(|input| input.time);
        if !force && now < pending.deadline {
            repaint::after(
                ctx,
                Duration::from_secs_f64((pending.deadline - now).max(0.0)),
            );
            return;
        }
        ctx.data_mut(|data| data.remove::<WheelParamGesture>(id));
        // The chain may have changed since the last notch.
        let Some(index) = self.insert_index(pending.track_id, pending.uid) else {
            return;
        };
        let Some(control) = self.plugin_control(pending.track_id, index) else {
            return;
        };
        self.hold_plugin_knob(&control, None);
        self.record_plugin_touch(
            pending.track_id,
            index,
            LivePluginControl::next_touch_sequence(),
            pending.param_id,
        );
        // The idle window is far longer than an audio block, so the last
        // wheel value has reached the worker; capture without another block.
        self.capture_plugin_param_state(pending.track_id, index);
        self.dirty = true;
    }

    fn insert_index(&self, track_id: u64, uid: u64) -> Option<usize> {
        let track = self.project.tracks.iter().find(|t| t.id == track_id)?;
        track.live_inserts.iter().position(|i| i.uid == uid)
    }

    fn arm_wheel_gesture(&self, ctx: &egui::Context, track_id: u64, index: usize, param_id: u32) {
        let Some(uid) = self
            .running_flat_insert(track_id, index)
            .map(|runtime| runtime.uid)
        else {
            return;
        };
        let now = ctx.input(|input| input.time);
        let pending = WheelParamGesture {
            track_id,
            index,
            uid,
            param_id,
            deadline: now + PLUGIN_WHEEL_IDLE.as_secs_f64(),
        };
        ctx.data_mut(|data| data.insert_temp(wheel_param_gesture_id(), pending));
        repaint::after(ctx, PLUGIN_WHEEL_IDLE);
    }

    pub(super) fn apply_param_gesture(
        &mut self,
        ctx: &egui::Context,
        track_id: u64,
        index: usize,
        control: &LivePluginControl,
        gesture: ParamGesture,
    ) {
        let same_wheel = matches!(gesture, ParamGesture::Wheel(param_id, _)
        if ctx
            .data(|data| data.get_temp::<WheelParamGesture>(wheel_param_gesture_id()))
            .is_some_and(|pending| {
                pending.track_id == track_id
                    && pending.index == index
                    && pending.param_id == param_id
            }));
        if !same_wheel {
            self.flush_wheel_gesture(ctx, true);
        }
        let (id, value) = match gesture {
            ParamGesture::Move(id, value)
            | ParamGesture::Wheel(id, value)
            | ParamGesture::Commit(id, value) => {
                control.set_param(id, value);
                (id, Some(value))
            }
            ParamGesture::End(id) => (id, None),
            ParamGesture::ShowAutomation(id) => {
                self.show_plugin_automation(track_id, index, id);
                return;
            }
        };
        let ends = matches!(gesture, ParamGesture::Commit(..) | ParamGesture::End(_));
        self.hold_plugin_knob(control, (!ends).then_some(id));
        if matches!(gesture, ParamGesture::Wheel(..)) {
            // The project's last-touched mark and state blob move together
            // when the burst ends, so the burst is one undo step.
            self.automation_param_move(track_id, index, id, value);
            self.arm_wheel_gesture(ctx, track_id, index, id);
            return;
        }
        self.record_plugin_touch(
            track_id,
            index,
            LivePluginControl::next_touch_sequence(),
            id,
        );
        // An explicit move in Rusty's own plug-in card is a confirmed user
        // gesture (worker feedback never is): record it for automation.
        self.automation_param_move(track_id, index, id, value);
        if ends {
            // One gesture, one undo step: the moved value lands in the state
            // blob once, when the hand lets go.
            self.wait_for_param_echo(control);
            self.capture_plugin_param_state(track_id, index);
            self.dirty = true;
        }
    }

    fn automation_param_move(&mut self, track_id: u64, index: usize, id: u32, value: Option<f64>) {
        if let Some(value) = value
            && self.automation_write_active()
            && let Some(uid) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.live_inserts.get(index))
                .map(|insert| insert.uid)
        {
            self.automation_knob_change(
                track_id,
                AutomationTarget::PluginParam {
                    insert_uid: uid,
                    param_id: id,
                },
                value as f32,
            );
        }
    }

    /// Capture this insert's native state after a gesture on its card. While
    /// the stream is parked the worker cannot take the gesture's value: it stays
    /// unsaved (see `HandSet`). A capture then would store only what the worker
    /// took late, as an undo step newer than the user's last edit. A state the
    /// plug-in announced is still stored, because nothing else holds it.
    fn capture_plugin_param_state(&mut self, track_id: u64, index: usize) {
        let rate = self.sample_rate;
        let callback = self.running_callback();
        let name = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| track.name.clone());
        let Some(insert) = self
            .project
            .tracks
            .iter_mut()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get_mut(index))
        else {
            return;
        };
        let Some(runtime) = running_insert(
            &self.live_plugin_runtimes,
            &self.live_plugin_controls,
            track_id,
            insert,
        ) else {
            return;
        };
        if !insert.enabled || runtime.bridge.is_finished() {
            return;
        }
        let parked = self.driver.is_none() && self.parked_driver.is_some();
        if parked && !runtime.has_announced_state() {
            return;
        }
        if self.plugin_starts.removals.waiting() || self.plugin_starts.asking.waiting() {
            // It is being asked already. The value stays unsaved until then.
            runtime.capture_later();
            return;
        }
        if let Err(error) = capture_insert(
            &mut self.plugin_starts,
            insert,
            rate,
            runtime,
            callback,
            Some(&self.plugin_manager),
        ) && let Some(name) = name
        {
            self.error = Some(format!("{name}: kept previous plug-in state ({error})"));
        }
    }

    /// Give the worker a moment to apply the last value before its state is
    /// captured (the capture rides on the next block anyway).
    pub(super) fn wait_for_param_echo(&self, control: &LivePluginControl) {
        let before = control.with_params(|table| table.revision).unwrap_or(0);
        let deadline = Instant::now() + Duration::from_millis(40);
        while Instant::now() < deadline
            && control.with_params(|table| table.revision).unwrap_or(0) == before
        {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Studio {
    /// The graph node that carries a track's plug-in inserts in Arrangement.
    pub(super) fn plugin_node(track: &Track) -> Option<u32> {
        match track.kind {
            TrackKind::Midi => Self::track_midi_node(track.id).ok(),
            TrackKind::Audio => Self::live_audio_bus_node(track.id).ok(),
            TrackKind::Group => Self::group_node(track.id).ok(),
            TrackKind::Return | TrackKind::Master => None,
        }
    }

    /// A running insert's parameter, by insert uid.
    pub(super) fn plugin_param_now(
        &self,
        track_id: u64,
        insert_uid: u64,
        param_id: u32,
    ) -> Option<daw_engine::plugin_params::PluginParam> {
        let index = self.insert_index(track_id, insert_uid)?;
        self.plugin_control(track_id, index)?
            .with_params(|table| table.get(param_id).cloned())?
    }

    /// The name an automation lane shows: VOLUME, PAN or the parameter.
    pub(super) fn automation_lane_label(&self, track_id: u64, target: AutomationTarget) -> String {
        match target {
            AutomationTarget::PluginParam {
                insert_uid,
                param_id,
            } => self
                .plugin_param_now(track_id, insert_uid, param_id)
                .map_or_else(
                    || format!("PARAM {param_id}"),
                    |param| param.info.name.to_uppercase(),
                ),
            AutomationTarget::DeviceParam { device_uid, .. }
            | AutomationTarget::MasterDevice { device_uid, .. } => {
                let Some(info) = self.device_automation_info(track_id, target) else {
                    return "MISSING DEVICE PARAMETER".to_owned();
                };
                let name = self
                    .effect_chain(track_id)
                    .and_then(|chain| chain.iter().find(|effect| effect.uid == device_uid))
                    .map_or_else(
                        || info.name.to_owned(),
                        |effect| format!("{} {}", effect.kind.label(), info.name),
                    );
                name.to_uppercase()
            }
            AutomationTarget::Send { return_id } => self
                .project
                .returns()
                .find(|track| track.id == return_id)
                .map_or_else(
                    || "MISSING RETURN".to_owned(),
                    |track| format!("SEND {}", track.name.to_uppercase()),
                ),
            other => other.label().to_owned(),
        }
    }

    /// Parameter ids of insert `index` that have a lane on the track.
    fn automated_params(&self, track_id: u64, index: usize) -> Vec<u32> {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return Vec::new();
        };
        let Some(uid) = track.live_inserts.get(index).map(|insert| insert.uid) else {
            return Vec::new();
        };
        track
            .automation
            .iter()
            .filter_map(|lane| match lane.target {
                AutomationTarget::PluginParam {
                    insert_uid,
                    param_id,
                } if insert_uid == uid => Some(param_id),
                _ => None,
            })
            .collect()
    }

    fn show_plugin_automation(&mut self, track_id: u64, index: usize, param_id: u32) {
        self.project.ensure_insert_uids();
        let Some(insert) = self
            .project
            .track_mut(track_id)
            .and_then(|track| track.live_inserts.get_mut(index))
        else {
            return;
        };
        insert.last_touched = Some(param_id);
        let insert_uid = insert.uid;
        self.add_automation_lane(
            track_id,
            AutomationTarget::PluginParam {
                insert_uid,
                param_id,
            },
        );
    }

    /// The track menu's "+ automation" for the plug-in parameter moved last.
    pub(super) fn add_last_touched_automation(&mut self, track_id: u64) {
        let touched = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| {
                if let Some((uid, id)) = self.plugin_params.last_touch(track_id)
                    && let Some(index) = track
                        .live_inserts
                        .iter()
                        .position(|insert| insert.uid == uid)
                {
                    return Some((index, id));
                }
                let mut saved = track
                    .live_inserts
                    .iter()
                    .enumerate()
                    .filter_map(|(index, insert)| insert.last_touched.map(|id| (index, id)));
                let first = saved.next()?;
                saved.next().is_none().then_some(first)
            });
        match touched {
            Some((index, param_id)) => self.show_plugin_automation(track_id, index, param_id),
            None => {
                self.status = "move a plug-in parameter on this track first".into();
            }
        }
    }
}

/// One parameter row: name, the plug-in's value text, and a knob (continuous)
/// or a step slider (stepped). Hidden, read-only and non-automatable
/// parameters are listed but greyed.
pub(super) fn plugin_param_row(
    ui: &mut egui::Ui,
    track_id: u64,
    index: usize,
    param: &daw_engine::plugin_params::PluginParam,
) -> Option<ParamGesture> {
    let info = &param.info;
    let muted = info.hidden() || !info.automatable();
    let mut gesture = None;
    ui.horizontal(|ui| {
        ui.set_height(PARAM_ROW_H - 2.0);
        let mut value = param.value as f32;
        if info.read_only() {
            ui.add_space(28.0);
        } else if info.stepped() && info.steps > 0 && info.steps <= 64 {
            let steps = info.steps as f32;
            let old_step = (value * steps).round();
            let mut level = old_step;
            let response = eg_fader(
                ui,
                &mut level,
                steps,
                old_step,
                Vec2::new(64.0, 18.0),
                false,
                EG_COBALT,
            )
            .help(
                "PLUG-IN PARAMETER",
                format!("{}: drag or wheel to pick a step.", info.name),
            );
            let mut step = level.round();
            if response.changed() && step == old_step && level != old_step {
                step = (old_step + (level - old_step).signum()).clamp(0.0, steps);
            }
            let step = step as u32;
            if response.changed() {
                let next = f64::from(step) / f64::from(steps);
                gesture = Some(if response.dragged() {
                    ParamGesture::Move(info.id, next)
                } else {
                    ParamGesture::Wheel(info.id, next)
                });
            } else if response.drag_stopped() {
                gesture = Some(ParamGesture::End(info.id));
            }
        } else {
            let response = ui
                .push_id(("param-knob", track_id, index, info.id), |ui| {
                    eg_knob(ui, &mut value, 20.0, false)
                })
                .inner
                .help(
                    "PLUG-IN PARAMETER",
                    format!("{}: drag up or down. double-click resets it.", info.name),
                );
            if response.double_clicked() {
                gesture = Some(ParamGesture::Commit(info.id, info.default_normalized()));
            } else if response.changed() {
                gesture = Some(if response.dragged() {
                    ParamGesture::Move(info.id, f64::from(value))
                } else {
                    ParamGesture::Wheel(info.id, f64::from(value))
                });
            } else if response.drag_stopped() {
                gesture = Some(ParamGesture::End(info.id));
            }
            eg_context_menu(&response, "parameter", &info.name, |ui| {
                if info.automatable()
                    && ui
                        .add(EgMenuItem::new("show automation"))
                        .help(
                            "SHOW AUTOMATION",
                            "add a lane for this parameter under the track.",
                        )
                        .clicked()
                {
                    gesture = Some(ParamGesture::ShowAutomation(info.id));
                    ui.close();
                }
                if ui
                    .add(EgMenuItem::new("reset to default"))
                    .help("RESET", "set this parameter back to the plug-in's default.")
                    .clicked()
                {
                    gesture = Some(ParamGesture::Commit(info.id, info.default_normalized()));
                    ui.close();
                }
            });
        }
        let name = egui::RichText::new(&info.name)
            .font(eg_mono(10.0))
            .color(if muted { EG_SMOKE } else { EG_BONE });
        ui.add_sized(Vec2::new(150.0, 18.0), egui::Label::new(name).truncate())
            .help(
                "PLUG-IN PARAMETER",
                if info.module.is_empty() {
                    info.name.clone()
                } else {
                    format!("{} · {}", info.module, info.name)
                },
            );
        ui.label(
            egui::RichText::new(&param.text)
                .font(eg_mono(10.0))
                .color(if muted { EG_SMOKE } else { EG_ASH }),
        );
    });
    gesture
}

#[cfg(test)]
#[path = "studio_plugin_param_tests.rs"]
pub(super) mod plugin_param_tests;

#[cfg(test)]
mod real_plugin_param_tests {
    use super::*;

    /// Load a real plug-in through the worker, list its parameters, move the
    /// first automatable continuous one and wait for the plug-in's own text.
    fn exercise(bundle: PathBuf, class_id: String, instrument: bool) {
        if std::env::var_os("RUSTY_PLUGIN_WORKER").is_none() {
            super::plugin_param_tests::with_fixture(|_| {});
        }
        let insert = ClapLiveInsert {
            uid: 0,
            bundle,
            class_id,
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let (effect, control, runtime) =
            prepare_offline_plugin(&insert, 48_000, instrument).unwrap();
        let (count, target) = control
            .with_params(|t| {
                let target = t
                    .params
                    .iter()
                    .find(|p| p.info.automatable() && !p.info.stepped() && !p.info.hidden())
                    .cloned();
                (t.params.len(), target)
            })
            .unwrap();
        let target = target.expect("an automatable continuous parameter");
        println!(
            "{} parameters; moving '{}' from {:.3} ({})",
            count, target.info.name, target.value, target.text
        );
        let next = if target.value > 0.5 { 0.2 } else { 0.8 };
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = if instrument {
            let mut spec = NodeSpec::midi(9);
            spec.source = Source::Silence;
            spec
        } else {
            NodeSpec::audio(
                9,
                Source::Tone {
                    frequency_hz: 220.0,
                    phase: 0.0,
                },
            )
        };
        spec.effects.add_live(effect);
        builder
            .add_node(spec)
            .add_node(NodeSpec::master(MASTER_ID))
            .route(9, MASTER_ID, 1.0);
        let mut graph = builder.build().unwrap();
        for frame in 0..8_192_u64 {
            if frame == 1_000 {
                assert!(control.set_param(target.info.id, next));
            }
            graph.render_frame(frame);
        }
        let after = control
            .with_params(|t| t.get(target.info.id).cloned())
            .unwrap()
            .unwrap();
        println!("now {:.3} ({})", after.value, after.text);
        assert!(
            (after.value - next).abs() < 0.02,
            "plug-in reports the new value"
        );
        assert_ne!(after.text, target.text, "plug-in text follows the value");
        drop(graph);
        runtime.bridge.join().unwrap();
    }

    #[test]
    #[ignore = "requires /usr/lib/clap/lsp-plugins.clap; run with --ignored"]
    fn real_lsp_clap_limiter_lists_and_moves_parameters() {
        exercise(
            PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
            "in.lsp-plug.limiter_stereo".into(),
            false,
        );
    }

    #[test]
    #[ignore = "requires RUSTIE_SURGE_CLAP (official Surge XT.clap); run with --ignored"]
    fn real_surge_xt_clap_lists_and_moves_parameters() {
        let bundle = std::env::var_os("RUSTIE_SURGE_CLAP")
            .map(PathBuf::from)
            .unwrap();
        exercise(bundle, "org.surge-synth-team.surge-xt".into(), true);
    }

    #[test]
    #[ignore = "requires RUSTIE_SURGE_VST3 (official Surge XT.vst3); run with --ignored"]
    fn real_surge_xt_vst3_lists_and_moves_parameters() {
        let bundle = std::env::var_os("RUSTIE_SURGE_VST3")
            .map(PathBuf::from)
            .unwrap();
        exercise(bundle, "ABCDEF019182FAEB566D624153675854".into(), true);
    }
}

#[cfg(test)]
#[path = "studio_plugin_params_regression_tests.rs"]
mod plugin_param_regression_tests;

#[cfg(test)]
mod plugin_automation_tests {
    use super::plugin_param_tests::{fixture_insert, with_fixture};
    use super::*;

    #[test]
    fn a_plugin_parameter_lane_compiles_to_a_curve_on_the_insert_node() {
        let mut studio = Studio::with_sample_rate(48_000);
        let midi = studio
            .project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Midi)
            .map(|t| t.id)
            .unwrap();
        let mut insert = fixture_insert(PathBuf::from("/nowhere/plugin.clap"));
        insert.last_touched = Some(7);
        studio
            .project
            .track_mut(midi)
            .unwrap()
            .live_inserts
            .push(insert);
        // "+ automation" for the last-moved parameter: uid assigned, lane added.
        studio.add_last_touched_automation(midi);
        let track = studio.project.track_mut(midi).unwrap();
        let uid = track.live_inserts[0].uid;
        assert_ne!(uid, 0);
        let target = AutomationTarget::PluginParam {
            insert_uid: uid,
            param_id: 7,
        };
        assert_eq!(track.automation.len(), 1);
        assert_eq!(track.automation[0].target, target);
        track.automation[0].set_point(MusicalTime::from_ticks(PPQ), 0.9);
        let curves = studio.compiled_automation_curves();
        assert_eq!(curves.len(), 1);
        assert_eq!(curves[0].node, Studio::track_midi_node(midi).unwrap());
        assert_eq!(
            curves[0].param,
            AutomationParam::Plugin {
                insert: uid,
                param: 7
            }
        );
        assert_eq!(studio.automation_lane_label(midi, target), "PARAM 7");
        assert_eq!(studio.automated_params(midi, 0), [7]);
        // A bypassed insert's lane plays nothing.
        studio.project.track_mut(midi).unwrap().live_inserts[0].enabled = false;
        assert!(studio.compiled_automation_curves().is_empty());
        // Without a moved parameter the menu item explains itself.
        let other = studio.project.tracks[0].id;
        if other != midi {
            studio.add_last_touched_automation(other);
            assert!(studio.status.contains("Move a plug-in parameter"));
        }
    }

    #[test]
    fn track_automation_targets_the_latest_touch_after_reordering_inserts() {
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio.project.tracks[0].id;
        studio
            .project
            .track_mut(track_id)
            .unwrap()
            .live_inserts
            .extend([
                fixture_insert(PathBuf::from("/nowhere/first.clap")),
                fixture_insert(PathBuf::from("/nowhere/second.clap")),
            ]);
        studio.record_plugin_touch(track_id, 1, 2, 13);
        studio.record_plugin_touch(track_id, 0, 1, 7);
        let latest_uid = studio.project.track_mut(track_id).unwrap().live_inserts[1].uid;
        let target = AutomationTarget::PluginParam {
            insert_uid: latest_uid,
            param_id: 13,
        };
        studio.add_last_touched_automation(track_id);
        {
            let track = studio.project.track_mut(track_id).unwrap();
            assert_eq!(track.automation.len(), 1);
            assert_eq!(track.automation[0].target, target);
            track.automation.clear();
            track.live_inserts.swap(0, 1);
        }

        studio.add_last_touched_automation(track_id);
        let track = studio.project.track_mut(track_id).unwrap();
        assert_eq!(track.automation.len(), 1);
        assert_eq!(track.automation[0].target, target);
    }

    #[test]
    fn plugin_automation_lands_on_its_frame_in_export_and_export_matches_playback() {
        with_fixture(|clap| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project.metronome_enabled = false;
            studio.add_audio_track();
            // Only this track sounds: the fixture's DC is the whole mix.
            let only = studio.project.tracks.pop().unwrap();
            studio.project.tracks = vec![only];
            let track = studio.project.tracks[0].id;
            let mut insert = fixture_insert(clap);
            insert.uid = 77;
            let target = AutomationTarget::PluginParam {
                insert_uid: 77,
                param_id: rusty_level_param(),
            };
            let step = PPQ * 2;
            let mut lane = AutomationLane::new(target);
            lane.set_point(MusicalTime::ZERO, 0.5);
            lane.set_point(MusicalTime::from_ticks(step), 0.5);
            lane.set_point(MusicalTime::from_ticks(step + 1), 1.0);
            {
                let t = studio.project.track_mut(track).unwrap();
                t.live_inserts.push(insert);
                t.automation.push(lane);
            }
            let step_frame = studio.tick_to_frame(step + 1) as usize;
            let frames = (step_frame + 4_000) as u64;
            let schedule = studio.compiled_arrangement_schedule();

            let export = studio.compiled_plugin_export_graph().unwrap();
            assert_eq!(
                export.latency_frames,
                daw_engine::live_plugin::LIVE_DELAY as u64
            );
            let file = std::env::temp_dir().join(format!(
                "rusty-plugin-automation-{}.wav",
                std::process::id()
            ));
            render_mix_to_wav_compensated(
                export.graph,
                &schedule,
                frames,
                export.latency_frames,
                &file,
                48_000,
                export.runtimes,
            )
            .unwrap();
            let exported: Vec<f32> = hound::WavReader::open(&file)
                .unwrap()
                .into_samples::<f32>()
                .map(Result::unwrap)
                .collect();
            let _ = fs::remove_file(&file);
            let left: Vec<f32> = exported.iter().step_by(2).copied().collect();
            let first_nonzero = left.iter().position(|s| s.abs() > 1e-6);
            assert!(
                left[..step_frame].iter().all(|s| s.abs() < 1e-6),
                "level 0 before: step {step_frame}, first {first_nonzero:?}, {:?}",
                &left[first_nonzero.unwrap_or(0)..first_nonzero.unwrap_or(0) + 4]
            );
            assert!(
                left[step_frame] > 0.5,
                "the step is in the WAV on its frame"
            );
            assert!(
                left[step_frame..]
                    .iter()
                    .all(|s| (*s - left[step_frame]).abs() < 1e-6)
            );

            // Playback: a second fresh graph driven by device-sized callbacks.
            let playback = studio.compiled_plugin_export_graph().unwrap();
            let latency = playback.latency_frames as usize;
            let mut graph = playback.graph;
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
            let mut buffer = vec![0.0_f32; 441 * 2];
            while played.len() < exported.len() + latency * 2 {
                engine.process_interleaved(&mut buffer, 2);
                played.extend_from_slice(&buffer);
            }
            drop(engine);
            drop(controller);
            let _ = finish_offline_plugins(playback.runtimes);
            let played = &played[latency * 2..latency * 2 + exported.len()];
            let first = exported.iter().zip(played).position(|(a, b)| a != b);
            assert_eq!(first, None, "export and playback differ");
        });
    }

    fn rusty_level_param() -> u32 {
        7
    }
}

#[cfg(test)]
#[path = "studio_plugin_params_state_tests.rs"]
mod plugin_param_state_tests;
