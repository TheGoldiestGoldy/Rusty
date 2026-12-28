// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds what the engine process could not read. Tests only.
//!
//! A clip, a table or a list that was built outside [`super::shared`] works
//! as long as everything runs in one process, so an ordinary test never
//! notices. With `RUSTY_SHARED_AUDIT` set, each hand-over to the audio
//! callback follows every pointer from there. One that leads to memory of the
//! app alone, or to a static that may change, fails the test.
//!
//! The search knows no types: a number that happens to look like an address
//! counts as a pointer. In practice only pointers do.

use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
};

use super::heap;

const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Blocks in the app's own memory: start, length and where they came from.
static PRIVATE: Mutex<BTreeMap<usize, (usize, u32)>> = Mutex::new(BTreeMap::new());
/// Memory reachable from the callback that it never touches.
static APP_ONLY: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());
/// Where the program is loaded, to name a static with `addr2line` or `nm`.
static LOADED: OnceLock<usize> = OnceLock::new();
/// Writable statics of the program.
static STATICS: OnceLock<Vec<(usize, usize)>> = OnceLock::new();
/// Call stacks of private blocks of the size in `RUSTY_SHARED_AUDIT_SIZE`.
static STACKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static TRACED: OnceLock<Option<usize>> = OnceLock::new();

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

fn on() -> bool {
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
                let _ = STATICS.set(writable_statics());
                STATE.store(ON, Ordering::Relaxed);
            }
            on
        }
    }
}

/// The program's own writable sections, from `/proc/self/maps`.
fn writable_statics() -> Vec<(usize, usize)> {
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
        if ours && let Some((start, _)) = range.split_once('-') {
            LOADED.get_or_init(|| usize::from_str_radix(start, 16).unwrap_or(0));
        }
        // The zeroed statics follow the file's own part without a name.
        if access.starts_with("rw") && (ours || (after_program && named.is_none())) {
            let mut ends = range
                .split('-')
                .filter_map(|end| usize::from_str_radix(end, 16).ok());
            if let (Some(start), Some(end)) = (ends.next(), ends.next()) {
                found.push((start, end));
            }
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
        lock(&PRIVATE).insert(block as usize, (size, stack));
    });
}

pub(super) fn freed(block: *mut u8) {
    if INSIDE.get() || !on() {
        return;
    }
    heap::private(|| lock(&PRIVATE).remove(&(block as usize)));
}

/// Say that the audio callback never touches `data`, although a pointer from
/// there leads to it.
pub(super) fn app_only(start: usize, length: usize) {
    if on() {
        heap::private(|| lock(&APP_ONLY).insert(start, length));
    }
}

/// Follow every pointer from `length` bytes at `root`, which `what` names.
///
/// # Panics
/// When one leads out of shared memory.
pub(super) fn check(what: &str, root: usize, length: usize) {
    if !on() {
        return;
    }
    report(heap::private(|| search(what, root, length)));
}

/// Follow every pointer from `length` bytes at `root`, which `what` names and
/// the engine process must not be able to reach.
///
/// # Panics
/// When one leads into shared memory.
pub(super) fn check_private(what: &str, root: usize, length: usize) {
    if on() {
        report(heap::private(|| search_private(what, root, length)));
    }
}

fn report(report: Option<String>) {
    if let Some(report) = report {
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
    let private = lock(&PRIVATE);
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

fn search(what: &str, root: usize, length: usize) -> Option<String> {
    let app_only = lock(&APP_ONLY).clone();
    let skipped = |address: usize| {
        app_only
            .range(..=address)
            .next_back()
            .is_some_and(|(start, length)| address < start + length)
    };
    let statics = STATICS.get()?;
    let private = lock(&PRIVATE);
    let mut seen: HashSet<usize> = HashSet::new();
    let mut from: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut waiting = vec![(root, length)];
    let mut snapshot = Snapshot::default();
    let mut found: Vec<(usize, usize, String)> = Vec::new();
    let first_private = private
        .first_key_value()
        .map_or(usize::MAX, |(&first, _)| first);
    let last_private = private
        .last_key_value()
        .map_or(0, |(&last, &(size, _))| last + size);
    while let Some((start, length)) = waiting.pop() {
        for (offset, value) in snapshot.words(start, length) {
            if skipped(start + offset) {
                continue;
            }
            if let Some((block, size)) = heap::block_at(value) {
                if seen.insert(block) {
                    from.insert(block, (start, offset));
                    waiting.push((block, size));
                }
                continue;
            }
            let own = (first_private..last_private)
                .contains(&value)
                .then(|| {
                    private
                        .range(..=value)
                        .next_back()
                        .filter(|(block, (size, _))| value < **block + size)
                })
                .flatten();
            let place = if let Some((block, (size, stack))) = own {
                let mut place = format!("{size} bytes of the app, {} in", value - block);
                if let Some(stack) = (*stack as usize).checked_sub(1) {
                    let _ = write!(place, "\n{}", lock(&STACKS)[stack]);
                }
                place
            } else if statics
                .iter()
                .any(|&(start, end)| (start..end).contains(&value))
            {
                format!(
                    "a static that may change, at {:#x} of the program",
                    value - LOADED.get().copied().unwrap_or(0)
                )
            } else {
                continue;
            };
            found.push((start, offset, place));
        }
    }
    drop(private);
    if found.is_empty() {
        return None;
    }
    let mut report = format!("{what} holds {} pointers out of shared memory", found.len());
    let mut told = HashSet::new();
    let distinct = found.iter().filter(|(_, _, place)| told.insert(place));
    for (block, offset, place) in distinct.take(12) {
        let _ = write!(report, "\n  to {place}\n    from offset {offset}");
        let mut at = *block;
        for _ in 0..8 {
            let size = heap::block_at(at).map_or(length, |(_, size)| size);
            let _ = write!(report, " of a {size}-byte block");
            let Some(&(parent, offset)) = from.get(&at) else {
                break;
            };
            let _ = write!(report, ", from offset {offset}");
            at = parent;
        }
    }
    Some(report)
}
