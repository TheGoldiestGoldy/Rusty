// SPDX-License-Identifier: GPL-3.0-or-later
//! Removing channels and devices so that undo brings them back as they sounded.
//!
//! What was set in a plug-in's own window is known only to that plug-in. Rusty
//! asks for it first and removes the channel or device when the answers are
//! in, a frame or two later. No frame waits. While one removal waits, another
//! channel, device or part that is removed follows it in its turn, undo takes
//! the latest of them back, and an answer counts only in the project it was
//! asked in.
//!
//! When a plug-in does not answer, undo could bring back only an older sound.
//! Rusty then asks, whatever the delete warnings are set to, and names it.

use super::*;
use std::task::Poll;

/// What a Delete takes away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Removal {
    Channels(Vec<u64>),
    Devices(u64, Vec<StripDevice>),
    /// A part inside a device of a channel.
    Part(u64, PartRef),
}

impl Removal {
    /// The plug-ins that go with it, by track and insert uid. A duplicated
    /// channel keeps the uids of its plug-ins.
    pub(super) fn plugins(&self, project: &Project) -> HashSet<(u64, u64)> {
        let mut going = HashSet::new();
        if let Self::Part(owner, part) = self {
            // What the track holds now and no longer holds without the part.
            let PartRef::Rack(part) = part else {
                return going;
            };
            let before = project.tracks.iter().find(|track| track.id == *owner);
            let after = project.without_rack_part(*owner, *part);
            if let (Some(before), Ok(after)) = (before, after) {
                let mut stay = HashSet::new();
                for rack in &after.racks {
                    rack.visit_plugins(&mut |insert, _instrument| {
                        stay.insert(insert.uid);
                    });
                }
                for rack in &before.racks {
                    rack.visit_plugins(&mut |insert, _instrument| {
                        if !stay.contains(&insert.uid) {
                            going.insert((*owner, insert.uid));
                        }
                    });
                }
            }
            return going;
        }
        for track in &project.tracks {
            let whole = match self {
                Self::Channels(ids) => ids.contains(&track.id),
                Self::Devices(owner, _) if *owner == track.id => false,
                Self::Devices(..) | Self::Part(..) => continue,
            };
            let goes = |device| {
                whole
                    || matches!(self, Self::Devices(_, devices)
                        if devices.contains(&StripDevice::Insert(device)))
            };
            for insert in &track.live_inserts {
                if goes(TrackEffectRef::Plugin(insert.uid)) {
                    going.insert((track.id, insert.uid));
                }
            }
            for rack in &track.racks {
                if goes(TrackEffectRef::Rack(rack.uid)) {
                    rack.visit_plugins(&mut |insert, _instrument| {
                        going.insert((track.id, insert.uid));
                    });
                }
            }
        }
        going
    }
}

/// A removal that waits for what its plug-ins sound like now.
struct Waiting {
    what: Removal,
    /// The plug-ins it takes along. Only these can raise the question.
    going: HashSet<(u64, u64)>,
    project: u64,
    /// None while the plug-ins are being read already because their stream
    /// closed.
    states: Option<StateCollection>,
    /// Those of `going` that did not say what they sound like, so far.
    lost: HashSet<(u64, u64)>,
    /// Plug-ins that changed after they were asked have been asked once more.
    asked_again: bool,
    /// Undo took it back. It only waits until the plug-ins are free to answer
    /// again, so that a save after it gets their sound.
    cancelled: bool,
    /// The delete questions stopped with this one; say so at the end.
    quiet: bool,
}

#[derive(Default)]
pub(super) struct Removals {
    waiting: Option<Waiting>,
    /// Asked for while another removal waited. They follow in this order.
    next: std::collections::VecDeque<Removal>,
    /// Undo can't fully bring this back. It waits for an answer. With it, the
    /// names of the plug-ins that did not say what they sound like.
    lossy: Option<(Removal, Vec<String>)>,
}

impl Removals {
    pub(super) fn waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Whether one begins at the next look.
    pub(super) fn follow(&self) -> bool {
        !self.next.is_empty() && self.lossy.is_none()
    }

    /// The closing plug-ins that did not say what they sound like; None for
    /// all of them.
    pub(super) fn closing_lost(&mut self, plugins: Option<&[(u64, u64)]>) {
        if let Some(Waiting { going, lost, .. }) = &mut self.waiting {
            match plugins {
                Some(plugins) => lost.extend(plugins.iter().filter(|at| going.contains(at))),
                None => lost.extend(going.iter()),
            }
        }
    }
}

impl Studio {
    /// Remove channels in one undo step. False when they have to stay.
    pub(super) fn remove_tracks(&mut self, ids: &[u64]) -> bool {
        // A take can have started while a question was open.
        !ids.is_empty()
            && self.channels_can_go()
            && self.remove(Removal::Channels(ids.to_vec()), ids)
    }

    /// Remove devices in one undo step.
    pub(super) fn remove_devices(&mut self, owner: u64, devices: &[StripDevice]) {
        let holds_plugins = devices.iter().any(|device| {
            matches!(
                device,
                StripDevice::Insert(TrackEffectRef::Plugin(_) | TrackEffectRef::Rack(_))
            )
        });
        if !holds_plugins || self.device_lock(owner).is_some() {
            if !self.follows(&Removal::Devices(owner, devices.to_vec())) {
                self.take_out_devices(owner, devices);
            }
            return;
        }
        // All plug-ins of the channel: those behind a removed one move up,
        // and may start again from what the project holds.
        self.remove(Removal::Devices(owner, devices.to_vec()), &[owner]);
    }

    /// Ask the plug-ins on `tracks` for their sound, then remove.
    pub(super) fn remove(&mut self, what: Removal, tracks: &[u64]) -> bool {
        if self.follows(&what) {
            return true;
        }
        let going = what.plugins(&self.project);
        self.poll_native_plugin_edits();
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        let mut lost = HashSet::new();
        let mut states = None;
        if self.plugin_starts.closing.is_none() {
            let requests = self.request_plugin_states(tracks, &going, &mut lost);
            if !requests.is_empty() {
                let wake = self.plugin_starts.wake.clone();
                let (project, rate) = (self.project_generation, self.sample_rate);
                states = StateCollection::start(project, rate, requests, wake).ok();
                if states.is_none() {
                    lost.extend(going.iter());
                }
            }
            if states.is_none() {
                self.remove_or_ask(what, lost);
                return true;
            }
        }
        if let Some(name) = self.removal_name(&what) {
            self.status = format!("removing {name}…");
        }
        self.plugin_starts.removals.waiting = Some(Waiting {
            what,
            going,
            project: self.project_generation,
            states,
            lost,
            asked_again: false,
            cancelled: false,
            quiet: false,
        });
        true
    }

    /// Another removal is asked for while one waits for its plug-ins, or while
    /// Play asks some. It follows in its turn. The same one again is one
    /// removal. False when nothing waits: the caller removes now.
    pub(super) fn follows(&mut self, what: &Removal) -> bool {
        let removals = &self.plugin_starts.removals;
        if removals.waiting.is_none() && !self.plugin_starts.asking.waiting() {
            return false;
        }
        let waiting = removals.waiting.as_ref();
        let waiting = waiting.filter(|waiting| !waiting.cancelled);
        let known =
            waiting.is_some_and(|waiting| waiting.what == *what) || removals.next.contains(what);
        let first = waiting.and_then(|waiting| self.removal_name(&waiting.what));
        if known {
            if !self.still_removing()
                && let Some(name) = self.removal_name(what)
            {
                self.status = format!("still removing {name}…");
            }
            return true;
        }
        if let Some(second) = self.removal_name(what) {
            self.status = match first {
                Some(first) => format!("removing {first}, then {second}…"),
                None => format!("removing {second}…"),
            };
        }
        self.plugin_starts.removals.next.push_back(what.clone());
        true
    }

    /// Start the removal that waited for its turn, now that none is asking
    /// plug-ins and no question about one is open.
    fn start_next_removal(&mut self, ctx: &egui::Context) {
        let removals = &mut self.plugin_starts.removals;
        if removals.next.is_empty() {
            return;
        }
        repaint::after(ctx, repaint::MOTION);
        if removals.lossy.is_some() || self.plugin_starts.asking.waiting() {
            return;
        }
        let Some(what) = removals.next.pop_front() else {
            return;
        };
        // What went before it is an undo step of its own.
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, false);
        match what {
            Removal::Channels(ids) => {
                self.remove_tracks(&ids);
            }
            Removal::Devices(owner, devices) => self.remove_devices(owner, &devices),
            Removal::Part(owner, part) => self.remove_part(owner, part),
        }
    }

    fn remove_or_ask(&mut self, what: Removal, lost: HashSet<(u64, u64)>) {
        if lost.is_empty() {
            self.take_out(what);
            return;
        }
        let mut silent = Vec::new();
        for track in &self.project.tracks {
            let mut name = |insert: &ClapLiveInsert| {
                if lost.contains(&(track.id, insert.uid)) {
                    let name = insert.bundle.file_stem().unwrap_or_default();
                    silent.push(name.to_string_lossy().into_owned());
                }
            };
            track.live_inserts.iter().for_each(&mut name);
            for rack in &track.racks {
                rack.visit_plugins(&mut |insert, _instrument| name(insert));
            }
        }
        silent.dedup();
        self.plugin_starts.removals.lossy = Some((what, silent));
    }

    /// Requests to every running plug-in on these channels. Those of `going`
    /// that could not be asked are added to `lost`.
    fn request_plugin_states(
        &mut self,
        tracks: &[u64],
        going: &HashSet<(u64, u64)>,
        lost: &mut HashSet<(u64, u64)>,
    ) -> Vec<StateRequest> {
        let mut requests = Vec::new();
        if self.current_audio_driver().is_none() {
            return requests;
        }
        let streams = self.running_callback().is_some();
        for track in &mut self.project.tracks {
            if !tracks.contains(&track.id) {
                continue;
            }
            let id = track.id;
            capture_track(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    // A parked worker never plays what undo restored, and one
                    // that is being replaced speaks for an older state.
                    if self.plugin_starts.replaced_state(insert, runtime)
                        || !streams && *runtime.continues.borrow() != insert.state
                    {
                        return Ok(());
                    }
                    match runtime.request_state(insert) {
                        Ok(request) => requests.push(request),
                        Err(_) => lost.extend(going.get(&(id, insert.uid))),
                    }
                    Ok(())
                },
            );
        }
        requests
    }

    /// Once per frame: remove what waited, now that its sound is stored.
    pub(super) fn poll_removal(&mut self, ctx: &egui::Context) {
        let Some(waiting) = &self.plugin_starts.removals.waiting else {
            self.start_next_removal(ctx);
            return;
        };
        if waiting.project != self.project_generation {
            self.plugin_starts.removals.waiting = None;
            return;
        }
        repaint::after(ctx, repaint::MOTION);
        // A held pointer is in the middle of an edit of its own.
        if !waiting.cancelled && ctx.input(|input| input.pointer.any_down()) {
            return;
        }
        let replies = match &waiting.states {
            Some(states) => match states.poll(&self.plugin_manager) {
                Poll::Ready(replies) => replies,
                Poll::Pending => return,
            },
            // The closing plug-ins have been read by now.
            None => Some(HashMap::new()),
        };
        let Some(mut waiting) = self.plugin_starts.removals.waiting.take() else {
            return;
        };
        if !waiting.cancelled {
            match replies {
                Some(replies) => {
                    self.poll_native_plugin_edits();
                    let selection = self.editor_selection();
                    self.history.observe(&mut self.project, selection, false);
                    let again = self.store_plugin_states(
                        replies,
                        &waiting.going,
                        &mut waiting.lost,
                        !waiting.asked_again,
                    );
                    self.history.absorb(&mut self.project);
                    if !again.is_empty()
                        && let Ok(states) = StateCollection::start(
                            waiting.project,
                            self.sample_rate,
                            again,
                            self.plugin_starts.wake.clone(),
                        )
                    {
                        waiting.asked_again = true;
                        waiting.states = Some(states);
                        self.plugin_starts.removals.waiting = Some(waiting);
                        return;
                    }
                }
                None => waiting.lost.extend(waiting.going.iter()),
            }
            self.remove_or_ask(waiting.what, waiting.lost);
            if waiting.quiet {
                self.status.push_str(NO_MORE_QUESTIONS);
            }
        }
    }

    /// Put the answers into the project. Those of `going` whose answer is
    /// missing are added to `lost`. With `ask_again`, returns new requests to
    /// those that changed meanwhile.
    fn store_plugin_states(
        &mut self,
        mut replies: HashMap<usize, StateReply>,
        going: &HashSet<(u64, u64)>,
        lost: &mut HashSet<(u64, u64)>,
        ask_again: bool,
    ) -> Vec<StateRequest> {
        let mut again = Vec::new();
        // A parked plug-in gets no values, so asking again tells nothing new
        // about a knob. The knob stays unsaved.
        let streams = self.running_callback().is_some();
        for track in &mut self.project.tracks {
            let id = track.id;
            visit_worker_inserts(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    let Some(reply) = replies.remove(&runtime.control.worker_id()) else {
                        return Ok(());
                    };
                    let before = insert.state.clone();
                    let unsaved = runtime.unsaved_values();
                    // Storing it takes the mark away.
                    let by_itself = runtime.changed_by_itself();
                    let stored = runtime.store_state(insert, reply);
                    self.plugin_starts
                        .sound_stored((id, insert.uid), &before, insert);
                    let mut missing = stored.is_err();
                    let newer = stored == Ok(true) && (streams || runtime.has_announced_state());
                    if ask_again && newer {
                        match runtime.request_state(insert) {
                            Ok(request) => again.push(request),
                            Err(_) => missing = true,
                        }
                    }
                    if missing {
                        lost.extend(going.get(&(id, insert.uid)));
                    }
                    if insert.state != before {
                        self.dirty = true;
                        self.plugin_starts.state_captured(
                            (id, insert.uid),
                            &before,
                            &insert.state,
                            (!by_itself).then_some(&unsaved),
                        );
                    }
                    Ok(())
                },
            );
        }
        // A worker that is gone took its sound along.
        lost.extend(replies.values().filter_map(|reply| going.get(&reply.at)));
        again
    }

    fn take_out(&mut self, what: Removal) {
        match what {
            Removal::Channels(ids) => {
                if self.channels_can_go() {
                    self.take_out_tracks(&ids);
                }
            }
            Removal::Devices(owner, devices) => self.take_out_devices(owner, &devices),
            Removal::Part(owner, part) => self.take_out_part(owner, part),
        }
    }

    /// Whether a removal waits. Says so: the key just pressed did nothing.
    pub(super) fn still_removing(&mut self) -> bool {
        let Some(waiting) = &self.plugin_starts.removals.waiting else {
            return false;
        };
        if let Some(name) = self.removal_name(&waiting.what) {
            self.status = format!("still removing {name}…");
        }
        true
    }

    /// Undo takes a waiting removal back, the one asked for last first.
    /// Nothing has gone yet.
    pub(super) fn cancel_removal(&mut self) -> bool {
        if let Some(what) = self.plugin_starts.removals.next.pop_back() {
            if let Some(name) = self.removal_name(&what) {
                self.status = format!("kept {name}.");
            }
            return true;
        }
        let waiting = self.plugin_starts.removals.waiting.as_mut();
        let Some(waiting) = waiting.filter(|waiting| !waiting.cancelled) else {
            return false;
        };
        waiting.cancelled = true;
        if let Some(states) = &waiting.states {
            states.let_go();
        }
        let what = waiting.what.clone();
        if let Some(name) = self.removal_name(&what) {
            self.status = format!("kept {name}.");
        }
        true
    }

    /// Rusty closes now, so a waiting removal does not happen, and Play hears no
    /// answer. Their plug-ins can be asked again when this returns.
    pub(super) fn end_removal_wait(&mut self) {
        self.plugin_starts.asking.finish();
        let waiting = self.plugin_starts.removals.waiting.take();
        if let Some(states) = waiting.and_then(|waiting| waiting.states) {
            states.finish();
        }
        self.forget_removals();
    }

    /// The questions stopped with a removal that still waits.
    pub(super) fn quiet_after_removal(&mut self) -> bool {
        let waiting = self.plugin_starts.removals.waiting.as_mut();
        waiting.map(|waiting| waiting.quiet = true).is_some()
    }

    /// The project was replaced, and its ids mean something else now.
    pub(super) fn forget_removals(&mut self) {
        self.plugin_starts.removals = Removals::default();
    }

    /// Whether a delete waits for an answer from the user.
    pub(super) fn delete_question_open(&self) -> bool {
        !self.clip_delete.is_empty()
            || !self.track_delete.is_empty()
            || self.plugin_starts.removals.lossy.is_some()
    }

    /// None once it went another way, such as by undo.
    fn removal_name(&self, what: &Removal) -> Option<String> {
        let tracks = &self.project.tracks;
        match what {
            Removal::Channels(ids) if ids.len() > 1 => Some(format!("{} channels", ids.len())),
            Removal::Channels(ids) => tracks
                .iter()
                .find(|track| ids.contains(&track.id))
                .map(|track| format!("‘{}’", track.name)),
            Removal::Devices(_, devices) if devices.len() > 1 => {
                Some(format!("{} devices", devices.len()))
            }
            Removal::Devices(owner, devices) => devices
                .first()
                .and_then(|device| self.device_name(*owner, *device)),
            Removal::Part(owner, part) => self.part_name(*owner, *part),
        }
    }

    /// The question no setting switches off.
    pub(super) fn draw_lossy_delete_window(&mut self, ctx: &egui::Context) {
        let Some((what, silent)) = &self.plugin_starts.removals.lossy else {
            return;
        };
        let Some(name) = self.removal_name(what) else {
            self.plugin_starts.removals.lossy = None;
            return;
        };
        let why = match silent.as_slice() {
            [] => "a plug-in did not hand over its latest sound. ctrl+z brings it back with the settings it had before.".to_owned(),
            [one] => format!(
                "‘{one}’ did not hand over its latest sound. ctrl+z brings it back with the settings it had before."
            ),
            [one, more @ ..] => format!(
                "‘{one}’ and {} more did not hand over their latest sound. ctrl+z brings them back with the settings they had before.",
                more.len()
            ),
        };
        let mut answer = None;
        eg_window("can't undo fully")
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label(format!("remove {name}?"));
                ui.weak(why);
                answer = delete_answer(ui, "remove");
            });
        let Some(confirmed) = answer else { return };
        let what = self.plugin_starts.removals.lossy.take();
        if let Some((what, _)) = what.filter(|_| confirmed) {
            self.take_out(what);
        }
    }
}
