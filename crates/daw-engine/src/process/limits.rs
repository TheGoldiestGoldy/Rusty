// SPDX-License-Identifier: GPL-3.0-or-later
//! Real-time priority inside the engine process.
//!
//! RealtimeKit grants real-time priority only to a process that the kernel
//! kills when one of its real-time threads runs too long without a pause. The
//! app must never accept that: the kill would take unsaved work with it. The
//! engine process can, because it holds none.
//!
//! The kernel warns before it kills. On the warning every real-time thread
//! goes back to ordinary priority, which ends the count, so an overloaded song
//! stutters instead of losing its engine. Priority comes back a little later.

use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::atomic::{AtomicI32, AtomicU64, Ordering},
    time::Duration,
};

/// The most RealtimeKit accepts by default (its `RTTimeUSecMax`).
const KILL_AFTER_US: libc::rlim_t = 200_000;
const WARN_AFTER_US: libc::rlim_t = 100_000;
/// How long threads stay at ordinary priority after a warning.
pub(super) const REST: Duration = Duration::from_secs(1);

/// Threads that have real-time priority, with the policy and priority they had
/// (see [`Realtime`]). The signal handler reads this.
static THREADS: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
/// Written on a warning, to wake the thread that ends the rest.
static WARNED: AtomicI32 = AtomicI32::new(-1);

/// The kernel's warnings, as something to wait for.
pub(super) struct Warnings(OwnedFd);

impl AsRawFd for Warnings {
    fn as_raw_fd(&self) -> i32 {
        self.0.as_raw_fd()
    }
}

impl Warnings {
    /// Forget the warnings so far.
    pub fn clear(&self) {
        let mut count = [0_u8; 8];
        // SAFETY: reads the counter into a buffer of its size, never waiting.
        unsafe { libc::read(self.0.as_raw_fd(), count.as_mut_ptr().cast(), count.len()) };
    }
}

/// Accept the time limit in this process. Engine process only.
pub(super) fn accept_time_limit() -> Result<Warnings, String> {
    // SAFETY: a new descriptor that gets one owner.
    let warnings = unsafe {
        let fd = libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK);
        if fd < 0 {
            return Err(last_error("watch the real-time limit"));
        }
        Warnings(OwnedFd::from_raw_fd(fd))
    };
    WARNED.store(warnings.as_raw_fd(), Ordering::Relaxed);
    set_limit()?;
    // SAFETY: installs a handler that only uses atomics and system calls
    // allowed in a signal handler. The struct is fully initialised.
    let installed = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = step_down as extern "C" fn(libc::c_int) as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(libc::SIGXCPU, &action, std::ptr::null_mut()) == 0
    };
    if installed {
        Ok(warnings)
    } else {
        Err(last_error("watch the real-time limit"))
    }
}

fn set_limit() -> Result<(), String> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: reads and then sets a limit of this process through a valid
    // struct. The hard limit only ever goes down.
    let set = unsafe {
        libc::getrlimit(libc::RLIMIT_RTTIME, &mut current) == 0 && {
            let kill = current.rlim_max.min(KILL_AFTER_US);
            let limit = libc::rlimit {
                rlim_cur: WARN_AFTER_US.min(kill),
                rlim_max: kill,
            };
            libc::setrlimit(libc::RLIMIT_RTTIME, &limit) == 0
        }
    };
    if set {
        Ok(())
    } else {
        Err(last_error("limit real-time use"))
    }
}

fn last_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

/// A real-time thread: the TID in the upper half, then its reset-on-fork flag,
/// scheduling policy and priority.
#[derive(Clone, Copy)]
struct Realtime {
    tid: i32,
    policy: i32,
    priority: i32,
}

impl Realtime {
    fn pack(self) -> u64 {
        (self.tid as u64) << 32
            | u64::from(self.policy & libc::SCHED_RESET_ON_FORK != 0) << 16
            | (self.policy as u64 & 0xff) << 8
            | self.priority as u64 & 0xff
    }

    fn unpack(packed: u64) -> Option<Self> {
        (packed != 0).then_some(Self {
            tid: (packed >> 32) as i32,
            policy: (packed >> 8 & 0xff) as i32
                | ((packed >> 16 & 1) as i32 * libc::SCHED_RESET_ON_FORK),
            priority: (packed & 0xff) as i32,
        })
    }
}

/// Remember a thread that has real-time priority now, whoever gave it. JACK
/// promotes its callback itself.
pub(crate) fn note_realtime(tid: i32) {
    if tid <= 0 || WARNED.load(Ordering::Relaxed) < 0 {
        return;
    }
    let mut scheduling = libc::sched_param { sched_priority: 0 };
    // SAFETY: plain system calls about a thread, with a valid struct.
    let policy = unsafe {
        if libc::sched_getparam(tid, &mut scheduling) != 0 {
            return;
        }
        libc::sched_getscheduler(tid)
    };
    if !matches!(
        policy & !libc::SCHED_RESET_ON_FORK,
        libc::SCHED_FIFO | libc::SCHED_RR
    ) {
        return;
    }
    let thread = Realtime {
        tid,
        policy,
        priority: scheduling.sched_priority,
    };
    let known = |slot: &&AtomicU64| {
        Realtime::unpack(slot.load(Ordering::Relaxed)).is_some_and(|known| known.tid == tid)
    };
    if let Some(slot) = THREADS.iter().find(known) {
        slot.store(thread.pack(), Ordering::Relaxed);
        return;
    }
    for slot in &THREADS {
        if slot
            .compare_exchange(0, thread.pack(), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
    }
}

/// Every real-time thread to ordinary priority. The kernel stops counting a
/// thread that is not real-time, so the kill never comes.
extern "C" fn step_down(_signal: libc::c_int) {
    // SAFETY: `__errno_location` points at this thread's own error number,
    // which has to look untouched to the code the signal interrupted.
    let saved = unsafe { *libc::__errno_location() };
    let ordinary = libc::sched_param { sched_priority: 0 };
    for slot in &THREADS {
        if let Some(thread) = Realtime::unpack(slot.load(Ordering::Relaxed)) {
            // SAFETY: a plain system call with a valid struct. A thread that
            // has ended makes it fail, which changes nothing.
            // Without CAP_SYS_NICE, a demotion must keep RTKit's reset flag.
            let policy = libc::SCHED_OTHER | (thread.policy & libc::SCHED_RESET_ON_FORK);
            unsafe { libc::sched_setscheduler(thread.tid, policy, &ordinary) };
        }
    }
    let one = 1_u64.to_ne_bytes();
    // SAFETY: adds one to the counter, never waiting, and puts the error
    // number back as above.
    unsafe {
        libc::write(
            WARNED.load(Ordering::Relaxed),
            one.as_ptr().cast(),
            one.len(),
        );
        *libc::__errno_location() = saved;
    }
}

/// Give the threads that still run their real-time priority back.
pub(super) fn step_up() {
    // The kernel raised the warning level when it warned.
    if set_limit().is_err() {
        return;
    }
    for slot in &THREADS {
        let packed = slot.load(Ordering::Relaxed);
        let Some(thread) = Realtime::unpack(packed) else {
            continue;
        };
        if std::path::Path::new(&format!("/proc/self/task/{}", thread.tid)).exists() {
            crate::realtime::restore_realtime(thread.tid, thread.priority, thread.policy);
        } else {
            let _ = slot.compare_exchange(packed, 0, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
}
