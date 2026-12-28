// SPDX-License-Identifier: GPL-3.0-or-later
//! The recordings the native instruments play, as the browser delivers them.
//! `daw-engine` has its own module of this name with the embedded originals.
//!
//! Every recording is stored once and shared by all devices. Rusty Tines 73
//! has 75 regions, which arrive one at a time. Until a region is here, the
//! nearest velocity layer of the same key zone plays instead, and the missing
//! region is noted for the page to load.
use std::cell::{Cell, RefCell};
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

thread_local! {
    /// The recording the page is writing.
    static STAGING: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static WANTED: Cell<u128> = const { Cell::new(0) };
}

/// Make room for a recording and say where its bytes go.
pub fn stage(bytes: usize) -> *mut u8 {
    STAGING.with_borrow_mut(|staging| {
        *staging = vec![0; bytes];
        staging.as_mut_ptr()
    })
}

/// Keep the staged recording for good.
pub fn commit(slot: usize) -> bool {
    let bytes = STAGING.take();
    if bytes.is_empty() || !LOADED.get(slot).is_some_and(|place| place.get().is_none()) {
        return false;
    }
    LOADED[slot].set(bytes.leak()).is_ok()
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
