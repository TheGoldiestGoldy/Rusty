// SPDX-License-Identifier: GPL-3.0-or-later
//! Play asks the plug-ins what was chosen in their own windows.
//!
//! A preset, the mouse wheel, a button or a menu in a plug-in's own window
//! changes only the plug-in that runs. Play, Record, a Session take and the
//! monitor start new ones. So Rusty asks those that changed while the new ones
//! start from the song, and starts a plug-in once more from an answer that
//! differs.
//!
//! What holds:
//! - No frame waits. Asked is only a plug-in that changed by itself as far as
//!   Rusty knows, or whose window was open since its settings were last stored.
//! - Each plug-in has a question of its own, so a silent one costs only itself.
//! - The request runs when every new plug-in is ready, but not before a question
//!   has had `FLOOR`, or `AGAIN`. What is not answered by then is dropped and
//!   named.
//! - An answer goes into the song, never to a worker already started from the
//!   older settings. Such a worker is started again, or the song keeps what the
//!   worker has.
//! - An answer after that means nothing.
//! - A dropped question leaves the plug-in marked as changed, so the next Play,
//!   Save or Delete asks again.
//!
//! Not covered: `publication_plugins_ready` starts plug-ins without asking,
//! because its job is valid only for the song it was made from.

use super::*;
use std::task::Poll;

/// Track and insert uid.
type InsertAt = (u64, u64);

/// Rusty first looked at the started plug-ins this long after the press before
/// it asked anyone. An answer takes 5 ms, hardly ever more than this.
const FLOOR: Duration = Duration::from_millis(33);
/// A plug-in that changes while the request waits is asked when all else is
/// ready, so nothing runs beside that question. Before, Rusty stood still for it
/// until the answer came, for 1.2 s at most.
const AGAIN: Duration = Duration::from_millis(100);
/// Rusty hears from a stopped plug-in ten times a second. What a question
/// itself brought to light is reported by then.
const TAIL: Duration = Duration::from_millis(150);

/// One plug-in asked what it sounds like now.
struct Question {
    worker: usize,
    control: LivePluginControl,
    /// A value had moved before. Put back when no answer comes.
    moved: bool,
    since: Instant,
    /// The request waits this long for the answer.
    patience: Duration,
    /// None while the plug-in still answers someone else, a Delete say.
    states: Option<StateCollection>,
}

impl Question {
    fn let_go(self) -> Option<StateCollection> {
        if self.moved {
            self.control.update_params(|table| table.dirty = true);
        }
        let states = self.states?;
        states.let_go();
        Some(states)
    }
}

#[derive(Default)]
pub(super) struct Asking {
    open: Vec<Question>,
    /// Workers whose question ended without an answer.
    failed: Vec<usize>,
    /// Dropped, but their plug-ins cannot be asked again yet.
    ending: Vec<StateCollection>,
}

impl Asking {
    /// Whether a plug-in is being asked, or cannot be asked again yet.
    pub(super) fn waiting(&self) -> bool {
        !self.open.is_empty() || !self.ending.is_empty()
    }

    fn asks(&self, worker: usize) -> bool {
        self.open.iter().any(|question| question.worker == worker)
    }

    /// How much longer a question holds the request.
    pub(super) fn holds(&self) -> Option<Duration> {
        let left = |question: &Question| question.patience.checked_sub(question.since.elapsed());
        self.open.iter().filter_map(left).max()
    }

    /// Drop every question. The plug-ins stay marked as changed.
    pub(super) fn let_go(&mut self) {
        self.failed.clear();
        let dropped = self.open.drain(..).filter_map(Question::let_go);
        self.ending.extend(dropped);
    }

    /// Drop every question and wait until the plug-ins can be asked again,
    /// which takes one short step of each thread.
    pub(super) fn finish(&mut self) {
        self.let_go();
        self.ending.drain(..).for_each(StateCollection::finish);
    }

    /// Someone asks at once and waits for the answers. What he does not store
    /// is asked for again at the next look.
    pub(super) fn pause(&mut self) {
        for question in &mut self.open {
            if let Some(states) = question.states.take() {
                states.let_go();
                self.ending.push(states);
            }
            if question.moved {
                question.control.update_params(|table| table.dirty = true);
            }
        }
        self.ending.drain(..).for_each(StateCollection::finish);
    }

    /// As if Play were pressed in a while: until then, every question holds.
    #[cfg(test)]
    pub(super) fn pressed_in(&mut self, a_while: Duration) {
        for question in &mut self.open {
            question.since = Instant::now() + a_while;
        }
    }
}

impl Studio {
    /// Ask the running plug-ins that changed by themselves. Call it when a
    /// request starts to wait.
    pub(super) fn ask_changed_plugins(&mut self) {
        self.poll_native_plugin_edits();
        self.ask_plugins(FLOOR, |_, _| true);
    }

    /// Ask once more those that said so since the request waits, when all else
    /// is ready. Once for each, because some say so all the time.
    pub(super) fn ask_announced_plugins(&mut self) {
        let asking = &self.plugin_starts.asking;
        let said = &self.plugin_starts.announced;
        if !said.values().any(|&said| said) {
            return;
        }
        let busy: HashSet<InsertAt> = self
            .live_plugin_controls
            .iter()
            .filter(|(_, key)| {
                let runtime = self.live_plugin_runtimes.get(key);
                runtime.is_some_and(|runtime| asking.asks(runtime.control.worker_id()))
            })
            .map(|(&at, _)| at)
            .collect();
        self.ask_plugins(AGAIN, |starts, at| starts.announced.get(&at) == Some(&true));
        for (at, said) in &mut self.plugin_starts.announced {
            *said &= busy.contains(at);
        }
    }

    fn ask_plugins(&mut self, patience: Duration, which: impl Fn(&PluginStarts, InsertAt) -> bool) {
        if self.current_audio_driver().is_none() {
            return;
        }
        let streams = self.running_callback().is_some();
        let mut questions = Vec::new();
        for track in &mut self.project.tracks {
            let id = track.id;
            // A bypassed plug-in is replaced too.
            visit_worker_inserts(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    let worker = runtime.control.worker_id();
                    let starts = &self.plugin_starts;
                    // As for a Delete: a parked worker never plays what undo
                    // restored, and one that is being replaced speaks for an
                    // older state.
                    if runtime.changed_by_itself()
                        && which(starts, (id, insert.uid))
                        && !starts.asking.asks(worker)
                        && !starts.replaced_state(insert, runtime)
                        && (streams || *runtime.continues.borrow() == insert.state)
                    {
                        let moved = runtime.control.with_params(|table| table.dirty);
                        questions.push(Question {
                            worker,
                            control: runtime.control.clone(),
                            moved: moved == Some(true),
                            since: Instant::now(),
                            patience,
                            states: None,
                        });
                    }
                    Ok(())
                },
            );
        }
        self.plugin_starts.asking.open.extend(questions);
        self.put_questions();
    }

    /// Put the questions that have not been put yet. A plug-in that still
    /// answers someone else is asked at the next look, unless that answer has
    /// told all there is.
    fn put_questions(&mut self) {
        let asking = &mut self.plugin_starts.asking;
        if asking.open.iter().all(|question| question.states.is_some()) {
            return;
        }
        let mut open = std::mem::take(&mut asking.open);
        let mut known = HashSet::new();
        for track in &mut self.project.tracks {
            visit_worker_inserts(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    let worker = runtime.control.worker_id();
                    let Some(question) = open
                        .iter_mut()
                        .find(|question| question.worker == worker && question.states.is_none())
                    else {
                        return Ok(());
                    };
                    if !runtime.changed_by_itself() {
                        return Ok(());
                    }
                    known.insert(worker);
                    if let Ok(request) = runtime.request_state(insert) {
                        question.states = StateCollection::start(
                            self.project_generation,
                            self.sample_rate,
                            vec![request],
                            self.plugin_starts.wake.clone(),
                        )
                        .ok();
                        if question.states.is_some() {
                            question.since = Instant::now();
                        }
                    }
                    Ok(())
                },
            );
        }
        open.retain(|question| question.states.is_some() || known.contains(&question.worker));
        self.plugin_starts.asking.open = open;
    }

    /// Store the answers that are in, and put the questions that had to wait.
    /// Never waits. `dragging`: the mouse is in the middle of an edit.
    pub(super) fn take_plugin_answers(&mut self, dragging: bool) {
        let manager = &self.plugin_manager;
        let asking = &mut self.plugin_starts.asking;
        asking
            .ending
            .retain(|states| states.poll(manager).is_pending());
        let mut answers = Vec::new();
        let (answered, open): (Vec<_>, Vec<_>) = std::mem::take(&mut asking.open)
            .into_iter()
            .partition(|question| {
                let states = question.states.as_ref();
                match states.map_or(Poll::Pending, |states| states.poll(manager)) {
                    Poll::Ready(replies) => {
                        answers.push(replies.unwrap_or_default());
                        true
                    }
                    Poll::Pending => false,
                }
            });
        asking.open = open;
        for (question, replies) in answered.into_iter().zip(answers) {
            let worker = question.worker;
            if !self.store_plugin_answer(replies, dragging) {
                question.let_go();
                self.plugin_starts.asking.failed.push(worker);
            }
        }
        self.put_questions();
    }

    /// False when the answer told nothing.
    fn store_plugin_answer(
        &mut self,
        mut replies: HashMap<usize, StateReply>,
        dragging: bool,
    ) -> bool {
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, dragging);
        let (mut answered, mut changed, mut his) = (false, false, false);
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
                    if !runtime.accepts(insert, &reply) {
                        // Undo or a preset was faster. It wins.
                        answered = true;
                        return Ok(());
                    }
                    let before = insert.state.clone();
                    let known =
                        runtime.has_announced_state() || !runtime.unsaved_values().is_empty();
                    answered = runtime.store_state(insert, reply).is_ok();
                    if answered {
                        // What was set by hand before is in the answer, or is
                        // older than it. Started workers lack the answer.
                        self.plugin_starts.forget_changed((id, insert.uid));
                        changed = insert.state != before;
                        his = known;
                    }
                    Ok(())
                },
            );
        }
        if changed {
            self.dirty |= changed;
            if his {
                let selection = self.editor_selection();
                self.history.observe(&mut self.project, selection, dragging);
            } else {
                // Asked only because of its open window, and no edit that Rusty
                // knows of: no step, and redo stays.
                self.history.absorb(&mut self.project);
            }
        }
        answered
    }

    /// After the request ran. What went wrong with it is said first.
    pub(super) fn say_which_were_late(&mut self, late: Option<String>) {
        let Some(late) = late else { return };
        self.error = Some(match self.error.take() {
            Some(error) => format!("{}. {late}", error.trim_end_matches('.')),
            None => late,
        });
    }

    /// The request runs now, with new plug-ins. Drop what is still open.
    /// Returns what to say about plug-ins that changed and did not answer. An
    /// error from before the request then makes room for it.
    pub(super) fn end_plugin_questions(&mut self) -> Option<String> {
        let mut late = Vec::new();
        for track in &mut self.project.tracks {
            let name = track.name.clone();
            visit_worker_inserts(
                track,
                &self.live_plugin_runtimes,
                &self.live_plugin_controls,
                |insert, runtime| {
                    let worker = runtime.control.worker_id();
                    let asking = &self.plugin_starts.asking;
                    let silent = asking.asks(worker) || asking.failed.contains(&worker);
                    if *runtime.continues.borrow() == insert.state
                        && runtime.is_ahead_of_the_song(silent)
                    {
                        let plugin = self.plugin_manager.scanned_name(insert);
                        late.push(format!("{} on {name}", plugin.to_lowercase()));
                    }
                    Ok(())
                },
            );
        }
        self.plugin_starts.asking.let_go();
        if !late.is_empty() {
            self.error = None;
        }
        match late.as_slice() {
            [] => None,
            [one] => Some(format!(
                "{one} answered too late. it plays its earlier settings. set it again in its window."
            )),
            [one, more @ ..] => Some(format!(
                "{one} and {} more answered too late. they play their earlier settings. set them again in their windows.",
                more.len()
            )),
        }
    }
}

impl LivePluginRuntime {
    /// Whether the song lacks a change that the plug-in made by itself.
    /// `silent`: it was asked and has not answered.
    fn is_ahead_of_the_song(&self, silent: bool) -> bool {
        let hand_set = self.hand_set.borrow();
        let Some(said) = hand_set.announced else {
            return false;
        };
        // A word alone can be about automation, and some say so all the time.
        silent
            || (hand_set.moved || !self.control.has_automation())
                && hand_set.stored.is_none_or(|stored| said > stored + TAIL)
    }
}
