// SPDX-License-Identifier: GPL-3.0-or-later
//! Real-time priority inside the engine process.
//!
//! RealtimeKit grants real-time priority only to a process that the kernel
//! kills when one of its real-time threads runs too long without a pause. The
//! app must never accept that: the kill would take unsaved work with it. The
//! engine process can, because it holds none.
//!
//! The kernel warns before it kills. On the warning every real-time thread
//! goes back to ordinary priority, so an overloaded song stutters instead of
//! losing its engine. Priority comes back a little later.
//!
//! Ordinary priority only pauses the kernel's count. It starts again from zero
//! when a real-time thread wakes from a sleep. A thread that never sleeps gets
//! a little closer to the kill each time, so [`Rest`] stops trying.
//!
//! RealtimeKit answers a limited number of requests. After a few restarts of
//! the audio in a row it refuses threads that it would accept a little later,
//! so [`Rest`] also asks again for those.

use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
    time::{Duration, Instant},
};

/// The most RealtimeKit accepts by default (its `RTTimeUSecMax`).
const KILL_AFTER_US: libc::rlim_t = 200_000;
const WARN_AFTER_US: libc::rlim_t = 100_000;
/// How long threads stay at ordinary priority after a warning. Doubles up to
/// `LONGEST_REST` while that is not enough, which also keeps within the number
/// of requests RealtimeKit answers (25 in 20 seconds).
const REST: Duration = Duration::from_secs(1);
const LONGEST_REST: Duration = Duration::from_secs(8);
/// A warning this soon after priority came back is about a count that did not
/// start again. A new count takes `WARN_AFTER_US`.
const SOON: Duration = Duration::from_micros(WARN_AFTER_US / 2);
/// Such warnings in a row before threads keep ordinary priority. Each costs a
/// tick or two of the time between the warning and the kill, and a tick can
/// take 10 ms.
const MOST_SOON: u32 = 4;
/// Refusals in a row before a thread keeps ordinary priority. Together these
/// take 31 seconds. RealtimeKit counts requests for 20.
const MOST_REFUSED: u32 = 6;

/// Threads that have real-time priority, or should get it back, with their
/// policy and priority (see [`Realtime`]). The signal handler reads this.
static THREADS: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
// Stream setup and the priority manager only. Neither the signal handler
// nor a render callback ever takes this lock.
static REGISTRATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Written on a warning and on a refusal, to wake the thread that ends the rest.
static WARNED: AtomicI32 = AtomicI32::new(-1);
/// The kernel warned since [`step_up`] began, so a thread without real-time
/// priority was not refused.
static STEPPED_DOWN: AtomicBool = AtomicBool::new(false);
/// What a warning and a refusal add to its count.
const WARNING: u64 = 1;
const REFUSAL: u64 = 1 << 32;

/// Between the scheduler flags and TID in `Realtime::pack`.
/// Mark a worker in the same word as its priority, so a recycled slot can't
/// let the wrong thread render.
const PENDING: u64 = 1 << 17;
const WORKER: u64 = 1 << 18;
/// Count failed attempts in this slot, not across the whole engine. A
/// successful grant replaces the word and starts a fresh budget.
const ATTEMPT: u64 = 1 << 19;

#[derive(Clone, Copy)]
pub(crate) enum WorkerPriority {
    Unrestricted,
    Live,
    Tracked(&'static AtomicU64, i32),
}

impl WorkerPriority {
    /// Dispatch only consults the cached grant. Never query the kernel on
    /// the audio callback on behalf of another thread.
    pub(crate) fn active(self) -> bool {
        let Self::Tracked(slot, tid) = self else {
            return true;
        };
        let packed = slot.load(Ordering::Acquire);
        (packed >> 32) as i32 == tid
            && packed & (WORKER | PENDING) == WORKER
            && !STEPPED_DOWN.load(Ordering::Acquire)
    }

    /// RTKit's watchdog can revoke a grant without sending us SIGXCPU.
    /// Only a live worker runs this check, before a claim or parking.
    pub(crate) fn may_claim(self) -> bool {
        if matches!(self, Self::Unrestricted) {
            return true;
        }
        if !self.active() {
            return false;
        }
        // SAFETY: scheduler query for the calling thread, no pointers.
        let policy = unsafe { libc::sched_getscheduler(0) };
        if matches!(
            policy & !libc::SCHED_RESET_ON_FORK,
            libc::SCHED_FIFO | libc::SCHED_RR
        ) {
            return true;
        }
        if let Self::Tracked(slot, tid) = self {
            let packed = slot.load(Ordering::Acquire);
            if (packed >> 32) as i32 == tid
                && packed & (WORKER | PENDING) == WORKER
                && slot
                    .compare_exchange(
                        packed,
                        packed | PENDING,
                        Ordering::Release,
                        Ordering::Relaxed,
                    )
                    .is_ok()
            {
                tell(REFUSAL);
            }
        }
        false
    }
}

/// When threads get their real-time priority back.
#[derive(Debug, Default)]
pub(super) struct Rest {
    until: Option<Instant>,
    length: Duration,
    /// When priority came back last.
    up: Option<Instant>,
    soon: u32,
    refusals: u32,
}

impl Rest {
    /// How long to wait before [`step_up`]. `None` when nothing rests.
    pub fn left(&self, now: Instant) -> Option<Duration> {
        self.until.map(|until| until.saturating_duration_since(now))
    }

    /// The kernel warned. `false` when the threads should not get priority
    /// again: then call [`forget_threads`].
    pub fn warned(&mut self, now: Instant) -> bool {
        if let Some(up) = self.up.take() {
            if now.saturating_duration_since(up) < SOON {
                self.soon += 1;
                self.length = (self.length * 2).min(LONGEST_REST);
            } else {
                self.soon = 0;
                self.length = REST;
            }
        }
        if self.soon >= MOST_SOON {
            *self = Self::default();
            return false;
        }
        self.length = self.length.max(REST);
        self.until = Some(now + self.length);
        true
    }

    /// A new thread was refused. Ask again later.
    pub fn refused(&mut self, now: Instant) {
        self.refusals = 0;
        if self.until.is_none() {
            self.length = REST;
            self.until = Some(now + self.length);
        }
    }

    /// The rest is over. `all` says whether every thread got its priority.
    /// `false` when this retry window has ended. A new refusal posted
    /// during the last pass will wake the watcher and start its own window.
    pub fn over(&mut self, now: Instant, all: bool) -> bool {
        self.up = Some(now);
        self.until = None;
        self.refusals = if all { 0 } else { self.refusals + 1 };
        if self.refusals >= MOST_REFUSED {
            self.refusals = 0;
            return false;
        }
        if !all {
            self.length = (self.length * 2).min(LONGEST_REST);
            self.until = Some(now + self.length);
        }
        true
    }
}

/// The kernel's warnings and RealtimeKit's refusals, as something to wait for.
pub(super) struct Warnings(OwnedFd);

/// What came since the last look.
pub(super) struct News {
    pub warned: bool,
    pub refused: bool,
}

impl AsRawFd for Warnings {
    fn as_raw_fd(&self) -> i32 {
        self.0.as_raw_fd()
    }
}

impl Warnings {
    pub fn take(&self) -> News {
        let mut count = [0_u8; 8];
        // SAFETY: reads the counter into a buffer of its size, never waiting.
        unsafe { libc::read(self.0.as_raw_fd(), count.as_mut_ptr().cast(), count.len()) };
        let count = u64::from_ne_bytes(count);
        News {
            warned: count % REFUSAL != 0,
            refused: count >= REFUSAL,
        }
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
        WARNED.store(warnings.as_raw_fd(), Ordering::Relaxed);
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

/// Whether a thread of this process has this ID. Safe in a signal handler.
fn runs_here(tid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the thread exists.
    unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), tid, 0) == 0 }
}

/// Make room: closed streams leave threads behind that have ended.
fn forget_ended() {
    for slot in &THREADS {
        let packed = slot.load(Ordering::Relaxed);
        if Realtime::unpack(packed).is_some_and(|thread| !runs_here(thread.tid)) {
            let _ = slot.compare_exchange(packed, 0, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
}

/// Leave every thread at the ordinary priority it has now. Threads of streams
/// that open later get real-time priority as usual.
pub(super) fn forget_threads() {
    let _registration = REGISTRATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    STEPPED_DOWN.store(true, Ordering::SeqCst);
    // Claim and demote even the last registration after `after_warning`.
    // A worker setting PENDING in parallel cannot make this pass skip it.
    for slot in &THREADS {
        let packed = slot.swap(0, Ordering::AcqRel);
        if let Some(thread) = Realtime::unpack(packed).filter(|thread| runs_here(thread.tid)) {
            ordinary(thread);
        }
    }
    STEPPED_DOWN.store(false, Ordering::SeqCst);
}

/// Retire only the grant that actually ran out of tries. During a slow
/// request another worker can lose its priority and post a fresh refusal.
fn refused_again(slot: &AtomicU64, packed: u64) {
    if STEPPED_DOWN.load(Ordering::SeqCst) {
        return;
    }
    let attempts = (packed & 0xffff_ffff) / ATTEMPT + 1;
    let next = if attempts >= u64::from(MOST_REFUSED) {
        0
    } else {
        packed + ATTEMPT
    };
    let _ = slot.compare_exchange(packed, next, Ordering::Release, Ordering::Relaxed);
}

/// Ask again later for a thread that did not get real-time priority.
pub(crate) fn note_refused(tid: i32, priority: i32, policy: i32) {
    if WARNED.load(Ordering::Relaxed) >= 0 {
        remember(
            Realtime {
                tid,
                policy,
                priority,
            },
            PENDING,
        );
        tell(REFUSAL);
    }
}

/// Wake the thread that waits for [`Warnings`]. Safe in a signal handler.
fn tell(news: u64) {
    let news = news.to_ne_bytes();
    // SAFETY: adds to the counter, never waiting.
    unsafe {
        libc::write(
            WARNED.load(Ordering::Relaxed),
            news.as_ptr().cast(),
            news.len(),
        );
    }
}

/// Remember a thread that has real-time priority now, whoever gave it. JACK
/// promotes its callback itself.
pub(crate) fn note_realtime(tid: i32) {
    if tid <= 0 || WARNED.load(Ordering::Relaxed) < 0 {
        return;
    }
    if let Some(thread) = scheduling(tid) {
        remember(thread, 0);
    }
}

/// A refused worker can wait for the engine's next retry, but only if it
/// has a slot. Outside the engine, keep only an immediate grant.
pub(crate) fn worker_priority(tid: i32, priority: i32) -> Option<WorkerPriority> {
    let current = scheduling(tid);
    if WARNED.load(Ordering::Relaxed) < 0 {
        return current.map(|_| WorkerPriority::Live);
    }
    let slot = if let Some(thread) = current {
        remember(thread, WORKER)?
    } else {
        let thread = Realtime {
            tid,
            policy: libc::SCHED_FIFO,
            priority,
        };
        let slot = remember(thread, WORKER | PENDING)?;
        tell(REFUSAL);
        slot
    };
    Some(WorkerPriority::Tracked(slot, tid))
}

fn scheduling(tid: i32) -> Option<Realtime> {
    let mut scheduling = libc::sched_param { sched_priority: 0 };
    // SAFETY: plain system calls about a thread, with a valid struct.
    let policy = unsafe {
        if libc::sched_getparam(tid, &mut scheduling) != 0 {
            return None;
        }
        libc::sched_getscheduler(tid)
    };
    matches!(
        policy & !libc::SCHED_RESET_ON_FORK,
        libc::SCHED_FIFO | libc::SCHED_RR
    )
    .then_some(Realtime {
        tid,
        policy,
        priority: scheduling.sched_priority,
    })
}

fn remember(thread: Realtime, flags: u64) -> Option<&'static AtomicU64> {
    let _registration = REGISTRATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let packed = thread.pack() | flags;
    let tid = thread.tid;
    forget_ended();
    let known = |slot: &&AtomicU64| {
        Realtime::unpack(slot.load(Ordering::Relaxed)).is_some_and(|known| known.tid == tid)
    };
    let slot = THREADS.iter().find(known).or_else(|| {
        THREADS
            .iter()
            .find(|slot| slot.load(Ordering::Acquire) == 0)
    });
    if let Some(slot) = slot {
        slot.store(packed, Ordering::SeqCst);
        if flags & PENDING == 0 && STEPPED_DOWN.load(Ordering::SeqCst) {
            demote();
        }
    } else if flags & PENDING == 0 && runs_here(tid) {
        // Never allow an untracked real-time thread in a limited process.
        ordinary(thread);
    }
    slot
}

/// Every real-time thread to ordinary priority. The kernel does not count the
/// time of a thread that is not real-time.
fn demote() {
    for slot in &THREADS {
        // The ID of a thread that ended may belong to another program by now.
        let packed = slot.load(Ordering::Relaxed);
        if let Some(thread) = Realtime::unpack(packed).filter(|thread| runs_here(thread.tid)) {
            // Close admission before changing the scheduler. `after_warning`
            // repeats this pass for registrations racing the signal.
            if slot
                .compare_exchange(
                    packed,
                    packed | PENDING,
                    Ordering::Release,
                    Ordering::Relaxed,
                )
                .is_err()
            {
                continue;
            }
            ordinary(thread);
        }
    }
}

fn ordinary(thread: Realtime) {
    let normal = libc::sched_param { sched_priority: 0 };
    let policy = libc::SCHED_OTHER | (thread.policy & libc::SCHED_RESET_ON_FORK);
    // SAFETY: a plain system call with a valid struct. A thread ending
    // before the call makes it fail. Keep RTKit's reset-on-fork flag.
    unsafe { libc::sched_setscheduler(thread.tid, policy, &normal) };
}

/// The kernel's warning. Runs on whichever thread the kernel picked.
extern "C" fn step_down(_signal: libc::c_int) {
    // SAFETY: `__errno_location` points at this thread's own error number,
    // which has to look untouched to the code the signal interrupted.
    let saved = unsafe { *libc::__errno_location() };
    STEPPED_DOWN.store(true, Ordering::SeqCst);
    demote();
    tell(WARNING);
    // SAFETY: puts the error number back, as above.
    unsafe { *libc::__errno_location() = saved };
}

/// Call after a warning, on a control thread. The kernel raises the warning
/// level by a second each time, past the kill, so without this the next stream
/// would be ended without a warning. And a warning that came during [`step_up`]
/// was followed by more threads getting priority.
pub(super) fn after_warning() {
    demote();
    if let Err(error) = set_limit() {
        eprintln!("Rusty audio engine: {error}");
    }
}

/// Give the threads that still run their real-time priority back. `false` when
/// one did not get it.
pub(super) fn step_up() -> bool {
    STEPPED_DOWN.store(false, Ordering::SeqCst);
    let limited = set_limit().is_ok();
    forget_ended();
    // A scarce grant goes to the callback before any render worker. Do not
    // ask again for threads that got priority in an earlier pass.
    let mut all = true;
    for kind in [0, WORKER] {
        for slot in &THREADS {
            let packed = slot.load(Ordering::Acquire);
            if packed & (PENDING | WORKER) != PENDING | kind {
                continue;
            }
            let Some(thread) = Realtime::unpack(packed) else {
                continue;
            };
            if STEPPED_DOWN.load(Ordering::SeqCst) {
                return false;
            }
            // One slow or refused request must not cost later threads their
            // turn. A stream may have closed while the previous call ran.
            if !runs_here(thread.tid) {
                continue;
            }
            // RTKit can give a different policy, including reset-on-fork.
            if limited
                && crate::realtime::restore_realtime(thread.tid, thread.priority, thread.policy)
                && let Some(given) = scheduling(thread.tid)
            {
                let _ = slot.compare_exchange(
                    packed,
                    given.pack() | kind,
                    Ordering::Release,
                    Ordering::Relaxed,
                );
            } else {
                refused_again(slot, packed);
                all = false;
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn priority_comes_back_after_a_second_each_time_a_thread_slept() {
        let (mut rest, mut now) = (Rest::default(), Instant::now());
        for _ in 0..50 {
            assert!(rest.warned(now));
            assert_eq!(rest.left(now), Some(REST));
            now += REST;
            rest.over(now, true);
            assert_eq!(rest.left(now), None);
            now += 150 * MS;
        }
    }

    #[test]
    fn a_thread_that_never_sleeps_stops_getting_priority_before_the_kill() {
        let (mut rest, mut now) = (Rest::default(), Instant::now());
        let mut given = 0;
        while rest.warned(now) {
            now += rest.left(now).unwrap();
            rest.over(now, true);
            given += 1;
            now += 2 * MS;
        }
        assert_eq!(given, MOST_SOON);
        // A stream that opens later starts afresh.
        assert!(rest.warned(now));
        assert_eq!(rest.left(now), Some(REST));
    }

    #[test]
    fn a_refused_thread_is_asked_for_again_within_what_rtkit_answers() {
        let (mut rest, start) = (Rest::default(), Instant::now());
        let mut now = start;
        assert!(rest.warned(now));
        let mut asked = Vec::new();
        loop {
            now += rest.left(now).expect("still waits for the refused thread");
            asked.push(now);
            if !rest.over(now, false) {
                break;
            }
        }
        assert!(now - start > Duration::from_secs(25), "it gave up early");
        assert_eq!(rest.left(now), None, "it asks forever");
        // Five threads each time, and five more when the stream opened.
        for &from in &asked {
            let times = asked
                .iter()
                .filter(|&&at| at >= from && at < from + Duration::from_secs(20))
                .count();
            assert!(times <= 4, "{times} times in 20 seconds");
        }
        // A stream that opens later starts afresh.
        rest.refused(now);
        assert_eq!(rest.left(now), Some(REST));
        now += REST;
        assert!(rest.over(now, true));
        assert_eq!(rest.left(now), None);
    }

    #[test]
    fn a_new_refusal_gets_every_try() {
        let (mut rest, mut now) = (Rest::default(), Instant::now());
        rest.refused(now);
        for _ in 1..MOST_REFUSED {
            now += rest.left(now).unwrap();
            assert!(rest.over(now, false));
        }
        rest.refused(now);
        for _ in 1..MOST_REFUSED {
            now += rest.left(now).unwrap();
            assert!(rest.over(now, false), "the count began before the refusal");
        }
        now += rest.left(now).unwrap();
        assert!(!rest.over(now, false));
    }

    #[test]
    fn a_warning_or_a_new_revocation_cannot_spend_another_workers_last_try() {
        let granted = Realtime {
            tid: crate::realtime::current_kernel_tid(),
            policy: libc::SCHED_RR,
            priority: 10,
        }
        .pack()
            | WORKER;
        let old = AtomicU64::new(granted | PENDING);
        let fresh = AtomicU64::new(granted);
        let fail = |slot: &AtomicU64| refused_again(slot, slot.load(Ordering::Acquire));
        for _ in 1..MOST_REFUSED {
            fail(&old);
        }
        // An overload during an attempt is not a refusal.
        STEPPED_DOWN.store(true, Ordering::SeqCst);
        fail(&old);
        STEPPED_DOWN.store(false, Ordering::SeqCst);
        let last = old.load(Ordering::Acquire);
        assert_ne!(last, 0);
        // The scan passed the granted worker before its external demotion.
        fresh.fetch_or(PENDING, Ordering::Release);
        refused_again(&old, last);
        assert_eq!(old.load(Ordering::Acquire), 0);
        for _ in 1..MOST_REFUSED {
            fail(&fresh);
            assert_ne!(fresh.load(Ordering::Acquire), 0, "gave up on a new refusal");
        }
        fail(&fresh);
        assert_eq!(fresh.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_refusal_does_not_delay_threads_that_already_wait() {
        let (mut rest, now) = (Rest::default(), Instant::now());
        assert!(rest.warned(now));
        rest.refused(now + REST / 2);
        assert_eq!(rest.left(now), Some(REST));
    }
}
