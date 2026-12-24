// SPDX-License-Identifier: GPL-3.0-or-later
// Speed budgets in tests: processor time of this thread, so that other work on
// a busy computer does not count. Only for code that never waits or hands work
// to another thread; a wait costs no processor time and would go unnoticed.

use std::time::Duration;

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
