// SPDX-License-Identifier: GPL-3.0-or-later
// Clocks for time limits in tests, so that other work on a busy computer does
// not count. To measure computing, use the processor time of this thread. To
// show that a thread is not held up, use `BlockingClock`: a wait costs no
// processor time, so processor time would not notice it.

use std::time::{Duration, Instant};

const SCHEDSTAT: &str = "/proc/thread-self/schedstat";

/// How long the calling thread has waited for a processor so far; zero if
/// the kernel does not say.
fn run_queue_delay(path: &str) -> Duration {
    let figures = std::fs::read_to_string(path).unwrap_or_default();
    let delay = figures.split_whitespace().nth(1);
    Duration::from_nanos(delay.and_then(|ns| ns.parse().ok()).unwrap_or(0))
}

/// Processor time the calling thread has used so far.
pub(super) fn thread_cpu_time() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid, writable timespec for the whole call.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(status, 0, "no thread processor clock");
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Time on the clock, less the time this thread was ready to run and waited
/// for a processor. Sleeping, waiting for another thread and slow files count.
pub(super) struct BlockingClock {
    wall: Instant,
    queued: Duration,
}

impl BlockingClock {
    pub(super) fn start() -> Self {
        // Read after the clock here and before it in `elapsed`, so that a
        // wait between the two readings is counted, not taken away.
        let wall = Instant::now();
        let queued = run_queue_delay(SCHEDSTAT);
        Self { wall, queued }
    }

    pub(super) fn elapsed(&self) -> Duration {
        let queued = run_queue_delay(SCHEDSTAT).saturating_sub(self.queued);
        self.wall.elapsed().saturating_sub(queued)
    }
}

#[test]
fn a_blocking_clock_counts_a_sleep() {
    let clock = BlockingClock::start();
    std::thread::sleep(Duration::from_millis(50));
    assert!(clock.elapsed() >= Duration::from_millis(50));
}

/// Keep this thread, and threads it starts, on the first processor it may use.
fn stay_on_one_processor() {
    // SAFETY: an all-zero cpu_set_t is an empty set, and both calls get a
    // valid set of the size given. Zero means the calling thread.
    unsafe {
        let size = std::mem::size_of::<libc::cpu_set_t>();
        let mut allowed: libc::cpu_set_t = std::mem::zeroed();
        assert_eq!(libc::sched_getaffinity(0, size, &mut allowed), 0);
        let first = (0..libc::CPU_SETSIZE as usize)
            .find(|cpu| libc::CPU_ISSET(*cpu, &allowed))
            .expect("a processor to run on");
        let mut one: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(first, &mut one);
        assert_eq!(libc::sched_setaffinity(0, size, &one), 0);
    }
}

#[test]
fn a_blocking_clock_leaves_out_the_wait_for_a_processor() {
    use std::sync::atomic::{AtomicBool, Ordering};
    if !std::path::Path::new(SCHEDSTAT).exists() {
        return;
    }
    // A second busy thread on the same processor takes about half of it.
    stay_on_one_processor();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stopped = std::sync::Arc::clone(&stop);
    let other = std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            std::hint::spin_loop();
        }
    });
    let work = Duration::from_millis(200);
    let wall = Instant::now();
    let clock = BlockingClock::start();
    let used = thread_cpu_time();
    while thread_cpu_time() - used < work {}
    let counted = clock.elapsed();
    let wall = wall.elapsed();
    stop.store(true, Ordering::Relaxed);
    other.join().unwrap();
    assert!(wall >= work * 3 / 2, "never kept waiting: {wall:?}");
    assert!(counted < work * 5 / 4, "counted {counted:?} of {wall:?}");
}

#[test]
fn a_blocking_clock_without_scheduler_figures_is_plain_time() {
    assert_eq!(run_queue_delay("/nonexistent/schedstat"), Duration::ZERO);
}
