// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds what the engine process could not read. Tests only.
//!
//! A clip, a table or a meter that was built outside [`super::shared`] works
//! as long as everything runs in one process, so an ordinary test never
//! notices. With `RUSTY_SHARED_AUDIT` set, a test that hands something to the
//! audio callback rehearses the next blocks first, twice, in copies of the
//! test program. One copy is left as it is. The other becomes what an engine
//! process is: it cannot touch the app's own memory, and its statics are as
//! they were when the program started. The test fails when that copy crashes,
//! or when the two sound different.
//!
//! The program has many threads when it is copied, and a copy has only one. So
//! a rehearsal can only do what the audio callback may do: take no lock that
//! another thread could have held. Memory it allocates comes from [`ARENA`],
//! not from the program's allocator.

use std::{
    alloc::Layout,
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write as _,
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
    panic::AssertUnwindSafe,
    sync::{
        Mutex, Once, OnceLock, PoisonError,
        atomic::{AtomicU8, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use super::heap;

const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Blocks in the app's own memory: start, length and where they came from. In
/// parts, since every allocation of every thread comes through here.
const PAGE: usize = 4096;
static PRIVATE: [Mutex<Blocks>; 64] = [const {
    Mutex::new(Blocks {
        live: HashMap::with_hasher(BuildHasherDefault::new()),
        freed: BTreeSet::new(),
    })
}; 64];

struct Blocks {
    live: HashMap<usize, (usize, u32), BuildHasherDefault<Address>>,
    // One marker per page, not one record per former object. A marker
    // protects its entire mapping but never supplies a live stack trace.
    freed: BTreeSet<usize>,
}

/// Spreads block addresses, which end in zeros.
#[derive(Default)]
struct Address(u64);

impl Hasher for Address {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("only addresses are hashed");
    }

    fn write_usize(&mut self, address: usize) {
        self.0 = (address as u64 >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

fn part(block: usize) -> &'static Mutex<Blocks> {
    &PRIVATE[block / PAGE % PRIVATE.len()]
}

/// All of [`PRIVATE`], in order.
fn blocks() -> BTreeMap<usize, (usize, u32)> {
    let copy = |part: &Mutex<Blocks>| {
        let part: Vec<_> = lock(part)
            .live
            .iter()
            .map(|(&at, &block)| (at, block))
            .collect();
        part
    };
    PRIVATE.iter().flat_map(copy).collect()
}
/// Where the program is loaded, to name code with `addr2line`.
static LOADED: OnceLock<usize> = OnceLock::new();
/// Writable statics of the program: where they are and their first contents.
static STATICS: OnceLock<Vec<(usize, Vec<u8>)>> = OnceLock::new();
/// Call stacks of private blocks of the size in `RUSTY_SHARED_AUDIT_SIZE`.
static STACKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static TRACED: OnceLock<Option<usize>> = OnceLock::new();

/// Longest a rehearsal may take before it counts as stuck.
const LIMIT: Duration = Duration::from_secs(30);

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Run `work` without recording its own allocations. Also keeps this module's
/// locks out of the heap's, and the other way round.
pub(super) fn quietly<T>(work: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            INSIDE.set(self.0);
        }
    }
    let _restore = Restore(INSIDE.replace(true));
    work()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn on() -> bool {
    static INIT: Once = Once::new();
    match STATE.load(Ordering::Acquire) {
        ON => true,
        OFF => false,
        _ => {
            // Environment and maps allocate. Only this thread bypasses the
            // hooks while the other callers wait for a complete snapshot.
            quietly(|| {
                INIT.call_once(|| {
                    let on =
                        std::env::var_os("RUSTY_SHARED_AUDIT").is_some() && heap::reserve().is_ok();
                    if on {
                        let size = std::env::var("RUSTY_SHARED_AUDIT_SIZE").ok();
                        let _ = TRACED.set(size.and_then(|size| size.parse().ok()));
                        let _ = crate::live_midi::live_clock_ns();
                        let _ = STATICS.set(writable_statics());
                    }
                    STATE.store(if on { ON } else { OFF }, Ordering::Release);
                });
            });
            STATE.load(Ordering::Acquire) == ON
        }
    }
}

/// The pathname is everything after the inode, including embedded spaces.
fn mapping(line: &str) -> Option<(Range<usize>, &str, Option<&str>)> {
    let (addresses, rest) = line.split_once(char::is_whitespace)?;
    let (start, end) = addresses.split_once('-')?;
    let range = usize::from_str_radix(start, 16).ok()?..usize::from_str_radix(end, 16).ok()?;
    let (access, mut rest) = rest.trim_start().split_once(char::is_whitespace)?;
    for _ in 0..3 {
        rest = rest
            .trim_start()
            .split_once(char::is_whitespace)
            .map_or("", |(_, rest)| rest);
    }
    let name = rest.trim_start();
    Some((range, access, (!name.is_empty()).then_some(name)))
}

/// The program's own writable sections, from `/proc/self/maps`. This runs at
/// the program's first allocation, when it has one thread.
fn writable_statics() -> Vec<(usize, Vec<u8>)> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let program = std::env::current_exe().unwrap_or_default();
    let program = program.to_string_lossy();
    let mut found = Vec::new();
    let mut after_program = false;
    for line in maps.lines() {
        let Some((Range { start, end }, access, named)) = mapping(line) else {
            continue;
        };
        let ours = named == Some(&*program);
        if ours {
            LOADED.get_or_init(|| start);
        }
        // The zeroed statics follow the file's own part without a name.
        if access.starts_with("rw") && (ours || (after_program && named.is_none())) {
            let mut bytes = Vec::<u8>::with_capacity(end - start);
            // SAFETY: the range is mapped and readable, and no other thread
            // runs yet. The copy has room for it and holds plain bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(start as *const u8, bytes.as_mut_ptr(), end - start);
                bytes.set_len(end - start);
            }
            found.push((start, bytes));
        }
        after_program = ours;
    }
    found
}

pub(super) fn allocated(block: *mut u8, size: usize) {
    if INSIDE.get() || block.is_null() || !on() {
        return;
    }
    heap::private(|| {
        let mut stack = 0;
        if TRACED.get().copied().flatten() == Some(size) {
            let mut stacks = lock(&STACKS);
            stacks.push(std::backtrace::Backtrace::force_capture().to_string());
            stack = stacks.len() as u32;
        }
        lock(part(block as usize))
            .live
            .insert(block as usize, (size, stack));
    });
}

pub(super) fn freed(block: *mut u8) {
    if INSIDE.get() || !on() {
        return;
    }
    heap::private(|| {
        let address = block as usize;
        let mut part = lock(part(address));
        if part.live.remove(&address).is_some() {
            part.freed.insert(address / PAGE * PAGE);
        }
    });
}

/// What the copies tell the test. All of them and the test see one mapping.
#[repr(C)]
struct Stage {
    endings: [Slot; 3],
    ranges: usize,
    // Followed by `ranges` pairs of start and length.
}

#[repr(C)]
struct Slot {
    outcome: AtomicUsize,
    /// Fingerprint of the sound, or the address that could not be used.
    value: AtomicUsize,
    /// The code that used it.
    code: AtomicUsize,
}

impl Slot {
    fn ending(&self) -> Ending {
        (
            self.outcome.load(Ordering::Relaxed),
            self.value.load(Ordering::Relaxed),
            self.code.load(Ordering::Relaxed),
        )
    }
}

const PLAYED: usize = 1;
const CRASHED: usize = 2;
const PANICKED: usize = 3;
const TORN: usize = 4;
/// Where this copy says how it ended.
static SLOT: AtomicUsize = AtomicUsize::new(0);
/// The [`Stage`], in the copy that plays as the engine process.
static STAGE: AtomicUsize = AtomicUsize::new(0);

/// How one copy ended: `PLAYED` and so on, a value and the code's address.
type Ending = (usize, usize, usize);

/// Room for what a copy allocates. The program's allocator keeps its lists
/// between the app's blocks, which the engine process does not have.
const ARENA: usize = 256 << 20;
/// The next free address in a copy's [`ARENA`], and its two ends.
static NEXT: AtomicUsize = AtomicUsize::new(0);
static ARENA_START: AtomicUsize = AtomicUsize::new(0);
static ARENA_END: AtomicUsize = AtomicUsize::new(0);

/// Memory for a copy. `None` in the program itself.
pub(super) fn allocate_in_copy(layout: Layout) -> Option<*mut u8> {
    let end = ARENA_END.load(Ordering::Relaxed);
    if end == 0 {
        return None;
    }
    // A copy has one thread.
    let start = NEXT
        .load(Ordering::Relaxed)
        .next_multiple_of(layout.align());
    if layout.size() > end.saturating_sub(start) {
        return Some(std::ptr::null_mut());
    }
    NEXT.store(start + layout.size(), Ordering::Relaxed);
    Some(start as *mut u8)
}

/// Take back a block in a copy. `false` in the program itself.
pub(super) fn free_in_copy(block: *mut u8) -> bool {
    let end = ARENA_END.load(Ordering::Relaxed);
    if end != 0 && !(ARENA_START.load(Ordering::Relaxed)..end).contains(&(block as usize)) {
        // SAFETY: a live block of the app. The engine process does not have it
        // and may not free it either, so it has to crash here.
        unsafe { block.read_volatile() };
    }
    end != 0
}

/// Whether the engine process could do what `play` does.
///
/// `play` runs only in copies of this program. It must not allocate, and
/// returns a fingerprint of the sound. `own` are the [`place`]s of things of the
/// test itself that `play` may use although they are private.
///
/// `false` when a copy was [`torn`], so that nothing is known.
///
/// # Panics
/// When the engine process could not.
pub(super) fn rehearse(what: &str, own: &[Range<usize>], play: &mut dyn FnMut() -> u64) -> bool {
    if !on() {
        return true;
    }
    let mut found = None;
    // Clocks can change the sound from one try to the next, and another thread
    // may be halfway through a hand-over when the shared memory is copied. Only
    // what is there every time comes from the memory.
    for _ in 0..3 {
        let [engine, app, again] = perform(own, play);
        if app.0 == TORN {
            return false;
        }
        if app.0 != PLAYED {
            // When this is so every time, the test itself will fail too, and
            // say so better.
            continue;
        }
        if engine == app || (engine.0 == PLAYED && app != again) {
            return true;
        }
        found = Some(engine);
    }
    let Some((outcome, value, code)) = found else {
        return true;
    };
    report(match outcome {
        CRASHED => heap::private(|| describe(what, value, code)),
        PANICKED => format!("the engine process panics with {what}"),
        PLAYED => format!(
            "{what} sounds different in the engine process: a static holds something it needs"
        ),
        _ => format!("the engine process is stuck with {what}"),
    });
    true
}

/// The addresses that `data` takes up.
pub(super) fn place<T: ?Sized>(data: &T) -> Range<usize> {
    let start = std::ptr::from_ref(data).cast::<()>() as usize;
    start..start + size_of_val(data)
}

/// For `play`: another thread handed something over while the memory was copied,
/// so this copy may have only half of it. Ends the copy.
pub(super) fn torn() -> ! {
    // SAFETY: only a copy plays, and `perform_in` stored its slot.
    unsafe {
        let slot = SLOT.load(Ordering::Relaxed) as *const Slot;
        (*slot).outcome.store(TORN, Ordering::Relaxed);
        libc::_exit(0);
    }
}

fn describe(what: &str, address: usize, code: usize) -> String {
    let code = code.wrapping_sub(LOADED.get().copied().unwrap_or(0));
    let mut text = format!(
        "the engine process cannot use {what}: code at {code:#x} of the program needs {address:#x}"
    );
    let private = blocks();
    if let Some((block, &(size, stack))) = private
        .range(..=address)
        .next_back()
        .filter(|(block, (size, _))| address < **block + size)
    {
        let _ = write!(
            text,
            ", {} bytes into {size} bytes of the app",
            address - block
        );
        if let Some(stack) = (stack as usize).checked_sub(1) {
            let _ = write!(text, " from\n{}", lock(&STACKS)[stack]);
        }
    }
    text
}

fn report(report: String) {
    // Said here too, because a panic on a worker thread can get lost.
    eprintln!("{report}");
    if let Some(file) = std::env::var_os("RUSTY_SHARED_AUDIT_LOG") {
        use std::io::Write as _;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file);
        if let Ok(mut log) = log {
            let test = std::thread::current().name().unwrap_or("?").to_owned();
            let _ = log.write_all(format!("[{test}] {report}\n").as_bytes());
        }
    }
    // The tests give their threads names like `tests::name`. A panic of any
    // other thread could be ignored, and then the test would pass.
    if std::thread::current()
        .name()
        .is_some_and(|name| name.contains("::") || name == "main")
    {
        panic!("{report}");
    }
    let report = format!("{report}\n");
    // SAFETY: writes a live buffer to standard error, past the test harness,
    // which would drop it.
    unsafe { libc::write(2, report.as_ptr().cast(), report.len()) };
    std::process::abort();
}

// A fresh maps snapshot drops history for ranges the allocator gave back.
// A reused anonymous mapping is conservatively private, never a named file.
fn private_markers(part: &mut Blocks, mappings: &[Range<usize>], markers: &mut BTreeSet<usize>) {
    part.freed.retain(|page| {
        let index = mappings.partition_point(|range| range.end <= *page);
        mappings
            .get(index)
            .is_some_and(|range| range.contains(page))
    });
    markers.extend(&part.freed);
    markers.extend(part.live.keys().map(|address| address / PAGE * PAGE));
}

#[cfg(test)]
#[test]
fn a_mapping_stays_private_after_its_last_free_until_unmapped() {
    assert_eq!(
        mapping("a000-b000 rw-p 001 08:02 45     /build  one/Rusty test"),
        Some((0xa000..0xb000, "rw-p", Some("/build  one/Rusty test")))
    );
    assert_eq!(
        mapping("1000-3000 rw-p 000 00:00 0"),
        Some((0x1000..0x3000, "rw-p", None))
    );
    let mut part = Blocks {
        live: HashMap::default(),
        freed: BTreeSet::from([0x2000, 0x5000]),
    };
    let mut markers = BTreeSet::new();
    private_markers(&mut part, &[0x1000..0x3000, 0x6000..0x7000], &mut markers);
    assert_eq!(markers, BTreeSet::from([0x2000]));
    markers.clear();
    private_markers(&mut part, &[], &mut markers);
    assert!(markers.is_empty());
}

/// The app's own heap: every mapping with a block of the app in it, freed
/// blocks and all. Pages with something in `own`, and this thread's stack, stay
/// usable.
fn private_pages(own: &[Range<usize>]) -> Vec<(usize, usize)> {
    let mut private = BTreeSet::new();
    let mut kept: Vec<(usize, usize)> = own
        .iter()
        .map(|own| (own.start / PAGE * PAGE, own.end.next_multiple_of(PAGE)))
        .collect();
    kept.push(stack());
    kept.sort_unstable();
    let maps = std::fs::read_to_string("/proc/self/maps").expect("the list of mappings");
    let mappings: Vec<_> = maps
        .lines()
        .filter_map(mapping)
        .filter_map(|(range, access, name)| {
            (access == "rw-p" && matches!(name, None | Some("[heap]"))).then_some(range)
        })
        .collect();
    for part in &PRIVATE {
        private_markers(&mut lock(part), &mappings, &mut private);
    }
    let mut pages: Vec<(usize, usize)> = Vec::new();
    for Range { mut start, end } in mappings {
        if private.range(start..end).next().is_none() {
            continue;
        }
        for &(from, to) in &kept {
            if from < end && to > start {
                if from > start {
                    pages.push((start, from));
                }
                start = to;
            }
        }
        if start < end {
            pages.push((start, end));
        }
    }
    pages
}

/// Where this thread's stack and its thread-local variables are.
fn stack() -> (usize, usize) {
    let (mut start, mut size) = (std::ptr::null_mut(), 0);
    // SAFETY: asks for the running thread's own attributes, and takes them
    // back afterwards.
    unsafe {
        let mut about = std::mem::zeroed();
        assert_eq!(
            libc::pthread_getattr_np(libc::pthread_self(), &mut about),
            0
        );
        libc::pthread_attr_getstack(&about, &mut start, &mut size);
        libc::pthread_attr_destroy(&mut about);
    }
    (start as usize, start as usize + size)
}

/// Let copies of this program play: as the engine process, as it is, and as it
/// is once more when the two sound different.
fn perform(own: &[Range<usize>], play: &mut dyn FnMut() -> u64) -> [Ending; 3] {
    let (pages, used) = heap::private(|| (private_pages(own), heap::used_pages()));
    let bytes = size_of::<Stage>() + size_of_val(&*pages);
    // SAFETY: a new mapping that all copies see. It is page aligned, long
    // enough for a `Stage` and the pairs after it, and zero is valid for both.
    let stage = unsafe {
        let place = libc::mmap(
            std::ptr::null_mut(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        assert_ne!(place, libc::MAP_FAILED, "no memory for a rehearsal");
        let stage = place.cast::<Stage>();
        (*stage).ranges = pages.len();
        std::ptr::copy_nonoverlapping(pages.as_ptr(), stage.add(1).cast(), pages.len());
        stage
    };
    // SAFETY: the copy has this thread only. Until it ends it runs `direct`
    // and `play`, which take no lock another thread could have held.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // SAFETY: this is the copy, and `stage` was filled above.
        unsafe { direct(stage, &used, play) };
    }
    assert!(pid > 0, "could not start a rehearsal");
    // `direct` waits for players twice.
    assert_eq!(wait(pid, 3 * LIMIT), 0, "the rehearsal itself failed");
    heap::private(|| drop((pages, used)));
    // SAFETY: the mapping made above, whose other users have ended.
    unsafe {
        let endings = std::array::from_fn(|index| (*stage).endings[index].ending());
        libc::munmap(stage.cast(), bytes);
        endings
    }
}

/// Wait for a copy to end, and end it when it is stuck.
fn wait(pid: libc::pid_t, limit: Duration) -> i32 {
    let end = Instant::now() + limit;
    let mut status = 0;
    // SAFETY: plain system calls about a child of this process.
    while unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == 0 {
        if Instant::now() > end {
            // SAFETY: as above.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    status
}

/// Keep the shared memory as it is now, and let each player start from that.
/// The app's other threads go on changing the real one.
///
/// # Safety
/// Only in a new copy of the program, with a filled `Stage`.
unsafe fn direct(stage: *mut Stage, used: &[(usize, usize)], play: &mut dyn FnMut() -> u64) -> ! {
    // SAFETY: this process has one thread and no other use for its signals and
    // memory. `used` are ranges of the region, which stays mapped.
    unsafe {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        // Not the audio callback's priority: the copies work for a while, and
        // plug-in workers have to answer meanwhile.
        let usual: libc::sched_param = std::mem::zeroed();
        libc::sched_setscheduler(0, libc::SCHED_OTHER, &usual);
        STATE.store(OFF, Ordering::Relaxed);
        let arena = libc::mmap(
            std::ptr::null_mut(),
            ARENA,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        );
        if arena == libc::MAP_FAILED {
            libc::_exit(3);
        }
        ARENA_START.store(arena as usize, Ordering::Relaxed);
        NEXT.store(arena as usize, Ordering::Relaxed);
        ARENA_END.store(arena as usize + ARENA, Ordering::Relaxed);
        heap::borrow_only();
        heap::keep_changes_private();
        // Until a page is written, a private view still shows new changes.
        for &(start, length) in used {
            heap::map_pages(start, length);
        }
        let mut perform = |index| {
            let pid = libc::fork();
            if pid == 0 {
                perform_in(stage, index, play);
            }
            if pid < 0 {
                libc::_exit(4);
            }
            pid
        };
        // Side by side, because the audio callback waits for them.
        for pid in [0, 1].map(&mut perform) {
            wait(pid, LIMIT);
        }
        let [engine, app, _] = &(*stage).endings;
        if engine.ending() != app.ending() {
            wait(perform(2), LIMIT);
        }
        libc::_exit(0);
    }
}

/// # Safety
/// Only in a new copy of `direct`'s process. The first is the engine process.
unsafe fn perform_in(stage: *mut Stage, index: usize, play: &mut dyn FnMut() -> u64) -> ! {
    // SAFETY: this process has one thread. Everything it loses here is only
    // needed by the program it is a copy of.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        let handler: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) = crashed;
        action.sa_sigaction = handler as usize;
        action.sa_flags = libc::SA_SIGINFO;
        for signal in [
            libc::SIGSEGV,
            libc::SIGBUS,
            libc::SIGILL,
            libc::SIGFPE,
            libc::SIGABRT,
        ] {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
        let slot = &raw const (*stage).endings[index];
        if index == 0 {
            become_engine(stage);
            STAGE.store(stage as usize, Ordering::Relaxed);
            // Rust's own report asks for the thread's name, which is the app's.
            std::panic::set_hook(Box::new(|panic| {
                let text = format!("in the engine process: {panic}\n");
                libc::write(2, text.as_ptr().cast(), text.len());
            }));
        }
        SLOT.store(slot as usize, Ordering::Relaxed);
        match std::panic::catch_unwind(AssertUnwindSafe(play)) {
            Ok(sound) => {
                (*slot).value.store(sound as usize, Ordering::Relaxed);
                (*slot).outcome.store(PLAYED, Ordering::Relaxed);
            }
            Err(_) => (*slot).outcome.store(PANICKED, Ordering::Relaxed),
        }
        libc::_exit(0);
    }
}

/// Put the statics back to how the program started, and take the app's own
/// memory away.
///
/// # Safety
/// As `perform_in`.
unsafe fn become_engine(stage: *mut Stage) {
    // These describe the copy, not the app.
    let arena = [&NEXT, &ARENA_START, &ARENA_END].map(|end| end.load(Ordering::Relaxed));
    // SAFETY: `STATICS` holds the program's own writable sections, and `stage`
    // is followed by its ranges.
    unsafe {
        // Before the app's memory goes, which holds the first contents.
        for (start, bytes) in STATICS.get().map_or(&[][..], |statics| statics) {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), *start as *mut u8, bytes.len());
        }
        protect(stage, libc::PROT_NONE);
    }
    for (end, value) in [&NEXT, &ARENA_START, &ARENA_END].into_iter().zip(arena) {
        end.store(value, Ordering::Relaxed);
    }
    STATE.store(OFF, Ordering::Relaxed);
    heap::borrow_only();
}

/// Allow or forbid the use of the app's own memory.
///
/// # Safety
/// As `perform_in`, with a filled `Stage`.
unsafe fn protect(stage: *const Stage, access: i32) {
    // SAFETY: the pairs follow `stage`, and nobody else runs in this process.
    unsafe {
        let ranges = stage.add(1).cast::<(usize, usize)>();
        for index in 0..(*stage).ranges {
            let (start, end) = *ranges.add(index);
            libc::mprotect(start as *mut libc::c_void, end - start, access);
        }
    }
}

extern "C" fn crashed(_: i32, info: *mut libc::siginfo_t, _context: *mut libc::c_void) {
    let slot = SLOT.load(Ordering::Relaxed) as *const Slot;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the kernel passes the interrupted thread's state.
    let code = unsafe {
        (*_context.cast::<libc::ucontext_t>()).uc_mcontext.gregs[libc::REG_RIP as usize] as usize
    };
    #[cfg(not(target_arch = "x86_64"))]
    let code = 0;
    // SAFETY: `perform_in` stored a mapping that lives as long as this copy,
    // and the kernel passes a valid `info`.
    unsafe {
        if let Some(slot) = slot.as_ref() {
            slot.value
                .store((*info).si_addr() as usize, Ordering::Relaxed);
            slot.code.store(code, Ordering::Relaxed);
            slot.outcome.store(CRASHED, Ordering::Relaxed);
            // How it got there. The outcome is safe already, and `wait` ends a
            // copy that gets stuck here.
            let stage = STAGE.load(Ordering::Relaxed) as *const Stage;
            if !stage.is_null() {
                protect(stage, libc::PROT_READ | libc::PROT_WRITE);
                let calls = std::backtrace::Backtrace::force_capture();
                let address = (*info).si_addr() as usize;
                let text = format!("in the engine process, this used {address:#x}:\n{calls}\n");
                libc::write(2, text.as_ptr().cast(), text.len());
            }
        }
        libc::_exit(1);
    }
}
