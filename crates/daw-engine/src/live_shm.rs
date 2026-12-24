// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared-memory audio exchange between Rusty and an isolated plug-in worker
//! (launch 04 PR B). One `memfd_create` region per insert holds a small ring
//! of fixed slots; two `eventfd`s pace it. The host bridge publishes a block
//! into the next free slot and posts the "block ready" event; the child's
//! audio thread wakes from the event, processes the newest ready slot and
//! posts "block done". Control messages (state, parameter lists and reports)
//! stay on the pipes.
//!
//! Every layout field is validated when the child attaches: magic, version,
//! geometry and, per block, the sequence. A corrupt or stale slot is a missed
//! block (the caller falls back to the latency-matched dry signal), never a
//! crash. The audio callback itself never touches this module; only the
//! bridge thread (host) and the child's audio thread do.

use crate::graph::StereoFrame;
use crate::live_plugin::{
    LIVE_BLOCK, LIVE_MIDI_CAPACITY, LIVE_MIDI_COUNT_BYTES, LIVE_MIDI_PACKET_BYTES, LiveMidiEvent,
    PLUGIN_TRANSPORT_BYTES, PluginTransport,
};
use crate::plugin_params::LIVE_PARAM_PACKET_BYTES;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// `b"RSH1"` — Rusty shared-memory exchange magic.
pub const SHM_MAGIC: u32 = 0x31485352;
/// Shared with the worker startup handshake: both transports reject an
/// incompatible peer before touching slots or packets.
pub const SHM_VERSION: u32 = crate::live_plugin::LIVE_WORKER_PROTOCOL_VERSION;
/// Slots in flight. The bridge publishes and waits for each block, so two
/// would do; three keeps one spare while the child wakes.
pub const SHM_SLOTS: u32 = 3;
/// Input flag: the host wants a native state snapshot this block.
pub const FLAG_WANT_STATE: u32 = 1;
/// Input flag: the host asks for changed parameters this block.
pub const FLAG_WANT_REFRESH: u32 = 2;
/// Input flag: the separate sidechain region carries this block's key signal.
pub const FLAG_HAS_SIDECHAIN: u32 = 4;
/// Output flag: the child appended a parameter report message on stdout.
pub const FLAG_PARAMS_REPORT: u32 = 1;
/// Output flag: the child skipped this sequence (it was already stale when
/// the child woke). The host counts it as a miss and never reads the slot's
/// output bytes, which may hold an older block.
pub const FLAG_SKIPPED: u32 = 2;
/// Output flag: an ordered state reply follows this block's other trailers.
pub const FLAG_STATE_REPLY: u32 = 4;
/// Output flag: editor notices follow the other trailers.
pub const FLAG_EDITOR_NOTICES: u32 = 8;
/// Native state markers on stdout in shared-memory mode (after a block the
/// host asked state for): saved, then a sized blob; or failed.
pub const STATE_SAVED_MARKER: u8 = 1;
/// See [`STATE_SAVED_MARKER`].
pub const STATE_FAILED_MARKER: u8 = 2;

const HEADER_BYTES: usize = 64;
const FRAMES_BYTES: usize = LIVE_BLOCK * std::mem::size_of::<StereoFrame>();

/// One slot: input header, input audio, input event packets, then the same
/// output shape. `input_sequence` counts published blocks from 1; 0 means
/// never written. `output_sequence` echoes the last processed input
/// sequence; the host treats a different value as a miss.
#[repr(C, align(8))]
struct SlotHeader {
    input_sequence: AtomicU64,
    output_sequence: AtomicU64,
    input_flags: AtomicU32,
    output_flags: AtomicU32,
}
const SLOT_HEADER_BYTES: usize = 24;
const INPUT_TRANSPORT_AT: usize = SLOT_HEADER_BYTES;
/// The sidechain region follows the input packets; it is always present so
/// host and worker agree on geometry, and flagged per block when meaningful.
const INPUT_SIDECHAIN_AT: usize = (SLOT_HEADER_BYTES
    + PLUGIN_TRANSPORT_BYTES
    + FRAMES_BYTES
    + LIVE_MIDI_PACKET_BYTES
    + LIVE_PARAM_PACKET_BYTES
    + 3)
    & !3;
/// The output frames follow the sidechain input, padded to 4 bytes so the
/// `StereoFrame` copies stay aligned.
const OUTPUT_FRAMES_AT: usize = (INPUT_SIDECHAIN_AT + FRAMES_BYTES + 3) & !3;
const SLOT_FIXED: usize = OUTPUT_FRAMES_AT + FRAMES_BYTES;
const SLOT_BYTES: usize = (SLOT_FIXED + 7) & !7;
/// Full region size in bytes.
pub const fn shm_region_bytes() -> usize {
    HEADER_BYTES + SHM_SLOTS as usize * SLOT_BYTES
}
const fn slot_offset(index: u32) -> usize {
    HEADER_BYTES + index as usize * SLOT_BYTES
}
const fn input_frames_at() -> usize {
    INPUT_TRANSPORT_AT + PLUGIN_TRANSPORT_BYTES
}
const fn input_midi_at() -> usize {
    input_frames_at() + FRAMES_BYTES
}
const fn input_params_at() -> usize {
    input_midi_at() + LIVE_MIDI_PACKET_BYTES
}

const _: () = assert!(
    std::mem::size_of::<SlotHeader>() == SLOT_HEADER_BYTES,
    "slot header layout is part of the wire format"
);

/// Validate the header words before trusting anything else.
fn header_matches(header: &[u8; HEADER_BYTES], sample_rate: u32) -> bool {
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap_or([0; 4]));
    word(0) == SHM_MAGIC
        && word(4) == SHM_VERSION
        && word(8) == sample_rate
        && word(12) == 2
        && word(16) == LIVE_BLOCK as u32
        && word(20) == SHM_SLOTS
        && word(24) == SLOT_BYTES as u32
}

fn write_header(header: &mut [u8; HEADER_BYTES], sample_rate: u32) {
    let mut put = |at: usize, value: u32| header[at..at + 4].copy_from_slice(&value.to_le_bytes());
    put(0, SHM_MAGIC);
    put(4, SHM_VERSION);
    put(8, sample_rate);
    put(12, 2);
    put(16, LIVE_BLOCK as u32);
    put(20, SHM_SLOTS);
    put(24, SLOT_BYTES as u32);
}

// --- OS primitives ---------------------------------------------------------

/// `memfd_create(2)` with a close-on-exec descriptor, or None on failure.
const SIZE_SEALS: i32 = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;

fn memfd_create(name: &str) -> Option<i32> {
    let mut name = name.as_bytes().to_vec();
    name.push(0);
    // SAFETY: name is a NUL-terminated string.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_memfd_create,
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        ) as i32
    };
    (fd >= 0).then_some(fd)
}

/// `eventfd(2)` with `EFD_CLOEXEC | EFD_NONBLOCK`, or None on failure.
fn eventfd_create() -> Option<i32> {
    // SAFETY: no pointers involved; flags only affect descriptor semantics.
    let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    (fd >= 0).then_some(fd)
}

fn duplicate_child_source(fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC returns a fresh descriptor on success.
    let result = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 6) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the returned descriptor is fresh and now has one owner.
    Ok(unsafe { OwnedFd::from_raw_fd(result) })
}

/// Read one 8-byte eventfd tick. With `blocking`, waits through poll first;
/// without, only takes a tick that is already waiting.
fn eventfd_read(fd: i32, blocking: bool) -> bool {
    let mut value = [0_u8; 8];
    loop {
        // SAFETY: reads 8 bytes into the local counter buffer.
        let n = unsafe { libc::read(fd, value.as_mut_ptr().cast(), 8) };
        if n == 8 {
            return true;
        }
        let err = std::io::Error::last_os_error();
        if !blocking || (n == 0 && err.kind() != std::io::ErrorKind::WouldBlock) {
            return false;
        }
        if err.kind() != std::io::ErrorKind::WouldBlock {
            return false;
        }
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: polls our own eventfd descriptor.
        let ready = unsafe { libc::poll(&mut descriptor, 1, -1) };
        if ready <= 0 {
            if ready < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            return false;
        }
    }
}

fn eventfd_write(fd: i32) -> bool {
    let value = 1_u64.to_ne_bytes();
    // SAFETY: writes the 8-byte eventfd counter.
    unsafe { libc::write(fd, value.as_ptr().cast(), 8) == 8 }
}

/// Map a whole readable+writable descriptor, returning the pointer and its
/// mapped length. Shared mappings: both sides observe the same bytes.
fn map_rw(fd: i32, len: usize) -> Option<*mut u8> {
    // SAFETY: the descriptor is a valid, sized file; the mapping is shared
    // with every other mapping of the same file.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        )
    };
    (ptr != libc::MAP_FAILED).then(|| ptr.cast())
}

// --- Host side -------------------------------------------------------------

/// The host's end of one insert's shared-memory exchange. Bridge thread
/// only: it waits on the done event with a deadline, never from the audio
/// callback.
pub struct HostShm {
    map: *mut u8,
    len: usize,
    memfd: i32,
    ready_event: i32,
    done_event: i32,
    /// Sequence of the last block this side published (from 1).
    published: u64,
    /// Sequence each slot last carried, so a reuse waits for the child to
    /// finish exactly that block.
    slot_last: [u64; SHM_SLOTS as usize],
}

// SAFETY: the mapping is process-local and the descriptors are owned; the slots are
// only dereferenced on the bridge thread that owns `HostShm`. The type is not Sync,
// so only one thread at a time uses the raw pointer.
unsafe impl Send for HostShm {}

/// The descriptors a child needs, in `pre_exec` dup2 order (fds 3, 4, 5).
#[derive(Clone, Copy)]
pub struct ShmFds {
    pub memfd: i32,
    pub ready: i32,
    pub done: i32,
}

impl HostShm {
    /// Create the region and its two pacing events for one insert.
    pub fn create(sample_rate: u32) -> Option<(Self, ShmFds)> {
        let memfd = memfd_create("rusty-live-shm")?;
        let cleanup = || {
            // SAFETY: closing descriptors this function created.
            unsafe {
                libc::close(memfd);
            }
        };
        let Some(ready) = eventfd_create() else {
            cleanup();
            return None;
        };
        let Some(done) = eventfd_create() else {
            // SAFETY: closing descriptors this function created.
            unsafe {
                libc::close(ready);
            }
            cleanup();
            return None;
        };
        let len = shm_region_bytes();
        // SAFETY: sizes and seals the fresh memfd to the ring's extent.
        if unsafe {
            libc::ftruncate(memfd, len as libc::off_t) < 0
                || libc::fcntl(memfd, libc::F_ADD_SEALS, SIZE_SEALS | libc::F_SEAL_SEAL) < 0
        } {
            // SAFETY: closing descriptors this function created.
            unsafe {
                libc::close(done);
                libc::close(ready);
                libc::close(memfd);
            }
            return None;
        }
        let Some(map) = map_rw(memfd, len) else {
            // SAFETY: closing descriptors this function created.
            unsafe {
                libc::close(done);
                libc::close(ready);
                libc::close(memfd);
            }
            return None;
        };
        let mut header = [0_u8; HEADER_BYTES];
        write_header(&mut header, sample_rate);
        // SAFETY: the mapping covers HEADER_BYTES from its start.
        unsafe {
            std::ptr::copy_nonoverlapping(header.as_ptr(), map, HEADER_BYTES);
        }
        Some((
            Self {
                map,
                len,
                memfd,
                ready_event: ready,
                done_event: done,
                published: 0,
                slot_last: [0; SHM_SLOTS as usize],
            },
            ShmFds { memfd, ready, done },
        ))
    }

    /// Pass the ring and pacing descriptors to an explicitly shared child.
    pub fn configure_child(&self, command: &mut Command) -> io::Result<()> {
        let sources = [
            duplicate_child_source(self.memfd)?,
            duplicate_child_source(self.ready_event)?,
            duplicate_child_source(self.done_event)?,
        ];
        // SAFETY: the child performs only dup2 and error reporting before exec.
        // None of the sources can alias a destination.
        unsafe {
            command.pre_exec(move || {
                for (target, source) in (3..=5).zip(&sources) {
                    if libc::dup2(source.as_raw_fd(), target) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        Ok(())
    }

    /// Publish one block (with its per-block input flags) into the next
    /// free slot and post "block ready". Returns the published sequence, or
    /// None when no slot was free (the child lagged more than the ring
    /// holds): a missed block, never an overwrite of unprocessed audio.
    pub fn publish(
        &mut self,
        block: &crate::live_plugin::LiveAudioBlock,
        flags: u32,
    ) -> Option<u64> {
        let index = (self.published % u64::from(SHM_SLOTS)) as usize;
        let slot = self.slot(index as u32);
        let finished = slot.header.output_sequence.load(Ordering::Acquire);
        if finished != self.slot_last[index] {
            // The child has not finished the block this slot still carries.
            return None;
        }
        let sequence = self.published.checked_add(1)?;
        self.write_block(slot, sequence, flags, block);
        self.slot_last[index] = sequence;
        self.published = sequence;
        eventfd_write(self.ready_event).then_some(sequence)
    }

    /// Wait (bounded) for the child to finish `sequence`; then read its
    /// output. Returns None on deadline, child death or a stale answer —
    /// the caller falls back to dry audio.
    pub fn wait_done(
        &mut self,
        sequence: u64,
        deadline: std::time::Instant,
    ) -> Option<crate::live_plugin::LiveAudioBlock> {
        loop {
            let now = std::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let mut descriptor = libc::pollfd {
                fd: self.done_event,
                events: libc::POLLIN,
                revents: 0,
            };
            let millis = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, i32::MAX as u128) as i32;
            // SAFETY: polls our own done eventfd.
            let ready = unsafe { libc::poll(&mut descriptor, 1, millis) };
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
            if ready == 0 {
                return None;
            }
            if !eventfd_read(self.done_event, false) {
                return None;
            }
            let index = ((sequence - 1) % u64::from(SHM_SLOTS)) as usize;
            let slot = self.slot(index as u32);
            if slot.header.output_sequence.load(Ordering::Acquire) != sequence {
                // A tick for another sequence: keep waiting.
                continue;
            }
            if slot.header.output_flags.load(Ordering::Acquire) & FLAG_SKIPPED != 0 {
                // The child skipped this sequence as stale: a clean miss,
                // and the stale output bytes are never used.
                return None;
            }
            return Some(self.read_output(slot, sequence));
        }
    }

    /// The output flags of an answered block (parameter report waiting).
    pub fn output_flags(&self, sequence: u64) -> u32 {
        let index = ((sequence - 1) % u64::from(SHM_SLOTS)) as u32;
        self.slot(index).header.output_flags.load(Ordering::Acquire)
    }

    fn slot(&self, index: u32) -> &ShmSlot {
        debug_assert!(index < SHM_SLOTS);
        // SAFETY: the mapping covers `len`; the index is inside the ring and
        // the slot extent fits by construction.
        unsafe { &*self.map.add(slot_offset(index)).cast::<ShmSlot>() }
    }

    fn write_block(
        &self,
        slot: &ShmSlot,
        sequence: u64,
        flags: u32,
        block: &crate::live_plugin::LiveAudioBlock,
    ) {
        // SAFETY: every field offset is inside the slot extent by layout.
        unsafe {
            let base = std::ptr::from_ref(slot).cast_mut().cast::<u8>();
            std::ptr::copy_nonoverlapping(
                block.transport.encode().as_ptr(),
                base.add(INPUT_TRANSPORT_AT),
                PLUGIN_TRANSPORT_BYTES,
            );
            std::ptr::copy_nonoverlapping(
                block.frames.as_ptr().cast::<u8>(),
                base.add(input_frames_at()),
                FRAMES_BYTES,
            );
            let mut midi = [0_u8; LIVE_MIDI_PACKET_BYTES];
            midi[..LIVE_MIDI_COUNT_BYTES].copy_from_slice(&block.midi_count.to_le_bytes());
            for (index, event) in block
                .midi
                .iter()
                .take(usize::from(block.midi_count))
                .enumerate()
            {
                let at = LIVE_MIDI_COUNT_BYTES + index * 4;
                midi[at..at + 4].copy_from_slice(&event.to_wire());
            }
            std::ptr::copy_nonoverlapping(
                midi.as_ptr(),
                base.add(input_midi_at()),
                LIVE_MIDI_PACKET_BYTES,
            );
            let mut params = [0_u8; LIVE_PARAM_PACKET_BYTES];
            params[0] = block.param_count;
            for (index, event) in block.param_events().iter().enumerate() {
                let at = 1 + index * crate::plugin_params::LIVE_PARAM_EVENT_BYTES;
                params[at..at + crate::plugin_params::LIVE_PARAM_EVENT_BYTES]
                    .copy_from_slice(&event.to_wire());
            }
            std::ptr::copy_nonoverlapping(
                params.as_ptr(),
                base.add(input_params_at()),
                LIVE_PARAM_PACKET_BYTES,
            );
            std::ptr::copy_nonoverlapping(
                block.sidechain.as_ptr().cast::<u8>(),
                base.add(INPUT_SIDECHAIN_AT),
                FRAMES_BYTES,
            );
            slot.header.input_flags.store(
                flags
                    | if block.has_sidechain {
                        FLAG_HAS_SIDECHAIN
                    } else {
                        0
                    },
                Ordering::Release,
            );
            // Publishes the whole slot: the child reads this last, with
            // acquire, so every byte above is visible first.
            slot.header
                .input_sequence
                .store(sequence, Ordering::Release);
        }
    }

    fn read_output(&self, slot: &ShmSlot, sequence: u64) -> crate::live_plugin::LiveAudioBlock {
        // SAFETY: offsets stay inside the slot extent.
        let mut out = crate::live_plugin::LiveAudioBlock::new(sequence);
        unsafe {
            let base = std::ptr::from_ref(slot).cast::<u8>().add(OUTPUT_FRAMES_AT);
            std::ptr::copy_nonoverlapping(
                base.cast::<StereoFrame>(),
                out.frames.as_mut_ptr(),
                LIVE_BLOCK,
            );
        }
        for frame in &mut out.frames {
            // Same sanitation as the pipe path: a hostile or buggy plug-in
            // never hands NaN or infinity to the mix.
            if !frame.left.is_finite() {
                frame.left = 0.0;
            }
            if !frame.right.is_finite() {
                frame.right = 0.0;
            }
        }
        out
    }
}

impl Drop for HostShm {
    fn drop(&mut self) {
        // SAFETY: unmapping the region this side owns, then closing the
        // descriptors it owns. The child holds its own duplicates.
        unsafe {
            libc::munmap(self.map.cast(), self.len);
            libc::close(self.memfd);
            libc::close(self.ready_event);
            libc::close(self.done_event);
        }
    }
}

/// Internal view of one slot at a known address.
#[repr(C)]
struct ShmSlot {
    header: SlotHeader,
    // The audio and packet bytes follow; accessed by raw offsets.
}

// --- Child side ------------------------------------------------------------

/// The child's end of the exchange. Owned by the child's audio thread only.
pub struct ChildShm {
    map: *mut u8,
    len: usize,
    ready_event: i32,
    done_event: i32,
    /// Newest input sequence this side has answered.
    answered: u64,
}

// SAFETY: the mapping and descriptors are owned by the child's audio thread alone.
// The type is not Sync, so only that thread uses the raw pointer.
unsafe impl Send for ChildShm {}

impl ChildShm {
    /// Attach to the descriptors the host duplicated into this child (fds
    /// 3, 4, 5 by convention) and validate the whole layout against the
    /// rate this child was opened at. Returns None when anything is off —
    /// the caller falls back to the pipe protocol.
    ///
    /// # Safety
    /// The descriptors must be the ones the host duplicated into the child;
    /// they stay valid for the child's lifetime and are closed on drop.
    pub unsafe fn attach(sample_rate: u32) -> Option<Self> {
        // SAFETY: the descriptors are the convention fds the host duplicated
        // into this child; see `attach_fds`.
        unsafe { Self::attach_fds(3, 4, 5, sample_rate) }
    }

    /// [`Self::attach`] for explicit descriptors (tests, other conventions).
    ///
    /// # Safety
    /// As [`Self::attach`]: the descriptors must be a live memfd ring and
    /// two eventfds the host created, and must not be used elsewhere.
    pub unsafe fn attach_fds(memfd: i32, ready: i32, done: i32, sample_rate: u32) -> Option<Self> {
        // SAFETY: the descriptors are owned by this child and this is the
        // only user of them; `stat` is a plain output buffer.
        unsafe {
            let mut stat = std::mem::zeroed::<libc::stat>();
            // The region size comes from the memfd only; the events just
            // have to be real descriptors.
            if libc::fstat(memfd, &mut stat) < 0 {
                return None;
            }
            let len = stat.st_size as usize;
            let seals = libc::fcntl(memfd, libc::F_GET_SEALS);
            if len != shm_region_bytes() || seals < 0 || seals & SIZE_SEALS != SIZE_SEALS {
                return None;
            }
            if libc::fstat(ready, &mut stat) < 0 || libc::fstat(done, &mut stat) < 0 {
                return None;
            }
            let map = map_rw(memfd, len)?;
            let mut header = [0_u8; HEADER_BYTES];
            // SAFETY: the mapping covers the header.
            std::ptr::copy_nonoverlapping(map, header.as_mut_ptr(), HEADER_BYTES);
            if !header_matches(&header, sample_rate) {
                libc::munmap(map.cast(), len);
                return None;
            }
            // The child closes its own copy of the memfd after mapping; the
            // two event fds stay open for the exchange's lifetime.
            libc::close(memfd);
            Some(Self {
                map,
                len,
                ready_event: ready,
                done_event: done,
                answered: 0,
            })
        }
    }

    /// Block until the host posts a new block. False when the event broke
    /// (the host is gone) — the caller exits the audio loop.
    pub fn wait_ready(&mut self) -> bool {
        eventfd_read(self.ready_event, true)
    }

    /// Also watch the control pipe, so a worker can service editor/state
    /// messages while no audio block is in flight.
    pub fn wait_ready_with_control(&mut self, control: BorrowedFd<'_>) -> ChildWake {
        let mut sources = [
            libc::pollfd {
                fd: self.ready_event,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: control.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: both descriptors stay open during the call, and the
            // array contains space for exactly the descriptors passed.
            let result = unsafe { libc::poll(sources.as_mut_ptr(), sources.len() as _, -1) };
            if result < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if result <= 0 {
                return ChildWake::Closed;
            }
            if sources[1].revents != 0 {
                return ChildWake::Control;
            }
            if sources[0].revents == libc::POLLIN && eventfd_read(self.ready_event, false) {
                return ChildWake::Audio;
            }
            return ChildWake::Closed;
        }
    }

    /// The newest published input sequence, if one is waiting. Sequences
    /// the child skipped are answered as missed (see [`FLAG_SKIPPED`]), so
    /// the host's accounting stays exact and no slot ever wedges.
    pub fn newest_ready(&mut self) -> Option<u64> {
        let mut newest = None;
        for index in 0..SHM_SLOTS {
            let sequence = self
                .slot(index)
                .header
                .input_sequence
                .load(Ordering::Acquire);
            if sequence > self.answered
                && sequence <= self.answered.saturating_add(u64::from(SHM_SLOTS))
                && (sequence - 1) % u64::from(SHM_SLOTS) == u64::from(index)
                && newest.is_none_or(|best| sequence > best)
            {
                newest = Some(sequence);
            }
        }
        newest
    }

    /// Answer every pending sequence older than `newest` as skipped: the
    /// host gets its tick, counts a miss, and the slots free up. Called
    /// before processing `newest`, so the child works strictly in order.
    pub fn resolve_skipped_before(&mut self, newest: u64) {
        if newest > self.answered.saturating_add(u64::from(SHM_SLOTS)) {
            return;
        }
        while self.answered + 1 < newest {
            let skipped = self.answered + 1;
            let index = ((skipped - 1) % u64::from(SHM_SLOTS)) as u32;
            let slot = self.slot(index);
            slot.header
                .output_flags
                .store(FLAG_SKIPPED, Ordering::Release);
            slot.header
                .output_sequence
                .store(skipped, Ordering::Release);
            self.answered = skipped;
            if !eventfd_write(self.done_event) {
                return;
            }
        }
    }

    /// Claim the input of `sequence`. The job must call
    /// [`BlockJob::finish`] exactly once (dropping without finishing counts
    /// the sequence as answered-but-missed).
    pub fn begin(&mut self, sequence: u64) -> Option<BlockJob<'_>> {
        if sequence <= self.answered {
            return None;
        }
        // A sequence beyond the ring's capacity plus a lap is stale or
        // corrupt: refuse instead of trusting it.
        if sequence > self.answered.saturating_add(u64::from(SHM_SLOTS)) {
            return None;
        }
        let index = ((sequence - 1) % u64::from(SHM_SLOTS)) as u32;
        let slot = self.slot(index) as *const ShmSlot;
        // SAFETY: the pointer was just derived from `self`'s mapping; the
        // header word is read before the job is built.
        if unsafe { (*slot).header.input_sequence.load(Ordering::Acquire) } != sequence {
            return None;
        }
        let job = BlockJob {
            shm: self,
            slot,
            sequence,
            finished: false,
        };
        if !job.valid_input() {
            return None;
        }
        Some(job)
    }

    fn finish(&mut self, sequence: u64, flags: u32) -> bool {
        self.answered = sequence;
        let index = ((sequence - 1) % u64::from(SHM_SLOTS)) as u32;
        let slot = self.slot(index);
        // SAFETY: the header lives inside the mapped region.
        slot.header.output_flags.store(flags, Ordering::Release);
        slot.header
            .output_sequence
            .store(sequence, Ordering::Release);
        eventfd_write(self.done_event)
    }

    fn slot(&self, index: u32) -> &ShmSlot {
        debug_assert!(index < SHM_SLOTS);
        // SAFETY: the mapping covers `len`; the index is inside the ring.
        unsafe { &*self.map.add(slot_offset(index)).cast::<ShmSlot>() }
    }
}

/// What woke a shared-memory worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildWake {
    Audio,
    Control,
    Closed,
}

impl Drop for ChildShm {
    fn drop(&mut self) {
        // SAFETY: unmaps this side's mapping and closes the event fds; the
        // memfd duplicate was closed at attach.
        unsafe {
            libc::munmap(self.map.cast(), self.len);
            libc::close(self.ready_event);
            libc::close(self.done_event);
        }
    }
}

/// One claimed input block on the child side. The plugin fills the output
/// area through [`BlockJob::output`] and publishes with [`BlockJob::finish`].
pub struct BlockJob<'a> {
    shm: &'a mut ChildShm,
    /// Raw address inside `shm`'s mapping. The mapping outlives the job
    /// (it lives in the `ChildShm` the borrow comes from), so every use
    /// dereferences it inside the job's lifetime.
    slot: *const ShmSlot,
    sequence: u64,
    finished: bool,
}

impl BlockJob<'_> {
    /// Reject malformed records before either format calls plug-in code.
    fn valid_input(&self) -> bool {
        if self.transport().is_none()
            || self.input_flags() & !(FLAG_WANT_STATE | FLAG_WANT_REFRESH | FLAG_HAS_SIDECHAIN) != 0
        {
            return false;
        }
        let midi = self.midi_packet();
        let mut decoded = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
        if LiveMidiEvent::decode_packet_into(&midi, &mut decoded).is_err() {
            return false;
        }
        let params = self.param_packet();
        let count = usize::from(params[0]);
        if count > crate::plugin_params::LIVE_PARAM_CAPACITY {
            return false;
        }
        params[1..]
            .chunks_exact(crate::plugin_params::LIVE_PARAM_EVENT_BYTES)
            .take(count)
            .all(|chunk| {
                crate::plugin_params::LiveParamEvent::from_wire(
                    chunk.try_into().expect("fixed parameter record"),
                )
                .is_ok()
            })
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The input flags (want state, want refresh).
    pub fn input_flags(&self) -> u32 {
        // SAFETY: the header lives inside the mapped region, which outlives
        // this job.
        unsafe { (*self.slot).header.input_flags.load(Ordering::Acquire) }
    }

    /// Copy and validate the transport header published with this block.
    pub fn transport(&self) -> Option<PluginTransport> {
        let mut bytes = [0_u8; PLUGIN_TRANSPORT_BYTES];
        // SAFETY: the slot pointer lies inside the mapping. attach_fds accepts only a region of
        // shm_region_bytes(), and slot_offset keeps every slot inside it. The 80 transport bytes
        // at INPUT_TRANSPORT_AT fit in the slot, and the mapping outlives this job.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (self.slot as *const u8).add(INPUT_TRANSPORT_AT),
                bytes.as_mut_ptr(),
                PLUGIN_TRANSPORT_BYTES,
            );
        }
        PluginTransport::decode(&bytes).ok()
    }

    /// Copy the input audio out (the child works on its own buffers).
    pub fn input_frames(&self) -> [StereoFrame; LIVE_BLOCK] {
        let mut frames = [StereoFrame::ZERO; LIVE_BLOCK];
        // SAFETY: the frames area is inside the slot extent.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (self.slot as *const u8)
                    .add(input_frames_at())
                    .cast::<StereoFrame>(),
                frames.as_mut_ptr(),
                LIVE_BLOCK,
            );
        }
        frames
    }

    /// Copy the separate key input out. Silence when the block did not tag a
    /// sidechain, so an unkeyed insert never sees stale key bytes.
    pub fn input_sidechain_frames(&self) -> [StereoFrame; LIVE_BLOCK] {
        let mut frames = [StereoFrame::ZERO; LIVE_BLOCK];
        if self.input_flags() & FLAG_HAS_SIDECHAIN == 0 {
            return frames;
        }
        // SAFETY: the sidechain area is inside the slot extent.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (self.slot as *const u8)
                    .add(INPUT_SIDECHAIN_AT)
                    .cast::<StereoFrame>(),
                frames.as_mut_ptr(),
                LIVE_BLOCK,
            );
        }
        frames
    }

    /// The raw MIDI packet (count byte plus fixed 4-byte records).
    pub fn midi_packet(&self) -> [u8; LIVE_MIDI_PACKET_BYTES] {
        let mut packet = [0_u8; LIVE_MIDI_PACKET_BYTES];
        // SAFETY: the MIDI area is inside the slot extent.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (self.slot as *const u8).add(input_midi_at()),
                packet.as_mut_ptr(),
                LIVE_MIDI_PACKET_BYTES,
            );
        }
        packet
    }

    /// The raw parameter packet (count byte plus fixed 13-byte records).
    pub fn param_packet(&self) -> [u8; LIVE_PARAM_PACKET_BYTES] {
        let mut packet = [0_u8; LIVE_PARAM_PACKET_BYTES];
        // SAFETY: the parameter area is inside the slot extent.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (self.slot as *const u8).add(input_params_at()),
                packet.as_mut_ptr(),
                LIVE_PARAM_PACKET_BYTES,
            );
        }
        packet
    }

    /// Write processed audio into the slot's output area.
    pub fn output(&mut self, frames: &[StereoFrame; LIVE_BLOCK]) {
        // SAFETY: the output area is inside the slot extent and the length
        // is capped by the block size.
        unsafe {
            std::ptr::copy_nonoverlapping(
                frames.as_ptr().cast::<u8>(),
                self.slot.cast_mut().cast::<u8>().add(OUTPUT_FRAMES_AT),
                std::mem::size_of_val(frames),
            );
        }
    }

    /// Publish the output and post "block done". `flags` carries output
    /// announcements (a parameter report waiting on stdout).
    pub fn finish(mut self, flags: u32) -> bool {
        self.finished = true;
        self.shm.finish(self.sequence, flags)
    }
}

impl Drop for BlockJob<'_> {
    fn drop(&mut self) {
        if !self.finished {
            // Publish the miss so the host can reclaim this slot immediately.
            self.shm.finish(self.sequence, FLAG_SKIPPED);
        }
    }
}

#[cfg(test)]
#[path = "live_shm_hostile_tests.rs"]
mod hostile_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_plugin::{LIVE_MIDI_EVENT_BYTES, LiveAudioBlock};
    use crate::plugin_params::{LIVE_PARAM_EVENT_BYTES, LiveParamEvent};
    use std::os::fd::IntoRawFd;

    /// Host and child views over one memfd, inside one process.
    fn exchange() -> (HostShm, ChildShm) {
        let (host, fds) = HostShm::create(48_000).expect("shm region");
        let [memfd, ready, done] = [fds.memfd, fds.ready, fds.done]
            .map(|fd| duplicate_child_source(fd).unwrap().into_raw_fd());
        // SAFETY: the duplicates belong solely to the child endpoint.
        let child =
            unsafe { ChildShm::attach_fds(memfd, ready, done, 48_000) }.expect("child attach");
        (host, child)
    }

    fn block(level: f32) -> LiveAudioBlock {
        let mut block = LiveAudioBlock::new(0);
        for frame in &mut block.frames {
            frame.left = level;
            frame.right = -level;
        }
        block
    }

    fn full_mpe_burst_block(level: f32) -> LiveAudioBlock {
        let mut sent = block(level);
        let setup = [(101, 0), (100, 0), (6, 48), (38, 0), (101, 127), (100, 127)];
        for channel in 0..16u8 {
            for (controller, value) in setup {
                sent.midi[usize::from(sent.midi_count)] = LiveMidiEvent {
                    offset: 0,
                    note: controller,
                    velocity: value,
                    channel,
                    kind: 6,
                };
                sent.midi_count += 1;
            }
        }
        for channel in [1, 2] {
            sent.midi[usize::from(sent.midi_count)] = LiveMidiEvent {
                offset: 40,
                note: 60,
                velocity: 100 + channel,
                channel,
                kind: 1,
            };
            sent.midi_count += 1;
        }
        assert_eq!(sent.midi_count, 98);
        sent
    }

    #[test]
    fn host_and_child_exchange_blocks_through_the_ring() {
        let (mut host, mut child) = exchange();
        assert_eq!(host.publish(&block(0.25), 0), Some(1));
        assert!(child.wait_ready());
        let sequence = child.newest_ready().expect("a block is waiting");
        assert_eq!(sequence, 1);
        let mut job = child.begin(sequence).expect("slot is valid");
        let frames = job.input_frames();
        assert_eq!(frames[7].left, 0.25);
        job.output(
            &[StereoFrame {
                left: 0.5,
                right: -0.5,
            }; LIVE_BLOCK],
        );
        assert!(job.finish(0));
        let out = host
            .wait_done(
                1,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
            )
            .expect("the child answered");
        assert_eq!(out.frames[9].left, 0.5);
        assert_eq!(out.frames[9].right, -0.5);
        // A second round through the same (now free) slot.
        assert_eq!(host.publish(&block(0.5), 0), Some(2));
        assert!(child.wait_ready());
        let sequence = child.newest_ready().unwrap();
        let mut job = child.begin(sequence).unwrap();
        job.output(&[StereoFrame::ZERO; LIVE_BLOCK]);
        assert!(job.finish(0));
        assert!(
            host.wait_done(
                2,
                std::time::Instant::now() + std::time::Duration::from_secs(1)
            )
            .is_some()
        );
    }

    #[test]
    fn sidechain_region_is_separate_and_flagged_per_block() {
        let (mut host, mut child) = exchange();
        let mut keyed = block(0.25);
        for frame in &mut keyed.sidechain {
            frame.left = 0.75;
            frame.right = -0.75;
        }
        keyed.has_sidechain = true;
        assert_eq!(host.publish(&keyed, FLAG_WANT_STATE), Some(1));
        assert!(child.wait_ready());
        let job = child.begin(1).expect("keyed slot is valid");
        assert_eq!(job.input_flags() & FLAG_HAS_SIDECHAIN, FLAG_HAS_SIDECHAIN);
        let key = job.input_sidechain_frames();
        assert_eq!(key[0].left, 0.75);
        assert_eq!(key[LIVE_BLOCK - 1].right, -0.75);
        let main = job.input_frames();
        assert_eq!(main[0].left, 0.25, "primary input must stay separate");
        assert!(job.finish(0));

        let plain = block(0.5);
        assert_eq!(host.publish(&plain, 0), Some(2));
        assert!(child.wait_ready());
        let job = child.begin(2).expect("untagged slot is valid");
        let silent = job.input_sidechain_frames();
        assert!(
            silent
                .iter()
                .all(|frame| frame.left == 0.0 && frame.right == 0.0)
        );
        assert!(job.finish(0));
    }

    #[test]
    fn a_busy_slot_is_never_overwritten_and_skipped_blocks_count_as_misses() {
        let (mut host, mut child) = exchange();
        assert_eq!(host.publish(&block(0.1), 0), Some(1));
        assert!(child.wait_ready());
        // The child has NOT answered yet: two slots are free, and publishing
        // a fourth must refuse rather than overwrite the in-flight slot.
        assert_eq!(host.publish(&block(0.1), 0), Some(2));
        assert_eq!(host.publish(&block(0.1), 0), Some(3));
        assert_eq!(host.publish(&block(0.1), 0), None);
        // The child answers the newest (3); 1 and 2 are skipped misses.
        let sequence = child.newest_ready().unwrap();
        assert_eq!(sequence, 3);
        child.resolve_skipped_before(sequence);
        let mut job = child.begin(sequence).unwrap();
        job.output(&[StereoFrame::ZERO; LIVE_BLOCK]);
        assert!(job.finish(0));
        assert!(
            host.wait_done(
                3,
                std::time::Instant::now() + std::time::Duration::from_secs(1)
            )
            .is_some()
        );
        assert!(
            host.wait_done(
                1,
                std::time::Instant::now() + std::time::Duration::from_millis(20)
            )
            .is_none()
        );
        assert!(
            host.wait_done(
                2,
                std::time::Instant::now() + std::time::Duration::from_millis(20)
            )
            .is_none()
        );
        // The answered and skipped slots are free again.
        assert_eq!(host.publish(&block(0.1), 0), Some(4));
    }

    #[test]
    fn an_unanswered_block_times_out_into_a_miss() {
        let (mut host, _child) = exchange();
        host.publish(&block(0.1), 0).unwrap();
        assert!(
            host.wait_done(
                1,
                std::time::Instant::now() + std::time::Duration::from_millis(20)
            )
            .is_none()
        );
    }

    #[test]
    fn midi_and_param_packets_and_flags_survive_the_ring() {
        let (mut host, mut child) = exchange();
        let mut sent = block(0.0);
        sent.midi_count = 1;
        sent.midi[0] = LiveMidiEvent {
            offset: 3,
            note: 60,
            velocity: 100,
            channel: 1,
            kind: 1,
        };
        sent.param_count = 1;
        sent.params[0] = LiveParamEvent {
            offset: 9,
            id: 7,
            value: 0.5,
        };
        assert_eq!(
            host.publish(&sent, FLAG_WANT_STATE | FLAG_WANT_REFRESH),
            Some(1)
        );
        assert!(child.wait_ready());
        let sequence = child.newest_ready().unwrap();
        let mut job = child.begin(sequence).unwrap();
        assert_eq!(job.input_flags(), FLAG_WANT_STATE | FLAG_WANT_REFRESH);
        let midi = job.midi_packet();
        assert_eq!(
            u16::from_le_bytes(midi[..LIVE_MIDI_COUNT_BYTES].try_into().unwrap()),
            1
        );
        let event = LiveMidiEvent::decode_packet(&midi)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!((event.note, event.kind, event.offset), (60, 1, 3));
        let params = job.param_packet();
        assert_eq!(params[0], 1);
        let decoded = LiveParamEvent::from_wire(
            &params[1..1 + LIVE_PARAM_EVENT_BYTES]
                .try_into()
                .expect("record length"),
        )
        .unwrap();
        assert_eq!((decoded.offset, decoded.id, decoded.value), (9, 7, 0.5));
        job.output(&[StereoFrame::ZERO; LIVE_BLOCK]);
        assert!(job.finish(FLAG_PARAMS_REPORT));
        assert_eq!(host.output_flags(1), FLAG_PARAMS_REPORT);
    }

    #[test]
    fn full_mpe_setup_burst_survives_the_shared_slot() {
        let (mut host, mut child) = exchange();
        let sent = full_mpe_burst_block(0.25);
        assert_eq!(host.publish(&sent, 0), Some(1));
        assert!(child.wait_ready());
        let sequence = child.newest_ready().expect("a block is waiting");
        let job = child.begin(sequence).expect("valid full MPE block");
        let packet = job.midi_packet();
        let mut decoded = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
        let count = LiveMidiEvent::decode_packet_into(&packet, &mut decoded).unwrap();
        assert_eq!(count, 98);
        assert_eq!(decoded[..count], sent.midi[..count]);
        assert_eq!(decoded[count - 1].kind, 1);
        assert_eq!(decoded[count - 1].channel, 2);
        assert!(decoded[..count].iter().all(|event| event.kind != 2));
    }

    #[test]
    fn a_malformed_trailing_midi_event_rejects_the_whole_shared_block() {
        let (mut host, mut child) = exchange();
        let sent = full_mpe_burst_block(0.25);
        assert_eq!(host.publish(&sent, 0), Some(1));
        let slot = host.slot(0) as *const ShmSlot as *mut u8;
        // Corrupt only the last event after a valid 97-event prefix.
        // SAFETY: test exclusively mutates a published slot before the child reads it.
        unsafe {
            *slot.add(input_midi_at() + LIVE_MIDI_COUNT_BYTES + 97 * LIVE_MIDI_EVENT_BYTES + 1) =
                200;
        }
        assert!(child.wait_ready());
        assert!(
            child.begin(1).is_none(),
            "packet must be rejected atomically"
        );
        assert!(
            host.wait_done(
                1,
                std::time::Instant::now() + std::time::Duration::from_millis(20)
            )
            .is_none()
        );
        assert_eq!(host.publish(&block(0.5), 0), Some(2));
        assert!(child.wait_ready());
        let mut job = child.begin(2).expect("valid next slot");
        job.output(&[StereoFrame::ZERO; LIVE_BLOCK]);
        assert!(job.finish(0));
        assert!(
            host.wait_done(
                2,
                std::time::Instant::now() + std::time::Duration::from_secs(1)
            )
            .is_some()
        );
    }

    #[test]
    fn a_corrupt_header_is_refused_at_attach() {
        let len = shm_region_bytes();
        // SAFETY: each iteration maps its own shared view of the memfd to
        // tamper with the version or geometry word, then unmaps before attach.
        for (offset, value) in [(4_usize, 3_u32), (4_usize, 99_u32), (24_usize, 4096_u32)] {
            let (_host, fds) = HostShm::create(48_000).expect("shm region");
            unsafe {
                let map = map_rw(fds.memfd, len).expect("map");
                let word = map.add(offset).cast::<AtomicU32>();
                let old = (*word).load(Ordering::Relaxed);
                (*word).store(value, Ordering::Relaxed);
                assert!(
                    ChildShm::attach_fds(fds.memfd, fds.ready, fds.done, 48_000).is_none(),
                    "header offset {offset} value {value} must not attach"
                );
                (*word).store(old, Ordering::Relaxed);
                libc::munmap(map.cast(), len);
            }
        }
    }

    #[test]
    fn a_wrong_region_size_is_refused_at_attach() {
        // A short file with a valid-looking prefix must not attach.
        // SAFETY: creates and maps a small anonymous memfd for this check.
        unsafe {
            let fd = memfd_create("rusty-short").expect("memfd");
            libc::ftruncate(fd, 128);
            let ready = eventfd_create().expect("eventfd");
            let done = eventfd_create().expect("eventfd");
            assert!(ChildShm::attach_fds(fd, ready, done, 48_000).is_none());
            libc::close(fd);
            libc::close(ready);
            libc::close(done);
        }
    }

    #[test]
    fn corrupt_slot_payloads_are_misses_and_next_valid_block_recovers() {
        for (offset, bad) in [
            (INPUT_TRANSPORT_AT + 1, 0),
            (input_midi_at() + LIVE_MIDI_COUNT_BYTES + 2, 200),
            (input_params_at(), 255),
            (input_params_at() + 1, 255),
        ] {
            let (mut host, mut child) = exchange();
            let mut input = block(0.25);
            input.midi_count = 1;
            input.param_count = 1;
            host.publish(&input, 0).unwrap();
            let slot = host.slot(0) as *const ShmSlot as *mut u8;
            // SAFETY: test exclusively mutates a published slot before the child reads it.
            unsafe {
                *slot.add(offset) = bad;
            }
            assert!(child.wait_ready());
            assert!(child.begin(1).is_none(), "corrupt offset {offset}");
            assert!(
                host.wait_done(
                    1,
                    std::time::Instant::now() + std::time::Duration::from_millis(20)
                )
                .is_none()
            );
            assert_eq!(host.publish(&block(0.5), 0), Some(2));
            assert!(child.wait_ready());
            let mut job = child.begin(2).expect("valid next slot");
            job.output(&[StereoFrame::ZERO; LIVE_BLOCK]);
            assert!(job.finish(0));
            assert!(
                host.wait_done(
                    2,
                    std::time::Instant::now() + std::time::Duration::from_secs(1)
                )
                .is_some()
            );
        }
    }

    #[test]
    fn geometry_is_stable_and_the_ring_holds_three_blocks() {
        assert_eq!(SHM_VERSION, 5);
        assert_eq!(LIVE_MIDI_PACKET_BYTES, 2 + 4096 * 4);
        assert_eq!(SLOT_BYTES, 20400);
        assert_eq!(shm_region_bytes(), 64 + 3 * 20400);
        assert_eq!(shm_region_bytes() % 8, 0);
        assert_eq!(slot_offset(0), HEADER_BYTES);
        assert_eq!(slot_offset(1), HEADER_BYTES + SLOT_BYTES);
        assert_eq!(SLOT_BYTES % 8, 0);
        // The param packet fits its region by construction.
    }

    /// Dropping a job without finishing publishes a miss.
    #[test]
    fn a_dropped_job_does_not_hang_the_host() {
        let (mut host, mut child) = exchange();
        host.publish(&block(0.1), 0).unwrap();
        assert!(child.wait_ready());
        let sequence = child.newest_ready().unwrap();
        let job = child.begin(sequence).unwrap();
        drop(job);
        assert!(
            host.wait_done(
                1,
                std::time::Instant::now() + std::time::Duration::from_millis(20)
            )
            .is_none()
        );
        // The next block still flows through the same slot.
        assert_eq!(host.publish(&block(0.2), 0), Some(2));
    }
}
