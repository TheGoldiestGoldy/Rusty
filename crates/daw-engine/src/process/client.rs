// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's side: one helper, and at most one engine process at a time.

use std::{
    collections::{HashMap, VecDeque},
    io::ErrorKind,
    os::fd::AsRawFd,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{RecvTimeoutError, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

use super::{
    Handler, heap, kind, server,
    socket::{Head, Message, PAYLOAD, Socket},
};

/// Engine processes that may start in [`RESTART_WINDOW`]. A song that ends more
/// than this many has to wait.
const MAX_STARTS: usize = 4;
const RESTART_WINDOW: Duration = Duration::from_secs(60);
/// Longest wait for a new engine process, or for a lost one to be gone.
const START_LIMIT: Duration = Duration::from_secs(2);
/// Longest wait for the engine process to map new pages. Only the wait is
/// given up: the pages work without, at the cost of page faults.
const MAP_LIMIT: Duration = Duration::from_millis(50);
/// Only a program with one thread can fork the helper, so it is never replaced.
const HELPER_GONE: &str = "Rusty's audio helper has ended, so audio cannot start again. Your project is safe. Save it, then restart Rusty.";

static HOST: OnceLock<Host> = OnceLock::new();
/// Why this program renders by itself.
static UNAVAILABLE: Mutex<Option<String>> = Mutex::new(None);
/// Parts of the program file that the callback reads (address, length).
static CONSTANTS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

struct Host {
    helper: Socket,
    next: AtomicU64,
    /// When engine processes were started. Held while starting one.
    starts: Mutex<VecDeque<Instant>>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    watched: bool,
    helper_gone: bool,
    engine: Option<Arc<EngineProcess>>,
    /// The lost engine process that the user knows about and went on after.
    excused: libc::pid_t,
    /// The last start failed, and the user has not gone on since.
    start_failed: bool,
    /// `Host::starts` serializes starts. A reply is valid only for this one.
    starting: Option<u64>,
    started: Option<libc::pid_t>,
    /// The engine processes that ended last.
    ended: VecDeque<libc::pid_t>,
}

impl State {
    fn note_start(&mut self, id: u64, pid: libc::pid_t) {
        // A timed-out start loses its socket. Even if the fork was late the
        // child reads EOF and exits. Never kill a possibly reused PID.
        if self.starting == Some(id) && self.started.is_none() {
            // The system may give a new process the number of one that ended.
            self.ended.retain(|&ended| ended != pid);
            self.started = Some(pid);
        }
    }

    fn note_end(&mut self, pid: libc::pid_t) {
        self.ended.push_back(pid);
        if self.ended.len() > 2 * MAX_STARTS {
            // The next start waits for the end of the engine held here, no
            // matter how many starts have failed since.
            let held = self.engine.as_ref().map(|engine| engine.pid);
            if let Some(oldest) = self.ended.iter().position(|&ended| Some(ended) != held) {
                self.ended.remove(oldest);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Get ready to run the audio engine in its own process.
///
/// Call this first thing in `main`, before anything starts a thread. When it
/// fails, or is never called, the app renders in its own process as before.
/// [`unavailable`] then says why.
pub fn prepare() -> Result<(), String> {
    if HOST.get().is_some() {
        return Ok(());
    }
    let result = fork_helper();
    *lock(&UNAVAILABLE) = result.as_ref().err().cloned();
    result
}

fn fork_helper() -> Result<(), String> {
    if std::env::var_os("RUSTY_ENGINE_PROCESS").is_some_and(|value| value == "0") {
        return Err("turned off with RUSTY_ENGINE_PROCESS=0".into());
    }
    let threads = std::fs::read_dir("/proc/self/task").map_or(0, Iterator::count);
    if threads != 1 {
        return Err(format!("{threads} threads were running already"));
    }
    heap::reserve()?;
    let probe = heap::shared(|| Box::new(0_u64));
    if !heap::contains(&raw const *probe as usize) {
        return Err("this program does not use SharedAllocator".into());
    }
    drop(probe);
    // Both processes must count live MIDI time from the same start.
    let _ = crate::live_midi::live_clock_ns();
    let (ours, theirs) = Socket::pair().map_err(|error| error.to_string())?;
    // SAFETY: this process has one thread, so the child may use every function
    // of the program. It never returns from `run_helper`.
    let pid = unsafe {
        let parent = libc::getpid();
        let pid = libc::fork();
        if pid == 0 {
            drop(ours);
            server::run_helper(theirs, parent);
        }
        pid
    };
    if pid < 0 {
        return Err(format!(
            "start the audio helper: {}",
            std::io::Error::last_os_error()
        ));
    }
    let _ = HOST.set(Host {
        helper: ours,
        next: AtomicU64::new(1),
        starts: Mutex::default(),
        state: Mutex::default(),
        changed: Condvar::new(),
    });
    Ok(())
}

/// Why the app renders in its own process, or `None` when it does not.
pub fn unavailable() -> Option<String> {
    if HOST.get().is_none() {
        let reason = lock(&UNAVAILABLE).clone();
        return Some(reason.unwrap_or_else(|| "not prepared".into()));
    }
    lock(&UNAVAILABLE).clone()
}

/// Check isolation before starting an engine for an inadmissible graph.
pub(crate) fn prepared() -> bool {
    HOST.get().is_some()
}

/// The running engine process. Starts one if there is none.
///
/// `None` means isolation was not prepared (see [`unavailable`]). Once prepared,
/// failing to start a new engine is an error, not permission to run the same
/// workload in the editor. Then a retry is up to the user (see
/// [`waits_for_user`]).
///
/// Control threads only: starting a process waits for it.
pub fn engine() -> Result<Option<Arc<EngineProcess>>, String> {
    acquire(false)
}

/// A background input probe may start the first engine, never replace a
/// lost one or retry a failed start without the user's acknowledgement.
pub fn engine_for_probe() -> Result<Option<Arc<EngineProcess>>, String> {
    acquire(true)
}

fn acquire(probe: bool) -> Result<Option<Arc<EngineProcess>>, String> {
    let Some(host) = HOST.get() else {
        return Ok(None);
    };
    let mut starts = lock(&host.starts);
    if let Some(engine) = host.running() {
        return Ok(Some(engine));
    }
    // Check under the same start lock: a slow previous launch may have
    // failed while the probe was waiting for its turn.
    if probe && waits_for_user() {
        return Err("the audio engine stopped. press play to restart it.".into());
    }
    let now = Instant::now();
    starts.retain(|start| now.duration_since(*start) < RESTART_WINDOW);
    let started = if lock(&host.state).helper_gone {
        Err(HELPER_GONE.to_owned())
    } else if starts.len() >= MAX_STARTS {
        Err("The audio engine stopped several times in a minute. Your project is safe. Wait a minute, then try again.".to_owned())
    } else {
        starts.push_back(now);
        host.start().map_err(|reason| {
            if lock(&host.state).helper_gone {
                HELPER_GONE.to_owned()
            } else {
                format!("could not start the audio engine: {reason}")
            }
        })
    };
    let mut state = lock(&host.state);
    state.start_failed = started.is_err();
    let engine = started?;
    state.engine = Some(Arc::clone(&engine));
    drop(state);
    *lock(&UNAVAILABLE) = None;
    Ok(Some(engine))
}

/// Whether starting an engine process is up to the user: the last one was lost,
/// or could not be started, and the user has not gone on since (see [`go_on`]).
/// What ended the last could end the next, and use up the starts.
pub fn waits_for_user() -> bool {
    HOST.get()
        .is_some_and(|host| lock(&host.state).start_failed)
        || lost().is_some()
}

/// The engine process that was lost last, until the next one starts or the user
/// goes on after it.
pub fn lost() -> Option<i32> {
    let state = lock(&HOST.get()?.state);
    let engine = state.engine.as_ref()?;
    (engine.is_lost() && engine.pid != state.excused).then_some(engine.pid)
}

/// The user did something that needs an engine process, and knows that the
/// engine `reported` was lost.
pub fn go_on(reported: Option<i32>) {
    if let Some(host) = HOST.get() {
        let mut state = lock(&host.state);
        state.start_failed = false;
        if let Some(engine) = reported {
            state.excused = engine;
        }
    }
}

/// The process that opens streams: the engine process if one runs.
pub(crate) fn engine_pid() -> Option<u32> {
    HOST.get()
        .and_then(Host::running)
        .map(|engine| engine.pid as u32)
}

/// Hand what was built in [`heap::shared`] so far to the engine process.
///
/// Call this before the audio callback gets to use it. The callback would work
/// without, but would stop for a page fault at every new page. Does nothing
/// when nothing is new or no engine process runs.
pub fn publish() {
    if let Some(engine) = HOST.get().and_then(Host::running) {
        // Mapping is a page-fault optimization, not a transfer of ownership.
        // Only a live collection request or successful CLOSE can return data.
        engine.map(&heap::take_unmapped(false));
    }
}

/// The callback will read `data`, which is part of the program file. The
/// engine process has it already, but would read it from disk page by page.
pub(crate) fn share_static(data: &'static [u8]) {
    let range = (data.as_ptr() as usize, data.len());
    let mut constants = lock(&CONSTANTS);
    if constants.contains(&range) {
        return;
    }
    constants.push(range);
    drop(constants);
    if let Some(engine) = HOST.get().and_then(Host::running) {
        engine.map(&[range]);
    }
}

impl Host {
    fn running(&self) -> Option<Arc<EngineProcess>> {
        lock(&self.state)
            .engine
            .clone()
            .filter(|engine| !engine.is_lost())
    }

    fn start(&'static self) -> Result<Arc<EngineProcess>, String> {
        let lost = {
            let mut state = lock(&self.state);
            if !state.watched {
                std::thread::Builder::new()
                    .name("rusty-engine-watch".into())
                    .spawn(|| self.watch())
                    .map_err(|error| format!("watch the audio engine: {error}"))?;
                state.watched = true;
            }
            state.engine.as_ref().map(|engine| engine.pid)
        };
        if let Some(pid) = lost {
            // It could still be writing into the shared memory.
            self.kill(pid);
            self.wait(|state| state.ended.contains(&pid).then_some(()))
                .ok_or("the previous audio engine did not end")?;
        }
        heap::reset_returns();
        let (ours, theirs) = Socket::pair().map_err(|error| error.to_string())?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.state).starting = Some(id);
        self.helper
            .send(Head::new(kind::START, id), &[], Some(&theirs))
            .map_err(|error| {
                // Its thread may not have read the end of the socket yet.
                let mut state = lock(&self.state);
                state.starting = None;
                state.helper_gone |= error.kind() == ErrorKind::BrokenPipe;
                format!("reach the audio helper: {error}")
            })?;
        drop(theirs);
        let _ = self.wait(|state| state.started);
        let pid = {
            let mut state = lock(&self.state);
            state.starting = None;
            state
                .started
                .take()
                .filter(|&pid| pid > 0)
                .ok_or("the audio helper did not start an engine")?
        };
        let engine = EngineProcess::connect(ours, pid)?;
        engine.map(&heap::take_unmapped(true));
        engine.map(&lock(&CONSTANTS));
        Ok(engine)
    }

    fn kill(&self, pid: libc::pid_t) {
        let head = Head {
            value: pid,
            ..Head::new(kind::KILL, 0)
        };
        let _ = self.helper.send(head, &[], None);
    }

    /// Wait until `ready` finds what it looks for.
    fn wait<T>(&self, mut ready: impl FnMut(&mut State) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + START_LIMIT;
        let mut state = lock(&self.state);
        loop {
            if let Some(found) = ready(&mut state) {
                return Some(found);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            if state.helper_gone {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Read what the helper reports, until it is gone.
    fn watch(&self) {
        while let Ok(Some(Message { head, .. })) = self.helper.receive() {
            let mut state = lock(&self.state);
            match head.kind {
                kind::STARTED => {
                    state.note_start(head.id, head.value);
                }
                kind::ENDED => {
                    let pid = head.id as libc::pid_t;
                    if head.value != 0 {
                        eprintln!("Rusty's audio engine {} ({pid})", describe(head.value));
                    }
                    state.note_end(pid);
                }
                _ => {}
            }
            drop(state);
            self.changed.notify_all();
        }
        lock(&self.state).helper_gone = true;
        self.changed.notify_all();
    }
}

fn describe(status: i32) -> String {
    if libc::WIFSIGNALED(status) {
        format!("was stopped by signal {}", libc::WTERMSIG(status))
    } else {
        format!("ended with code {}", libc::WEXITSTATUS(status))
    }
}

/// Why the engine process did not do what it was asked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Failure {
    /// It answered no, and still runs.
    Refused(String),
    /// It ended, or was ended because it did not answer.
    Lost,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(reason) => f.write_str(reason),
            Self::Lost => f.write_str("the audio engine stopped"),
        }
    }
}

type OnLoss = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Calls {
    lost: bool,
    waiting: HashMap<u64, SyncSender<Message>>,
    on_loss: HashMap<u64, OnLoss>,
}

struct Link {
    socket: Socket,
    calls: Mutex<Calls>,
}

/// A running engine process.
pub struct EngineProcess {
    pid: libc::pid_t,
    next: AtomicU64,
    link: Arc<Link>,
}

impl EngineProcess {
    fn connect(socket: Socket, pid: libc::pid_t) -> Result<Arc<Self>, String> {
        let link = Arc::new(Link {
            socket,
            calls: Mutex::default(),
        });
        let reader = Arc::clone(&link);
        std::thread::Builder::new()
            .name("rusty-engine-link".into())
            .spawn(move || reader.read())
            .map_err(|error| format!("listen to the audio engine: {error}"))?;
        Ok(Arc::new(Self {
            pid,
            next: AtomicU64::new(1),
            link,
        }))
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    pub fn is_lost(&self) -> bool {
        lock(&self.link.calls).lost
    }

    /// Run `handler` in the engine process and keep the stream it opens there
    /// until the returned [`Stream`] is dropped. Also returns its reply.
    ///
    /// `args` is copied. An engine process that does not answer within `limit`
    /// is ended.
    ///
    /// # Safety
    /// `shared` is passed on as it is. It must be what `handler` asks for, lie
    /// in shared memory with everything it points at (see [`heap::shared`]),
    /// and stay valid and unused by the app until the stream is closed or the
    /// request refused. After [`Failure::Lost`] it must be left alone for good.
    pub unsafe fn open(
        self: &Arc<Self>,
        handler: Handler,
        args: &[u8],
        shared: *mut (),
        limit: Duration,
    ) -> Result<(Stream, Vec<u8>), Failure> {
        publish();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let head = Head {
            stream: id,
            handler: handler as usize,
            shared: shared as usize,
            ..Head::new(kind::OPEN, id)
        };
        let reply = self.request(head, args, limit)?;
        let stream = Stream {
            engine: Arc::clone(self),
            id,
            open: true,
        };
        Ok((stream, reply.payload))
    }

    fn request(&self, head: Head, args: &[u8], limit: Duration) -> Result<Message, Failure> {
        match self.exchange(head, args, limit) {
            Ok(reply) if reply.head.kind == kind::REFUSED => Err(Failure::Refused(
                String::from_utf8_lossy(&reply.payload).into_owned(),
            )),
            Ok(reply) if reply.head.kind == kind::DONE => Ok(reply),
            _ => {
                self.stop();
                Err(Failure::Lost)
            }
        }
    }

    fn stop(&self) {
        if let Some(host) = HOST.get() {
            host.kill(self.pid);
        }
        // SAFETY: this is our socket. Wake its reader and make an engine that
        // can still read exit even if the helper could not take the kill request.
        unsafe { libc::shutdown(self.link.socket.as_raw_fd(), libc::SHUT_RDWR) };
        self.link.lose();
    }

    fn exchange(
        &self,
        head: Head,
        args: &[u8],
        limit: Duration,
    ) -> Result<Message, RecvTimeoutError> {
        let (answer, answered) = sync_channel(1);
        {
            let mut calls = lock(&self.link.calls);
            if calls.lost {
                return Err(RecvTimeoutError::Disconnected);
            }
            calls.waiting.insert(head.id, answer);
        }
        let deadline = Instant::now() + limit;
        let reply = match self.link.socket.send_until(head, args, None, deadline) {
            Ok(()) => answered.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            Err(error) if error.kind() == ErrorKind::TimedOut => Err(RecvTimeoutError::Timeout),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        };
        lock(&self.link.calls).waiting.remove(&head.id);
        reply
    }

    fn map(&self, ranges: &[(usize, usize)]) {
        for ranges in ranges.chunks(PAYLOAD / 16) {
            let bytes: Vec<u8> = ranges
                .iter()
                .flat_map(|&(start, length)| [start.to_ne_bytes(), length.to_ne_bytes()])
                .flatten()
                .collect();
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            let _ = self.exchange(Head::new(kind::MAP, id), &bytes, MAP_LIMIT);
        }
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        // Ends the engine process, and the thread that listens to it.
        // SAFETY: a plain system call on our own open socket.
        unsafe { libc::shutdown(self.link.socket.as_raw_fd(), libc::SHUT_RDWR) };
    }
}

impl Link {
    fn read(&self) {
        while let Ok(Some(message)) = self.socket.receive() {
            if message.head.kind == kind::COLLECT && message.head.id == 0 {
                self.collect_if_live();
                continue;
            }
            let waiting = lock(&self.calls).waiting.remove(&message.head.id);
            // A caller that gave up is not listening any more.
            if let Some(waiting) = waiting {
                let _ = waiting.try_send(message);
            }
        }
        self.lose();
    }

    fn collect_if_live(&self) {
        let calls = lock(&self.calls);
        if !calls.lost {
            heap::collect_returns();
        }
    }

    /// The process is gone: fail everyone who waits, and tell the streams.
    fn lose(&self) {
        let (waiting, on_loss) = {
            let mut calls = lock(&self.calls);
            calls.lost = true;
            (
                std::mem::take(&mut calls.waiting),
                std::mem::take(&mut calls.on_loss),
            )
        };
        drop(waiting);
        for told in on_loss.into_values() {
            told();
        }
    }
}

/// A stream the engine process runs for the app. Dropping it closes it.
pub struct Stream {
    engine: Arc<EngineProcess>,
    id: u64,
    open: bool,
}

/// Longest wait for a stream to close. The window waits for this.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);
/// Longest wait for an answer from an open stream.
const ASK_LIMIT: Duration = Duration::from_secs(2);

impl Stream {
    fn head(&self, kind: u32) -> Head {
        Head {
            stream: self.id,
            ..Head::new(kind, self.engine.next.fetch_add(1, Ordering::Relaxed))
        }
    }

    /// Ask the stream's [`super::Kept::ask`]. `None` when the engine is lost.
    pub fn ask(&self) -> Option<u32> {
        let reply = self.engine.request(self.head(kind::ASK), &[], ASK_LIMIT);
        Some(reply.ok()?.head.value as u32)
    }

    /// Call `told` once if the engine process is lost while this is open. Runs
    /// at once when it already is.
    pub fn on_loss(&self, told: impl FnOnce() + Send + 'static) {
        let mut calls = lock(&self.engine.link.calls);
        if calls.lost {
            drop(calls);
            told();
        } else {
            calls.on_loss.insert(self.id, Box::new(told));
        }
    }

    /// Close the stream and wait until nothing uses its shared data any more.
    ///
    /// On `false` the engine process ended instead. It may have stopped in the
    /// middle of a change, so its shared data must be left alone for good.
    #[must_use = "shared data of a lost engine must not be dropped"]
    pub fn close(mut self) -> bool {
        self.finish(CLOSE_LIMIT)
    }

    /// [`Stream::close`] for a stream that is not expected to answer: the
    /// engine process is stopped after `limit`.
    #[must_use = "shared data of a lost engine must not be dropped"]
    pub fn close_within(mut self, limit: Duration) -> bool {
        self.finish(limit)
    }

    fn finish(&mut self, limit: Duration) -> bool {
        if !std::mem::take(&mut self.open) {
            return true;
        }
        lock(&self.engine.link.calls).on_loss.remove(&self.id);
        let closed = self
            .engine
            .request(self.head(kind::CLOSE), &[], limit)
            .is_ok();
        if closed {
            self.engine.link.collect_if_live();
        } else {
            // Also after a refusal: nobody could close the stream any more.
            self.engine.stop();
        }
        closed
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.finish(CLOSE_LIMIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_starts_do_not_forget_that_the_lost_engine_ended() {
        let (ours, _theirs) = Socket::pair().unwrap();
        let mut state = State {
            engine: Some(EngineProcess::connect(ours, 7).unwrap()),
            ..State::default()
        };
        state.note_end(7);
        for failed in 100..200 {
            state.note_end(failed);
        }
        assert!(state.ended.contains(&7), "the next start would wait for it");
        assert_eq!(state.ended.len(), 2 * MAX_STARTS);
    }

    #[test]
    fn late_start_replies_cannot_complete_the_next_launch() {
        let mut state = State::default();
        state.note_start(1, 11);
        assert!(state.started.is_none());
        state.starting = Some(3);
        state.note_start(2, 12);
        assert!(state.started.is_none());
        state.note_start(3, 13);
        state.note_start(1, 11);
        assert_eq!(state.started, Some(13));
    }

    #[test]
    fn a_new_engine_with_a_reused_number_has_not_ended() {
        let mut state = State::default();
        state.note_end(7);
        state.note_start(0, 7);
        assert!(state.ended.contains(&7));
        state.starting = Some(1);
        state.note_start(1, 7);
        assert!(!state.ended.contains(&7));
    }

    /// Anything that is not an answer to a question counts as the end, never
    /// as an answer.
    #[test]
    fn a_malformed_answer_is_a_loss() {
        let short = |socket: &Socket| {
            // SAFETY: sends three bytes of a valid array.
            let sent = unsafe {
                libc::send(
                    socket.as_raw_fd(),
                    [1_u8; 3].as_ptr().cast(),
                    3,
                    libc::MSG_NOSIGNAL,
                )
            };
            assert_eq!(sent, 3);
        };
        let unknown = |socket: &Socket| socket.send(Head::new(999, 1), b"?", None).unwrap();
        for answer in [&short as &dyn Fn(&Socket), &unknown] {
            let (ours, theirs) = Socket::pair().unwrap();
            let engine = EngineProcess::connect(ours, 7).unwrap();
            answer(&theirs);
            let asked = engine.request(Head::new(kind::ASK, 1), &[], Duration::from_millis(200));
            assert_eq!(asked.err(), Some(Failure::Lost));
            assert!(engine.is_lost());
        }
    }
}
