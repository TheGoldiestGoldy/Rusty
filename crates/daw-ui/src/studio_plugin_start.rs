// SPDX-License-Identifier: GPL-3.0-or-later
//! Start live plug-in workers before a graph is compiled.
//!
//! A worker that loads slowly or never answers used to hold the interface
//! thread inside the compile. Play, live edits and recording now ask
//! `plugins_ready` first. It starts the missing workers on background threads
//! and runs the request again once they have all answered. The compile then
//! takes the started workers. A compile that finds none starts the worker
//! itself, as before.
//!
//! What holds:
//! - A request asks the running plug-ins for what was chosen in their own
//!   windows when it is made. See `studio_plugin_ask.rs`. A live edit, which
//!   keeps the running ones, captures what moved in them.
//! - Moving a parameter by automation alone does not restart a worker. If a
//!   plug-in announces a state change during automation, that notice is still
//!   captured and may restart the worker.
//! - A value set by hand that no saved state holds yet goes to the started
//!   worker before it plays, and into the project once it does. See
//!   `studio_plugin_hand_set.rs`.
//! - When the plug-in says its state changed, as after a preset loaded in its
//!   window, it is asked again and the worker starts again, once per wait.
//! - The project may change while the graph still plays the previous one.
//!   `running_insert` alone decides which worker speaks for an insert, by track,
//!   uid, bundle and class. An insert without its own worker gets none.
//! - A saved state that undo or a preset replaced during a wait is not
//!   overwritten by the worker that still plays the old one.
//! - A cancelled request never starts later.
//! - Every request runs, is cancelled, or says why it did not start.
//!
//! Play, Record and the monitor also wait here for audio that is not decoded
//! yet. See `studio_play_decode.rs`.
//!
//! One request waits at a time. Publication is not a request: its job is its
//! own queue, so it only asks whether its workers are ready. It lets a waiting
//! request go first, and never captures, because its job is valid only for the
//! project it was made from.

use super::studio_export_sound::PrintSounds;
use super::*;
use daw_core::plugin_state::PluginStateBlob;
use std::sync::Condvar;

/// Starts that may run at once. The rest wait their turn.
const MAX_STARTING: usize = 4;
const STARTING: &str = "starting plug-ins…";
const NOT_RECORDING: &str = "recording not started";

pub(super) type Started =
    Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure>;

/// What runs again once the plug-ins have answered.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StartRequest {
    /// The first scene is already chosen when Play starts to wait.
    Play {
        view: View,
    },
    Monitor,
    Rebuild,
    Record,
    SessionTake {
        track: u64,
        scene: u64,
    },
}

impl StartRequest {
    /// Brings the running graph up to date; nobody pressed a transport key.
    fn is_refresh(self) -> bool {
        matches!(self, Self::Monitor | Self::Rebuild)
    }

    fn is_take(self) -> bool {
        matches!(self, Self::Record | Self::SessionTake { .. })
    }
}

struct Waiting {
    request: StartRequest,
    project: u64,
    previous_status: String,
    notes: MonitorNotes,
}

/// Track and insert uid. A uid is unique only within its track: a duplicated
/// channel keeps the uids of its plug-ins.
type InsertAt = (u64, u64);

struct Job<'a> {
    track: u64,
    identity: u64,
    insert: &'a ClapLiveInsert,
    instrument: bool,
    rate: u32,
}

struct Slot {
    at: InsertAt,
    identity: u64,
    state: Option<PluginStateBlob>,
    /// Values set by hand that the state this worker starts from may lack.
    changed: ByHand,
    cancel: Arc<AtomicBool>,
    receiver: Option<Receiver<Started>>,
    started: Option<Started>,
}

impl Slot {
    fn set_by_hand(&mut self, values: &[(u32, f64)]) {
        for &(id, value) in values {
            match self.changed.iter_mut().find(|changed| changed.0 == id) {
                Some(changed) => changed.1 = value,
                None => self.changed.push((id, value)),
            }
        }
    }

    fn poll(&mut self) -> bool {
        if let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok(started) => self.started = Some(started),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    self.started = Some(Err(String::from("the plug-in start stopped").into()));
                }
            }
            self.receiver = None;
        }
        true
    }
}

/// One of the `MAX_STARTING` places. Dropping it lets the next start go, also
/// when the start panicked.
struct Permit(Arc<(Mutex<usize>, Condvar)>);

impl Permit {
    fn wait(running: Arc<(Mutex<usize>, Condvar)>) -> Self {
        let (count, freed) = &*running;
        let mut count = count.lock().unwrap_or_else(|error| error.into_inner());
        while *count >= MAX_STARTING {
            count = freed.wait(count).unwrap_or_else(|error| error.into_inner());
        }
        *count += 1;
        drop(count);
        Self(running)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let (count, freed) = &*self.0;
        *count.lock().unwrap_or_else(|error| error.into_inner()) -= 1;
        freed.notify_one();
    }
}

/// Capture a running insert into the project. Workers already started for it
/// stay good, unless the plug-in had said that its state changed. `callback`
/// is `Studio::running_callback`.
pub(super) fn capture_insert(
    starts: &mut PluginStarts,
    insert: &mut ClapLiveInsert,
    rate: u32,
    runtime: &LivePluginRuntime,
    callback: Option<Duration>,
    replay: Option<&PluginManager>,
) -> Result<(), String> {
    let at = (runtime.track, insert.uid);
    let unsaved = runtime.unsaved_values();
    // Without a stream too: a parked worker never plays what undo restored.
    if starts.replaced_state(insert, runtime)
        || callback.is_none() && *runtime.continues.borrow() != insert.state
    {
        return Ok(());
    }
    let taken = !unsaved.is_empty() && runtime.has_taken_values(callback);
    // A preset loaded in the plug-in's window is newer than what it had taken.
    // A parked plug-in tells what its window moved, and its state has all that.
    let parked = callback.is_none();
    let untaken = (parked || starts.announced.get(&at) == Some(&true))
        .then(|| runtime.control.untaken_params());
    let before = insert.state.clone();
    capture_running_insert(insert, rate, runtime, replay)?;
    // Some say that they changed for automation too, so that counts once.
    let for_automation = starts.announced.get(&at) == Some(&false)
        && runtime.control.has_automation()
        && runtime.only_says_so();
    let by_itself = runtime.changed_by_itself() && !for_automation;
    runtime.state_stored();
    runtime.continues.replace(insert.state.clone());
    starts.sound_stored(at, &before, insert);
    if insert.state.is_none() {
        // The plug-in keeps no state, so its values stay beside the project.
        return Ok(());
    }
    starts.state_captured(at, &before, &insert.state, (!by_itself).then_some(&unsaved));
    if taken {
        runtime.values_saved();
        return Ok(());
    }
    if let Some(untaken) = untaken {
        if parked {
            // Reported while it was asked, from a block before the state.
            runtime.note_unsaved_values();
        }
        runtime.values_saved_except(&untaken);
    }
    if callback.is_some() && !unsaved.is_empty() {
        runtime.capture_later();
    }
    Ok(())
}

/// Capture a running insert into a copy of it. The project keeps its own state,
/// so what was moved still counts as moved.
pub(super) fn capture_for_copy(
    insert: &mut ClapLiveInsert,
    rate: u32,
    runtime: &LivePluginRuntime,
    replay: Option<&PluginManager>,
) -> Result<(), String> {
    let moved = runtime.control.with_params(|table| table.dirty);
    let captured = capture_running_insert(insert, rate, runtime, replay);
    if moved == Some(true) {
        runtime.control.update_params(|table| table.dirty = true);
    }
    captured
}

pub(super) fn plugin_name(insert: &ClapLiveInsert) -> std::borrow::Cow<'_, str> {
    insert
        .bundle
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
}

/// Run `capture` for every enabled insert of `track` that has a worker of its
/// own. Returns what could not be captured.
pub(super) fn capture_track(
    track: &mut Track,
    runtimes: &HashMap<u64, LivePluginRuntime>,
    controls: &HashMap<InsertAt, u64>,
    mut capture: impl FnMut(&mut ClapLiveInsert, &LivePluginRuntime) -> Result<(), String>,
) -> Vec<String> {
    visit_worker_inserts(track, runtimes, controls, |insert, runtime| {
        if insert.enabled {
            capture(insert, runtime)
        } else {
            Ok(())
        }
    })
}

/// Receiving an already requested snapshot must also find a subsequently
/// bypassed insert. Identity is still checked by `running_insert`.
pub(super) fn visit_worker_inserts(
    track: &mut Track,
    runtimes: &HashMap<u64, LivePluginRuntime>,
    controls: &HashMap<InsertAt, u64>,
    mut capture: impl FnMut(&mut ClapLiveInsert, &LivePluginRuntime) -> Result<(), String>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let (id, name) = (track.id, &track.name);
    let mut each = |insert: &mut ClapLiveInsert| {
        if let Some(runtime) = running_insert(runtimes, controls, id, insert)
            && let Err(error) = capture(insert, runtime)
        {
            warnings.push(format!(
                "{} on {name}: kept previous plug-in state ({error})",
                plugin_name(insert)
            ));
        }
    };
    track.live_inserts.iter_mut().for_each(&mut each);
    for rack in &mut track.racks {
        rack.visit_plugins_mut(&mut |insert, _instrument| each(insert));
    }
    warnings
}

/// Plug-ins started ahead of a compile. Dropping a result nobody took stops
/// its worker from the bridge thread, never from the interface thread.
#[derive(Default)]
pub(super) struct PluginStarts {
    pub(super) closing: Option<StateCollection>,
    pub(super) removals: Removals,
    pub(super) asking: Asking,
    /// The window, which a thread wakes when a plug-in has started or answered.
    pub(super) wake: Option<egui::Context>,
    waiting: Option<Waiting>,
    slots: Vec<Slot>,
    /// Inserts whose plug-in said its state changed; true until captured. This
    /// counts once per wait, because some say so for automation too.
    pub(super) announced: HashMap<InsertAt, bool>,
    pub(super) kept: KeptValues,
    /// While a bounce or a freeze renders.
    pub(super) printing: Option<PrintSounds>,
    pub(super) decode: PlayDecode,
    running: Arc<(Mutex<usize>, Condvar)>,
    /// A live edit or monitor start gave way to `waiting`. It runs if that
    /// goes away before anything was compiled.
    refresh_owed: bool,
    /// The request that has waited and is running now.
    resumed: Option<StartRequest>,
    /// Above zero while a caller cannot wait for a later frame.
    in_place: u32,
}

/// Everything about one insert that a worker is started with, apart from the
/// saved state. A running worker with this identity can be adopted.
pub(super) fn plugin_identity(
    insert: &ClapLiveInsert,
    track: u64,
    slot: Option<usize>,
    instrument: bool,
    rate: u32,
) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (
        track,
        slot,
        insert.uid,
        &insert.bundle,
        &insert.class_id,
        instrument,
        rate,
        plugin_limits_on(),
    )
        .hash(&mut hash);
    hash.finish()
}

#[cfg(test)]
thread_local! {
    static TEST_HOST: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn use_test_host(host: Option<PathBuf>) {
    TEST_HOST.with(|slot| *slot.borrow_mut() = host);
}

/// The plug-in worker program. A test can swap in a fake one for its own
/// starts without touching the environment other tests share.
pub(super) fn plugin_host_path() -> Result<PathBuf, String> {
    #[cfg(test)]
    if let Some(path) = TEST_HOST.with(|host| host.borrow().clone()) {
        return Ok(path);
    }
    crate::plugin_worker_path()
}

impl PluginStarts {
    /// The worker started for this insert. One that is still starting is
    /// waited for: starting a second one would take longer.
    pub(super) fn take(&mut self, identity: u64, insert: &ClapLiveInsert) -> Option<Started> {
        let at = self
            .slots
            .iter()
            .position(|slot| slot.identity == identity && slot.state == insert.state)?;
        let slot = self.slots.remove(at);
        let started = slot.started.or_else(|| slot.receiver?.recv().ok());
        if let Some(Ok((_, _, runtime))) = &started {
            runtime.hand_over(&slot.changed);
        }
        started
    }

    /// During a wait: the insert's saved state is no longer the one this worker
    /// continues from. The worker started for it speaks for it soon.
    pub(super) fn replaced_state(
        &self,
        insert: &ClapLiveInsert,
        runtime: &LivePluginRuntime,
    ) -> bool {
        self.waiting.is_some() && *runtime.continues.borrow() != insert.state
    }

    /// Whether the plug-in that runs may say what `insert` sounds like in the
    /// song, for Play and for every render. No while it only has what undo or a
    /// preset of Rusty's own has replaced, and no while it is being replaced: it
    /// speaks for an older state. `streams`: a stream runs now, so it is heard.
    /// Then what he set in it since is his sound. Without one it never plays what
    /// undo restored, and one that continues from another state is not asked. Play
    /// parks the stream before it asks.
    pub(super) fn speaks_for(
        &self,
        insert: &ClapLiveInsert,
        runtime: &LivePluginRuntime,
        streams: bool,
    ) -> bool {
        !runtime.has_only_what_was_replaced()
            && !self.replaced_state(insert, runtime)
            && (streams || *runtime.continues.borrow() == insert.state)
    }

    /// He has set something in this plug-in: on its card, in its window or from a
    /// MIDI control.
    pub(super) fn set_by_hand(&mut self, at: InsertAt) {
        if let Some(printing) = &mut self.printing {
            printing.set(at);
        }
    }

    /// The song has taken over what the plug-in sounds like. `before` is the state
    /// it held until now.
    pub(super) fn sound_stored(
        &mut self,
        at: InsertAt,
        before: &Option<PluginStateBlob>,
        insert: &ClapLiveInsert,
    ) {
        if let Some(printing) = &mut self.printing {
            printing.stored(at, before, insert);
        }
    }

    /// The project has a newer state of this insert. A worker started for it
    /// stays good when it gets every value that differs: automation moves the
    /// others, and `unsaved` are those set by hand. None when the plug-in may
    /// have changed by itself: then only a worker started from the new state
    /// sounds like it.
    pub(super) fn state_captured(
        &mut self,
        at: InsertAt,
        before: &Option<PluginStateBlob>,
        after: &Option<PluginStateBlob>,
        unsaved: Option<&ByHand>,
    ) {
        let said = self.announced.get_mut(&at).is_some_and(std::mem::take);
        let Some(unsaved) = unsaved.filter(|_| !said) else {
            self.forget_changed(at);
            return;
        };
        for slot in &mut self.slots {
            if slot.at == at && slot.state == *before {
                slot.state.clone_from(after);
                // Its worker started from the state before.
                slot.set_by_hand(unsaved);
            }
        }
    }

    /// Values set by hand so far no longer count for this insert. A worker
    /// waiting to get them is started again from the saved state.
    pub(super) fn forget_changed(&mut self, at: InsertAt) {
        self.slots.retain(|slot| {
            let keep = slot.at != at || slot.changed.is_empty();
            if !keep {
                slot.cancel.store(true, Ordering::Release);
            }
            keep
        });
    }

    /// The plug-in said that its state changed.
    pub(super) fn state_announced(&mut self, at: InsertAt, runtime: &LivePluginRuntime) {
        // Some say so for automation too, or for the values they start with.
        if !runtime.only_says_so() {
            self.set_by_hand(at);
        }
        if self.slots.iter().any(|slot| slot.at == at) {
            self.announced.entry(at).or_insert(true);
        }
    }

    /// A finished compile holds every edit so far. Drop what it left behind.
    pub(super) fn compiled(&mut self) {
        if self.waiting.is_none() {
            self.refresh_owed = false;
            self.clear_slots();
        }
    }

    /// Rusty is reading settings that no file holds yet.
    pub(super) fn keeps_settings(&self) -> bool {
        self.closing.is_some()
            || self.removals.waiting()
            || self.removals.follow()
            || self.asking.waiting()
    }

    pub(super) fn begin_closing(&mut self, closing: StateCollection) {
        // Prestarted workers would replay the state before this capture.
        self.clear_slots();
        self.resumed = None;
        self.closing = Some(closing);
    }

    fn clear_slots(&mut self) {
        self.decode = PlayDecode::default();
        self.asking.let_go();
        self.announced.clear();
        for slot in self.slots.drain(..) {
            slot.cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn pending(&self) -> Option<StartRequest> {
        self.waiting.as_ref().map(|waiting| waiting.request)
    }

    pub(super) fn monitor_notes(&mut self) -> Option<&mut MonitorNotes> {
        self.waiting
            .as_mut()
            .filter(|waiting| waiting.request == StartRequest::Monitor)
            .map(|waiting| &mut waiting.notes)
    }

    pub(super) fn resuming_monitor(&self) -> bool {
        self.resumed == Some(StartRequest::Monitor)
    }

    /// Keep matching starts, begin the missing ones and stop the rest.
    /// True when every wanted plug-in has answered.
    fn reconcile(&mut self, jobs: Vec<Job<'_>>, unsaved: impl Fn(&Job<'_>) -> ByHand) -> bool {
        let mut old = std::mem::take(&mut self.slots);
        for job in jobs {
            let same = old
                .iter()
                .position(|slot| slot.identity == job.identity && slot.state == job.insert.state);
            let unsaved = unsaved(&job);
            let mut slot = match same {
                Some(at) => old.remove(at),
                None => self.spawn(job),
            };
            slot.set_by_hand(&unsaved);
            self.slots.push(slot);
        }
        for slot in old {
            slot.cancel.store(true, Ordering::Release);
        }
        self.slots.iter_mut().all(Slot::poll)
    }

    fn spawn(&self, job: Job<'_>) -> Slot {
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        let running = Arc::clone(&self.running);
        let insert = job.insert.clone();
        let (rate, instrument) = (job.rate, job.instrument);
        // As in the identity this start was given.
        let limited = plugin_limits_on();
        let wake = self.wake.clone();
        #[cfg(test)]
        let host = TEST_HOST.with(|host| host.borrow().clone());
        let spawned = std::thread::Builder::new()
            .name("rusty-plugin-start".into())
            .spawn(move || {
                #[cfg(test)]
                use_test_host(host);
                let _permit = Permit::wait(running);
                if !cancelled.load(Ordering::Acquire) {
                    // A cancelled result is dropped here, which stops it.
                    let _ = sender.send(prepare_live_plugin_with_transport(
                        &insert, rate, instrument, false, false, limited,
                    ));
                    if let Some(window) = wake {
                        window.request_repaint();
                    }
                }
            });
        let started = spawned
            .err()
            .map(|error| Err(format!("could not start the plug-in: {error}").into()));
        Slot {
            at: (job.track, job.insert.uid),
            identity: job.identity,
            state: job.insert.state.clone(),
            changed: ByHand::new(),
            cancel,
            receiver: started.is_none().then_some(receiver),
            started,
        }
    }
}

/// Counts `in_place` back down, also when the work inside panics.
struct InPlace<'a>(&'a mut Studio);

impl Drop for InPlace<'_> {
    fn drop(&mut self) {
        self.0.plugin_starts.in_place -= 1;
    }
}

impl Studio {
    /// Call before a realtime compile. True: go on now. False: the missing
    /// plug-ins are starting, and `request` runs again when they have answered.
    pub(super) fn plugins_ready(&mut self, request: StartRequest) -> bool {
        if self.plugin_starts.in_place > 0 && self.plugin_starts.closing.is_none() {
            return true;
        }
        // The sample rate may have moved since the request was found ready.
        if self
            .plugin_starts
            .resumed
            .take_if(|r| *r == request)
            .is_some()
            && self.request_media_ready(request)
        {
            return true;
        }
        let pending = self.plugin_starts.pending();
        if pending.is_some_and(|pending| !pending.is_refresh()) && request.is_refresh() {
            self.plugin_starts.refresh_owed = true;
            return false;
        }
        if pending != Some(request) && self.plugin_starts.closing.is_none() {
            self.plugin_starts.refresh_owed |= pending.is_some_and(StartRequest::is_refresh);
            // Keep what only a running plug-in knows before it is replaced.
            // Nothing is replaced when no worker is missing.
            let missing = self.request_needs_plugins(request);
            if missing {
                self.poll_native_plugin_edits();
                self.report_plugin_worker_failures();
            }
            if request != StartRequest::Rebuild {
                self.ask_changed_plugins();
            } else if missing {
                // As in the compile.
                self.capture_moved_plugin_states();
            }
        }
        let media = self.request_media_ready(request);
        if self.requested_plugins_started(request)
            && media
            && self.plugin_starts.asking.holds().is_none()
        {
            self.finish_waiting();
            return true;
        }
        let previous_status = match self.plugin_starts.waiting.take() {
            Some(waiting) => waiting.previous_status,
            None => self.status.clone(),
        };
        if request != StartRequest::Monitor {
            self.status = self.waiting_status().into();
        }
        self.plugin_starts.waiting = Some(Waiting {
            request,
            project: self.project_generation,
            previous_status,
            notes: MonitorNotes::default(),
        });
        false
    }

    /// The view a request compiles, and whether it keeps running workers.
    fn request_scope(&self, request: StartRequest) -> (View, bool) {
        match request {
            StartRequest::Play { view } => (view, false),
            StartRequest::Rebuild => (self.playback_view, true),
            StartRequest::SessionTake { .. } => (View::Session, false),
            StartRequest::Monitor | StartRequest::Record => (self.view, false),
        }
    }

    /// A live edit's audio is prepared by publication, so it never waits here.
    fn request_media_ready(&mut self, request: StartRequest) -> bool {
        if request == StartRequest::Rebuild {
            return true;
        }
        let (view, _) = self.request_scope(request);
        let mut decode = std::mem::take(&mut self.plugin_starts.decode);
        let ready = self.media_ready(view, &mut decode);
        self.plugin_starts.decode = decode;
        ready
    }

    fn waiting_status(&self) -> &'static str {
        if self.plugin_starts.decode.working() {
            LOADING
        } else {
            STARTING
        }
    }

    fn request_needs_plugins(&self, request: StartRequest) -> bool {
        let (view, adopt) = self.request_scope(request);
        !self.plugin_start_jobs(view, adopt).is_empty()
    }

    /// Follows edits made while the request waits.
    fn requested_plugins_started(&mut self, request: StartRequest) -> bool {
        let (view, adopt) = self.request_scope(request);
        self.missing_plugins_started(view, adopt)
    }

    fn missing_plugins_started(&mut self, view: View, adopt: bool) -> bool {
        if self.plugin_starts.closing.is_some() {
            return false;
        }
        self.project.ensure_insert_uids();
        // The jobs borrow the project: nothing is copied for a worker that
        // is already starting.
        let mut starts = std::mem::take(&mut self.plugin_starts);
        // `unsaved_plugin_values` reads these.
        std::mem::swap(&mut starts.kept, &mut self.plugin_starts.kept);
        let any_unsaved = std::cell::Cell::new(false);
        let ready = starts.reconcile(self.plugin_start_jobs(view, adopt), |job| {
            let values = self.unsaved_plugin_values(job.track, job.insert);
            any_unsaved.set(any_unsaved.get() || !values.is_empty());
            values
        });
        std::mem::swap(&mut starts.kept, &mut self.plugin_starts.kept);
        self.plugin_starts = starts;
        self.dirty |= any_unsaved.get();
        ready
    }

    /// A copy of the track with the running plug-ins' latest state.
    pub(super) fn track_with_running_states(&mut self, id: u64) -> Option<Track> {
        let mut copy = self.project.tracks.iter().find(|t| t.id == id)?.clone();
        if self.driver.is_none() {
            return Some(copy);
        }
        self.plugin_starts.asking.pause();
        let warnings = capture_track(
            &mut copy,
            &self.live_plugin_runtimes,
            &self.live_plugin_controls,
            |insert, runtime| {
                if self.plugin_starts.replaced_state(insert, runtime) {
                    return Ok(());
                }
                capture_for_copy(
                    insert,
                    self.sample_rate,
                    runtime,
                    Some(&self.plugin_manager),
                )
            },
        );
        if !warnings.is_empty() {
            self.error = Some(warnings.join("; "));
        }
        Some(copy)
    }

    /// Run `work` without waiting for a later frame: what it compiles takes
    /// the started plug-ins and starts any others itself.
    pub(super) fn with_plugins_in_place<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        self.plugin_starts.in_place += 1;
        let in_place = InPlace(self);
        work(in_place.0)
    }

    /// An external clock cannot be kept waiting. Its start replaces a waiting
    /// request and uses the workers started for it, and the answers that are in.
    /// A plug-in that changed and was not asked, or has not answered, is named.
    pub(super) fn start_playback_for_clock(&mut self) {
        if self.plugin_starts.closing.is_some() {
            self.error = Some("playback not started: rusty is still keeping your plug-in settings. restart the external clock in a moment.".into());
            return;
        }
        let take = self
            .plugin_starts
            .pending()
            .is_some_and(StartRequest::is_take);
        // Take what was changed since the last frame along.
        self.poll_native_plugin_edits();
        if let Some(request) = self.plugin_starts.pending() {
            self.take_plugin_answers(false);
            self.requested_plugins_started(request);
        }
        let late = self.end_plugin_questions();
        self.finish_waiting();
        self.with_plugins_in_place(Self::start_playback);
        if take {
            self.error = Some("recording not started: the external clock started playback.".into());
        }
        self.say_which_were_late(late);
    }

    /// True while Play or a recording waits to start the transport.
    pub(super) fn transport_waits_for_plugins(&self) -> bool {
        self.plugin_starts
            .pending()
            .is_some_and(|pending| !pending.is_refresh())
    }

    fn finish_waiting(&mut self) {
        if let Some(waiting) = self.plugin_starts.waiting.take()
            && (self.status == STARTING || self.status == LOADING)
        {
            self.status = waiting.previous_status;
        }
    }

    /// Forget every request and stop the workers started for it.
    pub(super) fn cancel_plugin_starts(&mut self, reason: &str) {
        let audio_only = self.plugin_starts.decode.working() && self.plugin_starts.slots.is_empty();
        let reason = if audio_only {
            reason.replace("plug-ins started", "audio loaded")
        } else {
            reason.into()
        };
        if self.cancel_waiting_take() {
            self.error = Some(format!("recording not started: {reason}."));
        }
        self.finish_waiting();
        self.plugin_starts.refresh_owed = false;
        self.plugin_starts.clear_slots();
    }

    /// Call off a recording that waits for its plug-ins, and nothing else.
    pub(super) fn cancel_waiting_take(&mut self) -> bool {
        let take = self
            .plugin_starts
            .pending()
            .is_some_and(StartRequest::is_take);
        if take {
            self.finish_waiting();
            self.plugin_starts.clear_slots();
            self.status = NOT_RECORDING.into();
        }
        take
    }

    /// Once per frame: run the waiting request when all have answered.
    pub(super) fn poll_plugin_starts(&mut self, ctx: &egui::Context) {
        self.plugin_starts.wake.get_or_insert_with(|| ctx.clone());
        if !self.poll_closing_plugins(ctx) {
            return;
        }
        if self.plugin_starts.asking.waiting() {
            self.poll_native_plugin_edits();
            self.take_plugin_answers(ctx.input(|input| input.pointer.any_down()));
        }
        self.poll_removal(ctx);
        if self.plugin_starts.waiting.is_none() {
            self.capture_handed_over_values();
        }
        let Some(waiting) = &self.plugin_starts.waiting else {
            self.plugin_starts.decode = PlayDecode::default();
            if self.plugin_starts.refresh_owed {
                // Publication compiles the edit too, without a restart.
                if self.publication_transaction_blocks_restart() {
                    return;
                }
                self.plugin_starts.refresh_owed = false;
                if self.playing {
                    self.restart_for_edit();
                } else {
                    self.start_monitor_driver();
                }
            } else if self.publication_rebuild_job.is_none() {
                self.plugin_starts.clear_slots();
            }
            return;
        };
        let (request, project) = (waiting.request, waiting.project);
        repaint::after(ctx, repaint::MOTION);
        if project != self.project_generation {
            self.cancel_plugin_starts("the project changed while plug-ins started");
            return;
        }
        self.poll_native_plugin_edits();
        let media = self.request_media_ready(request);
        let started = self.requested_plugins_started(request);
        if started && media {
            self.ask_announced_plugins();
        }
        let holds = self.plugin_starts.asking.holds();
        if !started || !media || holds.is_some() {
            if let Some(left) = holds {
                repaint::after(ctx, left);
            }
            if self.status == STARTING || self.status == LOADING {
                self.status = self.waiting_status().into();
            }
            return;
        }
        // A live edit keeps the running plug-ins, and with them what they know.
        let late = (request != StartRequest::Rebuild)
            .then(|| self.end_plugin_questions())
            .flatten();
        let notes = self.plugin_starts.monitor_notes().map(std::mem::take);
        self.finish_waiting();
        let failed = self.plugin_starts.decode.failed.clone();
        if request == StartRequest::Rebuild && self.publication_transaction_blocks_restart() {
            self.plugin_starts.refresh_owed = true;
            return;
        }
        self.plugin_starts.resumed = Some(request);
        match request {
            StartRequest::Play { view } => {
                if !self.playing {
                    let visible = self.view;
                    self.view = view;
                    self.start_playback_with_sources(false);
                    self.view = visible;
                }
            }
            StartRequest::Monitor => {
                self.start_monitor_driver();
                if let Some(notes) = notes {
                    if self.driver.is_some() {
                        self.play_monitor_notes(ctx, notes);
                    } else if let Some(pending) = self.plugin_starts.monitor_notes() {
                        *pending = notes;
                    }
                }
            }
            StartRequest::Rebuild => {
                if self.playing {
                    self.restart_for_edit();
                }
            }
            StartRequest::Record => self.toggle_recording(),
            StartRequest::SessionTake { track, scene } => self.toggle_session_take(track, scene),
        }
        self.plugin_starts.resumed = None;
        if self.plugin_starts.pending().is_none() {
            self.report_undecoded_media(&failed);
            self.say_which_were_late(late);
        }
        // A take that had to wait again has not failed.
        if request.is_take()
            && self.plugin_starts.pending().is_none()
            && !self.audio_take_present()
            && !self.midi_take_present()
            && self.session_performance.is_none()
        {
            self.status = NOT_RECORDING.into();
        }
    }

    /// The gate for Record. It runs before anything is armed, so a count-in
    /// or punch starts only once the plug-ins are ready.
    pub(super) fn record_plugins_ready(&mut self, request: StartRequest) -> bool {
        if self.plugin_starts.in_place == 0 {
            if self.plugin_starts.resumed != Some(request)
                && self.plugin_starts.pending() == Some(request)
            {
                // Pressing Record again while waiting calls it off.
                self.cancel_waiting_take();
                return false;
            }
            // Load for the rate the take will open at.
            self.prepare_recording_rate();
        }
        self.plugins_ready(request)
    }

    /// True when a publication job may compile. Otherwise it stays queued.
    pub(super) fn publication_plugins_ready(&mut self) -> bool {
        let Some(job) = &self.publication_rebuild_job else {
            return true;
        };
        if job
            .expected_playback_instance
            .is_some_and(|instance| instance != self.playback_instance)
        {
            return true;
        }
        let (view, adopt) = match job.purpose {
            PublicationRebuildPurpose::LiveRefresh => (job.expected_playback_view, true),
            PublicationRebuildPurpose::FullRestart => (job.expected_playback_view, false),
            PublicationRebuildPurpose::MonitorRefresh | PublicationRebuildPurpose::QueuedMedia => {
                (job.expected_view, false)
            }
        };
        if self.plugin_starts.waiting.is_some() {
            return false;
        }
        self.missing_plugins_started(view, adopt)
    }

    /// The workers a compile would start: the same tracks, inserts and refusals
    /// as `compiled_export_routing`.
    fn plugin_start_jobs<'a>(&'a self, view: View, adopt: bool) -> Vec<Job<'a>> {
        let session = view == View::Session;
        let any = self.project.tracks.iter().any(|track| {
            track.live_inserts.iter().any(|insert| insert.enabled) || !track.racks.is_empty()
        });
        if !any
            || self.project.validate_racks().is_err()
            || self.project.validate_input_taps().is_err()
            || self.project.tracks.iter().any(|track| {
                (session || track.frozen.is_none()) && !track_rack_graph_supported(track, true)
            })
        {
            return Vec::new();
        }
        let rate = self.sample_rate;
        let has_host = plugin_host_path().is_ok_and(|host| host.is_file());
        let mut jobs = Vec::new();
        let mut running = HashMap::<u64, usize>::new();
        if adopt {
            for runtime in self.live_plugin_runtimes.values() {
                if !runtime.bridge.is_finished() {
                    *running.entry(runtime.identity).or_default() += 1;
                }
            }
        }
        let mut want = |insert: &'a ClapLiveInsert,
                        track: u64,
                        slot: Option<usize>,
                        instrument: bool,
                        count: usize| {
            let extension = insert.bundle.extension().and_then(|ext| ext.to_str());
            // Anything else fails at once inside the compile, without waiting.
            let may_wait = has_host
                && match extension {
                    Some("vst3") => true,
                    Some("clap" | "lv2") => !insert.class_id.trim().is_empty(),
                    _ => false,
                };
            if !insert.enabled
                || !may_wait
                || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                || !insert.bundle.exists()
            {
                return;
            }
            let identity = plugin_identity(insert, track, slot, instrument, rate);
            for _ in 0..count {
                match running.get_mut(&identity) {
                    Some(left) if *left > 0 => *left -= 1,
                    _ => jobs.push(Job {
                        track,
                        identity,
                        insert,
                        instrument,
                        rate,
                    }),
                }
            }
        };
        for track in &self.project.tracks {
            let bus = matches!(track.kind, TrackKind::Group | TrackKind::Return);
            if !bus && !session && track.frozen.is_some() {
                continue;
            }
            // A MIDI track renders once for the monitor and once more for its
            // Session or captured-performance lane.
            let nodes = if track.kind != TrackKind::Midi {
                1
            } else if session {
                1 + usize::from(!track.session_slots.is_empty())
            } else {
                1 + usize::from(!self.performance_clips(track).is_empty())
            };
            let racked_midi =
                track.kind == TrackKind::Midi && Self::instrument_rack(track).is_some();
            let flat = match track.kind {
                TrackKind::Midi => !racked_midi,
                TrackKind::Audio => Self::audio_uses_insert_bus(track),
                _ => true,
            };
            if flat {
                let instrument = (track.kind == TrackKind::Midi)
                    .then(|| track.live_instrument_index())
                    .flatten();
                for (index, insert) in track.live_inserts.iter().enumerate() {
                    want(
                        insert,
                        track.id,
                        Some(index),
                        instrument == Some(index),
                        nodes,
                    );
                }
            }
            let racks =
                racked_midi || (track.kind != TrackKind::Midi && rack_uses_expanded_graph(track));
            if racks {
                for rack in &track.racks {
                    rack.visit_plugins(&mut |insert, instrument| {
                        want(insert, track.id, None, instrument, nodes);
                    });
                }
            }
        }
        jobs
    }
}

#[cfg(test)]
#[path = "studio_plugin_start_tests.rs"]
mod plugin_start_tests;
