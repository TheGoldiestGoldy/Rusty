// SPDX-License-Identifier: GPL-3.0-or-later
//! The link between a stream worker's audio thread and its main thread
//! (launch 03).
//!
//! The audio thread owns stdin/stdout and the plug-in's processor; the main
//! thread owns the plug-in instance, its editor window, timers and file
//! descriptors. Work that CLAP reserves for the main thread (state, value
//! text, the editor) travels as a [`MainJob`]; answers come back as
//! [`MainReply`]. The audio thread never waits for the main thread to finish a job.
use daw_engine::plugin_editor::{EditorCommand, Notice};
use daw_engine::plugin_params::{PluginParamInfo, PluginParamValue};
use daw_engine::plugin_state_parts::OutgoingState;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

pub enum MainJob {
    /// Save the plug-in's native state.
    SaveState,
    /// Report values: `touched` are (id, plain value) the block moved;
    /// `refresh` asks for every value that changed since the last report.
    ParamReport {
        touched: Vec<(u32, f64)>,
        refresh: bool,
    },
    Editor(EditorCommand),
}

pub enum MainReply {
    State(Result<Vec<u8>, String>),
    Report(Vec<PluginParamValue>),
    ParamList(Vec<(PluginParamInfo, PluginParamValue)>),
    Notice(Notice),
}

/// Ask for real-time priority on the audio thread of a worker that serves
/// playback. An export must not compete with playback. Shared memory carries
/// playback only; pipes carry both, so there the bridge marks a live worker.
pub fn raise_for_playback(shared_memory: bool) {
    if shared_memory || std::env::var_os(daw_engine::live_plugin::LIVE_WORKER_ENV).is_some() {
        let _ = daw_engine::realtime::request_realtime_for_tid(
            daw_engine::realtime::current_kernel_tid(),
            daw_engine::realtime::DEFAULT_RT_PRIORITY,
        );
    }
}

/// Wakes the main thread's poll loop (a self-pipe).
#[derive(Clone)]
pub struct Waker(Arc<OwnedFd>);

impl Waker {
    pub fn wake(&self) {
        // A full pipe already means "awake"; the result does not matter.
        // SAFETY: writes one byte from a valid buffer to our own pipe.
        let _ = unsafe { libc::write(self.0.as_raw_fd(), [1_u8].as_ptr().cast(), 1) };
    }
}

/// The read end the main thread polls.
pub struct WakeReader(OwnedFd);

impl WakeReader {
    /// Empty the pipe after poll reported it readable.
    pub fn drain(&self) {
        let mut buffer = [0_u8; 64];
        // SAFETY: reads into a valid local buffer from our own nonblocking pipe.
        while unsafe { libc::read(self.0.as_raw_fd(), buffer.as_mut_ptr().cast(), 64) } > 0 {}
    }
}

impl AsRawFd for WakeReader {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

pub fn wake_pipe() -> Result<(Waker, WakeReader), String> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
        return Err("Create wake pipe".into());
    }
    // SAFETY: pipe2 succeeded, so both are fresh descriptors we now own.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    Ok((Waker(Arc::new(write)), WakeReader(read)))
}

#[derive(Default)]
struct QueuedReport {
    values: Vec<(u32, f64)>,
    refresh: bool,
}

/// Audio-thread end.
pub struct AudioLink {
    jobs: Sender<MainJob>,
    replies: Receiver<MainReply>,
    waker: Waker,
    state_in_flight: bool,
    /// A saved state that is still being sent.
    outgoing: Option<OutgoingState>,
    report_in_flight: bool,
    queued_report: Option<QueuedReport>,
}

/// Main-thread end.
pub struct MainLink {
    pub jobs: Receiver<MainJob>,
    replies: Sender<MainReply>,
    pub done: Arc<AtomicBool>,
}

/// What arrived from the main thread for one reply to Rusty.
#[derive(Default)]
pub struct Collected {
    /// One part of the saved state, as it goes on the wire, or why there is
    /// none.
    pub state: Option<Result<Vec<u8>, String>>,
    pub report: Vec<PluginParamValue>,
    pub report_received: bool,
    pub param_list: Option<Vec<(PluginParamInfo, PluginParamValue)>>,
    pub notices: Vec<Notice>,
}

pub fn link(waker: Waker) -> (AudioLink, MainLink) {
    let (job_tx, job_rx) = channel();
    let (reply_tx, reply_rx) = channel();
    (
        AudioLink {
            jobs: job_tx,
            replies: reply_rx,
            waker,
            state_in_flight: false,
            outgoing: None,
            report_in_flight: false,
            queued_report: None,
        },
        MainLink {
            jobs: job_rx,
            replies: reply_tx,
            done: Arc::new(AtomicBool::new(false)),
        },
    )
}

impl AudioLink {
    /// Queue jobs for the main thread. State saves already in flight are
    /// not asked twice.
    pub fn send(&mut self, jobs: impl IntoIterator<Item = MainJob>) {
        let mut sent = false;
        for job in jobs {
            match job {
                MainJob::SaveState if self.state_in_flight => continue,
                MainJob::SaveState => {
                    self.state_in_flight = true;
                }
                MainJob::ParamReport { touched, refresh } if self.report_in_flight => {
                    let queued = self.queued_report.get_or_insert_with(Default::default);
                    queued.refresh |= refresh;
                    for (id, value) in touched {
                        if let Some((_, last)) =
                            queued.values.iter_mut().find(|(pending, _)| *pending == id)
                        {
                            *last = value;
                        } else if queued.values.len()
                            < daw_engine::plugin_params::LIVE_PARAM_CAPACITY
                        {
                            queued.values.push((id, value));
                        } else {
                            queued.refresh = true;
                        }
                    }
                    continue;
                }
                MainJob::ParamReport { .. } => {
                    self.report_in_flight = true;
                }
                MainJob::Editor(_) => {}
            }
            if self.jobs.send(job).is_ok() {
                sent = true;
            }
        }
        if sent {
            self.waker.wake();
        }
    }

    /// Drain ready owner-thread replies without holding up audio or control.
    pub fn collect(&mut self) -> Collected {
        let mut out = Collected::default();
        while let Ok(reply) = self.replies.try_recv() {
            self.take(reply, &mut out);
        }
        if let Some(state) = &mut self.outgoing {
            let mut part = Vec::new();
            if state.write_part(&mut part) {
                self.outgoing = None;
                self.state_in_flight = false;
            }
            out.state = Some(Ok(part));
        }
        out
    }

    fn take(&mut self, reply: MainReply, out: &mut Collected) {
        match reply {
            MainReply::State(state) => match state.and_then(OutgoingState::new) {
                Ok(state) => self.outgoing = Some(state),
                Err(error) => {
                    self.state_in_flight = false;
                    out.state = Some(Err(error));
                }
            },
            MainReply::Report(values) => {
                out.report_received = true;
                self.report_in_flight = false;
                if let Some(QueuedReport { values, refresh }) = self.queued_report.take() {
                    self.send([MainJob::ParamReport {
                        touched: values,
                        refresh,
                    }]);
                }
                // A later value for the same parameter replaces an earlier one.
                for value in values {
                    match out.report.iter_mut().find(|old| old.id == value.id) {
                        Some(old) => *old = value,
                        None => out.report.push(value),
                    }
                }
            }
            MainReply::ParamList(list) => {
                out.param_list = Some(list);
                out.report.clear();
            }
            MainReply::Notice(notice) => out.notices.push(notice),
        }
    }

    /// The audio thread is leaving: let the main thread wind down.
    pub fn finish(&self) {
        self.waker.wake();
    }
}

impl MainLink {
    pub fn reply(&self, reply: MainReply) {
        let _ = self.replies.send(reply);
    }
}

/// Wait until one of `fds` is ready or `timeout` passes. Returns the
/// `revents` of each descriptor, in order.
pub fn poll_fds(fds: &[(RawFd, i16)], timeout: Duration) -> Vec<i16> {
    let mut polled: Vec<libc::pollfd> = fds
        .iter()
        .map(|(fd, events)| libc::pollfd {
            fd: *fd,
            events: *events,
            revents: 0,
        })
        .collect();
    let millis = timeout.as_millis().min(1_000) as i32;
    // SAFETY: `polled` is a valid array of `polled.len()` pollfd structs.
    let ready = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, millis) };
    if ready <= 0 {
        return vec![0; fds.len()];
    }
    polled.iter().map(|fd| fd.revents).collect()
}
