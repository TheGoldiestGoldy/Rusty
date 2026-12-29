// SPDX-License-Identifier: GPL-3.0-or-later
//! The memory the app and the engine process share.
//!
//! One region is mapped before the engine process is forked. Both processes
//! see it at the same address, so a pointer into it means the same in both.
//! That is how a graph built by the app can play in the engine process
//! without being copied or rebuilt.
//!
//! Only the app allocates here, and only inside [`shared`]. Everything else,
//! the open project included, stays in the app's own memory, which the engine
//! process cannot see. The bookkeeping stays there too.
//!
//! The engine process never frees this memory. What it drops goes back to the
//! app through [`Returns`], which lies in the region. After a crash the app
//! does not use what is left in there.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const PAGE: usize = 4096;
/// Address space to reserve, largest first. Pages cost memory once touched.
const REGION_BYTES: [usize; 4] = [1 << 40, 1 << 38, 1 << 36, 1 << 34];
/// Allocations up to this size share pages. Larger ones get their own.
const LARGEST_CLASS: usize = 32 * 1024;
const SMALL_CLASSES: usize = 8;
const CLASSES: usize = SMALL_CLASSES + 4 * 8;
/// Pages a size class takes at once.
const SLAB: usize = 64 * 1024;
/// A freed block at least this long gives its pages back to the system.
const RELEASE: usize = 128 * 1024;

static BASE: AtomicUsize = AtomicUsize::new(0);
static LENGTH: AtomicUsize = AtomicUsize::new(0);
/// Set in the engine process, where nothing may be allocated here.
static BORROWED: AtomicBool = AtomicBool::new(false);
static HEAP: Mutex<Heap> = Mutex::new(Heap::new());
/// The region's file, which only a rehearsal opens again.
#[cfg(feature = "test-gates")]
static FILE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

thread_local! {
    static SCOPE: Cell<u32> = const { Cell::new(0) };
}

/// Run `build` with every allocation of this thread in the shared region.
///
/// Whatever the engine process will read has to be built in here: graphs,
/// audio, instruments, queues. Without a region this only runs `build`.
pub fn shared<T>(build: impl FnOnce() -> T) -> T {
    let _scope = Scope::set(SCOPE.get() + 1);
    build()
}

/// Keep app resources out of a shared graph build, but visible to the audit.
pub(crate) fn app_only<T>(work: impl FnOnce() -> T) -> T {
    let _scope = Scope::set(0);
    work()
}

/// Bookkeeping must not audit its own allocations recursively.
pub(super) fn private<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(feature = "test-gates")]
    return super::audit::quietly(|| app_only(work));
    #[cfg(not(feature = "test-gates"))]
    app_only(work)
}

/// [`shared`] for the rest of a block: every allocation of this thread goes to
/// the shared region until this is dropped.
#[must_use = "shared memory is only used while this lives"]
pub fn shared_scope() -> SharedScope {
    SharedScope(Scope::set(SCOPE.get() + 1), std::marker::PhantomData)
}

/// See [`shared_scope`]. Belongs to the thread that made it.
pub struct SharedScope(
    #[expect(dead_code)] Scope,
    std::marker::PhantomData<*const ()>,
);

struct Scope(u32);

impl Scope {
    fn set(depth: u32) -> Self {
        Self(SCOPE.replace(depth))
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        SCOPE.set(self.0);
    }
}

/// Whether `address` lies in the shared region.
pub(super) fn contains(address: usize) -> bool {
    // An unmapped region has length 0 and contains nothing.
    address.wrapping_sub(BASE.load(Ordering::Relaxed)) < LENGTH.load(Ordering::Relaxed)
}

/// The global allocator of a program that uses an engine process. Outside
/// [`shared`] it passes everything to `A`.
pub struct SharedAllocator<A = System>(pub A);

// SAFETY: every block comes either from `A` or from the region, `contains`
// tells which, and each goes back to where it came from. Blocks of the region
// are aligned as asked and never overlap (see `Heap`).
unsafe impl<A: GlobalAlloc> GlobalAlloc for SharedAllocator<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if in_scope() {
            allocate(layout)
        } else {
            #[cfg(feature = "test-gates")]
            if let Some(block) = super::audit::allocate_in_copy(layout) {
                return block;
            }
            // SAFETY: the caller's guarantees are passed on unchanged.
            private_block(unsafe { self.0.alloc(layout) }, layout.size())
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if in_scope() {
            let block = allocate(layout);
            if !block.is_null() {
                // SAFETY: `allocate` returned at least `layout.size()` bytes.
                unsafe { block.write_bytes(0, layout.size()) };
            }
            block
        } else {
            #[cfg(feature = "test-gates")]
            if let Some(block) = super::audit::allocate_in_copy(layout) {
                // Never used before, so the system zeroed it.
                return block;
            }
            // SAFETY: the caller's guarantees are passed on unchanged.
            private_block(unsafe { self.0.alloc_zeroed(layout) }, layout.size())
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if contains(block as usize) {
            // SAFETY: the caller returned the live block and its exact layout.
            unsafe { free(block as usize, layout) };
        } else {
            #[cfg(feature = "test-gates")]
            if super::audit::free_in_copy(block) {
                return;
            }
            #[cfg(feature = "test-gates")]
            super::audit::freed(block);
            // SAFETY: the block is not from the region, so `A` allocated it.
            unsafe { self.0.dealloc(block, layout) }
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let from_region = contains(block as usize);
        if !from_region && !in_scope() {
            #[cfg(feature = "test-gates")]
            if let Some(moved) = Layout::from_size_align(size, layout.align())
                .ok()
                .and_then(super::audit::allocate_in_copy)
            {
                if !moved.is_null() {
                    // SAFETY: a new block of `size` bytes, and the caller's of
                    // `layout.size()`.
                    unsafe { moved.copy_from_nonoverlapping(block, layout.size().min(size)) };
                }
                return moved;
            }
            #[cfg(feature = "test-gates")]
            super::audit::freed(block);
            // SAFETY: `A` allocated the block; the caller's guarantees hold.
            return private_block(unsafe { self.0.realloc(block, layout, size) }, size);
        }
        let Ok(grown) = Layout::from_size_align(size, layout.align()) else {
            return std::ptr::null_mut();
        };
        if from_region && reserved(layout) == reserved(grown) {
            if BORROWED.load(Ordering::Relaxed) {
                // The engine cannot update the app's allocation record.
                return if layout == grown {
                    block
                } else {
                    std::ptr::null_mut()
                };
            }
            private(|| {
                let mut heap = lock();
                let offset = block as usize - heap.base;
                heap.resize(offset, grown);
                // SAFETY: the same reserved slot has room for the new size
                // and tag. The caller has exclusive use during realloc.
                unsafe { write_id(block as usize, grown, heap.last_id) };
            });
            return block;
        }
        // A block of the region stays there, so that data the engine process
        // reads can grow outside of `shared`.
        let moved = allocate(grown);
        if !moved.is_null() {
            // SAFETY: both blocks are valid for the smaller size and cannot
            // overlap, since the old one is still allocated.
            unsafe {
                moved.copy_from_nonoverlapping(block, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        moved
    }
}

/// Lets the audit know a block of the app's own memory.
#[inline]
fn private_block(block: *mut u8, _size: usize) -> *mut u8 {
    #[cfg(feature = "test-gates")]
    super::audit::allocated(block, _size);
    block
}

fn in_scope() -> bool {
    SCOPE.get() != 0 && LENGTH.load(Ordering::Relaxed) != 0 && !BORROWED.load(Ordering::Relaxed)
}

fn lock() -> std::sync::MutexGuard<'static, Heap> {
    HEAP.lock().unwrap_or_else(PoisonError::into_inner)
}

fn allocate(layout: Layout) -> *mut u8 {
    // In the engine process a grown block would need the app's bookkeeping.
    if BORROWED.load(Ordering::Relaxed) {
        return std::ptr::null_mut();
    }
    private(|| {
        let mut heap = lock();
        let Some(offset) = heap.allocate(layout, LENGTH.load(Ordering::Relaxed)) else {
            return std::ptr::null_mut();
        };
        let address = heap.base + offset;
        // SAFETY: `reserved` includes the tag and the new block is private
        // to this allocation until we return it.
        unsafe { write_id(address, layout, heap.last_id) };
        address as *mut u8
    })
}

/// A tag after the payload preserves its alignment. Only the app writes it,
/// when it has exclusive ownership of the entire reserved slot.
unsafe fn write_id(address: usize, layout: Layout, id: usize) {
    // SAFETY: the caller guarantees the slot includes one word beyond the
    // requested bytes. The size need not be a multiple of the word size.
    unsafe { ((address + layout.size()) as *mut usize).write_unaligned(id) };
}

/// The caller must own a live shared block with exactly this layout.
unsafe fn free(address: usize, layout: Layout) {
    if BORROWED.load(Ordering::Relaxed) {
        // SAFETY: allocation and every in-place resize initialized this word
        // outside the payload. Ownership lasts until we publish the return.
        let id = unsafe { ((address + layout.size()) as *const usize).read_unaligned() };
        returns().give(address, layout, id);
        return;
    }
    private(|| lock().release(address, layout, None));
}

/// Give the pages of a free range back to the system, for both processes.
fn release_pages(address: usize, length: usize) {
    // SAFETY: the range is page aligned, lies in the region and belongs to a
    // block that was just freed, so nobody reads it any more. On failure the
    // pages simply stay allocated.
    unsafe {
        libc::madvise(address as *mut libc::c_void, length, libc::MADV_REMOVE);
    }
}

/// Room a layout takes, which is also how its block is found again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Reserved {
    Class(usize),
    /// Whole pages, in bytes.
    Pages(usize),
}

fn reserved(layout: Layout) -> Reserved {
    // `Layout` limits the payload to isize::MAX. Reserve one more word for
    // the allocation ID, including on an in-place resize.
    let size = layout.size() + size_of::<usize>();
    if size <= LARGEST_CLASS && layout.align() <= PAGE {
        let mut class = class_at_least(size);
        // Blocks of a class lie end to end from the start of a page, so they
        // have every alignment that divides both the class size and a page.
        while class < CLASSES && !class_size(class).is_multiple_of(layout.align()) {
            class += 1;
        }
        if class < CLASSES {
            return Reserved::Class(class);
        }
    }
    Reserved::Pages(size.next_multiple_of(PAGE))
}

/// 16 to 128 in steps of 16, then four sizes per doubling.
const fn class_size(class: usize) -> usize {
    if class < SMALL_CLASSES {
        16 * (class + 1)
    } else {
        let step = class - SMALL_CLASSES;
        let doubling = 128 << (step / 4);
        doubling + doubling / 4 * (step % 4 + 1)
    }
}

fn class_at_least(size: usize) -> usize {
    if size <= 128 {
        return size.div_ceil(16) - 1;
    }
    let doubling = (size - 1).ilog2() as usize;
    let base = 1_usize << doubling;
    SMALL_CLASSES + (doubling - 7) * 4 + (size - base).div_ceil(base / 4) - 1
}

/// Who owns which part of the region. Offsets are from its start.
struct Heap {
    /// `mmap` guarantees page alignment, but a layout can require more.
    base: usize,
    /// Free blocks of each class.
    classes: [Vec<usize>; CLASSES],
    /// Free page ranges by start, never touching each other.
    spans: BTreeMap<usize, usize>,
    /// The same ranges by length, for the best fit.
    by_length: BTreeSet<(usize, usize)>,
    /// Page ranges in use, by start.
    used: BTreeMap<usize, usize>,
    /// Those of them the engine process was not told about yet.
    unmapped: BTreeSet<usize>,
    /// Everything from here on has never been used.
    top: usize,
    /// Exact live allocations, including sub-page slots. This ledger stays
    /// private to the editor; queue entries alone cannot authorize a free.
    allocations: BTreeMap<usize, (Layout, usize)>,
    /// Fresh for each allocation and resize. A stale queue entry must not
    /// reclaim a new owner at the same address, even after publication.
    last_id: usize,
    published: usize,
    /// Bytes the callers asked for.
    live: usize,
}

impl Heap {
    const fn new() -> Self {
        Self {
            base: 0,
            classes: [const { Vec::new() }; CLASSES],
            spans: BTreeMap::new(),
            by_length: BTreeSet::new(),
            used: BTreeMap::new(),
            unmapped: BTreeSet::new(),
            // Offset 0 holds `Returns`.
            top: Returns::BYTES,
            allocations: BTreeMap::new(),
            last_id: 0,
            published: 0,
            live: 0,
        }
    }

    fn allocate(&mut self, layout: Layout, limit: usize) -> Option<usize> {
        let offset = match reserved(layout) {
            Reserved::Class(class) => {
                if self.classes[class].is_empty() {
                    self.refill(class, limit)?;
                }
                self.classes[class].pop()?
            }
            Reserved::Pages(length) => self.take_pages(length, layout.align(), limit)?,
        };
        self.last_id += 1;
        self.allocations.insert(offset, (layout, self.last_id));
        self.live += layout.size();
        Some(offset)
    }

    fn release(&mut self, address: usize, layout: Layout, returned: Option<usize>) {
        let offset = address.wrapping_sub(self.base);
        // Validate before MADV_REMOVE as well as before changing free lists.
        let Some(&(actual, id)) = self.allocations.get(&offset) else {
            return;
        };
        if actual != layout || returned.is_some_and(|tag| tag != id || id > self.published) {
            return;
        }
        if let Reserved::Pages(length) = reserved(layout)
            && length >= RELEASE
        {
            release_pages(address, length);
        }
        self.free(offset, layout);
    }

    fn free(&mut self, offset: usize, layout: Layout) {
        self.allocations.remove(&offset);
        self.live -= layout.size();
        match reserved(layout) {
            Reserved::Class(class) => self.classes[class].push(offset),
            Reserved::Pages(length) => {
                self.used.remove(&offset);
                self.unmapped.remove(&offset);
                self.give_pages(offset, length);
            }
        }
    }

    /// A block keeps its place and is now used up to another size.
    fn resize(&mut self, offset: usize, after: Layout) {
        if let Some((before, id)) = self.allocations.get_mut(&offset) {
            self.live = self.live - before.size() + after.size();
            *before = after;
            self.last_id += 1;
            *id = self.last_id;
        }
    }

    fn refill(&mut self, class: usize, limit: usize) -> Option<()> {
        let size = class_size(class);
        let length = SLAB.max(8 * size).next_multiple_of(PAGE);
        let start = self.take_pages(length, PAGE, limit)?;
        // Highest first, so that blocks are handed out in address order.
        self.classes[class].extend((0..length / size).rev().map(|index| start + index * size));
        Some(())
    }

    fn take_pages(&mut self, length: usize, align: usize, limit: usize) -> Option<usize> {
        // Room to move the start up to the alignment.
        let wanted = length.checked_add(align.saturating_sub(PAGE))?;
        let best = self.by_length.range((wanted, 0)..).next().copied();
        let (found, from) = match best {
            Some((found, from)) => {
                self.by_length.remove(&(found, from));
                self.spans.remove(&from);
                (found, from)
            }
            None => {
                let from = self.top;
                self.top = from.checked_add(wanted).filter(|&top| top <= limit)?;
                (wanted, from)
            }
        };
        let start = (self.base + from).next_multiple_of(align.max(PAGE)) - self.base;
        if start > from {
            self.give_pages(from, start - from);
        }
        if from + found > start + length {
            self.give_pages(start + length, from + found - start - length);
        }
        self.used.insert(start, length);
        self.unmapped.insert(start);
        Some(start)
    }

    fn give_pages(&mut self, start: usize, length: usize) {
        let (mut start, mut length) = (start, length);
        if let Some((&before, &size)) = self.spans.range(..start).next_back()
            && before + size == start
        {
            self.spans.remove(&before);
            self.by_length.remove(&(size, before));
            start = before;
            length += size;
        }
        if let Some(size) = self.spans.remove(&(start + length)) {
            self.by_length.remove(&(size, start + length));
            length += size;
        }
        self.spans.insert(start, length);
        self.by_length.insert((length, start));
    }

    /// Page ranges the engine process has not mapped yet, or all in use. They
    /// count as mapped from now on.
    fn take_unmapped(&mut self, everything: bool) -> Vec<(usize, usize)> {
        self.published = self.last_id;
        let new = std::mem::take(&mut self.unmapped);
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut add = |start: usize, length: usize| match ranges.last_mut() {
            Some((from, before)) if *from + *before == start => *before += length,
            _ => ranges.push((start, length)),
        };
        if everything {
            self.used
                .iter()
                .for_each(|(&start, &length)| add(start, length));
        } else {
            new.iter().for_each(|start| add(*start, self.used[start]));
        }
        ranges
    }
}

/// Map the region. Call once, before the engine process is forked.
pub(super) fn reserve() -> Result<(), String> {
    if LENGTH.load(Ordering::Relaxed) != 0 {
        return Ok(());
    }
    let mut problem = String::new();
    for length in REGION_BYTES {
        match map_region(length) {
            Ok(base) => {
                lock().base = base;
                BASE.store(base, Ordering::Relaxed);
                LENGTH.store(length, Ordering::Release);
                return Ok(());
            }
            Err(error) => problem = format!("reserve shared audio memory: {error}"),
        }
    }
    Err(problem)
}

fn map_region(length: usize) -> std::io::Result<usize> {
    use std::io::Error;
    // SAFETY: creates a new file that lives in memory only. The name is a
    // valid C string.
    let file = unsafe { libc::memfd_create(c"rusty-audio".as_ptr(), libc::MFD_CLOEXEC) };
    if file < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: `file` is the descriptor opened above and closed exactly once,
    // here. The mapping is new, so it cannot overlap anything, and it keeps
    // the memory alive after the descriptor is closed.
    unsafe {
        let sized = libc::ftruncate(file, length as libc::off_t) == 0;
        let base = if sized {
            libc::mmap(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_NORESERVE,
                file,
                0,
            )
        } else {
            libc::MAP_FAILED
        };
        let error = Error::last_os_error();
        #[cfg(feature = "test-gates")]
        FILE.store(libc::dup(file), Ordering::Relaxed);
        libc::close(file);
        if base == libc::MAP_FAILED {
            return Err(error);
        }
        // A crash report would otherwise walk through the whole range, and the
        // process would seem alive meanwhile.
        libc::madvise(base, length, libc::MADV_DONTDUMP);
        Ok(base as usize)
    }
}

/// From now on no other process sees what this one changes in the region.
///
/// # Safety
/// Only in a process with one thread, which holds no reference into the region
/// that it still uses for shared state.
#[cfg(feature = "test-gates")]
pub(super) unsafe fn keep_changes_private() {
    let base = BASE.load(Ordering::Relaxed) as *mut libc::c_void;
    // SAFETY: replaces the region by a private view of the same contents.
    let mapped = unsafe {
        libc::mmap(
            base,
            LENGTH.load(Ordering::Relaxed),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_NORESERVE | libc::MAP_FIXED,
            FILE.load(Ordering::Relaxed),
            0,
        )
    };
    if mapped != base {
        // SAFETY: ends this copy before it can touch the real region.
        unsafe { libc::_exit(2) };
    }
}

/// From now on this process only reads and writes existing blocks.
pub(super) fn borrow_only() {
    BORROWED.store(true, Ordering::Relaxed);
}

/// Take back what the engine process dropped.
pub(super) fn collect_returns() {
    if LENGTH.load(Ordering::Relaxed) == 0 || BORROWED.load(Ordering::Relaxed) {
        return;
    }
    // No address can be allocated again between two entries of this batch.
    private(|| {
        let mut heap = lock();
        returns().take(|address, layout, id| heap.release(address, layout, Some(id)));
    });
}

/// Forget what an engine process was giving back when it ended. Call only
/// while no engine process runs.
pub(super) fn reset_returns() {
    returns().discard();
}

/// Page ranges (address, length) the engine process has to map before it uses
/// what the app built since the last call. With `everything`, all of them.
pub(super) fn take_unmapped(everything: bool) -> Vec<(usize, usize)> {
    private(|| {
        let base = BASE.load(Ordering::Relaxed);
        let mut ranges = lock().take_unmapped(everything);
        for (start, _) in &mut ranges {
            *start += base;
        }
        ranges
    })
}

/// All page ranges (address, length) in use.
#[cfg(feature = "test-gates")]
pub(super) fn used_pages() -> Vec<(usize, usize)> {
    private(|| {
        let base = BASE.load(Ordering::Relaxed);
        let heap = lock();
        let used = heap
            .used
            .iter()
            .map(|(start, length)| (base + start, *length));
        std::iter::once((base, Returns::BYTES))
            .chain(used)
            .collect()
    })
}

/// Put page ranges into this process's page table, so that the audio callback
/// does not stop for a page fault on each new page.
///
/// # Safety
/// The range has to be readable for the life of this process.
pub(super) unsafe fn map_pages(address: usize, length: usize) {
    let advice = if contains(address) {
        libc::MADV_POPULATE_WRITE
    } else {
        libc::MADV_POPULATE_READ
    };
    let first = address - address % PAGE;
    // SAFETY: populating changes no contents and only fails where nothing is
    // mapped.
    let populated =
        unsafe { libc::madvise(first as *mut libc::c_void, address + length - first, advice) };
    if populated == 0 {
        return;
    }
    // Before Linux 5.14: read one byte of each page instead.
    for byte in page_samples(address, length) {
        // SAFETY: every byte sampled lies inside the supplied readable range.
        unsafe { (byte as *const u8).read_volatile() };
    }
}

fn page_samples(address: usize, length: usize) -> impl Iterator<Item = usize> {
    let first = address - address % PAGE;
    (first..address + length)
        .step_by(PAGE)
        .map(move |page| page.max(address))
        .take_while(move |&byte| byte < address + length)
}

/// Bytes in use in the region.
pub fn shared_bytes() -> usize {
    lock().live
}

/// Blocks the engine process dropped, on their way back to the app. Lies at
/// the start of the region.
#[repr(C)]
struct Returns {
    /// Written by the engine process.
    given: AtomicUsize,
    /// Written by the app.
    taken: AtomicUsize,
    /// Held by the engine thread that is writing a slot.
    busy: AtomicBool,
    slots: [[AtomicUsize; 4]; Self::SLOTS],
}

impl Returns {
    const SLOTS: usize = 4096;
    const BYTES: usize = size_of::<Self>().next_multiple_of(PAGE);

    fn give(&self, address: usize, layout: Layout, id: usize) {
        // Control threads of the engine process only: the callback never
        // drops, so waiting for each other here is short and harmless.
        while self
            .busy
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            std::thread::yield_now();
        }
        let given = self.given.load(Ordering::Relaxed);
        let full = || given.wrapping_sub(self.taken.load(Ordering::Acquire)) >= Self::SLOTS;
        if full() {
            // The app may be waiting for CLOSE on another thread. Its socket
            // reader drains the queue independently, before the reply.
            super::server::request_collection(full);
        }
        let slot = &self.slots[given % Self::SLOTS];
        slot[0].store(address, Ordering::Relaxed);
        slot[1].store(layout.size(), Ordering::Relaxed);
        slot[2].store(layout.align(), Ordering::Relaxed);
        slot[3].store(id, Ordering::Relaxed);
        self.given.store(given.wrapping_add(1), Ordering::Release);
        self.busy.store(false, Ordering::Release);
    }

    /// The engine process ended, maybe because it wrote to the wrong place. Do
    /// not trust what it left: those blocks stay allocated.
    fn discard(&self) {
        let _taking = self.taking();
        self.taken
            .store(self.given.load(Ordering::Acquire), Ordering::Release);
        self.busy.store(false, Ordering::Release);
    }

    fn taking(&self) -> std::sync::MutexGuard<'static, ()> {
        static TAKING: Mutex<()> = Mutex::new(());
        TAKING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, mut free: impl FnMut(usize, Layout, usize)) {
        let _taking = self.taking();
        let given = self.given.load(Ordering::Acquire);
        let mut taken = self.taken.load(Ordering::Relaxed);
        if given.wrapping_sub(taken) > Self::SLOTS {
            // Overwritten by a bug in the engine process.
            return;
        }
        while taken != given {
            let slot = &self.slots[taken % Self::SLOTS];
            let address = slot[0].load(Ordering::Relaxed);
            let (size, align) = (
                slot[1].load(Ordering::Relaxed),
                slot[2].load(Ordering::Relaxed),
            );
            let id = slot[3].load(Ordering::Relaxed);
            taken = taken.wrapping_add(1);
            self.taken.store(taken, Ordering::Release);
            // Written by the other process, so check before trusting it.
            if contains(address)
                && let Ok(layout) = Layout::from_size_align(size, align)
            {
                free(address, layout, id);
            }
        }
    }
}

fn returns() -> &'static Returns {
    // SAFETY: callers checked that the region is mapped. `Returns` lies at its
    // start, which `Heap` never hands out, for as long as the process runs.
    // New shared memory is zero, which is a valid empty queue.
    unsafe { &*(BASE.load(Ordering::Relaxed) as *const Returns) }
}

#[cfg(test)]
#[path = "heap_tests.rs"]
mod tests;
