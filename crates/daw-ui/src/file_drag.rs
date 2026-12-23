// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a file dragged from the desktop is over the window.
//!
//! winit 0.30 reports the dragged paths but drops the coordinates that XDND
//! sends with them. `XQueryPointer` is no substitute: under XWayland the
//! compositor owns the pointer during a drag, so X keeps its position from
//! before the drag. Xlib lets a client replace the converter for one event
//! type, so read the coordinates from the same messages winit handles.

use std::ffi::c_int;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use eframe::egui;
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use x11_dl::xlib;

type Convert =
    unsafe extern "C" fn(*mut xlib::Display, *mut xlib::XEvent, *mut xlib::xEvent) -> c_int;

static WINIT_CONVERTER: OnceLock<Convert> = OnceLock::new();
static POSITION_MESSAGE: AtomicU32 = AtomicU32::new(0);
/// The last XdndPosition as root coordinates, with `KNOWN` set once there is one.
static LAST_POSITION: AtomicU64 = AtomicU64::new(0);
const KNOWN: u64 = 1 << 32;

/// Start reading drag positions. Does nothing on native Wayland.
pub fn install(display: &impl HasDisplayHandle) {
    let Ok(handle) = display.display_handle() else {
        return;
    };
    let RawDisplayHandle::Xlib(handle) = handle.as_raw() else {
        return;
    };
    let (Some(display), Ok(xlib)) = (handle.display, xlib::Xlib::open()) else {
        return;
    };
    let display = display.as_ptr().cast::<xlib::Display>();
    // SAFETY: winit keeps this display open for the life of the process, and
    // reads events on this thread, so none is converted before the original
    // converter is stored. `convert` always hands the event on to it.
    unsafe {
        let atom = (xlib.XInternAtom)(display, c"XdndPosition".as_ptr(), xlib::False);
        POSITION_MESSAGE.store(atom as u32, Ordering::Relaxed);
        if let Some(previous) = (xlib.XESetWireToEvent)(display, xlib::ClientMessage, Some(convert))
        {
            let _ = WINIT_CONVERTER.set(previous);
        }
    }
}

/// Runs with the display locked, so it must not call Xlib.
unsafe extern "C" fn convert(
    display: *mut xlib::Display,
    event: *mut xlib::XEvent,
    wire: *mut xlib::xEvent,
) -> c_int {
    // SAFETY: a core protocol event is always 32 bytes.
    let bytes = unsafe { wire.cast::<[u8; 32]>().read_unaligned() };
    if let Some(packed) = drag_position(&bytes, POSITION_MESSAGE.load(Ordering::Relaxed)) {
        LAST_POSITION.store(KNOWN | u64::from(packed), Ordering::Relaxed);
    }
    match WINIT_CONVERTER.get() {
        // SAFETY: the converter Xlib had installed, with its own arguments.
        Some(previous) => unsafe { previous(display, event, wire) },
        None => 0,
    }
}

/// Packed root coordinates of an XdndPosition client message.
fn drag_position(wire: &[u8; 32], position_message: u32) -> Option<u32> {
    let word = |at: usize| u32::from_ne_bytes([wire[at], wire[at + 1], wire[at + 2], wire[at + 3]]);
    // The high bit of the type only says that another client sent the event.
    let client_message = c_int::from(wire[0] & 0x7f) == xlib::ClientMessage && wire[1] == 32;
    (client_message && position_message != 0 && word(8) == position_message).then(|| word(20))
}

/// Root coordinates are signed 16-bit halves: x above y.
fn unpack(packed: u32) -> egui::Pos2 {
    egui::pos2(
        f32::from((packed >> 16) as u16 as i16),
        f32::from(packed as u16 as i16),
    )
}

/// Position of the current or just finished file drag, in window points.
/// XDND sends a position before every drop, and a new drag cannot send one
/// before the frame that delivers the drop, so this is the release point.
pub fn position(ctx: &egui::Context) -> Option<egui::Pos2> {
    let last = LAST_POSITION.load(Ordering::Relaxed);
    if last & KNOWN == 0 {
        return None;
    }
    let window = ctx.input(|input| input.viewport().inner_rect)?;
    Some((unpack(last as u32).to_vec2() / ctx.pixels_per_point() - window.min.to_vec2()).to_pos2())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client_message(message: u32, x: i16, y: i16) -> [u8; 32] {
        let mut wire = [0; 32];
        wire[0] = 33 | 0x80;
        wire[1] = 32;
        wire[8..12].copy_from_slice(&message.to_ne_bytes());
        let packed = (u32::from(x as u16) << 16) | u32::from(y as u16);
        wire[20..24].copy_from_slice(&packed.to_ne_bytes());
        wire
    }

    #[test]
    fn only_drag_position_messages_carry_a_point() {
        let at = |wire: &[u8; 32]| drag_position(wire, 7).map(unpack);
        assert_eq!(
            at(&client_message(7, 2500, 500)),
            Some(egui::pos2(2500.0, 500.0))
        );
        assert_eq!(
            at(&client_message(7, -20, -3)),
            Some(egui::pos2(-20.0, -3.0))
        );
        assert_eq!(at(&client_message(8, 1, 1)), None, "another message");
        let mut motion = client_message(7, 1, 1);
        motion[0] = 6;
        assert_eq!(at(&motion), None, "another event type");
        assert_eq!(drag_position(&client_message(0, 1, 1), 0), None);
    }
}
