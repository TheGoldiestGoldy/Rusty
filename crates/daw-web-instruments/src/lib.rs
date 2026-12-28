// SPDX-License-Identifier: GPL-3.0-or-later
//! Rusty's seven native instruments for the website.
//!
//! `native` is the engine's own source, not a copy. This crate only supplies
//! what the engine normally provides around it: the instrument trait, the
//! recordings and a caller. `site/studio-instruments-worklet.js` is that
//! caller. All functions use plain numbers. A device or slot that doesn't exist
//! is ignored, and the functions that can fail say so with -1 or 0.
//!
//! Build it with `python3 scripts/build-site-instruments.py`.
// `native` brings the engine's unit tests, which need the rest of the engine
// and run there. `clippy --all-targets` still builds a test version of this
// crate, so that version is empty.
#![cfg(not(test))]

mod graph;
pub mod instruments;
#[path = "../../daw-engine/src/native/mod.rs"]
pub mod native;
pub mod native_samples;
mod process;
pub mod rack;

use native::NativeKind;
use rack::{Device, Rack};
use std::cell::RefCell;

thread_local! {
    static RACK: RefCell<Rack> = RefCell::default();
}

fn with<T: Default>(id: usize, act: impl FnOnce(&mut Device) -> T) -> T {
    let Some(device) = RACK.with_borrow_mut(|rack| rack.get(id).map(std::ptr::from_mut)) else {
        return T::default();
    };
    // SAFETY: the rack owns this Box until a control message frees it. Device
    // operations are synchronous and cannot reenter the rack. A trap leaves
    // the Box in the rack and no outstanding RefCell borrow.
    unsafe { act(&mut *device) }
}

/// `kind` is a position in [`NativeKind::ALL`]. Returns -1 when the kind, the
/// preset or its recordings are missing.
#[unsafe(no_mangle)]
pub extern "C" fn rusty_new(kind: usize, preset: usize, rate: u32) -> i32 {
    let Some(&kind) = NativeKind::ALL.get(kind) else {
        return -1;
    };
    let bank = match kind {
        NativeKind::Piano => native_samples::loaded(native_samples::PIANO),
        NativeKind::EPiano => native_samples::loaded(native_samples::EPIANO),
        _ => Some(&[][..]),
    };
    match bank.and_then(|_| Device::new(kind, preset, rate)) {
        Some(device) => RACK.with_borrow_mut(|rack| rack.add(device)) as i32,
        None => -1,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_free(id: usize) {
    RACK.with_borrow_mut(|rack| rack.remove(id));
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_left(id: usize) -> *const f32 {
    RACK.with_borrow_mut(|rack| rack.get(id).map_or(std::ptr::null(), |d| d.outputs().0))
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_right(id: usize) -> *const f32 {
    RACK.with_borrow_mut(|rack| rack.get(id).map_or(std::ptr::null(), |d| d.outputs().1))
}
/// Write up to [`rack::BLOCK`] frames to the two outputs.
#[unsafe(no_mangle)]
pub extern "C" fn rusty_render(id: usize, frames: usize) {
    with(id, |device| device.render(frames));
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_asleep(id: usize) -> i32 {
    with(id, |device| device.asleep().into())
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_note_on(id: usize, note: u8, velocity: u8) {
    with(id, |device| device.note_on(note, velocity));
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_note_off(id: usize, note: u8) -> i32 {
    with(id, |device| device.note_off(note).into())
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_release_all(id: usize) {
    with(id, Device::release_all);
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_silence(id: usize) {
    with(id, Device::silence);
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_param(id: usize, param: usize, value: f32) -> i32 {
    with(id, |device| device.set_param(param, value).into())
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_preset(id: usize, preset: usize) -> i32 {
    with(id, |device| device.set_preset(preset).into())
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_probe(id: usize, note: u8, velocity: u8) {
    with(id, |device| device.probe(note, velocity));
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_recording_capacity() -> usize {
    native_samples::CAPACITY
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_stage(bytes: usize) -> *mut u8 {
    native_samples::stage(bytes)
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_commit(slot: usize) -> i32 {
    native_samples::commit(slot).into()
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_share(slot: usize, from: usize) -> i32 {
    native_samples::share(slot, from).into()
}
#[unsafe(no_mangle)]
pub extern "C" fn rusty_correlation(region: usize, value: f32) {
    native_samples::set_correlation(region, value);
}
/// The next slot that a note missed, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn rusty_wanted() -> i32 {
    native_samples::take_wanted().map_or(-1, |slot| slot as i32)
}
