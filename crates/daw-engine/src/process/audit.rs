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

use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    hash::{BuildHasherDefault, Hasher},
    panic::AssertUnwindSafe,
    sync::{
        Mutex, OnceLock, PoisonError,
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
static PRIVATE: [Mutex<Blocks>; 64] =
    [const { Mutex::new(HashMap::with_hasher(BuildHasherDefault::new())) }; 64];
type Blocks = HashMap<usize, (usize, u32), BuildHasherDefault<Address>>;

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
    &PRIVATE[(block >> 4 ^ block >> 12) % PRIVATE.len()]
}

/// All of [`PRIVATE`], in order.
fn blocks() -> BTreeMap<usize, (usize, u32)> {
    let copy = |part: &Mutex<Blocks>| {
        let part: Vec<_> = lock(part).iter().map(|(&at, &block)| (at, block)).collect();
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
    match STATE.load(Ordering::Relaxed) {
        ON => true,
        OFF => false,
        _ => {
            // Reading the environment allocates, so settle on "off" meanwhile.
            STATE.store(OFF, Ordering::Relaxed);
            let on = std::env::var_os("RUSTY_SHARED_AUDIT").is_some() && heap::reserve().is_ok();
            if on {
                let size = std::env::var("RUSTY_SHARED_AUDIT_SIZE").ok();
                let _ = TRACED.set(size.and_then(|size| size.parse().ok()));
                // As `prepare` does before it forks.
                let _ = crate::live_midi::live_clock_ns();
                let _ = STATICS.set(writable_statics());
                STATE.store(ON, Ordering::Relaxed);
            }
            on
        }
    }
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
        let mut words = line.split_whitespace();
        let (Some(range), Some(access)) = (words.next(), words.next()) else {
            continue;
        };
        let named = words.nth(3);
        let ours = named == Some(&*program);
        let mut ends = range
            .split('-')
            .filter_map(|end| usize::from_str_radix(end, 16).ok());
        let (Some(start), Some(end)) = (ends.next(), ends.next()) else {
            continue;
        };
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
        lock(part(block as usize)).insert(block as usize, (size, stack));
    });
}

pub(super) fn freed(block: *mut u8) {
    if INSIDE.get() || !on() {
        return;
    }
    heap::private(|| lock(part(block as usize)).remove(&(block as usize)));
}

/// What a rehearsal needs once its copy has lost its own memory.
#[repr(C)]
struct Stage {
    outcome: AtomicUsize,
    /// Fingerprint of the sound, or the address that could not be used.
    value: AtomicUsize,
    /// The code that used it.
    code: AtomicUsize,
    ranges: usize,
    // Followed by `ranges` pairs of start and length.
}

const PLAYED: usize = 1;
const CRASHED: usize = 2;
const PANICKED: usize = 3;
static STAGE: AtomicUsize = AtomicUsize::new(0);

/// How one copy ended: `PLAYED` and so on, a value and the code's address.
type Ending = (usize, usize, usize);

/// Whether the engine process could do what `play` does.
///
/// `play` runs only in copies of this program. It must not allocate, and
/// returns a fingerprint of the sound. `own` are things of the test itself
/// that `play` may use although they are private.
///
/// # Panics
/// When the engine process could not.
pub(super) fn rehearse(what: &str, own: &[usize], play: &mut dyn FnMut() -> u64) {
    if !on() {
        return;
    }
    let mut difference = false;
    // Workers and clocks can change the sound from one try to the next. Only a
    // difference that is there every time comes from the memory.
    for _ in 0..3 {
        let engine = perform(true, own, play);
        if let (CRASHED, address, code) = engine {
            // The test itself will crash too, and say so better.
            if perform(false, own, play).0 == CRASHED {
                return;
            }
            return report(heap::private(|| describe(what, address, code)));
        }
        if engine.0 != PLAYED {
            if perform(false, own, play).0 != PLAYED {
                return;
            }
            let how = if engine.0 == PANICKED {
                "panics"
            } else {
                "is stuck"
            };
            return report(format!("the engine process {how} with {what}"));
        }
        let app = [perform(false, own, play), perform(false, own, play)];
        if app.contains(&engine) || app[0] != app[1] {
            return;
        }
        difference = true;
    }
    if difference {
        report(format!(
            "{what} sounds different in the engine process: a static holds something it needs"
        ));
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
        return;
    }
    panic!("{report}");
}

/// Pages that hold blocks of the app alone, joined where they touch. Pages with
/// something in `own` stay usable.
fn private_pages(own: &[usize]) -> Vec<(usize, usize)> {
    const PAGE: usize = 4096;
    let private = blocks();
    let mut kept: Vec<(usize, usize)> = own
        .iter()
        .filter_map(|&address| {
            let (&block, &(size, _)) = private.range(..=address).next_back()?;
            (address < block + size)
                .then(|| (block / PAGE * PAGE, (block + size).next_multiple_of(PAGE)))
        })
        .collect();
    kept.sort_unstable();
    let mut pages: Vec<(usize, usize)> = Vec::new();
    for (&block, &(size, _)) in private.iter().filter(|(_, (size, _))| *size != 0) {
        let (mut start, end) = (block / PAGE * PAGE, (block + size).next_multiple_of(PAGE));
        if let Some(&(_, last)) = pages.last() {
            start = start.max(last);
        }
        for &(from, to) in &kept {
            if from < end && to > start {
                if from > start {
                    pages.push((start, from));
                }
                start = to;
            }
        }
        if start >= end {
            continue;
        }
        match pages.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => pages.push((start, end)),
        }
    }
    pages
}

/// Let a copy of this program play, as the engine process or as it is.
fn perform(as_engine: bool, own: &[usize], play: &mut dyn FnMut() -> u64) -> Ending {
    let pages = heap::private(|| {
        if as_engine {
            private_pages(own)
        } else {
            Vec::new()
        }
    });
    let bytes = size_of::<Stage>() + size_of_val(&*pages);
    // SAFETY: a new mapping that both processes see. It is page aligned, long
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
    heap::private(|| drop(pages));
    // SAFETY: the copy has this thread only. Until it ends it runs `perform_in`
    // and `play`, which take no lock another thread could have held.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        // SAFETY: this is the copy, and `stage` was filled above.
        unsafe { perform_in(stage, as_engine, play) };
    }
    assert!(pid > 0, "could not start a rehearsal");
    let end = Instant::now() + LIMIT;
    let mut status = 0;
    // SAFETY: plain system calls about the child started above.
    while unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == 0 {
        if Instant::now() > end {
            // SAFETY: as above.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    // SAFETY: the mapping made above, whose other user has ended.
    unsafe {
        let ending = (
            (*stage).outcome.load(Ordering::Relaxed),
            (*stage).value.load(Ordering::Relaxed),
            (*stage).code.load(Ordering::Relaxed),
        );
        libc::munmap(stage.cast(), bytes);
        ending
    }
}

/// # Safety
/// Only in a new copy of the program, with a filled `Stage`.
unsafe fn perform_in(stage: *mut Stage, as_engine: bool, play: &mut dyn FnMut() -> u64) -> ! {
    // SAFETY: this process has one thread. Everything it loses here is only
    // needed by the program it is a copy of.
    unsafe {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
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
        // What this copy changes in the shared memory stays its own.
        heap::keep_changes_private();
        if as_engine {
            let statics = STATICS.get().map_or(&[][..], |statics| statics);
            // Before its own memory goes, which holds the first contents.
            for (start, bytes) in statics {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), *start as *mut u8, bytes.len());
            }
            let ranges = stage.add(1).cast::<(usize, usize)>();
            for index in 0..(*stage).ranges {
                let (start, end) = *ranges.add(index);
                libc::mprotect(start as *mut libc::c_void, end - start, libc::PROT_NONE);
            }
        }
        STAGE.store(stage as usize, Ordering::Relaxed);
        STATE.store(OFF, Ordering::Relaxed);
        heap::borrow_only();
        match std::panic::catch_unwind(AssertUnwindSafe(play)) {
            Ok(sound) => {
                (*stage).value.store(sound as usize, Ordering::Relaxed);
                (*stage).outcome.store(PLAYED, Ordering::Relaxed);
            }
            Err(_) => (*stage).outcome.store(PANICKED, Ordering::Relaxed),
        }
        libc::_exit(0);
    }
}

extern "C" fn crashed(_: i32, info: *mut libc::siginfo_t, _context: *mut libc::c_void) {
    let stage = STAGE.load(Ordering::Relaxed) as *const Stage;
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
        if let Some(stage) = stage.as_ref() {
            stage
                .value
                .store((*info).si_addr() as usize, Ordering::Relaxed);
            stage.code.store(code, Ordering::Relaxed);
            stage.outcome.store(CRASHED, Ordering::Relaxed);
        }
        libc::_exit(1);
    }
}

/// Follow every pointer from `length` bytes at `root`, which `what` names and
/// the engine process must not be able to reach. The search knows no types: a
/// number that looks like an address counts as a pointer.
///
/// # Panics
/// When one leads into shared memory.
pub(super) fn check_private(what: &str, root: usize, length: usize) {
    if on()
        && let Some(found) = heap::private(|| search_private(what, root, length))
    {
        report(found);
    }
}

/// Scan bytes, not Rust values. A block can contain uninitialized padding or
/// slots another thread is updating. Taking a kernel snapshot avoids reading
/// either through a Rust reference or relying on a volatile load for synchronization.
#[derive(Default)]
struct Snapshot(Vec<usize>);

impl Snapshot {
    fn words(&mut self, start: usize, length: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        const CHUNK: usize = 8192;
        const WORD: usize = size_of::<usize>();
        let first = start.next_multiple_of(WORD);
        let count = (start + length).saturating_sub(first) / WORD;
        let mut word = 0;
        std::iter::from_fn(move || {
            if word == count {
                return None;
            }
            let index = word % CHUNK;
            if index == 0 {
                let part = (count - word).min(CHUNK);
                self.0.resize(part, 0);
                let bytes = part * WORD;
                let dst = libc::iovec {
                    iov_base: self.0.as_mut_ptr().cast(),
                    iov_len: bytes,
                };
                let src = libc::iovec {
                    iov_base: (first + word * WORD) as *mut libc::c_void,
                    iov_len: bytes,
                };
                // SAFETY: the kernel copies at most `bytes` into initialized
                // integers. `src` describes an address, not a Rust reference.
                let read = unsafe { libc::process_vm_readv(libc::getpid(), &dst, 1, &src, 1, 0) };
                assert_eq!(read, bytes as isize, "could not snapshot audio memory");
            }
            let offset = first - start + word * WORD;
            word += 1;
            Some((offset, self.0[index]))
        })
    }
}

fn search_private(what: &str, root: usize, length: usize) -> Option<String> {
    let private = blocks();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut waiting = vec![(root, length)];
    let mut snapshot = Snapshot::default();
    while let Some((start, length)) = waiting.pop() {
        for (offset, value) in snapshot.words(start, length) {
            if let Some((_, size)) = heap::block_at(value) {
                return Some(format!(
                    "{what} holds {size} bytes of shared memory, from offset {offset} of a {length}-byte block"
                ));
            }
            let own = private
                .range(..=value)
                .next_back()
                .filter(|(block, (size, _))| value < **block + size);
            if let Some((&block, &(size, _))) = own
                && seen.insert(block)
            {
                waiting.push((block, size));
            }
        }
    }
    None
}
