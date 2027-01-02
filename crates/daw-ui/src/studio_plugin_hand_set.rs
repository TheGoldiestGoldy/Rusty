// SPDX-License-Identifier: GPL-3.0-or-later
//! Plug-in values set by hand that the project does not hold yet.
//!
//! The project keeps such a value only inside the state its worker saves. A
//! worker gets values from the audio thread, so without a running stream (Play
//! waits, or playback is stopped) no state holds them. They are then unsaved:
//! the project stays marked as changed, the next worker started for the insert
//! gets them, and its state is captured once it has them.

use super::*;
use daw_core::plugin_state::PendingPluginValues;
use std::collections::BTreeSet;
use std::task::Poll;

#[cfg(test)]
thread_local! {
    /// As if the computer could not start another thread.
    pub(super) static TEST_NO_STATE_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A plug-in asked what it sounds like now.
pub(super) struct StateRequest {
    request: daw_engine::plugin_state_request::PluginStateRequest,
    control: LivePluginControl,
    insert: ClapLiveInsert,
    class_id: String,
    instrument: bool,
    untaken: BTreeSet<u32>,
    continues: Option<daw_core::plugin_state::PluginStateBlob>,
    /// Track and insert uid.
    at: (u64, u64),
    asked: Asked,
}

/// What Rusty knew about a plug-in when it was asked. Anything newer is not
/// in the answer.
#[derive(Default)]
struct Asked {
    values: ByHand,
    announcements: u32,
}

pub(super) struct StateReply {
    before: Option<daw_core::plugin_state::PluginStateBlob>,
    continues: Option<daw_core::plugin_state::PluginStateBlob>,
    untaken: BTreeSet<u32>,
    /// Track and insert uid.
    pub(super) at: (u64, u64),
    asked: Asked,
    result: Result<ClapLiveInsert, String>,
}

struct ReplayCheck {
    bundle: PathBuf,
    reply: std::sync::mpsc::SyncSender<Result<(), String>>,
}

/// What plug-ins sound like, collected on a thread of its own so that no frame
/// waits. All of them were asked at once and share one deadline, however many
/// there are. `wake` draws a frame when the thread has something for it.
/// Dropping it lets go of the plug-ins, which can then be asked again.
pub(super) struct StateCollection {
    pub(super) project: u64,
    checks: std::sync::mpsc::Receiver<ReplayCheck>,
    replies: std::sync::mpsc::Receiver<HashMap<usize, StateReply>>,
    dropped: Arc<AtomicBool>,
}

impl Drop for StateCollection {
    fn drop(&mut self) {
        self.let_go();
    }
}

impl StateCollection {
    pub(super) fn start(
        project: u64,
        rate: u32,
        requests: Vec<StateRequest>,
        wake: Option<egui::Context>,
    ) -> Result<Self, String> {
        let (sender, replies) = std::sync::mpsc::sync_channel(1);
        let (ask, checks) = std::sync::mpsc::channel();
        #[cfg(test)]
        let host = studio_plugin_start::plugin_host_path().ok();
        let deadline = Instant::now() + STATE_TIMEOUT;
        let dropped = Arc::new(AtomicBool::new(false));
        let given_up = Arc::clone(&dropped);
        #[cfg(test)]
        if TEST_NO_STATE_THREAD.with(std::cell::Cell::get) {
            return Err("no thread".into());
        }
        std::thread::Builder::new()
            .name("rusty-plugin-states".into())
            .spawn(move || {
                #[cfg(test)]
                studio_plugin_start::use_test_host(host);
                let look = || {
                    if let Some(window) = &wake {
                        window.request_repaint();
                    }
                };
                let mut answers = HashMap::with_capacity(requests.len());
                for request in requests {
                    const STEP: Duration = Duration::from_millis(20);
                    loop {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if given_up.load(Ordering::Acquire) {
                            return;
                        }
                        if request.request.answered(left.min(STEP)) || left.is_zero() {
                            break;
                        }
                    }
                    let mut insert = request.insert;
                    let before = insert.state.clone();
                    let result = request.request.wait(Duration::ZERO).and_then(|bytes| {
                        store_plugin_snapshot(
                            &mut insert,
                            rate,
                            &request.control,
                            &request.class_id,
                            request.instrument,
                            bytes,
                            |bundle| {
                                // Ask only now. A cached policy from the time the stream
                                // closed could start a plug-in after its permission was revoked.
                                let (reply, answer) = std::sync::mpsc::sync_channel(1);
                                ask.send(ReplayCheck {
                                    bundle: bundle.to_owned(),
                                    reply,
                                })
                                .map_err(|_| "project closed")?;
                                look();
                                answer
                                    .recv_timeout(STATE_TIMEOUT)
                                    .map_err(|_| "plug-in permission check timed out")?
                            },
                        )?;
                        Ok(insert)
                    });
                    answers.insert(
                        request.control.worker_id(),
                        StateReply {
                            before,
                            continues: request.continues,
                            at: request.at,
                            asked: request.asked,
                            untaken: request.untaken,
                            result,
                        },
                    );
                }
                let _ = sender.send(answers);
                look();
            })
            .map_err(|error| format!("could not keep plug-in settings: {error}"))?;
        Ok(Self {
            project,
            checks,
            replies,
            dropped,
        })
    }

    /// Stop asking. `poll` is ready once the plug-ins can be asked again.
    pub(super) fn let_go(&self) {
        self.dropped.store(true, Ordering::Release);
    }

    /// Stop asking and wait until the plug-ins can be asked again, which takes
    /// one short step of the thread. Only for when Rusty closes.
    pub(super) fn finish(self) {
        self.let_go();
        let _ = self.replies.recv_timeout(Duration::from_millis(200));
    }

    /// Never waits. Ready with None when the collecting stopped early.
    pub(super) fn poll(&self, manager: &PluginManager) -> Poll<Option<HashMap<usize, StateReply>>> {
        use std::sync::mpsc::TryRecvError;
        if let Ok(check) = self.checks.try_recv() {
            let _ = check.reply.try_send(manager.check_replay(&check.bundle));
        }
        match self.replies.try_recv() {
            Ok(replies) => Poll::Ready(Some(replies)),
            Err(TryRecvError::Empty) => Poll::Pending,
            Err(TryRecvError::Disconnected) => Poll::Ready(None),
        }
    }
}

/// Values set by hand, here or in the plug-in's window, by parameter.
/// Automation never writes them.
pub(super) type ByHand = Vec<(u32, f64)>;

/// What Rusty knows about a running worker's unsaved values.
#[derive(Default)]
pub(super) struct HandSet {
    seen: ByHand,
    /// Set since the last state that surely holds them, and since the last undo
    /// or preset. By id: a knob turned away and back still counts.
    unsaved: BTreeSet<u32>,
    /// The worker started with unsaved values, or was too busy to take one in
    /// time; capture them once it has them.
    capture_due: bool,
    /// The knob that is being turned on Rusty's own card, until it is let go.
    held: Option<u32>,
    /// The plug-in changed by itself, a preset in its window say, and no capture
    /// has stored that yet. Since when.
    pub(super) announced: Option<Instant>,
    /// How often it has said so, or moved a value.
    announcements: u32,
    /// It moved a value. That is no automation, which a word alone can be.
    pub(super) moved: bool,
    /// When its state was last stored.
    pub(super) stored: Option<Instant>,
    /// Its window was open since then. What is set in it may not be told.
    window: bool,
    /// Undo, or a preset of Rusty's own, has replaced its state in the project.
    /// It goes on with what it had, and that alone is nothing new.
    replaced: bool,
}

impl HandSet {
    pub(super) fn new(control: &LivePluginControl) -> Self {
        Self {
            seen: control.manual_parameter_values().unwrap_or_default(),
            ..Self::default()
        }
    }
}

impl LivePluginRuntime {
    /// Ask for the state without waiting for it.
    pub(super) fn request_state(&self, insert: &ClapLiveInsert) -> Result<StateRequest, String> {
        if self.bridge.is_finished() {
            return Err("worker stopped".into());
        }
        self.note_unsaved_values();
        let untaken = self.control.untaken_params();
        let request = self.control.request_state()?;
        self.control.take_params_dirty();
        let hand_set = self.hand_set.borrow();
        Ok(StateRequest {
            at: (self.track, insert.uid),
            asked: Asked {
                values: hand_set.seen.clone(),
                announcements: hand_set.announcements,
            },
            request,
            control: self.control.clone(),
            insert: insert.clone(),
            class_id: self.class_id.clone(),
            instrument: self.instrument,
            untaken,
            continues: self.continues.borrow().clone(),
        })
    }

    /// Undo or a newer preset wins the race against an answer: then the project
    /// already holds what counts.
    pub(super) fn accepts(&self, insert: &ClapLiveInsert, reply: &StateReply) -> bool {
        insert.state == reply.before && *self.continues.borrow() == reply.continues
    }

    /// Store an answer in the insert it came from, if it still `accepts` it. An
    /// empty one is no answer when the project holds a state. True when the
    /// plug-in has changed since it was asked, so that a new answer would tell
    /// more. What changed stays unsaved until then.
    pub(super) fn store_state(
        &self,
        insert: &mut ClapLiveInsert,
        reply: StateReply,
    ) -> Result<bool, String> {
        if !self.accepts(insert, &reply) {
            return Ok(false);
        }
        let snapshot = reply.result?;
        if snapshot.state.is_none() && insert.state.is_some() {
            return Err("it handed over no settings".into());
        }
        insert.class_id = snapshot.class_id;
        insert.state = snapshot.state;
        self.continues.replace(insert.state.clone());
        self.note_unsaved_values();
        let mut unsaved = reply.untaken;
        let (turned, announced) = {
            let hand_set = self.hand_set.borrow();
            let asked = &reply.asked.values;
            let turned = hand_set.seen.iter().filter(|(id, value)| {
                let at = asked.binary_search_by_key(id, |&(id, _)| id);
                !at.is_ok_and(|at| asked[at].1 == *value)
            });
            let before = unsaved.len();
            unsaved.extend(turned.map(|&(id, _)| id));
            (
                unsaved.len() != before,
                hand_set.announcements != reply.asked.announcements,
            )
        };
        self.state_stored();
        if announced {
            self.hand_set.borrow_mut().announced = Some(Instant::now());
        }
        if insert.state.is_some() {
            self.values_saved_except(&unsaved);
        }
        if turned {
            self.capture_later();
        }
        Ok(turned || announced)
    }

    pub(super) fn note_unsaved_values(&self) {
        let now = self.control.manual_parameter_values().unwrap_or_default();
        let mut hand_set = self.hand_set.borrow_mut();
        let hand_set = &mut *hand_set;
        if now != hand_set.seen {
            for &(id, value) in &now {
                let seen = &hand_set.seen;
                let at = seen.binary_search_by_key(&id, |&(id, _)| id);
                if !at.is_ok_and(|at| seen[at].1 == value) {
                    hand_set.unsaved.insert(id);
                }
            }
            hand_set.seen = now;
        }
    }

    pub(super) fn unsaved_values(&self) -> ByHand {
        self.note_unsaved_values();
        let hand_set = self.hand_set.borrow();
        let unsaved = &hand_set.unsaved;
        let values = hand_set.seen.iter();
        values
            .filter(|(id, _)| unsaved.contains(id))
            .copied()
            .collect()
    }

    /// The project's state now holds every value `unsaved_values` returned.
    pub(super) fn values_saved(&self) {
        self.hand_set.borrow_mut().unsaved.clear();
    }

    /// The project's state holds all but the values in `untaken`.
    pub(super) fn values_saved_except(&self, untaken: &BTreeSet<u32>) {
        let mut hand_set = self.hand_set.borrow_mut();
        hand_set.unsaved.retain(|id| untaken.contains(id));
    }

    pub(super) fn state_announced(&self) {
        let mut hand_set = self.hand_set.borrow_mut();
        hand_set.announced.get_or_insert_with(Instant::now);
        hand_set.announcements = hand_set.announcements.wrapping_add(1);
        hand_set.replaced = false;
    }

    pub(super) fn state_stored(&self) {
        let mut hand_set = self.hand_set.borrow_mut();
        hand_set.announced = None;
        hand_set.moved = false;
        hand_set.stored = Some(Instant::now());
        hand_set.window = self.window_is_open();
        hand_set.replaced = false;
    }

    /// Take what the plug-in has told since the last look. Whether it changed by
    /// itself.
    pub(super) fn take_notices(&self) -> bool {
        // A window closed again is not forgotten.
        self.hand_set.borrow_mut().window |= self.window_is_open();
        let moved = self.control.take_moved_notice();
        let said = self.control.take_dirty_notice() || moved;
        if said {
            self.state_announced();
            self.hand_set.borrow_mut().moved |= moved;
        }
        said
    }

    pub(super) fn has_announced_state(&self) -> bool {
        self.hand_set.borrow().announced.is_some()
    }

    fn window_is_open(&self) -> bool {
        let state = self.control.editor_state();
        matches!(state, EditorState::Open | EditorState::Opening)
    }

    /// Whether the plug-in may hold something that neither the project nor the
    /// values set by hand have: it said so, or its window was open.
    pub(super) fn changed_by_itself(&self) -> bool {
        let hand_set = self.hand_set.borrow();
        hand_set.announced.is_some()
            || !hand_set.replaced && self.window_was_open(&hand_set)
            || self.control.notice_waiting()
    }

    /// Undo, or a preset of Rusty's own, has replaced its sound in the song, and
    /// it has told of nothing new since.
    pub(super) fn has_only_what_was_replaced(&self) -> bool {
        let hand_set = self.hand_set.borrow();
        hand_set.replaced && hand_set.announced.is_none() && !self.control.notice_waiting()
    }

    /// Since its state was stored, or now.
    fn window_was_open(&self, hand_set: &HandSet) -> bool {
        hand_set.window || self.window_is_open()
    }

    /// Whether nothing but its word speaks for a change: it moved no value, and
    /// its window was closed.
    pub(super) fn only_says_so(&self) -> bool {
        let hand_set = self.hand_set.borrow();
        !(hand_set.moved || self.control.move_waiting() || self.window_was_open(&hand_set))
    }

    /// Store the unsaved values once the plug-in has them.
    pub(super) fn capture_later(&self) {
        self.hand_set.borrow_mut().capture_due = true;
    }

    /// Give unsaved values to this worker, which has just started.
    pub(super) fn hand_over(&self, values: &[(u32, f64)]) {
        for &(id, value) in values {
            self.control.set_param(id, value);
        }
        self.hand_set.borrow_mut().capture_due |= !values.is_empty();
    }

    /// Whether the plug-in itself has every value set so far. Gives it a moment
    /// if not. `callback` is the length of one audio callback; without a running
    /// stream none arrives.
    pub(super) fn has_taken_values(&self, callback: Option<Duration>) -> bool {
        let Some(callback) = callback else {
            return false;
        };
        let deadline = Instant::now() + Duration::from_millis(40).max(callback * 2);
        loop {
            self.control.resend_params();
            if self.control.params_delivered() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Every plug-in of the track, in its chain and in its racks.
pub(super) fn visit_inserts<'a>(track: &'a Track, mut visit: impl FnMut(&'a ClapLiveInsert)) {
    track.live_inserts.iter().for_each(&mut visit);
    for rack in &track.racks {
        rack.visit_plugins(&mut |insert, _instrument| visit(insert));
    }
}

struct Kept {
    bundle: PathBuf,
    classes: [String; 2],
    values: ByHand,
}

/// Unsaved values that outlive their worker, by track and insert uid. They
/// matter only while no worker runs for the insert: a start failed, say.
#[derive(Default)]
pub(super) struct KeptValues(HashMap<(u64, u64), Kept>);

impl KeptValues {
    /// Call before running workers are replaced.
    pub(super) fn keep(
        &mut self,
        runtimes: &HashMap<u64, LivePluginRuntime>,
        controls: &HashMap<(u64, u64), u64>,
    ) {
        for (&at, key) in controls {
            let Some(runtime) = runtimes.get(key) else {
                continue;
            };
            let values = runtime.unsaved_values();
            if values.is_empty() {
                self.0.remove(&at);
                continue;
            }
            self.0.insert(
                at,
                Kept {
                    bundle: runtime.bundle.clone(),
                    classes: [runtime.class_id.clone(), runtime.asked_class.clone()],
                    values,
                },
            );
        }
    }

    pub(super) fn values(&self, track: u64, insert: &ClapLiveInsert) -> &[(u32, f64)] {
        self.0
            .get(&(track, insert.uid))
            .filter(|kept| kept.bundle == insert.bundle && kept.classes.contains(&insert.class_id))
            .map_or(&[], |kept| &kept.values)
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn set(&mut self, track: u64, insert: &ClapLiveInsert, values: ByHand) {
        if values.is_empty() {
            return;
        }
        self.0.insert(
            (track, insert.uid),
            Kept {
                bundle: insert.bundle.clone(),
                classes: [insert.class_id.clone(), insert.class_id.clone()],
                values,
            },
        );
    }

    /// Take over the values that the project file being opened carried.
    pub(super) fn restore(&mut self, saved: Vec<PendingPluginValues>) {
        self.clear();
        for entry in saved {
            let values: ByHand = entry
                .values
                .into_iter()
                .filter(|(_, value)| value.is_finite())
                .collect();
            if values.is_empty() {
                continue;
            }
            self.0.insert(
                (entry.track, entry.insert),
                Kept {
                    bundle: entry.bundle,
                    classes: [entry.class_id.clone(), entry.class_id],
                    values,
                },
            );
        }
    }
}

impl Studio {
    /// Values set by hand that this insert's saved state may lack.
    pub(super) fn unsaved_plugin_values(&self, track: u64, insert: &ClapLiveInsert) -> ByHand {
        match self.running_insert(track, insert) {
            Some(runtime) => runtime.unsaved_values(),
            None => self.plugin_starts.kept.values(track, insert).to_vec(),
        }
    }

    /// The values that the states in `track`, a copy of a channel made just
    /// now, do not hold yet: one list per plug-in, in order.
    pub(super) fn values_beside_states(&self, track: &Track) -> Vec<ByHand> {
        let mut saved = HashMap::new();
        for original in self
            .project
            .tracks
            .iter()
            .filter(|other| other.id == track.id)
        {
            visit_inserts(original, |insert| {
                saved.insert(insert.uid, &insert.state);
            });
        }
        let mut lists = Vec::new();
        visit_inserts(track, |insert| {
            let mut values = self.unsaved_plugin_values(track.id, insert);
            // A state taken for this copy holds all but what the plug-in has
            // not processed. An older value could undo a preset in it.
            if saved
                .get(&insert.uid)
                .is_some_and(|state| **state != insert.state)
                && let Some(runtime) = self.running_insert(track.id, insert)
            {
                let untaken = runtime.control.untaken_params();
                values.retain(|(id, _)| untaken.contains(id));
            }
            lists.push(values);
        });
        lists
    }

    /// `track` is a new copy of the channel that `lists` came from.
    pub(super) fn keep_copied_values(&mut self, track: &Track, lists: &[ByHand]) {
        let mut lists = lists.iter();
        visit_inserts(track, |insert| {
            if let Some(values) = lists.next() {
                self.plugin_starts
                    .kept
                    .set(track.id, insert, values.clone());
            }
        });
    }

    /// Every value that no saved state holds, the way a project file carries it.
    pub(super) fn pending_plugin_values(&self) -> Vec<PendingPluginValues> {
        let mut pending = Vec::new();
        for track in &self.project.tracks {
            visit_inserts(track, |insert| {
                let values = self.unsaved_plugin_values(track.id, insert);
                if !values.is_empty() {
                    pending.push(PendingPluginValues {
                        track: track.id,
                        insert: insert.uid,
                        bundle: insert.bundle.clone(),
                        class_id: insert.class_id.clone(),
                        values,
                    });
                }
            });
        }
        pending
    }

    /// A preset, undo or redo replaces everything set by hand before it.
    pub(super) fn forget_unsaved_plugin_values(&mut self, track: u64, uid: u64) {
        self.forget_values_of_plugin(track, uid, true);
    }

    /// `new_sound`: what the running plug-in has is not what the project wants.
    fn forget_values_of_plugin(&mut self, track: u64, uid: u64, new_sound: bool) {
        self.plugin_starts.kept.0.remove(&(track, uid));
        self.plugin_starts.forget_changed((track, uid));
        if let Some(runtime) = self
            .live_plugin_controls
            .get(&(track, uid))
            .and_then(|key| self.live_plugin_runtimes.get(key))
        {
            runtime.unsaved_values();
            runtime.values_saved();
            runtime.hand_set.borrow_mut().capture_due = false;
            if new_sound {
                // What it said so far was about the sound it had.
                runtime.take_notices();
                let mut hand_set = runtime.hand_set.borrow_mut();
                hand_set.announced = None;
                hand_set.moved = false;
                hand_set.replaced = true;
            }
        }
    }

    /// Undo and redo win over values set before them, in each insert that the
    /// step changed. Other inserts keep theirs.
    pub(super) fn forget_values_before_history_step(&mut self, before: &Project) {
        let changed: Vec<(u64, u64, bool)> = {
            let mut old = HashMap::new();
            for track in &before.tracks {
                visit_inserts(track, |insert| {
                    old.insert((track.id, insert.uid), insert);
                });
            }
            let mut changed = Vec::new();
            for track in &self.project.tracks {
                visit_inserts(track, |insert| {
                    let at = (track.id, insert.uid);
                    if let Some(old) = old.get(&at).filter(|old| **old != insert) {
                        // A knob turned in the window while stopped is in no state
                        // yet: its step holds only which one it was. A bypass
                        // taken back is no other sound.
                        let new_sound =
                            old.state != insert.state || old.last_touched != insert.last_touched;
                        changed.push((track.id, insert.uid, new_sound));
                    }
                });
            }
            changed
        };
        for (track, uid, new_sound) in changed {
            self.forget_values_of_plugin(track, uid, new_sound);
        }
    }

    /// Note which knob of a plug-in is held on its card; None lets go.
    pub(super) fn hold_plugin_knob(&self, control: &LivePluginControl, held: Option<u32>) {
        let worker = control.worker_id();
        let mut runtimes = self.live_plugin_runtimes.values();
        if let Some(runtime) = runtimes.find(|runtime| runtime.control.worker_id() == worker) {
            runtime.hand_set.borrow_mut().held = held;
        }
    }

    /// Before Stop or Pause: store what a held knob has done so far. After it,
    /// the plug-in gets no values, and letting go would store nothing. A value
    /// that cannot be stored soon stays unsaved.
    pub(super) fn finish_held_plugin_knobs(&mut self) {
        let callback = self.running_callback();
        let held = |runtime: &LivePluginRuntime| runtime.hand_set.borrow().held.is_some();
        if callback.is_none() || !self.live_plugin_runtimes.values().any(held) {
            return;
        }
        // Play may just have let go of a question to the same plug-in.
        self.plugin_starts.asking.finish();
        // A take that still runs would grow by the time spent here.
        let recording = self.audio_capture_active() || self.session_performance.is_some();
        let rate = self.sample_rate;
        let mut warnings = Vec::new();
        for track in &mut self.project.tracks {
            warnings.extend(capture_track(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    let Some(param) = runtime.hand_set.borrow_mut().held.take() else {
                        return Ok(());
                    };
                    self.dirty = true;
                    if recording
                        || runtime.control.has_session_automation()
                        || !runtime.has_taken_values(callback)
                    {
                        return Ok(());
                    }
                    let starts = &mut self.plugin_starts;
                    capture_insert(starts, insert, rate, runtime, callback, None)?;
                    // Both belong to one undo step.
                    if runtime.rack_uid.is_none() {
                        insert.last_touched = Some(param);
                    }
                    Ok(())
                },
            ));
        }
        if !warnings.is_empty() {
            self.error = Some(warnings.join("; "));
        }
    }

    /// The stream closes, and its plug-ins with it. Store what only they know,
    /// such as a preset loaded in a plug-in's window.
    pub(super) fn keep_plugin_states(&mut self) {
        if self.current_audio_driver().is_none() {
            return;
        }
        // Play may be asking them already. They are asked again, for good.
        self.plugin_starts.asking.finish();
        self.poll_native_plugin_edits();
        let mut requests = Vec::new();
        for track in &mut self.project.tracks {
            let unkept = capture_track(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    if *runtime.continues.borrow() != insert.state {
                        return Ok(());
                    }
                    if !runtime.has_announced_state()
                        && (runtime.bridge.is_finished()
                            || runtime.control.has_session_automation())
                    {
                        return Ok(());
                    }
                    requests.push(runtime.request_state(insert)?);
                    Ok(())
                },
            );
            self.audio_health.unkept_plugins.extend(unkept);
        }
        if !requests.is_empty() {
            let wake = self.plugin_starts.wake.clone();
            match StateCollection::start(self.project_generation, self.sample_rate, requests, wake)
            {
                Ok(closing) => self.plugin_starts.begin_closing(closing),
                Err(error) => self.audio_health.unkept_plugins.push(error),
            }
        }
    }

    /// Apply a reply only to the project, worker and saved state it came
    /// from. Undo, a newer preset or a newly opened song wins the race.
    pub(super) fn poll_closing_plugins(&mut self, ctx: &egui::Context) -> bool {
        let Some(closing) = &self.plugin_starts.closing else {
            return true;
        };
        if closing.project != self.project_generation {
            self.plugin_starts.closing = None;
            return true;
        }
        let mut replies = match closing.poll(&self.plugin_manager) {
            Poll::Ready(Some(replies)) => replies,
            Poll::Pending => {
                repaint::after(ctx, repaint::MOTION);
                return false;
            }
            Poll::Ready(None) => {
                self.plugin_starts.closing = None;
                self.plugin_starts.removals.closing_lost(None);
                self.audio_health.unkept_plugins.push(
                    "could not read the closing plug-ins. kept their previous settings.".into(),
                );
                return true;
            }
        };
        self.plugin_starts.closing = None;
        // A waiting removal must stay one undo step.
        let removing = self.plugin_starts.removals.waiting();
        if removing {
            let selection = self.editor_selection();
            self.history.observe(&mut self.project, selection, false);
        }
        let mut lost = Vec::new();
        for track in &mut self.project.tracks {
            let id = track.id;
            let unkept = studio_plugin_start::visit_worker_inserts(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    let Some(reply) = replies.remove(&runtime.control.worker_id()) else {
                        return Ok(());
                    };
                    let before = insert.state.clone();
                    let stored = runtime.store_state(insert, reply);
                    if stored.is_err() {
                        lost.push((id, insert.uid));
                    }
                    self.plugin_starts
                        .sound_stored((id, insert.uid), &before, insert);
                    self.dirty |= insert.state != before;
                    stored.map(|_newer| ())
                },
            );
            self.audio_health.unkept_plugins.extend(unkept);
        }
        lost.extend(replies.values().map(|reply| reply.at));
        self.plugin_starts.removals.closing_lost(Some(&lost));
        if removing {
            self.history.absorb(&mut self.project);
        }
        true
    }

    /// The length of one audio callback while a stream runs.
    pub(super) fn running_callback(&self) -> Option<Duration> {
        self.driver.as_ref()?;
        let seconds = f64::from(self.buffer_frames) / f64::from(self.sample_rate.max(1));
        Some(Duration::from_secs_f64(seconds.min(0.1)))
    }

    /// Once per frame: put values that a new worker started with, or that a busy
    /// one took late, into the project, as letting go of a knob does.
    pub(super) fn capture_handed_over_values(&mut self) {
        let callback = self.running_callback();
        // A publication job is valid only for the project it was made from.
        // A plug-in can say only once at a time what it sounds like.
        if callback.is_none()
            || self.publication_rebuild_job.is_some()
            || self.plugin_starts.removals.waiting()
            || self.plugin_starts.asking.waiting()
        {
            return;
        }
        for runtime in self.live_plugin_runtimes.values() {
            runtime.control.resend_params();
        }
        let due = |runtime: &LivePluginRuntime| {
            let hand_set = runtime.hand_set.borrow();
            // Letting go of a held knob captures it, as one undo step.
            hand_set.capture_due && hand_set.held.is_none() && runtime.control.params_delivered()
        };
        let tracks: BTreeSet<u64> = self
            .live_plugin_controls
            .iter()
            .filter(|(_, key)| self.live_plugin_runtimes.get(key).is_some_and(due))
            .map(|(&(track, _), _)| track)
            .collect();
        let rate = self.sample_rate;
        let mut warnings = Vec::new();
        for track in &mut self.project.tracks {
            if !tracks.contains(&track.id) {
                continue;
            }
            warnings.extend(capture_track(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    if !due(runtime) {
                        return Ok(());
                    }
                    // One try. A failed one leaves the values unsaved.
                    runtime.hand_set.borrow_mut().capture_due = false;
                    self.dirty |= !runtime.unsaved_values().is_empty();
                    capture_insert(
                        &mut self.plugin_starts,
                        insert,
                        rate,
                        runtime,
                        callback,
                        Some(&self.plugin_manager),
                    )
                },
            ));
        }
        if !warnings.is_empty() {
            self.error = Some(warnings.join("; "));
        }
    }
}
