// SPDX-License-Identifier: GPL-3.0-or-later
//! The audio engine in its own process.
//!
//! The *app* holds the project, the windows, plug-in connections, disk readers
//! and recorders. The *engine process* holds the sound card: its streams, the
//! audio callback and the render workers. When it crashes or is killed, the
//! sound stops, and the app and the open project carry on.
//!
//! The engine process is a fork of the app from before it did anything (see
//! [`server`]), so both have the same code at the same addresses. They share
//! one block of memory, also at the same address (see [`heap`]). Graphs, clips
//! and queues lie in it, so the app hands them over by pointer, exactly as it
//! does without an engine process, and the same code renders them.
//!
//! # Rules
//!
//! - **What the callback reads is built inside [`shared`].** The engine process
//!   cannot see the rest of the app's memory.
//! - **Nothing reachable from there may be a file, a thread, or a lock both
//!   processes take.** Standard locks and wake-ups only work inside one
//!   process.
//! - **Statics differ between the two** from the fork on. A table the callback
//!   reads belongs in shared memory, not in the static itself.
//! - **A lost engine's data is left alone for good.** It may have stopped in
//!   the middle of a change.
//!
//! Without [`prepare`], or when it fails, everything runs in the app as it did
//! before there was an engine process.

#[cfg(feature = "test-gates")]
mod audit;
mod client;
mod heap;
pub(crate) mod limits;
mod server;
mod socket;

pub use client::{
    EngineProcess, Failure, Stream, engine, engine_for_probe, go_on, lost, prepare, publish,
    unavailable, waits_for_user,
};
pub(crate) use client::{engine_pid, prepared, share_static};
pub(crate) use heap::app_only;
pub use heap::{SharedAllocator, SharedScope, shared, shared_bytes, shared_scope};

/// In tests, check that the engine process could do what `play` does, by trying
/// it in a copy of the program. `own` are the [`place`]s of things that belong to
/// the test. `false` when `play` said [`torn`]. See [`audit`].
#[cfg(feature = "test-gates")]
pub fn rehearse(what: &str, own: &[std::ops::Range<usize>], play: &mut dyn FnMut() -> u64) -> bool {
    audit::rehearse(what, own, play)
}

/// The addresses that `data` takes up.
#[cfg(feature = "test-gates")]
pub fn place<T: ?Sized>(data: &T) -> std::ops::Range<usize> {
    audit::place(data)
}

/// For `play` in [`rehearse`]: this copy has only half of something.
#[cfg(feature = "test-gates")]
pub fn torn() -> ! {
    audit::torn()
}

/// Whether [`rehearse`] does anything.
#[cfg(feature = "test-gates")]
pub(crate) fn rehearsing() -> bool {
    audit::on()
}

/// Whether the engine process can read what `data` points at.
pub(crate) fn is_shared<T: ?Sized>(data: *const T) -> bool {
    heap::contains(data.cast::<()>() as usize)
}

/// Opens a stream. Runs in the engine process.
///
/// The app and the engine process are the same program, so a function has the
/// same address in both and can be named by it. A handler reads its arguments
/// from the [`Request`] and must not use anything else of the app. When it
/// fails, nothing may use `Request::shared` any more.
pub type Handler = fn(Request<'_>) -> Result<Opened, String>;

pub struct Request<'a> {
    pub args: &'a [u8],
    /// What the app passed to [`EngineProcess::open`].
    pub shared: *mut (),
}

pub struct Opened {
    /// Dropped to close the stream. Nothing may use `Request::shared` after.
    pub keep: Box<dyn Kept>,
    pub reply: Vec<u8>,
}

/// An open stream in the engine process.
pub trait Kept: Send {
    /// Answers [`Stream::ask`].
    fn ask(&mut self) -> u32 {
        0
    }
}

/// What a message between the processes is about.
mod kind {
    // App to helper, and back.
    pub const START: u32 = 1;
    pub const STARTED: u32 = 2;
    pub const KILL: u32 = 3;
    pub const ENDED: u32 = 4;
    // App to engine.
    pub const OPEN: u32 = 10;
    pub const CLOSE: u32 = 11;
    pub const ASK: u32 = 12;
    pub const MAP: u32 = 13;
    // Engine to app.
    pub const DONE: u32 = 20;
    pub const REFUSED: u32 = 21;
    pub const COLLECT: u32 = 22;
}
