// SPDX-License-Identifier: GPL-3.0-or-later
//! Linux-only RT scheduling negotiation. All scheduling operations run on the
//! *control* thread, never on the audio callback. JACK is already managed by PipeWire.
//!
//! The audio callback only publishes its Linux TID once via a nonblocking gettid syscall.
//! We first use the caller's existing RLIMIT_RTPRIO to request SCHED_FIFO. If that
//! fails, we ask RTKit over the system D-Bus (outside the audio thread).

use std::fmt;

use serde::{Deserialize, Serialize};

pub const DEFAULT_RT_PRIORITY: i32 = 10;

pub fn current_kernel_tid() -> i32 {
    // SAFETY: Linux SYS_gettid takes no pointers and returns the kernel TID.
    // Called once per stream, without allocation, locking or waiting.
    unsafe { libc::syscall(libc::SYS_gettid) as i32 }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriorityStatus {
    AlreadyRealtime { scheduler: i32 },
    GrantedDirect,
    GrantedRtkit,
    NotGranted(String),
    Unavailable,
}

impl PriorityStatus {
    /// The thread runs with real-time priority.
    pub fn is_realtime(&self) -> bool {
        matches!(
            self,
            Self::AlreadyRealtime { .. } | Self::GrantedDirect | Self::GrantedRtkit
        )
    }
}

impl fmt::Display for PriorityStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRealtime { scheduler } => write!(f, "already RT policy {scheduler}"),
            Self::GrantedDirect => f.write_str("SCHED_FIFO via realtime user permissions"),
            Self::GrantedRtkit => f.write_str("RTKit via system D-Bus"),
            Self::NotGranted(reason) => write!(f, "real-time promotion unavailable: {reason}"),
            Self::Unavailable => f.write_str("no RT callback TID yet"),
        }
    }
}

pub fn query_thread_scheduler(tid: i32) -> PriorityStatus {
    if tid <= 0 {
        return PriorityStatus::Unavailable;
    }
    // SAFETY: Linux syscall only queries scheduler associated with known live TID.
    let policy = unsafe { libc::sched_getscheduler(tid) };
    // The kernel reports the no-inherit flag as part of the policy.
    let policy = if policy < 0 {
        policy
    } else {
        policy & !libc::SCHED_RESET_ON_FORK
    };
    match policy {
        libc::SCHED_FIFO | libc::SCHED_RR => PriorityStatus::AlreadyRealtime { scheduler: policy },
        _ => PriorityStatus::NotGranted(format!("scheduler policy {policy}")),
    }
}

pub fn request_realtime_for_tid(tid: i32, priority: i32) -> PriorityStatus {
    request(tid, priority, libc::SCHED_FIFO)
}

/// Like [`request_realtime_for_tid`], but threads that `tid` starts afterwards
/// keep normal priority. For an LV2 worker's main thread, raised from outside
/// around the plug-in's own code.
pub fn request_realtime_without_inheritance(tid: i32, priority: i32) -> PriorityStatus {
    request(tid, priority, libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK)
}

/// Only the engine process can give a refused render worker another chance.
/// Register it once, with its actual scheduling policy, before it can render.
pub(crate) fn request_render_worker() -> Option<crate::process::limits::WorkerPriority> {
    let tid = current_kernel_tid();
    ask(tid, DEFAULT_RT_PRIORITY, libc::SCHED_FIFO);
    crate::process::limits::worker_priority(tid, DEFAULT_RT_PRIORITY)
}

/// Give a thread back the policy and priority it had. `false` when it was
/// refused.
pub(crate) fn restore_realtime(tid: i32, priority: i32, policy: i32) -> bool {
    give(tid, priority, policy) || ask(tid, priority, policy).is_realtime()
}

/// Whether this account may give its threads real-time priority itself. If not,
/// each thread has to ask RealtimeKit. Control thread only.
pub(crate) fn has_own_permission() -> bool {
    // A short-lived thread can simply try.
    let probe = std::thread::Builder::new()
        .name("rusty-priority".into())
        .spawn(|| give(current_kernel_tid(), DEFAULT_RT_PRIORITY, libc::SCHED_FIFO));
    probe.is_ok_and(|probe| probe.join().unwrap_or(false))
}

/// Ask the kernel itself. `false` when this account may not.
fn give(tid: i32, priority: i32, policy: i32) -> bool {
    let scheduling = libc::sched_param {
        sched_priority: priority,
    };
    // SAFETY: a plain system call with a valid struct, on a control thread.
    unsafe { libc::sched_setscheduler(tid, policy, &scheduling) == 0 }
}

fn request(tid: i32, priority: i32, policy: i32) -> PriorityStatus {
    let status = ask(tid, priority, policy);
    if status.is_realtime() {
        crate::process::limits::note_realtime(tid);
    } else if matches!(status, PriorityStatus::NotGranted(_)) {
        crate::process::limits::note_refused(tid, priority, policy);
    }
    status
}

fn ask(tid: i32, priority: i32, policy: i32) -> PriorityStatus {
    if tid <= 0 {
        return PriorityStatus::Unavailable;
    }
    let current = query_thread_scheduler(tid);
    if current.is_realtime() {
        return current;
    }
    let requested = priority.clamp(1, 20);
    if give(tid, requested, policy) {
        PriorityStatus::GrantedDirect
    } else {
        // RTKit is only a fallback, and D-Bus operations (possibly blocking) are allowed here.
        request_rtkit(tid, requested)
    }
}

fn request_rtkit(tid: i32, requested: i32) -> PriorityStatus {
    let result = zbus::block_on(async {
        // Initial grants run on startup threads, retries on the priority thread.
        zbus::connection::Builder::system()
            .method_timeout(std::time::Duration::from_secs(1))
            .build()
            .await?
            .call_method(
                Some("org.freedesktop.RealtimeKit1"),
                "/org/freedesktop/RealtimeKit1",
                Some("org.freedesktop.RealtimeKit1"),
                "MakeThreadRealtime",
                &(tid as u64, requested as u32),
            )
            .await
            .map(|_| ())
    });
    match result {
        Ok(()) => PriorityStatus::GrantedRtkit,
        Err(error) => PriorityStatus::NotGranted(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockRtkit;

    #[zbus::interface(name = "org.freedesktop.RealtimeKit1")]
    impl MockRtkit {
        fn make_thread_realtime(&self, tid: u64, priority: u32) -> zbus::fdo::Result<()> {
            match (tid, priority) {
                (111, 5) => Ok(()),
                (222, 5) => Err(zbus::fdo::Error::AccessDenied("fixture denied".into())),
                _ => Err(zbus::fdo::Error::InvalidArgs("unexpected request".into())),
            }
        }
    }

    #[test]
    #[ignore = "requires scripts/test-alsa-reservation.sh on a private bus"]
    fn private_rtkit_grant_and_refusal() {
        assert_eq!(std::env::var("RUSTY_PRIVATE_BUS").as_deref(), Ok("1"));
        assert_eq!(
            std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(),
            std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap()
        );
        let _service = zbus::block_on(
            zbus::connection::Builder::session()
                .serve_at("/org/freedesktop/RealtimeKit1", MockRtkit)
                .name("org.freedesktop.RealtimeKit1")
                .build(),
        )
        .unwrap();
        assert_eq!(request_rtkit(111, 5), PriorityStatus::GrantedRtkit);
        assert!(matches!(request_rtkit(222, 5),
            PriorityStatus::NotGranted(reason) if reason.contains("AccessDenied")));
    }

    #[test]
    #[ignore = "requires an absent private socket in scripts/test-alsa-reservation.sh"]
    fn private_rtkit_offline() {
        let address = std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap();
        assert!(address.ends_with("/absent-bus"));
        assert!(matches!(
            request_rtkit(111, 5),
            PriorityStatus::NotGranted(_)
        ));
    }
}
