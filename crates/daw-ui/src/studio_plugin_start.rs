// SPDX-License-Identifier: GPL-3.0-or-later
//! Start live plug-in workers before a graph is compiled.
//!
//! A worker that loads slowly or never answers used to hold the interface
//! thread inside the compile. Play, live edits, recording and publication now
//! ask `plugins_ready` first. It starts the missing workers on background
//! threads, and the request runs again once they have all answered. The compile
//! then takes the started workers. A compile that finds none starts the worker
//! itself, as before.

use super::*;
use std::sync::Condvar;

/// Starts that may run at once. The rest wait their turn.
const MAX_STARTING: usize = 4;
const STARTING: &str = "starting plug-ins…";

pub(super) type Started =
    Result<(LivePluginEffect, LivePluginControl, LivePluginRuntime), PluginActivationFailure>;

/// What runs again once the plug-ins have answered.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StartRequest {
    Play {
        view: View,
        select_first_scene: bool,
    },
    Monitor,
    Rebuild,
    Record,
    SessionTake {
        track: u64,
        scene: u64,
    },
    /// The publication job stays queued and runs itself.
    Publication {
        view: View,
        adopt: bool,
    },
}

struct Waiting {
    request: StartRequest,
    project: u64,
    previous_status: String,
}

struct Job {
    identity: u64,
    state: u64,
    insert: ClapLiveInsert,
    instrument: bool,
    rate: u32,
}

struct Slot {
    identity: u64,
    state: u64,
    cancel: Arc<AtomicBool>,
    receiver: Option<Receiver<Started>>,
    started: Option<Started>,
}

impl Slot {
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

/// Plug-ins started ahead of a compile. Dropping a result nobody took stops
/// its worker from the bridge thread, never from the interface thread.
#[derive(Default)]
pub(super) struct PluginStarts {
    waiting: Option<Waiting>,
    slots: Vec<Slot>,
    running: Arc<(Mutex<usize>, Condvar)>,
    /// Above zero while a caller needs the transport at once.
    pub(super) direct: u32,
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
    )
        .hash(&mut hash);
    hash.finish()
}

/// A worker started from an older saved state must not be used.
fn state_key(insert: &ClapLiveInsert) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    insert
        .state
        .as_ref()
        .map(|state| {
            (
                state.version,
                &state.format,
                &state.plugin_uid,
                state.sample_rate,
                &state.data_hex,
            )
        })
        .hash(&mut hash);
    hash.finish()
}

#[cfg(test)]
thread_local! {
    static TEST_HOST: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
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
    /// The worker started for this insert, if one has answered.
    pub(super) fn take(&mut self, identity: u64, insert: &ClapLiveInsert) -> Option<Started> {
        let state = state_key(insert);
        self.slots.iter_mut().for_each(|slot| {
            slot.poll();
        });
        let at = self.slots.iter().position(|slot| {
            slot.identity == identity && slot.state == state && slot.started.is_some()
        })?;
        self.slots.remove(at).started
    }

    /// Drop what a finished compile left behind.
    pub(super) fn drop_unused(&mut self) {
        if self.waiting.is_none() {
            self.clear_slots();
        }
    }

    fn clear_slots(&mut self) {
        for slot in self.slots.drain(..) {
            slot.cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn pending(&self) -> Option<StartRequest> {
        self.waiting.as_ref().map(|waiting| waiting.request)
    }

    /// Keep matching starts, begin the missing ones and stop the rest.
    /// True when every wanted plug-in has answered.
    fn reconcile(&mut self, jobs: Vec<Job>) -> bool {
        let mut old = std::mem::take(&mut self.slots);
        for job in jobs {
            let same = old
                .iter()
                .position(|slot| slot.identity == job.identity && slot.state == job.state);
            let slot = match same {
                Some(at) => old.remove(at),
                None => self.spawn(job),
            };
            self.slots.push(slot);
        }
        for slot in old {
            slot.cancel.store(true, Ordering::Release);
        }
        self.slots.iter_mut().all(Slot::poll)
    }

    fn spawn(&self, job: Job) -> Slot {
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        let running = Arc::clone(&self.running);
        #[cfg(test)]
        let host = TEST_HOST.with(|host| host.borrow().clone());
        let (identity, state) = (job.identity, job.state);
        let spawned = std::thread::Builder::new()
            .name("rusty-plugin-start".into())
            .spawn(move || {
                #[cfg(test)]
                TEST_HOST.with(|slot| *slot.borrow_mut() = host);
                let (count, freed) = &*running;
                let mut count = count.lock().unwrap_or_else(|error| error.into_inner());
                while *count >= MAX_STARTING {
                    count = freed.wait(count).unwrap_or_else(|error| error.into_inner());
                }
                if !cancelled.load(Ordering::Acquire) {
                    *count += 1;
                    drop(count);
                    let started = prepare_live_plugin_with_transport(
                        &job.insert,
                        job.rate,
                        job.instrument,
                        false,
                        false,
                    );
                    // A cancelled result is dropped here, which stops it.
                    let _ = sender.send(started);
                    let (count, _) = &*running;
                    *count.lock().unwrap_or_else(|error| error.into_inner()) -= 1;
                } else {
                    drop(count);
                }
                freed.notify_one();
            });
        let started = spawned
            .err()
            .map(|error| Err(format!("could not start the plug-in: {error}").into()));
        Slot {
            identity,
            state,
            cancel,
            receiver: started.is_none().then_some(receiver),
            started,
        }
    }
}

impl Studio {
    /// Call before a realtime compile. True: go on now. False: the missing
    /// plug-ins are starting, and `request` runs again when they have answered.
    pub(super) fn plugins_ready(&mut self, request: StartRequest) -> bool {
        if self.plugin_starts.direct > 0 {
            return true;
        }
        let (view, adopt) = match request {
            StartRequest::Play { view, .. } => (view, false),
            StartRequest::Rebuild => (self.playback_view, true),
            StartRequest::Publication { view, adopt } => (view, adopt),
            StartRequest::SessionTake { .. } => (View::Session, false),
            StartRequest::Monitor | StartRequest::Record => (self.view, false),
        };
        // A monitor or publication refresh never replaces what the user asked
        // for. That compile will hold the newer edits anyway.
        if matches!(
            request,
            StartRequest::Monitor | StartRequest::Publication { .. }
        ) && matches!(
            self.plugin_starts.pending(),
            Some(
                StartRequest::Play { .. } | StartRequest::Record | StartRequest::SessionTake { .. }
            )
        ) {
            return false;
        }
        // Ask running workers for their state only when the answer is used,
        // not on every frame spent waiting.
        if self.plugin_starts.pending() == Some(request) {
            let jobs = self.plugin_start_jobs(view, adopt, false);
            if !self.plugin_starts.reconcile(jobs) {
                return false;
            }
        }
        let jobs = self.plugin_start_jobs(view, adopt, true);
        if self.plugin_starts.reconcile(jobs) {
            self.finish_waiting();
            return true;
        }
        let previous_status = match self.plugin_starts.waiting.take() {
            Some(waiting) => waiting.previous_status,
            None => self.status.clone(),
        };
        if request != StartRequest::Monitor {
            self.status = STARTING.into();
        }
        self.plugin_starts.waiting = Some(Waiting {
            request,
            project: self.project_generation,
            previous_status,
        });
        false
    }

    fn finish_waiting(&mut self) {
        if let Some(waiting) = self.plugin_starts.waiting.take()
            && self.status == STARTING
        {
            self.status = waiting.previous_status;
        }
    }

    /// Forget the request and stop the workers started for it.
    pub(super) fn cancel_plugin_starts(&mut self) {
        self.finish_waiting();
        self.plugin_starts.clear_slots();
    }

    /// Once per frame: run the remembered request when all have answered.
    pub(super) fn poll_plugin_starts(&mut self, ctx: &egui::Context) {
        let Some(waiting) = &self.plugin_starts.waiting else {
            return;
        };
        let (request, project) = (waiting.request, waiting.project);
        ctx.request_repaint_after(Duration::from_millis(16));
        if project != self.project_generation {
            self.cancel_plugin_starts();
            return;
        }
        if matches!(request, StartRequest::Publication { .. }) {
            if self.publication_rebuild_job.is_none() {
                self.cancel_plugin_starts();
            }
            return;
        }
        // Asking again follows edits made meanwhile.
        if !self.plugins_ready(request) {
            return;
        }
        match request {
            StartRequest::Play {
                view,
                select_first_scene,
            } => {
                if !self.playing {
                    let visible = self.view;
                    self.view = view;
                    self.start_playback_with_sources(select_first_scene);
                    self.view = visible;
                }
            }
            StartRequest::Monitor => self.start_monitor_driver(),
            StartRequest::Rebuild => {
                if self.playing {
                    self.restart_for_edit();
                }
            }
            StartRequest::Record => {
                if !self.playing {
                    self.toggle_recording();
                }
            }
            StartRequest::SessionTake { track, scene } => {
                if self.session_record_target.is_none() {
                    self.toggle_session_take(track, scene);
                }
            }
            StartRequest::Publication { .. } => {}
        }
        // A remembered failure is used once and forgotten.
        self.plugin_starts.drop_unused();
    }

    /// The gate for Record. It runs before anything is armed, so a count-in
    /// or punch starts only once the plug-ins are ready.
    pub(super) fn record_plugins_ready(&mut self, request: StartRequest) -> bool {
        if self.plugin_starts.direct > 0 {
            return true;
        }
        if self.plugin_starts.pending() == Some(request) {
            // Pressing Record again while waiting calls it off.
            self.cancel_plugin_starts();
            self.status = "recording not started".into();
            return false;
        }
        let view = match request {
            StartRequest::SessionTake { .. } => View::Session,
            _ => self.view,
        };
        if self.plugin_start_jobs(view, false, false).is_empty() {
            return true;
        }
        // Start the workers at the rate the take will open at.
        self.prepare_recording_rate();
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
        self.plugins_ready(StartRequest::Publication { view, adopt })
    }

    /// The workers a compile would start: the same tracks, inserts and refusals
    /// as `compiled_export_routing`.
    fn plugin_start_jobs(&mut self, view: View, adopt: bool, capture: bool) -> Vec<Job> {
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
        self.project.ensure_insert_uids();
        // As in the compile: keep moved parameters before a worker is replaced.
        if capture {
            self.report_plugin_worker_failures();
            self.capture_moved_plugin_states();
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
        let mut want = |insert: &ClapLiveInsert,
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
                        identity,
                        state: state_key(insert),
                        insert: insert.clone(),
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
