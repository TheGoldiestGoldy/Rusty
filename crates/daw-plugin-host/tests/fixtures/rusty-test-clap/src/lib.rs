// SPDX-License-Identifier: GPL-3.0-or-later
//! A tiny CLAP plug-in for Rusty's parameter tests. It is never shipped.
//!
//! - `Level` (id 7, -1..1): every output sample is the current Level, so a
//!   test can see exactly at which sample a parameter change landed.
//! - `Follower` (id 8): the plug-in itself sets it to `-Level` whenever
//!   Level changes and reports it as an output event: a change made inside
//!   the plug-in.
//! - `Hidden` (id 20) and `Mode` (id 21, stepped 0..3, not automatable)
//!   exercise the list flags and plug-in value text.
//!
//! State (save/load) holds Level, Follower and Mode. Bytes after those come
//! back unchanged in the next save, so a test can move a state of any size
//! through a worker. Mode 3 saves one byte more than it loaded. With
//! `RUSTY_TEST_CLAP_NO_STATE` set it has no state extension at all.
//! With `RUSTY_TEST_CLAP_GLIDE` set the output follows a changed Level in small
//! steps, as many plug-ins do against clicks. It starts at the Level it loaded.
//!
//! Editor (launch 03): an embedded X11 GUI that is one 320x200 child window.
//! `create` deliberately takes 50 ms, like a heavy real editor, so a test
//! can prove that opening a window never delays audio. A host timer polls the
//! window, and a mouse press in it is a gesture on Level. The editor asserts
//! CLAP's rules for its calls, so a host that breaks one loses its worker.
//!
//! `RUSTY_TEST_CLAP_WINDOW` names a folder. The plug-in makes a folder in it,
//! named after its process, that stands in for its window where there is no
//! display. See [`Window`].
#![allow(clippy::missing_safety_doc)]

use clap_sys::{
    entry::clap_plugin_entry,
    events::{
        CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE,
        CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
        CLAP_EVENT_PARAM_VALUE, clap_event_header, clap_event_midi, clap_event_note,
        clap_event_note_expression, clap_event_param_value, clap_input_events, clap_output_events,
    },
    ext::{
        audio_ports::{CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_plugin_audio_ports},
        gui::{
            CLAP_EXT_GUI, CLAP_WINDOW_API_X11, clap_gui_resize_hints, clap_host_gui,
            clap_plugin_gui, clap_window,
        },
        latency::{CLAP_EXT_LATENCY, clap_host_latency, clap_plugin_latency},
        note_ports::{
            CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI,
            clap_note_port_info, clap_plugin_note_ports,
        },
        params::{
            CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN,
            CLAP_PARAM_IS_STEPPED, clap_param_info, clap_plugin_params,
        },
        state::{CLAP_EXT_STATE, clap_plugin_state},
        timer_support::{
            CLAP_EXT_TIMER_SUPPORT, clap_host_timer_support, clap_plugin_timer_support,
        },
    },
    factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory},
    host::clap_host,
    id::clap_id,
    plugin::{clap_plugin, clap_plugin_descriptor},
    process::{CLAP_PROCESS_CONTINUE, clap_process, clap_process_status},
    stream::{clap_istream, clap_ostream},
    version::CLAP_VERSION,
};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub const PLUGIN_ID: &str = "org.rusty.test.dc-param";
pub const LATENCY_ID: &str = "org.rusty.test.dynamic-latency";
pub const SIDECHAIN_ID: &str = "org.rusty.test.sidechain";
pub const LEVEL: u32 = 7;
pub const FOLLOWER: u32 = 8;
pub const HIDDEN: u32 = 20;
pub const MODE: u32 = 21;

const ID: &CStr = c"org.rusty.test.dc-param";

struct SyncPtr<T>(T);
// SAFETY: the wrapped values are immutable static C data.
unsafe impl<T> Sync for SyncPtr<T> {}

static FEATURES: SyncPtr<[*const c_char; 3]> =
    SyncPtr([c"audio-effect".as_ptr(), c"instrument".as_ptr(), null()]);

static DESCRIPTOR: SyncPtr<clap_plugin_descriptor> = SyncPtr(clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: ID.as_ptr(),
    name: c"Rusty DC Param".as_ptr(),
    vendor: c"Rusty tests".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"Outputs its Level parameter as DC.".as_ptr(),
    features: FEATURES.0.as_ptr(),
});

static SIDECHAIN_FEATURES: SyncPtr<[*const c_char; 2]> =
    SyncPtr([c"audio-effect".as_ptr(), null()]);

static SIDECHAIN_DESCRIPTOR: SyncPtr<clap_plugin_descriptor> = SyncPtr(clap_plugin_descriptor {
    id: c"org.rusty.test.sidechain".as_ptr(),
    name: c"Rusty Sidechain".as_ptr(),
    description: c"Outputs main input plus twice the second input.".as_ptr(),
    features: SIDECHAIN_FEATURES.0.as_ptr(),
    ..DESCRIPTOR.0
});

static AUDIO_PORTS_EXT: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(audio_port_count),
    get: Some(audio_port_info),
};

unsafe extern "C" fn audio_port_count(_: *const clap_plugin, is_input: bool) -> u32 {
    if is_input { 2 } else { 1 }
}

unsafe extern "C" fn audio_port_info(
    _: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    if index >= unsafe { audio_port_count(std::ptr::null(), is_input) } {
        return false;
    }
    // SAFETY: the host supplies a writable, correctly sized info record.
    let info = unsafe { &mut *info };
    info.id = index;
    info.flags = if index == 0 {
        clap_sys::ext::audio_ports::CLAP_AUDIO_PORT_IS_MAIN
    } else {
        0
    };
    info.channel_count = 2;
    info.port_type = clap_sys::ext::audio_ports::CLAP_PORT_STEREO.as_ptr();
    info.in_place_pair = clap_sys::id::CLAP_INVALID_ID;
    let name = if is_input {
        if index == 0 { c"Main In" } else { c"Key In" }
    } else {
        c"Out"
    };
    for (slot, byte) in name.to_bytes_with_nul().iter().enumerate() {
        info.name[slot] = *byte as c_char;
    }
    true
}

static LATENCY_FEATURES: SyncPtr<[*const c_char; 2]> = SyncPtr([c"audio-effect".as_ptr(), null()]);

static LATENCY_DESCRIPTOR: SyncPtr<clap_plugin_descriptor> = SyncPtr(clap_plugin_descriptor {
    id: c"org.rusty.test.dynamic-latency".as_ptr(),
    name: c"Rusty Dynamic Latency".as_ptr(),
    description: c"Changes its input delay from 0 to 256 samples and back.".as_ptr(),
    features: LATENCY_FEATURES.0.as_ptr(),
    ..DESCRIPTOR.0
});

struct DynamicDelay {
    owner: std::thread::ThreadId,
    host: *const clap_host,
    input: [[f32; 2]; 256],
    cursor: usize,
    requested: u32,
    active: u32,
}

impl DynamicDelay {
    unsafe fn process(&mut self, process: &clap_process) {
        let input = unsafe { &*process.audio_inputs };
        let output = unsafe { &*process.audio_outputs };
        for frame in 0..process.frames_count as usize {
            let at = self.cursor % self.input.len();
            for channel in 0..2 {
                let sample = unsafe { *(*input.data32.add(channel)).add(frame) };
                let delayed = std::mem::replace(&mut self.input[at][channel], sample);
                unsafe {
                    *(*output.data32.add(channel)).add(frame) =
                        if self.active == 0 { sample } else { delayed }
                };
            }
            self.cursor += 1;
        }
        let latency = match self.cursor {
            2048 => 256,
            4096 => 0,
            _ => return,
        };
        self.requested = latency;
        unsafe { (*self.host).request_restart.unwrap()(self.host) };
    }
}

unsafe extern "C" fn get_latency(plugin: *const clap_plugin) -> u32 {
    let delay = unsafe { this(plugin) }.delay.as_ref().unwrap();
    assert_eq!(delay.owner, std::thread::current().id());
    delay.active
}

static LATENCY_EXT: clap_plugin_latency = clap_plugin_latency {
    get: Some(get_latency),
};

#[derive(Default)]
struct State {
    level: f64,
    follower: f64,
    hidden: f64,
    mode: f64,
}

impl State {
    fn get(&self, id: u32) -> Option<f64> {
        match id {
            LEVEL => Some(self.level),
            FOLLOWER => Some(self.follower),
            HIDDEN => Some(self.hidden),
            MODE => Some(self.mode),
            _ => None,
        }
    }

    /// Apply one input event; returns the Follower change to report.
    fn apply(&mut self, event: &clap_event_param_value) -> Option<f64> {
        let value = event.value;
        match event.param_id {
            LEVEL => {
                self.level = value.clamp(-1.0, 1.0);
                self.follower = -self.level;
                Some(self.follower)
            }
            FOLLOWER => {
                self.follower = value.clamp(-1.0, 1.0);
                None
            }
            HIDDEN => {
                self.hidden = value.clamp(0.0, 1.0);
                None
            }
            MODE => {
                self.mode = value.round().clamp(0.0, 3.0);
                None
            }
            _ => None,
        }
    }
}

/// How the editor closes itself, once, when a test asks for it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SelfClose {
    /// `closed(false)` when shown: the host still destroys the GUI.
    HostDestroys,
    /// `closed(true)` when shown: the GUI is gone and the host only answers.
    AlreadyDestroyed,
    /// `closed(true)` on a mouse press, then a busy main thread, so that a
    /// close command from the host waits behind it.
    WhileHostCloses,
}

/// The editor: an X11 connection and the child window in Rusty's window.
#[derive(Default)]
struct Gui {
    self_close: Option<SelfClose>,
    /// `closed(true)` was sent, and the host owes exactly one `destroy`.
    awaiting_destroy_ack: bool,
    owner: Option<std::thread::ThreadId>,
    timer: Option<clap_id>,
    conn: Option<x11rb::rust_connection::RustConnection>,
    child: Option<u32>,
}

impl Gui {
    fn release_window(&mut self, host: *const clap_host) {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;

        if let Some(timer) = self.timer.take() {
            // SAFETY: the host that registered this timer is alive, and this is its main thread.
            unsafe {
                let timers: *const clap_host_timer_support =
                    host_extension(host, CLAP_EXT_TIMER_SUPPORT);
                assert!((*timers).unregister_timer.unwrap()(host, timer));
            }
        }
        if let (Some(conn), Some(child)) = (self.conn.as_ref(), self.child.take()) {
            let _ = conn.destroy_window(child);
            let _ = conn.flush();
        }
        self.conn = None;
    }
}

/// What the mouse did in `Window` since the last block.
#[derive(Default)]
struct Moved {
    level: Option<f64>,
    end: bool,
    click: bool,
    preset: bool,
    follower: Option<f64>,
}

/// The plug-in's own window without a display: a test turns Level through
/// files in `folder`. Like many real editors it keeps a turned knob to itself
/// until the next `process`, and asks the host for one.
///
/// - `turn`: the mouse moved. It holds Level values, of which the next block
///   takes the last, and `end` where the mouse button is let go. The first
///   value begins the gesture. With `click` the button was down and up again
///   before the next block, which then holds the value of Level alone, without
///   a gesture, as LSP's plug-ins do it. `f` and a value turns Follower in
///   the same way, after any end of the gesture on Level. `preset` sets both to
///   the last Level value without a gesture, and with `says` the plug-in calls
///   `mark_dirty` for it. `h` and a number changes what the state holds behind
///   its three values: no parameter moves and the plug-in does not say so. The
///   file goes once the window has asked for a block.
/// - `asks`: while it exists, the window asks for a block at every tick.
/// - `slow`: while it exists, a block takes 300 ms, unless the song plays: Rusty
///   drops a plug-in that is late then, and blocks can still be on their way
///   when Stop returns.
/// - `count`: the window writes into `blocks` how many blocks ran and how many
///   of them were playing, then removes `count`.
/// - `saves`: the plug-in adds a byte each time it is asked for its state.
/// - `silent`: while it exists, for two seconds at most, no answer to that comes.
/// - `empty`: while it exists, the answer is an empty state.
/// - `restless`: while it exists, every tick changes the state and says so.
struct Window {
    folder: std::path::PathBuf,
    /// The host's timer for `tick`. Zero until `init`.
    timer: AtomicU32,
    /// What the next block takes.
    moved: std::sync::Mutex<Moved>,
    dragging: AtomicBool,
    blocks: AtomicU64,
    playing: AtomicU64,
    ticks: AtomicU64,
}

impl Window {
    /// Main thread, every 10 ms. Returns what the state holds behind its three
    /// values from now on, if that changed.
    fn tick(&self, host: *const clap_host) -> Option<Vec<u8>> {
        let turn = self.folder.join("turn");
        let steps = std::fs::read_to_string(&turn).ok();
        let mut waiting = false;
        let mut says = false;
        let mut hidden = None;
        let ticks = self.ticks.fetch_add(1, Ordering::AcqRel);
        if self.folder.join("restless").exists() {
            says = true;
            hidden = Some(ticks.to_le_bytes().to_vec());
        }
        if let Ok(mut moved) = self.moved.lock() {
            for step in steps.iter().flat_map(|text| text.split_whitespace()) {
                match step {
                    "end" => moved.end = true,
                    "click" => moved.click = true,
                    "preset" => moved.preset = true,
                    "says" => says = true,
                    _ if step.starts_with('h') => {
                        hidden = step[1..].parse().ok().map(|byte: u8| vec![byte]);
                    }
                    _ => match step.strip_prefix('f') {
                        Some(follower) => moved.follower = follower.parse().ok(),
                        None => moved.level = step.parse().ok(),
                    },
                }
            }
            waiting = moved.level.is_some() || moved.end || moved.follower.is_some();
        }
        if waiting || self.folder.join("asks").exists() {
            // SAFETY: the host is alive, and any thread may ask for a block.
            unsafe { (*host).request_process.unwrap()(host) };
        }
        if says {
            // SAFETY: the host is alive, and this is its main thread.
            unsafe {
                let state: *const clap_sys::ext::state::clap_host_state =
                    host_extension(host, CLAP_EXT_STATE);
                (*state).mark_dirty.unwrap()(host);
            }
        }
        if steps.is_some() {
            let _ = std::fs::remove_file(turn);
        }
        let count = self.folder.join("count");
        if count.exists() {
            let blocks = self.blocks.load(Ordering::Acquire);
            let playing = self.playing.load(Ordering::Acquire);
            let part = self.folder.join("blocks.part");
            if std::fs::write(&part, format!("{blocks} {playing}")).is_ok()
                && std::fs::rename(part, self.folder.join("blocks")).is_ok()
            {
                let _ = std::fs::remove_file(count);
            }
        }
        hidden
    }

    /// Main thread: Rusty asks for the state. Whether it gets one.
    fn saving(&self) -> bool {
        use std::io::Write;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.folder.join("saves"));
        let _ = log.and_then(|mut log| log.write_all(b"1"));
        let asked = std::time::Instant::now();
        while self.folder.join("silent").exists() {
            if asked.elapsed() >= std::time::Duration::from_secs(2) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    }

    /// Audio thread: one block, which takes what the window did since the last.
    fn block(&self, process: &clap_process, state: &mut State) {
        use clap_sys::events::*;
        self.blocks.fetch_add(1, Ordering::AcqRel);
        // SAFETY: the host's transport, when it gives one, is valid for the call.
        if unsafe { process.transport.as_ref() }
            .is_some_and(|transport| transport.flags & CLAP_TRANSPORT_IS_PLAYING != 0)
        {
            self.playing.fetch_add(1, Ordering::AcqRel);
        } else if self.folder.join("slow").exists() {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let Ok(moved) = self
            .moved
            .try_lock()
            .map(|mut moved| std::mem::take(&mut *moved))
        else {
            return;
        };
        if let Some(level) = moved.level {
            let quiet = moved.click || moved.preset;
            if !quiet && !self.dragging.swap(true, Ordering::AcqRel) {
                push_gesture(process.out_events, CLAP_EVENT_PARAM_GESTURE_BEGIN);
            }
            state.level = level.clamp(-1.0, 1.0);
            state.follower = if moved.preset { level } else { -level };
            // SAFETY: the host's output list is valid for the call.
            unsafe { push_value(process.out_events, 0, LEVEL, state.level) };
            if !moved.click {
                // SAFETY: as above.
                unsafe { push_value(process.out_events, 0, FOLLOWER, state.follower) };
            }
        }
        if moved.end && self.dragging.swap(false, Ordering::AcqRel) {
            push_gesture(process.out_events, CLAP_EVENT_PARAM_GESTURE_END);
        }
        if let Some(follower) = moved.follower {
            state.follower = follower;
            // SAFETY: as above.
            unsafe { push_value(process.out_events, 0, FOLLOWER, follower) };
        }
    }
}

/// The host's table for `id`, null when the host has none.
///
/// # Safety
/// `host` is the live host and `T` is the table that `id` names.
unsafe fn host_extension<T>(host: *const clap_host, id: &CStr) -> *const T {
    // SAFETY: the caller keeps the contract above.
    unsafe { (*host).get_extension.unwrap()(host, id.as_ptr()).cast() }
}

struct Plugin {
    raw: clap_plugin,
    state: State,
    gui: Gui,
    delay: Option<DynamicDelay>,
    transport_and_callbacks: bool,
    raw_midi: bool,
    note_events: bool,
    midi_log: Vec<(u32, u16, [u8; 3])>,
    note_log: Vec<NoteLogRecord>,
    host: *const clap_host,
    /// Whether a gesture on Level is due. The GUI sets it on the main thread.
    gesture_due: AtomicBool,
    /// What the loaded state held after its three values.
    extra_state: Vec<u8>,
    tail: u32,
    /// True for the sidechain test class: output is main + 2 x key.
    sidechain: bool,
    window: Option<Window>,
    /// The sample played last, with `RUSTY_TEST_CLAP_GLIDE` set.
    glide: Option<Option<f64>>,
}

#[derive(Clone, Copy)]
struct NoteLogRecord {
    time: u32,
    kind: u32,
    note_id: i32,
    port_index: i16,
    channel: i16,
    key: i16,
    expression_id: i32,
    value: f64,
}

unsafe fn this<'a>(plugin: *const clap_plugin) -> &'a mut Plugin {
    // SAFETY: `plugin_data` points at the boxed Plugin made in create_plugin.
    unsafe { &mut *((*plugin).plugin_data as *mut Plugin) }
}

/// Visit the param-value events of an input list, in order.
unsafe fn param_events(
    list: *const clap_input_events,
    mut visit: impl FnMut(&clap_event_param_value),
) {
    // SAFETY: the host gives a valid list for the duration of the call.
    let list = unsafe { &*list };
    let (Some(size), Some(get)) = (list.size, list.get) else {
        return;
    };
    // SAFETY: as above; events are read only when they are param values.
    for index in 0..unsafe { size(list) } {
        let header = unsafe { get(list, index) };
        if header.is_null() {
            continue;
        }
        let header = unsafe { &*header };
        if header.space_id == CLAP_CORE_EVENT_SPACE_ID && header.type_ == CLAP_EVENT_PARAM_VALUE {
            visit(unsafe {
                &*(header as *const clap_event_header as *const clap_event_param_value)
            });
        }
    }
}

static NOTE_PORTS_EXT: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(note_ports_count),
    get: Some(note_ports_get),
};

unsafe extern "C" fn note_ports_count(_: *const clap_plugin, is_input: bool) -> u32 {
    u32::from(is_input)
}

unsafe extern "C" fn note_ports_get(
    plugin: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if !is_input || index != 0 {
        return false;
    }
    let note_events = unsafe { this(plugin) }.note_events;
    // SAFETY: the host passes a writable note port info record.
    let info = unsafe { &mut *info };
    info.id = 0;
    let dialect = if note_events {
        CLAP_NOTE_DIALECT_CLAP
    } else {
        CLAP_NOTE_DIALECT_MIDI
    };
    info.supported_dialects = dialect;
    info.preferred_dialect = dialect;
    info.name = [0; clap_sys::string_sizes::CLAP_NAME_SIZE];
    for (slot, byte) in b"MIDI In".iter().enumerate() {
        info.name[slot] = *byte as c_char;
    }
    true
}

/// Append every raw MIDI event in input order, including offsets and port.
unsafe fn raw_midi_events(list: *const clap_input_events, out: &mut Vec<(u32, u16, [u8; 3])>) {
    // SAFETY: the host gives a valid input list for the duration of process().
    let list = unsafe { &*list };
    let (Some(size), Some(get)) = (list.size, list.get) else {
        return;
    };
    for index in 0..unsafe { size(list) } {
        let header = unsafe { get(list, index) };
        if header.is_null() {
            continue;
        }
        let header = unsafe { &*header };
        if header.space_id == CLAP_CORE_EVENT_SPACE_ID && header.type_ == CLAP_EVENT_MIDI {
            let event = unsafe { &*(header as *const clap_event_header as *const clap_event_midi) };
            out.push((header.time, event.port_index, event.data));
        }
    }
}

/// Append every CLAP note/expression event in input order, including offsets and target.
unsafe fn note_events(list: *const clap_input_events, out: &mut Vec<NoteLogRecord>) {
    // SAFETY: the host gives a valid input list for the duration of process().
    let list = unsafe { &*list };
    let (Some(size), Some(get)) = (list.size, list.get) else {
        return;
    };
    for index in 0..unsafe { size(list) } {
        let header = unsafe { get(list, index) };
        if header.is_null() {
            continue;
        }
        let header = unsafe { &*header };
        if header.space_id != CLAP_CORE_EVENT_SPACE_ID {
            continue;
        }
        match header.type_ {
            CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => {
                let event =
                    unsafe { &*(header as *const clap_event_header as *const clap_event_note) };
                out.push(NoteLogRecord {
                    time: header.time,
                    kind: u32::from(header.type_),
                    note_id: event.note_id,
                    port_index: event.port_index,
                    channel: event.channel,
                    key: event.key,
                    expression_id: -1,
                    value: event.velocity,
                });
            }
            CLAP_EVENT_NOTE_EXPRESSION => {
                let event = unsafe {
                    &*(header as *const clap_event_header as *const clap_event_note_expression)
                };
                out.push(NoteLogRecord {
                    time: header.time,
                    kind: u32::from(header.type_),
                    note_id: event.note_id,
                    port_index: event.port_index,
                    channel: event.channel,
                    key: event.key,
                    expression_id: event.expression_id,
                    value: event.value,
                });
            }
            _ => {}
        }
    }
}

unsafe fn push_value(out: *const clap_output_events, time: u32, id: u32, value: f64) {
    let event = clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: id,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    };
    // SAFETY: the host gives a valid output list for the call.
    let out = unsafe { &*out };
    if let Some(push) = out.try_push {
        unsafe { push(out, &event.header) };
    }
}

unsafe extern "C" fn init(plugin: *const clap_plugin) -> bool {
    // SAFETY: this fixture runs only in the worker and receives its live host table.
    unsafe {
        let plugin = this(plugin);
        if plugin.transport_and_callbacks {
            let host = plugin.host;
            let ext = (*host).get_extension.unwrap();
            let state =
                ext(host, CLAP_EXT_STATE.as_ptr()).cast::<clap_sys::ext::state::clap_host_state>();
            let params = ext(host, CLAP_EXT_PARAMS.as_ptr())
                .cast::<clap_sys::ext::params::clap_host_params>();
            assert!(!state.is_null() && !params.is_null());
            (*state).mark_dirty.unwrap()(host);
            (*params).rescan.unwrap()(host, clap_sys::ext::params::CLAP_PARAM_RESCAN_INFO);
            (*params).request_flush.unwrap()(host);
            plugin.gesture_due.store(true, Ordering::Release);
        }
        if let Some(window) = &plugin.window {
            let timers: *const clap_host_timer_support =
                host_extension(plugin.host, CLAP_EXT_TIMER_SUPPORT);
            let mut timer = 0;
            assert!((*timers).register_timer.unwrap()(
                plugin.host,
                10,
                &mut timer
            ));
            window.timer.store(timer, Ordering::Release);
        }
    }
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    // SAFETY: created by Box::into_raw in create_plugin, destroyed once.
    drop(unsafe { Box::from_raw((*plugin).plugin_data as *mut Plugin) });
}

unsafe extern "C" fn activate(plugin: *const clap_plugin, _: f64, _: u32, _: u32) -> bool {
    if let Some(delay) = &mut unsafe { this(plugin) }.delay {
        assert_eq!(delay.owner, std::thread::current().id());
        if delay.active != delay.requested {
            delay.active = delay.requested;
            // CLAP requires this notification from inside activate.
            unsafe {
                let ext =
                    (*delay.host).get_extension.unwrap()(delay.host, CLAP_EXT_LATENCY.as_ptr())
                        .cast::<clap_host_latency>();
                assert!(!ext.is_null());
                (*ext).changed.unwrap()(delay.host);
            }
        }
    }
    true
}
unsafe extern "C" fn deactivate(_: *const clap_plugin) {}
unsafe extern "C" fn start_processing(_: *const clap_plugin) -> bool {
    std::env::var_os("RUSTY_TEST_CLAP_REJECT_START").is_none()
}
unsafe extern "C" fn stop_processing(_: *const clap_plugin) {}
unsafe extern "C" fn reset(_: *const clap_plugin) {}
unsafe extern "C" fn on_main_thread(plugin: *const clap_plugin) {
    // SAFETY: the instance is live. Only the main thread accesses the GUI;
    // process borrows the separate audio fields. The host pointer is immutable.
    let (host, was_destroyed) = unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        let host = (*instance).host;
        let gui = &mut (*instance).gui;
        let was_destroyed = match gui.self_close {
            Some(SelfClose::HostDestroys) => false,
            Some(SelfClose::AlreadyDestroyed) => true,
            Some(SelfClose::WhileHostCloses) | None => return,
        };
        gui.self_close = None;
        if was_destroyed {
            gui.release_window(host);
            gui.awaiting_destroy_ack = true;
        }
        (host, was_destroyed)
    };
    // SAFETY: the extension remains valid for the live host and the GUI borrow
    // has ended before the call into the host.
    unsafe {
        let ext =
            (*host).get_extension.unwrap()(host, CLAP_EXT_GUI.as_ptr()).cast::<clap_host_gui>();
        assert!(!ext.is_null());
        (*ext).closed.unwrap()(host, was_destroyed);
    }
}

unsafe extern "C" fn process(
    plugin: *const clap_plugin,
    process: *const clap_process,
) -> clap_process_status {
    // SAFETY: the host supplies a live instance and process. The audio
    // callback borrows only its own mutable fields, leaving GUI state to
    // the main thread. The copied mode flags and host pointer are immutable.
    let fields = unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        (
            &mut (*instance).delay,
            (*instance).sidechain,
            (*instance).transport_and_callbacks,
            &mut (*instance).tail,
            (*instance).host,
            (*instance).raw_midi,
            &mut (*instance).midi_log,
            (*instance).note_events,
            &mut (*instance).note_log,
            &mut (*instance).state,
            &(*instance).gesture_due,
            &(*instance).window,
            &mut (*instance).glide,
            &*process,
        )
    };
    let (
        delay,
        sidechain,
        transport,
        tail,
        host,
        raw_midi,
        midi_log,
        has_notes,
        note_log,
        state,
        gesture_due,
        window,
        glide,
        process,
    ) = fields;
    if let Some(delay) = delay {
        // SAFETY: this fixture mode supplies stereo f32 input and output buffers.
        unsafe { delay.process(process) };
        return CLAP_PROCESS_CONTINUE;
    }
    if sidechain {
        // Two separately tagged inputs: main and key. The output is a
        // distinguishable sum so a test can prove which port carried which
        // signal (and that feedback was rejected before it got here).
        // SAFETY: the host supplies the announced input buffers and one output.
        unsafe {
            let inputs = std::slice::from_raw_parts(
                process.audio_inputs,
                process.audio_inputs_count as usize,
            );
            let output = &*process.audio_outputs;
            for frame in 0..process.frames_count as usize {
                for channel in 0..2 {
                    let main = if inputs.is_empty() || inputs[0].data32.is_null() {
                        0.0
                    } else {
                        *(*inputs[0].data32.add(channel)).add(frame)
                    };
                    let key = if inputs.len() < 2 || inputs[1].data32.is_null() {
                        0.0
                    } else {
                        *(*inputs[1].data32.add(channel)).add(frame)
                    };
                    let value = main + 2.0 * key;
                    *(*output.data32.add(channel)).add(frame) =
                        if value.is_finite() { value } else { 0.0 };
                }
            }
        }
        return CLAP_PROCESS_CONTINUE;
    }
    if transport {
        use clap_sys::events::*;
        // SAFETY: the live worker provides the transport and both output buffers.
        unsafe {
            let transport = &*process.transport;
            let beats = |value| value as f64 / clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64;
            let flag = |bit| f32::from(transport.flags & bit != 0);
            let values = [
                transport.tempo as f32 / 100.0,
                beats(transport.song_pos_beats) as f32 / 16.0,
                beats(transport.song_pos_seconds) as f32,
                beats(transport.bar_start) as f32 / 16.0,
                beats(transport.loop_start_beats) as f32 / 16.0,
                beats(transport.loop_end_beats) as f32 / 16.0,
                transport.tsig_num as f32 / 16.0,
                transport.tsig_denom as f32 / 16.0,
                flag(CLAP_TRANSPORT_IS_PLAYING),
                flag(CLAP_TRANSPORT_IS_RECORDING),
                flag(CLAP_TRANSPORT_IS_LOOP_ACTIVE),
            ];
            let buffer = &*process.audio_outputs;
            for channel in 0..buffer.channel_count as usize {
                let samples = std::slice::from_raw_parts_mut(
                    *buffer.data32.add(channel),
                    process.frames_count as usize,
                );
                samples.fill(0.0);
                samples[..values.len()].copy_from_slice(&values);
            }
            if *tail == 0 {
                use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_host_tail};
                *tail = 256;
                let ext = (*host).get_extension.unwrap()(host, CLAP_EXT_TAIL.as_ptr())
                    .cast::<clap_host_tail>();
                assert!(!ext.is_null());
                (*ext).changed.unwrap()(host);
            }
        }
        return CLAP_PROCESS_CONTINUE;
    }
    push_due_gesture(process.out_events, gesture_due);
    if let Some(window) = window {
        window.block(process, state);
    }
    let mut events = Vec::new();
    unsafe { param_events(process.in_events, |event| events.push(*event)) };
    if raw_midi {
        unsafe { raw_midi_events(process.in_events, midi_log) };
    }
    if has_notes {
        unsafe { note_events(process.in_events, note_log) };
    }
    if let Some(played) = glide {
        played.get_or_insert(state.level);
    }
    let mut next = 0;
    let frames = process.frames_count as usize;
    let outputs = if process.audio_outputs_count > 0 && !process.audio_outputs.is_null() {
        Some(unsafe { &*process.audio_outputs })
    } else {
        None
    };
    for frame in 0..frames {
        while next < events.len() && events[next].header.time as usize <= frame {
            if let Some(follower) = state.apply(&events[next]) {
                unsafe {
                    push_value(
                        process.out_events,
                        events[next].header.time,
                        FOLLOWER,
                        follower,
                    )
                };
            }
            next += 1;
        }
        let level = match glide {
            Some(Some(played)) => {
                *played += (state.level - *played).clamp(-0.01, 0.01);
                *played
            }
            _ => state.level,
        };
        if let Some(buffer) = outputs
            && !buffer.data32.is_null()
        {
            for channel in 0..buffer.channel_count as usize {
                // SAFETY: the host provides `channel_count` buffers of `frames`.
                let samples = unsafe { *buffer.data32.add(channel) };
                if !samples.is_null() {
                    unsafe { *samples.add(frame) = level as f32 };
                }
            }
        }
    }
    while next < events.len() {
        if let Some(follower) = state.apply(&events[next]) {
            unsafe {
                push_value(
                    process.out_events,
                    events[next].header.time,
                    FOLLOWER,
                    follower,
                )
            };
        }
        next += 1;
    }
    CLAP_PROCESS_CONTINUE
}

const PARAMS: [(u32, &CStr, f64, f64, u32); 4] = [
    (LEVEL, c"Level", -1.0, 1.0, CLAP_PARAM_IS_AUTOMATABLE),
    (FOLLOWER, c"Follower", -1.0, 1.0, CLAP_PARAM_IS_AUTOMATABLE),
    (
        HIDDEN,
        c"Hidden",
        0.0,
        1.0,
        CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN,
    ),
    (MODE, c"Mode", 0.0, 3.0, CLAP_PARAM_IS_STEPPED),
];

unsafe extern "C" fn params_count(_: *const clap_plugin) -> u32 {
    PARAMS.len() as u32
}

unsafe extern "C" fn params_info(
    _: *const clap_plugin,
    index: u32,
    out: *mut clap_param_info,
) -> bool {
    let Some(&(id, name, min, max, flags)) = PARAMS.get(index as usize) else {
        return false;
    };
    // SAFETY: the host passes a writable info struct.
    let out = unsafe { &mut *out };
    out.id = id;
    out.flags = flags;
    out.cookie = std::ptr::null_mut();
    out.name = [0; 256];
    for (slot, byte) in out.name.iter_mut().zip(name.to_bytes()) {
        *slot = *byte as c_char;
    }
    out.module = [0; 1024];
    for (slot, byte) in out.module.iter_mut().zip(b"Test/Group") {
        *slot = *byte as c_char;
    }
    out.min_value = min;
    out.max_value = max;
    out.default_value = 0.0;
    true
}

unsafe extern "C" fn params_value(plugin: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    // SAFETY: valid plugin and out pointer.
    match unsafe { this(plugin) }.state.get(id) {
        Some(value) => {
            unsafe { *out = value };
            true
        }
        None => false,
    }
}

unsafe extern "C" fn params_text(
    _: *const clap_plugin,
    id: clap_id,
    value: f64,
    out: *mut c_char,
    capacity: u32,
) -> bool {
    let text = match id {
        LEVEL => format!("{value:.2} V"),
        FOLLOWER => format!("{value:.2} F"),
        MODE => format!("Mode {}", value.round() as i64),
        HIDDEN => format!("{value:.1}"),
        _ => return false,
    };
    let bytes = text.as_bytes();
    let len = bytes.len().min(capacity.saturating_sub(1) as usize);
    // SAFETY: the host gives `capacity` writable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, len);
        *out.add(len) = 0;
    }
    true
}

unsafe extern "C" fn params_from_text(
    _: *const clap_plugin,
    _: clap_id,
    _: *const c_char,
    _: *mut f64,
) -> bool {
    false
}

/// Report a waiting gesture on Level. The host takes it from `process` while
/// audio runs and from `flush` otherwise.
fn push_due_gesture(output: *const clap_output_events, due: &AtomicBool) {
    use clap_sys::events::*;
    if !due.swap(false, Ordering::AcqRel) {
        return;
    }
    for type_ in [CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END] {
        push_gesture(output, type_);
    }
}

/// The begin or the end of a gesture on Level.
fn push_gesture(output: *const clap_output_events, type_: u16) {
    let event = clap_sys::events::clap_event_param_gesture {
        header: clap_event_header {
            size: std::mem::size_of::<clap_sys::events::clap_event_param_gesture>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        },
        param_id: LEVEL,
    };
    // SAFETY: the host's list is valid for this call, and its callback
    // consumes the event before returning.
    unsafe {
        (*output).try_push.unwrap()(output, &event.header);
    }
}

unsafe extern "C" fn params_flush(
    plugin: *const clap_plugin,
    input: *const clap_input_events,
    output: *const clap_output_events,
) {
    // SAFETY: the instance and event lists are valid for the call. The audio
    // thread may be the caller, so this borrows no field of the GUI.
    let (state, gesture_due) = unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        (&mut (*instance).state, &(*instance).gesture_due)
    };
    push_due_gesture(output, gesture_due);
    unsafe {
        param_events(input, |event| {
            if let Some(follower) = state.apply(event) {
                push_value(output, 0, FOLLOWER, follower);
            }
        })
    };
}

static PARAMS_EXT: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

unsafe extern "C" fn state_save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    if let Some(log) = std::env::var_os("RUSTY_TEST_CLAP_STATE_ATTEMPTS") {
        use std::io::Write;
        if std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .and_then(|mut log| log.write_all(b"1"))
            .is_err()
        {
            return false;
        }
    }
    if let Some(directory) = std::env::var_os("RUSTY_TEST_CLAP_STATE_GATE") {
        let directory = std::path::PathBuf::from(directory);
        if directory.join("hold").exists() {
            if std::fs::write(directory.join("entered"), b"").is_err() {
                return false;
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while directory.join("hold").exists() {
                if std::time::Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
    // SAFETY: valid plugin and stream for the call.
    let plugin = unsafe { this(plugin) };
    if let Some(window) = &plugin.window {
        if !window.saving() {
            return false;
        }
        if window.folder.join("empty").exists() {
            return true;
        }
    }
    let state = &plugin.state;
    let mut bytes = Vec::with_capacity(24 + if plugin.raw_midi { 4 } else { 0 });
    for value in [state.level, state.follower, state.mode] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    if plugin.raw_midi {
        bytes.extend_from_slice(&(plugin.midi_log.len() as u32).to_le_bytes());
        for (time, port, data) in &plugin.midi_log {
            bytes.extend_from_slice(&time.to_le_bytes());
            bytes.extend_from_slice(&port.to_le_bytes());
            bytes.extend_from_slice(data);
            bytes.extend_from_slice(&[0_u8; 3]);
        }
    }
    if plugin.note_events {
        bytes.extend_from_slice(&(plugin.note_log.len() as u32).to_le_bytes());
        for record in &plugin.note_log {
            bytes.extend_from_slice(&record.time.to_le_bytes());
            bytes.extend_from_slice(&record.kind.to_le_bytes());
            bytes.extend_from_slice(&record.note_id.to_le_bytes());
            bytes.extend_from_slice(&record.port_index.to_le_bytes());
            bytes.extend_from_slice(&record.channel.to_le_bytes());
            bytes.extend_from_slice(&record.key.to_le_bytes());
            bytes.extend_from_slice(&[0_u8; 2]);
            bytes.extend_from_slice(&record.expression_id.to_le_bytes());
            bytes.extend_from_slice(&record.value.to_le_bytes());
        }
    }
    if !plugin.raw_midi && !plugin.note_events {
        bytes.extend_from_slice(&plugin.extra_state);
        if state.mode == 3.0 {
            bytes.push(0);
        }
    }
    if std::env::var_os("RUSTY_TEST_CLAP_LARGE_STATE").is_some() && !plugin.raw_midi {
        bytes.resize(128 * 1024, 0);
    }
    let stream = unsafe { &*stream };
    let Some(write) = stream.write else {
        return false;
    };
    let mut sent = 0;
    while sent < bytes.len() {
        let wrote = unsafe {
            write(
                stream,
                bytes[sent..].as_ptr() as *const c_void,
                (bytes.len() - sent) as u64,
            )
        };
        if wrote <= 0 {
            return false;
        }
        sent += wrote as usize;
    }
    true
}

unsafe extern "C" fn state_load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    // SAFETY: valid plugin and stream for the call.
    let stream = unsafe { &*stream };
    let Some(read) = stream.read else {
        return false;
    };
    let mut bytes = Vec::new();
    let mut part = [0_u8; 4096];
    loop {
        // SAFETY: `part` is writable for its whole length during the call.
        let count = unsafe { read(stream, part.as_mut_ptr() as *mut c_void, part.len() as u64) };
        match usize::try_from(count) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&part[..count]),
            Err(_) => return false,
        }
    }
    // Refuse a cut-off state before changing anything.
    if bytes.len() < 24 {
        return false;
    }
    let value = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight"));
    // SAFETY: state is loaded on the main thread before audio starts.
    let plugin = unsafe { this(plugin) };
    plugin.state.level = value(0);
    plugin.state.follower = value(8);
    plugin.state.mode = value(16);
    plugin.extra_state = bytes.split_off(24);
    true
}

static STATE_EXT: clap_plugin_state = clap_plugin_state {
    save: Some(state_save),
    load: Some(state_load),
};

pub const GUI_WIDTH: u32 = 320;
pub const GUI_HEIGHT: u32 = 200;

unsafe extern "C" fn gui_is_api_supported(
    _: *const clap_plugin,
    api: *const c_char,
    is_floating: bool,
) -> bool {
    // SAFETY: the host passes a NUL-terminated API name.
    !is_floating && unsafe { CStr::from_ptr(api) } == CLAP_WINDOW_API_X11
}

unsafe extern "C" fn gui_preferred_api(
    _: *const clap_plugin,
    api: *mut *const c_char,
    is_floating: *mut bool,
) -> bool {
    // SAFETY: the host passes valid out pointers.
    unsafe {
        *api = CLAP_WINDOW_API_X11.as_ptr();
        *is_floating = false;
    }
    true
}

unsafe extern "C" fn gui_create(
    plugin: *const clap_plugin,
    api: *const c_char,
    is_floating: bool,
) -> bool {
    if !unsafe { gui_is_api_supported(plugin, api, is_floating) } {
        return false;
    }
    // A heavy editor takes a while to build.
    std::thread::sleep(std::time::Duration::from_millis(50));
    let Ok((conn, _)) = x11rb::connect(None) else {
        return false;
    };
    // SAFETY: this live instance's GUI state is main-thread only.
    let (gui, host) = unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        (&mut (*instance).gui, (*instance).host)
    };
    assert!(
        gui.conn.is_none() && !gui.awaiting_destroy_ack,
        "previous editor destruction was not acknowledged"
    );
    gui.conn = Some(conn);
    gui.owner = Some(std::thread::current().id());
    // SAFETY: the host is alive, and `timer` is writable for the call.
    unsafe {
        let timers: *const clap_host_timer_support = host_extension(host, CLAP_EXT_TIMER_SUPPORT);
        let mut timer = 0;
        if !timers.is_null() && (*timers).register_timer.unwrap()(host, 10, &mut timer) {
            gui.timer = Some(timer);
        }
    }
    true
}

static TIMER_EXT: clap_plugin_timer_support = clap_plugin_timer_support {
    on_timer: Some(on_timer),
};

unsafe extern "C" fn on_timer(plugin: *const clap_plugin, timer: clap_id) {
    use x11rb::connection::Connection;
    // SAFETY: the instance is live and only the main thread, which this
    // asserts, touches the GUI. The host pointer never changes.
    let (gui, gesture_due, host, window) = unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        (
            &mut (*instance).gui,
            &(*instance).gesture_due,
            (*instance).host,
            &(*instance).window,
        )
    };
    if let Some(window) = window
        && window.timer.load(Ordering::Acquire) == timer
    {
        if let Some(hidden) = window.tick(host) {
            // SAFETY: only the main thread, which this is, reads or writes it.
            unsafe { (*(*plugin).plugin_data.cast::<Plugin>()).extra_state = hidden };
        }
        return;
    }
    assert_eq!(gui.owner, Some(std::thread::current().id()));
    assert_eq!(
        gui.timer,
        Some(timer),
        "a timer fired after its editor closed"
    );
    let mut pressed = false;
    if let Some(conn) = gui.conn.as_ref() {
        while let Ok(Some(event)) = conn.poll_for_event() {
            pressed |= matches!(event, x11rb::protocol::Event::ButtonPress(_));
        }
    }
    if !pressed {
        return;
    }
    if gui.self_close == Some(SelfClose::WhileHostCloses) {
        gui.self_close = None;
        gui.release_window(host);
        gui.awaiting_destroy_ack = true;
        // SAFETY: the host is alive, and `closed` may be called on any thread.
        unsafe {
            let ext: *const clap_host_gui = host_extension(host, CLAP_EXT_GUI);
            (*ext).closed.unwrap()(host, true);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        return;
    }
    gesture_due.store(true, Ordering::Release);
    // SAFETY: the host is alive, and a flush may be requested on any thread
    // but the audio thread.
    unsafe {
        let params: *const clap_sys::ext::params::clap_host_params =
            host_extension(host, CLAP_EXT_PARAMS);
        (*params).request_flush.unwrap()(host);
    }
}

unsafe extern "C" fn gui_destroy(plugin: *const clap_plugin) {
    // SAFETY: this live instance's GUI state is main-thread only.
    let (gui, host) = unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        (&mut (*instance).gui, (*instance).host)
    };
    assert_eq!(gui.owner, Some(std::thread::current().id()));
    assert!(
        gui.conn.is_some() || gui.awaiting_destroy_ack,
        "the editor was destroyed twice"
    );
    gui.awaiting_destroy_ack = false;
    gui.release_window(host);
    if std::env::var_os("RUSTY_TEST_CLAP_GUI_X_ERROR").is_some() {
        make_an_x_error();
    }
}

/// Ask the X server for something it refuses, through Xlib as most real
/// editors do. Xlib's own error handler ends the process.
fn make_an_x_error() {
    use std::ffi::{c_int, c_ulong};
    unsafe extern "C" {
        fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    // SAFETY: the symbols have these signatures in Xlib, the display stays
    // open until the last call, and nothing here is used after it.
    unsafe {
        const RTLD_LAZY: c_int = 1;
        let xlib = dlopen(c"libX11.so.6".as_ptr(), RTLD_LAZY);
        assert!(!xlib.is_null(), "this test needs libX11.so.6");
        let symbol = |name: &CStr| {
            let symbol = dlsym(xlib, name.as_ptr());
            assert!(!symbol.is_null(), "{name:?}");
            symbol
        };
        let open: unsafe extern "C" fn(*const c_char) -> *mut c_void =
            std::mem::transmute(symbol(c"XOpenDisplay"));
        let destroy: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int =
            std::mem::transmute(symbol(c"XDestroyWindow"));
        let close: unsafe extern "C" fn(*mut c_void) -> c_int =
            std::mem::transmute(symbol(c"XCloseDisplay"));
        let display = open(null());
        assert!(!display.is_null());
        // No window has this id. Closing waits for the server's answer.
        destroy(display, 1);
        close(display);
    }
}

unsafe extern "C" fn gui_set_scale(_: *const clap_plugin, _: f64) -> bool {
    false
}

unsafe extern "C" fn gui_get_size(
    _: *const clap_plugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    // SAFETY: the host passes valid out pointers.
    unsafe {
        *width = GUI_WIDTH;
        *height = GUI_HEIGHT;
    }
    true
}

unsafe extern "C" fn gui_can_resize(_: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn gui_resize_hints(
    _: *const clap_plugin,
    _: *mut clap_gui_resize_hints,
) -> bool {
    false
}

unsafe extern "C" fn gui_adjust_size(_: *const clap_plugin, _: *mut u32, _: *mut u32) -> bool {
    false
}

unsafe extern "C" fn gui_set_size(_: *const clap_plugin, width: u32, height: u32) -> bool {
    width == GUI_WIDTH && height == GUI_HEIGHT
}

unsafe extern "C" fn gui_set_parent(
    plugin: *const clap_plugin,
    window: *const clap_window,
) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass};
    // SAFETY: this live instance's GUI state is main-thread only.
    let gui = unsafe { &mut (*(*plugin).plugin_data.cast::<Plugin>()).gui };
    // SAFETY: the host supplies a live X11 window for this call.
    let parent = unsafe { (*window).specific.x11 } as u32;
    let Some(conn) = gui.conn.as_ref() else {
        return false;
    };
    let Ok(child) = conn.generate_id() else {
        return false;
    };
    let made = conn
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            child,
            parent,
            0,
            0,
            GUI_WIDTH as u16,
            GUI_HEIGHT as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )
        .is_ok()
        && conn.map_window(child).is_ok()
        && conn.flush().is_ok();
    if made {
        gui.child = Some(child);
    }
    made
}

unsafe extern "C" fn gui_set_transient(_: *const clap_plugin, _: *const clap_window) -> bool {
    false
}

unsafe extern "C" fn gui_suggest_title(_: *const clap_plugin, _: *const c_char) {}

unsafe extern "C" fn gui_show(plugin: *const clap_plugin) -> bool {
    // SAFETY: the live plug-in and host are valid during gui.show on the main thread.
    unsafe {
        let instance = (*plugin).plugin_data.cast::<Plugin>();
        if (*instance).gui.self_close.is_some() {
            let host = (*instance).host;
            (*host).request_callback.unwrap()(host);
        }
    }
    true
}

unsafe extern "C" fn gui_hide(plugin: *const clap_plugin) -> bool {
    // SAFETY: this live instance's GUI state is main-thread only.
    let gui = unsafe { &(*(*plugin).plugin_data.cast::<Plugin>()).gui };
    assert!(
        !gui.awaiting_destroy_ack,
        "a destroyed editor was hidden instead of acknowledged"
    );
    true
}

static GUI_EXT: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(gui_is_api_supported),
    get_preferred_api: Some(gui_preferred_api),
    create: Some(gui_create),
    destroy: Some(gui_destroy),
    set_scale: Some(gui_set_scale),
    get_size: Some(gui_get_size),
    can_resize: Some(gui_can_resize),
    get_resize_hints: Some(gui_resize_hints),
    adjust_size: Some(gui_adjust_size),
    set_size: Some(gui_set_size),
    set_parent: Some(gui_set_parent),
    set_transient: Some(gui_set_transient),
    suggest_title: Some(gui_suggest_title),
    show: Some(gui_show),
    hide: Some(gui_hide),
};

unsafe extern "C" fn get_tail(plugin: *const clap_plugin) -> u32 {
    // SAFETY: called for the fixture's live instance.
    unsafe { this(plugin) }.tail
}

static TAIL_EXT: clap_sys::ext::tail::clap_plugin_tail = clap_sys::ext::tail::clap_plugin_tail {
    get: Some(get_tail),
};

unsafe extern "C" fn get_extension(plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_PARAMS {
        &PARAMS_EXT as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE && std::env::var_os("RUSTY_TEST_CLAP_NO_STATE").is_none() {
        &STATE_EXT as *const _ as *const c_void
    } else if id == CLAP_EXT_GUI {
        &GUI_EXT as *const _ as *const c_void
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        &TIMER_EXT as *const _ as *const c_void
    } else if id == clap_sys::ext::tail::CLAP_EXT_TAIL {
        (&TAIL_EXT as *const clap_sys::ext::tail::clap_plugin_tail).cast()
    } else if id == CLAP_EXT_LATENCY && unsafe { (*plugin).desc } == &LATENCY_DESCRIPTOR.0 {
        &LATENCY_EXT as *const _ as *const c_void
    } else if id == CLAP_EXT_NOTE_PORTS
        && unsafe {
            let note = this(plugin);
            note.raw_midi || note.note_events
        }
    {
        &NOTE_PORTS_EXT as *const _ as *const c_void
    } else if id == CLAP_EXT_AUDIO_PORTS && unsafe { (*plugin).desc } == &SIDECHAIN_DESCRIPTOR.0 {
        &AUDIO_PORTS_EXT as *const _ as *const c_void
    } else {
        null()
    }
}

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    3
}

unsafe extern "C" fn factory_descriptor(
    _: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    match index {
        0 => &DESCRIPTOR.0,
        1 => &LATENCY_DESCRIPTOR.0,
        2 => &SIDECHAIN_DESCRIPTOR.0,
        _ => null(),
    }
}

unsafe extern "C" fn factory_create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    // SAFETY: the host passes a NUL-terminated id.
    let (descriptor, delay, sidechain) = match unsafe { CStr::from_ptr(id) } {
        id if id == ID => (&DESCRIPTOR.0, None, false),
        id if id.to_bytes() == SIDECHAIN_ID.as_bytes() => (&SIDECHAIN_DESCRIPTOR.0, None, true),
        id if id.to_bytes() == LATENCY_ID.as_bytes() => (
            &LATENCY_DESCRIPTOR.0,
            Some(DynamicDelay {
                owner: std::thread::current().id(),
                host,
                input: [[0.0; 2]; 256],
                cursor: 0,
                requested: 0,
                active: 0,
            }),
            false,
        ),
        _ => return null(),
    };
    let self_close = match std::env::var("RUSTY_TEST_CLAP_GUI_SELF_CLOSE").as_deref() {
        Ok("host-destroys") => Some(SelfClose::HostDestroys),
        Ok("already-destroyed") => Some(SelfClose::AlreadyDestroyed),
        Ok("while-host-closes") => Some(SelfClose::WhileHostCloses),
        _ => None,
    };
    let plugin = Box::into_raw(Box::new(Plugin {
        raw: clap_plugin {
            desc: descriptor,
            plugin_data: std::ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(on_main_thread),
        },
        state: State::default(),
        gui: Gui {
            self_close,
            ..Gui::default()
        },
        delay,
        transport_and_callbacks: std::env::var_os("RUSTY_TEST_CLAP_TRANSPORT").is_some(),
        raw_midi: std::env::var_os("RUSTY_TEST_CLAP_RAW_MIDI").is_some(),
        note_events: std::env::var_os("RUSTY_TEST_CLAP_NOTE_EVENTS").is_some(),
        midi_log: Vec::with_capacity(16 * 1024),
        note_log: Vec::with_capacity(1024),
        host,
        gesture_due: AtomicBool::new(false),
        extra_state: Vec::new(),
        tail: 0,
        sidechain,
        window: std::env::var_os("RUSTY_TEST_CLAP_WINDOW").map(|folder| Window {
            folder: {
                let folder = std::path::Path::new(&folder).join(std::process::id().to_string());
                std::fs::create_dir_all(&folder).unwrap();
                folder
            },
            timer: AtomicU32::new(0),
            moved: Default::default(),
            dragging: AtomicBool::new(false),
            blocks: AtomicU64::new(0),
            playing: AtomicU64::new(0),
            ticks: AtomicU64::new(0),
        }),
        glide: std::env::var_os("RUSTY_TEST_CLAP_GLIDE").map(|_| None),
    }));
    // SAFETY: `plugin` was just allocated; `raw` is its first field's address.
    unsafe {
        (*plugin).raw.plugin_data = plugin as *mut c_void;
        &(*plugin).raw
    }
}

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};

/// Try what the lines of `RUSTY_TEST_CLAP_PROBE` name ("read /path") and write
/// "read /path: ok" or the error to `RUSTY_TEST_CLAP_PROBE_REPORT`. This runs
/// as the bundle loads, the earliest that plug-in code can act.
fn probe() {
    use std::{fs, io::Write, net, os::unix::fs::PermissionsExt, os::unix::net::UnixStream};
    let (Ok(probes), Some(report)) = (
        std::env::var("RUSTY_TEST_CLAP_PROBE"),
        std::env::var_os("RUSTY_TEST_CLAP_PROBE_REPORT"),
    ) else {
        return;
    };
    let mut lines = String::new();
    for line in probes.lines() {
        let (what, target) = line.split_once(' ').unwrap();
        let done = match what {
            "read" => fs::read(target).map(drop),
            "write" => fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(target)
                .and_then(|mut file| file.write_all(b"plug-in")),
            "remove" => fs::remove_file(target),
            "folder" => fs::create_dir(target),
            "list" => fs::read_dir(target).map(drop),
            "chmod" => fs::set_permissions(target, fs::Permissions::from_mode(0o640)),
            "tcp" => net::TcpStream::connect(target).map(drop),
            "listen" => net::TcpListener::bind(target).map(drop),
            "udp" => net::UdpSocket::bind((net::Ipv4Addr::LOCALHOST, 0))
                .and_then(|socket| socket.send_to(b"plug-in", target))
                .map(drop),
            "unix" => UnixStream::connect(target).map(drop),
            "child" => std::process::Command::new("cat")
                .arg(target)
                .output()
                .and_then(|done| match done.status.success() {
                    true => Ok(()),
                    false => Err(std::io::ErrorKind::PermissionDenied.into()),
                }),
            _ => panic!("unknown probe {what}"),
        };
        let result = match done {
            Ok(()) => "ok".to_owned(),
            Err(error) => format!("{:?}", error.kind()),
        };
        lines += &format!("{line}: {result}\n");
    }
    fs::write(report, lines).unwrap();
}

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    probe();
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_factory(id: *const c_char) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated id.
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const _ as *const c_void
    } else {
        null()
    }
}

#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
#[used]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_factory),
};
