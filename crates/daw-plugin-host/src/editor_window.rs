// SPDX-License-Identifier: GPL-3.0-or-later
//! The X11 top-level window a plug-in editor is embedded into (launch 03).
//!
//! The worker owns this window on its main thread. It speaks X11 directly
//! (pure-Rust `x11rb`, no libxcb) so a native Wayland session runs it under
//! XWayland: most Linux plug-in editors are X11-only.
use std::ffi::{c_int, c_ulong, c_void};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicU32, Ordering};
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// What the window manager or the user did to the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    /// The title-bar close button (WM_DELETE_WINDOW).
    CloseRequested,
    /// The window was mapped (visible).
    Mapped,
    /// The window's client area is now this size.
    Resized(u32, u32),
}

/// Xlib's `XErrorEvent`.
#[repr(C)]
struct XErrorEvent {
    kind: c_int,
    display: *mut c_void,
    resource: c_ulong,
    serial: c_ulong,
    error: u8,
    request: u8,
    minor: u8,
}

type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut XErrorEvent) -> c_int;

unsafe extern "C" fn report_x_error(_: *mut c_void, event: *mut XErrorEvent) -> c_int {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    // A window that keeps making errors must not fill the log.
    if REPORTED.fetch_add(1, Ordering::Relaxed) < 8 {
        // SAFETY: Xlib passes an event that is valid for this call.
        let event = unsafe { &*event };
        crate::write_worker_error_best_effort(&format!(
            "Plugin window: X11 refused request {}.{} with error {}\n",
            event.request, event.minor, event.error
        ));
    }
    0
}

/// Keep the worker alive when the plug-in's window code makes a bad request.
///
/// Many editors use Xlib, which by default ends the whole process as soon as
/// the X server refuses one request, and the plug-in's audio goes with it.
/// Call this before a plug-in loads: one with its own handler then keeps it.
pub fn outlive_x_errors() {
    // SAFETY: loading Xlib runs no plug-in code. The symbol has this signature
    // in every Xlib, and the library is never unloaded, so the handler and the
    // function stay valid.
    unsafe {
        let library = libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_LAZY);
        if library.is_null() {
            // Without Xlib no plug-in can use it either.
            return;
        }
        let set = libc::dlsym(library, c"XSetErrorHandler".as_ptr());
        if !set.is_null() {
            let set: unsafe extern "C" fn(XErrorHandler) -> *mut c_void = std::mem::transmute(set);
            set(report_x_error);
        }
    }
}

/// Open an X11 connection. On a Wayland session without `DISPLAY`, try the
/// usual XWayland display.
pub fn connect() -> Result<RustConnection, String> {
    match x11rb::connect(None) {
        Ok((conn, _)) => Ok(conn),
        Err(first) if std::env::var_os("DISPLAY").is_none() => x11rb::connect(Some(":0"))
            .map(|(conn, _)| conn)
            .map_err(|_| format!("No X11 display: {first}")),
        Err(err) => Err(format!("No X11 display: {err}")),
    }
}

pub struct EditorWindow {
    conn: RustConnection,
    window: u32,
    wm_protocols: u32,
    wm_delete: u32,
    size: (u32, u32),
}

impl EditorWindow {
    /// Create (unmapped) a top-level window of `width` x `height`.
    pub fn create(title: &str, width: u32, height: u32, resizable: bool) -> Result<Self, String> {
        let conn = connect()?;
        let screen = conn
            .setup()
            .roots
            .first()
            .ok_or("X11 display has no screen")?
            .clone();
        let window = conn.generate_id().map_err(|e| e.to_string())?;
        let (width, height) = (width.clamp(1, 16_384), height.clamp(1, 16_384));
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            0,
            0,
            width as u16,
            height as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .background_pixel(screen.black_pixel)
                .event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .map_err(|e| e.to_string())?;
        let atom = |name: &[u8]| -> Result<u32, String> {
            Ok(conn
                .intern_atom(false, name)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?
                .atom)
        };
        let wm_protocols = atom(b"WM_PROTOCOLS")?;
        let wm_delete = atom(b"WM_DELETE_WINDOW")?;
        let net_wm_name = atom(b"_NET_WM_NAME")?;
        let utf8 = atom(b"UTF8_STRING")?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            wm_protocols,
            AtomEnum::ATOM,
            &[wm_delete],
        )
        .map_err(|e| e.to_string())?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            net_wm_name,
            utf8,
            title.as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"rusty-plugin\0Rusty\0",
        )
        .map_err(|e| e.to_string())?;
        let mut this = Self {
            conn,
            window,
            wm_protocols,
            wm_delete,
            size: (width, height),
        };
        this.set_resizable(resizable)?;
        this.conn.flush().map_err(|e| e.to_string())?;
        Ok(this)
    }

    /// The X11 window id the plug-in embeds into.
    pub fn id(&self) -> u32 {
        self.window
    }

    /// A fixed-size window gets equal min and max size hints.
    pub fn set_resizable(&mut self, resizable: bool) -> Result<(), String> {
        let mut hints = WmSizeHints::new();
        if !resizable {
            let size = (self.size.0 as i32, self.size.1 as i32);
            hints.min_size = Some(size);
            hints.max_size = Some(size);
        }
        hints
            .set_normal_hints(&self.conn, self.window)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn map(&self) -> Result<(), String> {
        self.conn
            .map_window(self.window)
            .map_err(|e| e.to_string())?;
        self.conn.flush().map_err(|e| e.to_string())
    }

    /// Resize the client area (a plug-in asked for it).
    pub fn resize(&mut self, width: u32, height: u32, resizable: bool) -> Result<(), String> {
        let (width, height) = (width.clamp(1, 16_384), height.clamp(1, 16_384));
        self.size = (width, height);
        if !resizable {
            self.set_resizable(false)?;
        }
        self.conn
            .configure_window(
                self.window,
                &ConfigureWindowAux::new().width(width).height(height),
            )
            .map_err(|e| e.to_string())?;
        self.conn.flush().map_err(|e| e.to_string())
    }

    /// Everything that arrived since the last call; never blocks.
    pub fn poll_events(&mut self) -> Result<Vec<WindowEvent>, String> {
        let mut out = Vec::new();
        while let Some(event) = self.conn.poll_for_event().map_err(|e| e.to_string())? {
            match event {
                Event::ClientMessage(message)
                    if message.type_ == self.wm_protocols
                        && message.format == 32
                        && message.data.as_data32()[0] == self.wm_delete =>
                {
                    out.push(WindowEvent::CloseRequested);
                }
                Event::MapNotify(map) if map.window == self.window => out.push(WindowEvent::Mapped),
                Event::ConfigureNotify(configure) if configure.window == self.window => {
                    let size = (u32::from(configure.width), u32::from(configure.height));
                    if size != self.size {
                        self.size = size;
                        out.push(WindowEvent::Resized(size.0, size.1));
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

impl AsRawFd for EditorWindow {
    fn as_raw_fd(&self) -> RawFd {
        self.conn.stream().as_raw_fd()
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}

/// The scale factor to offer a plug-in (`GDK_SCALE`, else 1).
pub fn scale_factor() -> f64 {
    std::env::var("GDK_SCALE")
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|scale| scale.is_finite() && (1.0..=4.0).contains(scale))
        .unwrap_or(1.0)
}
