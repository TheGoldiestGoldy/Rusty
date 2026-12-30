// SPDX-License-Identifier: GPL-3.0-or-later
//! The two processes behind the app: a small helper that starts engine
//! processes, and the engine process itself.
//!
//! The app has many threads by the time an engine has to be started again, and
//! only a process with one thread can be forked safely. So the app forks the
//! helper first thing, the helper never starts a thread, and every engine
//! process is a fork of the helper.
//!
//! Neither outlives the app: both end when their socket closes, and the kernel
//! ends each one when its parent is gone.

use std::{
    collections::HashMap,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use super::{
    Handler, Kept, Request, heap, kind, limits,
    socket::{Head, Message, PAYLOAD, Socket, wait},
};

/// Longest name Linux shows for a process.
fn set_name(name: &std::ffi::CStr) {
    // SAFETY: only reads the valid C string.
    unsafe { libc::prctl(libc::PR_SET_NAME, name.as_ptr()) };
}

/// End this process when `parent` ends.
fn die_with(parent: libc::pid_t) {
    // SAFETY: plain system calls about this process.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        // The parent may have ended before the line above.
        if libc::getppid() != parent {
            libc::_exit(0);
        }
    }
}

fn exit() -> ! {
    // SAFETY: ends the process at once. Handlers the app registered before
    // the fork must not run here.
    unsafe { libc::_exit(0) }
}

/// The helper. `app` is its end of the socket to the app.
pub(super) fn run_helper(app: Socket, parent: libc::pid_t) -> ! {
    set_name(c"rusty-helper");
    die_with(parent);
    let Some(ended) = watch_children() else {
        exit();
    };
    let mut engines: Vec<libc::pid_t> = Vec::new();
    loop {
        let Ok([message, child]) = wait([app.as_raw_fd(), ended.as_raw_fd()], None) else {
            exit();
        };
        if child {
            report_ended(&ended, &app, &mut engines);
        }
        if !message {
            continue;
        }
        let Ok(Some(Message { head, socket, .. })) = app.receive() else {
            // The app is gone. Its engine follows through `die_with`.
            exit();
        };
        match (head.kind, socket) {
            (kind::START, Some(link)) => {
                // SAFETY: this process has one thread, so the child may use
                // every function of the program.
                let pid = unsafe {
                    let parent = libc::getpid();
                    let pid = libc::fork();
                    if pid == 0 {
                        drop(app);
                        drop(ended);
                        run_engine(link, parent);
                    }
                    pid
                };
                if pid > 0 {
                    engines.push(pid);
                }
                let reply = Head {
                    value: pid,
                    ..Head::new(kind::STARTED, head.id)
                };
                let _ = app.send(reply, &[], None);
            }
            // Only our own children, so a reused number cannot hit anyone else.
            (kind::KILL, _) if engines.contains(&head.value) => {
                // SAFETY: a child that was not waited for yet.
                unsafe { libc::kill(head.value, libc::SIGKILL) };
            }
            _ => {}
        }
    }
}

/// A descriptor that can be read when a child ends. Ctrl-C and a closing
/// terminal are left to the app, which then closes the socket.
fn watch_children() -> Option<OwnedFd> {
    // SAFETY: changes how this process handles signals, through valid structs.
    // The new descriptor gets one owner.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        let mut child: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut child);
        libc::sigaddset(&mut child, libc::SIGCHLD);
        libc::sigprocmask(libc::SIG_BLOCK, &child, std::ptr::null_mut());
        let fd = libc::signalfd(-1, &child, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
    }
}

fn report_ended(ended: &OwnedFd, app: &Socket, engines: &mut Vec<libc::pid_t>) {
    let mut signal = [0_u8; size_of::<libc::signalfd_siginfo>()];
    // SAFETY: empties the signal descriptor into a buffer of the right size.
    unsafe { while libc::read(ended.as_raw_fd(), signal.as_mut_ptr().cast(), signal.len()) > 0 {} }
    loop {
        let mut status = 0;
        // SAFETY: writes the status of an ended child, if there is one.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid <= 0 {
            return;
        }
        engines.retain(|&engine| engine != pid);
        let reply = Head {
            value: status,
            ..Head::new(kind::ENDED, pid as u64)
        };
        let _ = app.send(reply, &[], None);
    }
}

type Streams = Arc<Mutex<HashMap<u64, Box<dyn Kept>>>>;

/// RTKit can take a second per request. Never make a stream query, close
/// or memory handover wait for it on the app's socket.
fn watch_priority(warnings: limits::Warnings) {
    let mut rest = limits::Rest::default();
    loop {
        match wait([warnings.as_raw_fd()], rest.left(Instant::now())) {
            Ok([true]) => {
                let news = warnings.take();
                if news.refused {
                    rest.refused(Instant::now());
                }
                if news.warned {
                    limits::after_warning();
                    if !rest.warned(Instant::now()) {
                        limits::forget_threads();
                        eprintln!("Rusty audio engine: too busy for real-time priority");
                    }
                }
            }
            Ok([false]) => {
                let all = limits::step_up();
                if !rest.over(Instant::now(), all) {
                    eprintln!("Rusty audio engine: not every thread gets real-time priority");
                }
            }
            Err(_) => exit(),
        }
    }
}

static APP: OnceLock<Arc<Socket>> = OnceLock::new();

/// Backpressure on control-thread drops, never on a render thread. A broken
/// link ends this engine instead of losing ownership of the remaining blocks.
pub(super) fn request_collection(full: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    let Some(app) = APP.get() else { exit() };
    if app
        .send_until(Head::new(kind::COLLECT, 0), &[], None, deadline)
        .is_err()
    {
        exit();
    }
    while full() {
        if Instant::now() >= deadline {
            exit();
        }
        std::thread::sleep(Duration::from_micros(50));
    }
}

/// The engine process. `app` is its end of the socket to the app.
fn run_engine(app: Socket, helper: libc::pid_t) -> ! {
    heap::borrow_only();
    set_name(c"rusty-engine");
    die_with(helper);
    // SAFETY: lets child processes of this one report their end again.
    unsafe {
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }
    match limits::accept_time_limit() {
        Ok(warnings) => {
            if std::thread::Builder::new()
                .name("rusty-priority".into())
                .spawn(move || watch_priority(warnings))
                .is_err()
            {
                exit();
            }
        }
        Err(error) => eprintln!("Rusty audio engine: {error}"),
    }
    let app = APP.get_or_init(|| Arc::new(app));
    let streams = Streams::default();
    loop {
        let Ok(Some(message)) = app.receive() else {
            exit();
        };
        if message.head.kind == kind::MAP {
            // In order and before anything else: the app waits for this
            // before it hands over what lies in these pages.
            map(&message.payload);
            let _ = app.send(Head::new(kind::DONE, message.head.id), &[], None);
            continue;
        }
        // Opening a device can take seconds, and must not hold up the others.
        let (reply_to, kept) = (Arc::clone(app), Arc::clone(&streams));
        let id = message.head.id;
        let started = std::thread::Builder::new()
            .name("rusty-engine-call".into())
            .spawn(move || answer(&reply_to, &kept, message));
        if let Err(error) = started {
            refuse(app, id, &error.to_string());
        }
    }
}

fn map(ranges: &[u8]) {
    for range in ranges.chunks_exact(16) {
        let number =
            |at: usize| usize::from_ne_bytes(range[at..at + 8].try_into().unwrap_or_default());
        // SAFETY: the app sends blocks it holds in the region and constants of
        // the program. Both are mapped here for good.
        unsafe { heap::map_pages(number(0), number(8)) };
    }
}

fn refuse(app: &Socket, id: u64, reason: &str) {
    let mut end = reason.len().min(PAYLOAD);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let _ = app.send(
        Head::new(kind::REFUSED, id),
        &reason.as_bytes()[..end],
        None,
    );
}

fn lock(streams: &Streams) -> std::sync::MutexGuard<'_, HashMap<u64, Box<dyn Kept>>> {
    streams.lock().unwrap_or_else(PoisonError::into_inner)
}

fn answer(app: &Socket, streams: &Streams, message: Message) {
    let Message { head, payload, .. } = message;
    let outcome = catch_unwind(AssertUnwindSafe(|| match head.kind {
        kind::OPEN => {
            // SAFETY: this process is a fork of the app, so the function the
            // app named lies at the same address here (see `Handler`).
            let handler = unsafe { std::mem::transmute::<usize, Handler>(head.handler) };
            let opened = handler(Request {
                args: &payload,
                shared: head.shared as *mut (),
            })?;
            if opened.reply.len() > PAYLOAD {
                // Closes the stream: after a refusal the app takes back what
                // it lent.
                drop(opened.keep);
                return Err("the audio engine had too much to say".to_owned());
            }
            lock(streams).insert(head.stream, opened.keep);
            Ok((0, opened.reply))
        }
        kind::CLOSE => {
            // Dropped outside the lock: closing waits for the device.
            let stream = lock(streams).remove(&head.stream);
            drop(stream);
            Ok((0, Vec::new()))
        }
        kind::ASK => {
            let answer = lock(streams)
                .get_mut(&head.stream)
                .map_or(0, |stream| stream.ask());
            Ok((answer as i32, Vec::new()))
        }
        _ => Err("the audio engine does not know this request".to_owned()),
    }));
    match outcome {
        Ok(Ok((value, reply))) => {
            let done = Head {
                value,
                ..Head::new(kind::DONE, head.id)
            };
            if app.send(done, &reply, None).is_err() {
                // It is not safe to refuse an open after keeping its stream.
                // Let the client see loss so it does not reclaim the loan.
                exit();
            }
        }
        Ok(Err(reason)) => refuse(app, head.id, &reason),
        // A panic does not prove that the backend released its callback.
        Err(_) => exit(),
    }
}
