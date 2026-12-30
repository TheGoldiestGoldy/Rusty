// SPDX-License-Identifier: GPL-3.0-or-later
//! The recordings the native instruments play, as the browser delivers them.
//! `daw-engine` has its own module of this name with the embedded originals.
//!
//! Every recording is stored once and shared by all devices. Rusty Tines 73
//! has 75 regions, which arrive one at a time. Until a region is here, the
//! nearest velocity layer of the same key zone plays instead, and the missing
//! region is noted for the page to load.
use std::cell::Cell;
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
use std::cell::RefCell;
#[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
use std::sync::Mutex;
use std::sync::OnceLock;

const ZONES: usize = 15;
const LAYERS: usize = 5;
pub const REGIONS: usize = ZONES * LAYERS;
/// Slot numbers: the 75 Tines regions, softest layer first, then the two banks.
pub const PIANO: usize = REGIONS;
pub const EPIANO: usize = REGIONS + 1;
pub const SLOTS: usize = REGIONS + 2;

static LOADED: [OnceLock<&'static [u8]>; SLOTS] = [const { OnceLock::new() }; SLOTS];
static CORRELATIONS: [OnceLock<f32>; REGIONS] = [const { OnceLock::new() }; REGIONS];

// The shipped banks contain 85,137,846 unique decoded bytes. Reserve address
// space in zero-initialized WebAssembly memory; each upload touches only the
// pages that its pieces write. Warm voices never pay for a full Vec allocation
// or zero-fill when an additional velocity layer arrives.
pub(crate) const CAPACITY: usize = 82 << 20;
static mut PCM: [u8; CAPACITY] = [0; CAPACITY];

struct Upload {
    written: usize,
    end: usize,
}

impl Upload {
    const EMPTY: Self = Self { written: 0, end: 0 };
}

thread_local! {
    // One control port serializes uploads in this single-threaded WASM module.
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    static UPLOAD: RefCell<Upload> = const { RefCell::new(Upload::EMPTY) };
    static WANTED: Cell<u128> = const { Cell::new(0) };
}

#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
fn with_upload<T>(action: impl FnOnce(&mut Upload) -> T) -> T {
    UPLOAD.with_borrow_mut(action)
}

// Native builds can access the static bank from different threads.
#[cfg(not(all(target_arch = "wasm32", not(target_feature = "atomics"))))]
fn with_upload<T>(action: impl FnOnce(&mut Upload) -> T) -> T {
    static UPLOAD: Mutex<Upload> = Mutex::new(Upload::EMPTY);
    action(&mut UPLOAD.lock().unwrap())
}

/// Point at the unwritten end of the bank. The worklet control port writes one
/// recording at a time and publishes it only after every piece has arrived.
pub fn stage(bytes: usize) -> *mut u8 {
    with_upload(|upload| {
        let start = upload.written;
        upload.end = start;
        let Some(end) = start
            .checked_add(bytes)
            .filter(|&end| end > start && end <= CAPACITY)
        else {
            return std::ptr::null_mut();
        };
        upload.end = end;
        (&raw mut PCM).cast::<u8>().wrapping_add(start)
    })
}

/// Publish a completed recording. The committed prefix will never be written again.
pub fn commit(slot: usize) -> bool {
    with_upload(|upload| {
        let Some(place) = LOADED.get(slot).filter(|place| place.get().is_none()) else {
            return false;
        };
        let start = upload.written;
        let end = upload.end;
        if start == end {
            return false;
        }
        let bytes = (&raw const PCM).cast::<u8>().wrapping_add(start);
        // SAFETY: stage bounds this range within the initialized static array. The
        // control caller has finished writing and later uploads start at or after end.
        let bytes = unsafe { std::slice::from_raw_parts(bytes, end - start) };
        if place.set(bytes).is_err() {
            return false;
        }
        upload.written = end;
        true
    })
}

/// Upper key zones use one recording for two layers.
pub fn share(slot: usize, from: usize) -> bool {
    match (LOADED.get(slot), loaded(from)) {
        (Some(place), Some(bytes)) => place.set(bytes).is_ok(),
        _ => false,
    }
}

pub fn loaded(slot: usize) -> Option<&'static [u8]> {
    LOADED.get(slot)?.get().copied()
}

pub fn set_correlation(region: usize, value: f32) {
    if let Some(place) = CORRELATIONS.get(region) {
        // The page sends the same table again for a second context.
        let _ = place.set(value);
    }
}

/// The next region that a note asked for and that is still missing.
pub fn take_wanted() -> Option<usize> {
    let wanted = WANTED.take();
    let slot = (0..REGIONS).find(|&slot| wanted & (1 << slot) != 0 && loaded(slot).is_none())?;
    WANTED.set(wanted & (!1 << slot));
    Some(slot)
}

pub(crate) fn piano() -> &'static [u8] {
    loaded(PIANO).expect("the page loads PNO-1 first")
}

pub(crate) fn epiano() -> &'static [u8] {
    loaded(EPIANO).expect("the page loads EPN-1 first")
}

pub(crate) fn request_tines(zone: usize, layer: usize) {
    let slot = layer * ZONES + zone;
    if loaded(slot).is_none() {
        WANTED.set(WANTED.get() | 1 << slot);
    }
}

pub(crate) fn tines(zone: usize, layer: usize) -> &'static [u8] {
    let region = |layer: usize| loaded(layer * ZONES + zone);
    region(layer).unwrap_or_else(|| {
        request_tines(zone, layer);
        (0..LAYERS)
            .filter_map(|other| Some((other.abs_diff(layer), region(other)?)))
            .min_by_key(|(distance, _)| *distance)
            .map_or(&[], |(_, bytes)| bytes)
    })
}

pub(crate) fn tines_correlation(zone: usize, layer: usize) -> f32 {
    let region = layer * ZONES + zone;
    let above = (layer + 1).min(LAYERS - 1) * ZONES + zone;
    if loaded(region).is_none() || loaded(above).is_none() {
        let (here, there) = (tines(zone, layer), tines(zone, (layer + 1).min(LAYERS - 1)));
        if std::ptr::eq(here, there) {
            return 1.;
        }
    }
    CORRELATIONS[region].get().copied().unwrap_or(1.)
}

pub(crate) fn warm_tines() {}
