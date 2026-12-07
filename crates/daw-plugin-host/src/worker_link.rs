// SPDX-License-Identifier: GPL-3.0-or-later
//! The link between a stream worker's audio thread and its main thread
//! (launch 03).
//!
//! The audio thread owns stdin/stdout and the plug-in's processor; the main
//! thread owns the plug-in instance, its editor window, timers and file
//! descriptors. Work that CLAP reserves for the main thread (state, value
//! text, the editor) travels as a [`MainJob`]; answers come back as
//! [`MainReply`]. The audio thread waits briefly for an answer only while the
//! main thread is idle, so building a plug-in window never delays audio.
use daw_engine::plugin_editor::{EditorCommand, Notice};
use daw_engine::plugin_params::PluginParamValue;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// How long the audio thread waits for an idle main thread's answer.
const IDLE_ANSWER_WAIT: Duration = Duration::from_millis(20);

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
    Notice(Notice),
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

/// Audio-thread end.
pub struct AudioLink {
    jobs: Sender<MainJob>,
    replies: Receiver<MainReply>,
    waker: Waker,
    busy: Arc<AtomicBool>,
    /// Jobs sent whose answer has not arrived.
    outstanding: usize,
    state_in_flight: bool,
}

/// Main-thread end.
pub struct MainLink {
    pub jobs: Receiver<MainJob>,
    replies: Sender<MainReply>,
    busy: Arc<AtomicBool>,
    pub done: Arc<AtomicBool>,
}

/// What arrived from the main thread for one reply to Rusty.
#[derive(Default)]
pub struct Collected {
    pub state: Option<Result<Vec<u8>, String>>,
    pub report: Vec<PluginParamValue>,
    pub report_received: bool,
    pub notices: Vec<Notice>,
}

pub fn link(waker: Waker) -> (AudioLink, MainLink) {
    let (job_tx, job_rx) = channel();
    let (reply_tx, reply_rx) = channel();
    let busy = Arc::new(AtomicBool::new(false));
    (
        AudioLink {
            jobs: job_tx,
            replies: reply_rx,
            waker,
            busy: Arc::clone(&busy),
            outstanding: 0,
            state_in_flight: false,
        },
        MainLink {
            jobs: job_rx,
            replies: reply_tx,
            busy,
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
                    self.outstanding += 1;
                }
                MainJob::ParamReport { .. } => self.outstanding += 1,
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

    /// Collect what the main thread answered. When `wait` and the main
    /// thread is idle, wait (bounded) until every outstanding job answered.
    pub fn collect(&mut self, wait: bool) -> Collected {
        let mut out = Collected::default();
        let deadline = Instant::now() + IDLE_ANSWER_WAIT;
        loop {
            match self.replies.try_recv() {
                Ok(reply) => {
                    self.take(reply, &mut out);
                    continue;
                }
                Err(_) if !wait || self.outstanding == 0 => break,
                Err(_) => {}
            }
            if self.busy.load(Ordering::Acquire) {
                break;
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match self
                .replies
                .recv_timeout(left.min(Duration::from_millis(2)))
            {
                Ok(reply) => self.take(reply, &mut out),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        out
    }

    fn take(&mut self, reply: MainReply, out: &mut Collected) {
        match reply {
            MainReply::State(state) => {
                self.outstanding = self.outstanding.saturating_sub(1);
                self.state_in_flight = false;
                out.state = Some(state);
            }
            MainReply::Report(values) => {
                out.report_received = true;
                self.outstanding = self.outstanding.saturating_sub(1);
                // A later value for the same parameter replaces an earlier one.
                for value in values {
                    match out.report.iter_mut().find(|old| old.id == value.id) {
                        Some(old) => *old = value,
                        None => out.report.push(value),
                    }
                }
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

    /// Mark the main thread busy (in plug-in GUI code) for the guard's life.
    pub fn busy(&self) -> BusyGuard<'_> {
        self.busy.store(true, Ordering::Release);
        BusyGuard(&self.busy)
    }
}

pub struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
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
