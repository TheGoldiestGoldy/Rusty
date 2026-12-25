// SPDX-License-Identifier: GPL-3.0-or-later
//! LV2 world, port model and isolated instance for the plug-in worker
//! (launch 290).
//!
//! This module is compiled only into `daw-plugin-host`; the UI process never
//! links Lilv or loads plug-in code. Discovery and processing both run inside
//! the supervised child, so a crashing bundle can only fail its own worker.
use crate::lv2_state::{self, PathFeatures, StateDir, StateEntry};
use crate::lv2_sys as sys;
use daw_engine::live_plugin::{LIVE_BLOCK, LIVE_MIDI_CAPACITY, LiveMidiEvent, PluginTransport};
use daw_engine::plugin_params::{PluginParamInfo, flags as param_flags};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const LV2_BLOCK: usize = LIVE_BLOCK;
/// One global panic becomes a channel-mode message on each of 16 channels.
const PANIC_MIDI_EVENTS: usize = 16;
/// LV2 atom bodies are padded to 8 bytes; every MIDI message fits in 3.
const ATOM_BODY_PAD: usize = 8;
/// `LV2_Atom_Event` header plus the padded 3-byte MIDI body.
const ATOM_MIDI_EVENT_BYTES: usize = std::mem::size_of::<sys::LV2_Atom_Event>() + ATOM_BODY_PAD;
/// Transport object body: blank id + position type (8 bytes), then four
/// key/context/size/type/value properties with 8-byte padded values.
const ATOM_TRANSPORT_PROPERTIES: usize = 4;
const ATOM_TRANSPORT_OBJECT_BYTES: usize = 8 + ATOM_TRANSPORT_PROPERTIES * (16 + ATOM_BODY_PAD);
const ATOM_TRANSPORT_EVENT_BYTES: usize =
    std::mem::size_of::<sys::LV2_Atom_Event>() + ATOM_TRANSPORT_OBJECT_BYTES;
/// A full protocol packet can expand every event to 16 raw MIDI messages.
const ATOM_MAX_EXPANDED_EVENTS: usize = LIVE_MIDI_CAPACITY * PANIC_MIDI_EVENTS;
const ATOM_MAX_INPUT_BYTES: usize = std::mem::size_of::<sys::LV2_Atom_Sequence>()
    + ATOM_TRANSPORT_EVENT_BYTES
    + ATOM_MAX_EXPANDED_EVENTS * ATOM_MIDI_EVENT_BYTES;
/// One atom port's storage: enough for the worst-case expansion of a full
/// 4096-event protocol packet plus the transport object, and bounded so a
/// plug-in cannot make the host allocate per block.
pub const ATOM_BYTES: usize = (ATOM_MAX_INPUT_BYTES + 64 + 7) & !7;
const _: () = assert!(
    ATOM_BYTES >= ATOM_MAX_INPUT_BYTES,
    "LV2 atom storage must hold the maximum protocol packet expansion"
);
const WORK_QUEUE: usize = 64;
const WORK_MESSAGE_BYTES: usize = 8 * 1024;

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn node_string(node: *const sys::LilvNode) -> String {
    if node.is_null() {
        return String::new();
    }
    // SAFETY: a non-null LilvNode returned by Lilv is valid for this call.
    let raw = unsafe { sys::lilv_node_as_string(node) };
    if raw.is_null() {
        return String::new();
    }
    // SAFETY: Lilv returns a NUL-terminated string owned by the node.
    unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}

fn owned_node_string(node: *mut sys::LilvNode) -> String {
    if node.is_null() {
        return String::new();
    }
    let text = node_string(node);
    // SAFETY: the node was returned to the caller and is not shared.
    unsafe { sys::lilv_node_free(node) };
    text
}

fn cstring(text: &str) -> Result<CString, String> {
    CString::new(text).map_err(|_| "LV2 URI contains an interior NUL".to_string())
}

fn bundle_file_uri(world: *mut sys::LilvWorld, path: &Path) -> Result<*mut sys::LilvNode, String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("LV2 bundle {} is unavailable: {e}", path.display()))?;
    // Lilv resolves a bundle's relative rdfs:seeAlso against the URI. A
    // directory URI must end in '/' or the model points outside the bundle.
    let mut bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    bytes.push(b'/');
    let cpath = CString::new(bytes)
        .map_err(|_| format!("LV2 path contains an interior NUL: {}", path.display()))?;
    // SAFETY: world is live and cpath is NUL-terminated; NULL host means local.
    let node = unsafe { sys::lilv_new_file_uri(world, ptr::null(), cpath.as_ptr()) };
    if node.is_null() {
        return Err(format!(
            "Could not form a file URI for LV2 bundle {}",
            path.display()
        ));
    }
    Ok(node)
}

// ---------------------------------------------------------------------------
// URID map / unmap
// ---------------------------------------------------------------------------

#[derive(Default)]
struct UridMapper {
    next: u32,
    to_id: HashMap<String, u32>,
    to_uri: HashMap<u32, CString>,
}

#[repr(C)]
struct FeatureUridMap {
    map: sys::LV2_URID_Map,
    unmap: sys::LV2_URID_Unmap,
    state: Mutex<UridMapper>,
}

// SAFETY: the map/unmap callbacks serialize access through the mutex.
unsafe extern "C" fn urid_map(handle: *mut c_void, uri: *const c_char) -> sys::LV2_URID {
    if handle.is_null() || uri.is_null() {
        return 0;
    }
    // SAFETY: `handle` points at a live FeatureUridMap supplied by this host.
    let map = unsafe { &*(handle.cast::<FeatureUridMap>()) };
    // SAFETY: uri is a NUL-terminated string owned by the caller for the call.
    let uri = unsafe { CStr::from_ptr(uri) }
        .to_string_lossy()
        .into_owned();
    let Ok(mut state) = map.state.lock() else {
        return 0;
    };
    if let Some(id) = state.to_id.get(&uri) {
        return *id;
    }
    state.next = state.next.wrapping_add(1).max(1);
    let id = state.next;
    if let Ok(c) = CString::new(uri.as_str()) {
        state.to_uri.insert(id, c);
    }
    state.to_id.insert(uri, id);
    id
}

// SAFETY: see urid_map; the returned pointer stays valid until the next call
// that mutates the map, which is the LV2 unmap contract.
unsafe extern "C" fn urid_unmap(handle: *mut c_void, urid: sys::LV2_URID) -> *const c_char {
    if handle.is_null() {
        return ptr::null();
    }
    // SAFETY: `handle` points at a live FeatureUridMap supplied by this host.
    let map = unsafe { &*(handle.cast::<FeatureUridMap>()) };
    let Ok(state) = map.state.lock() else {
        return ptr::null();
    };
    let Some(uri) = state.to_uri.get(&urid) else {
        return ptr::null();
    };
    // The NUL-terminated string lives in the map; it is only freed with the
    // host instance.
    uri.as_ptr()
}

impl FeatureUridMap {
    fn new() -> Box<Self> {
        let mut boxed = Box::new(Self {
            map: sys::LV2_URID_Map {
                handle: ptr::null_mut(),
                map: urid_map,
            },
            unmap: sys::LV2_URID_Unmap {
                handle: ptr::null_mut(),
                unmap: urid_unmap,
            },
            state: Mutex::new(UridMapper::default()),
        });
        let handle = (&mut *boxed) as *mut Self as *mut c_void;
        boxed.map.handle = handle;
        boxed.unmap.handle = handle;
        boxed
    }

    fn unmap_uri(&self, urid: u32) -> Option<String> {
        let state = self.state.lock().ok()?;
        state
            .to_uri
            .get(&urid)
            .map(|uri| uri.to_string_lossy().into_owned())
    }

    fn map_uri(&self, uri: &str) -> sys::LV2_URID {
        let Ok(c) = CString::new(uri) else {
            return 0;
        };
        // SAFETY: handle points back at this live box; the URI is NUL-terminated.
        unsafe { urid_map(self.map.handle, c.as_ptr()) }
    }
}

impl crate::lv2_state::UridTable for FeatureUridMap {
    fn map(&self, uri: &str) -> u32 {
        self.map_uri(uri)
    }
    fn unmap(&self, urid: u32) -> Option<String> {
        self.unmap_uri(urid)
    }
}

// ---------------------------------------------------------------------------
// Worker schedule
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct WorkMessage {
    len: u32,
    data: [u8; WORK_MESSAGE_BYTES],
}

impl Default for WorkMessage {
    fn default() -> Self {
        Self {
            len: 0,
            data: [0; WORK_MESSAGE_BYTES],
        }
    }
}

struct WorkerSchedule {
    producer: std::cell::UnsafeCell<rtrb::Producer<WorkMessage>>,
    /// Messages scheduled but not yet worked through.
    pending: Arc<AtomicUsize>,
}

// SAFETY: the LV2 worker contract calls schedule_work from run() only; the
// child processes blocks on one thread, so exactly one caller reaches the
// producer. The consumer lives on the dedicated worker thread.
unsafe impl Send for WorkerSchedule {}
unsafe impl Sync for WorkerSchedule {}

impl WorkerSchedule {
    fn push(&self, size: u32, data: *const c_void) -> sys::LV2_Worker_Status {
        let len = size as usize;
        if len > WORK_MESSAGE_BYTES {
            return sys::LV2_WORKER_ERR_NO_SPACE;
        }
        let mut message = WorkMessage {
            len: size,
            ..WorkMessage::default()
        };
        if len > 0 {
            if data.is_null() {
                return sys::LV2_WORKER_ERR_UNKNOWN;
            }
            // SAFETY: the plug-in promises `data` is valid for `size` bytes
            // and safe for the host to copy.
            unsafe { ptr::copy_nonoverlapping(data.cast::<u8>(), message.data.as_mut_ptr(), len) };
        }
        // SAFETY: the audio thread is the only producer and never calls this
        // concurrently with itself.
        let producer = unsafe { &mut *self.producer.get() };
        // Count before the push: the worker may finish before it returns.
        self.pending.fetch_add(1, Ordering::AcqRel);
        match producer.push(message) {
            Ok(()) => sys::LV2_WORKER_SUCCESS,
            Err(_) => {
                self.pending.fetch_sub(1, Ordering::AcqRel);
                sys::LV2_WORKER_ERR_NO_SPACE
            }
        }
    }
}

unsafe extern "C" fn schedule_work(
    handle: sys::LV2_Worker_Schedule_Handle,
    size: u32,
    data: *const c_void,
) -> sys::LV2_Worker_Status {
    if handle.is_null() {
        return sys::LV2_WORKER_ERR_UNKNOWN;
    }
    // SAFETY: the handle is the live WorkerSchedule box passed as a feature.
    let schedule = unsafe { &*(handle.cast::<WorkerSchedule>()) };
    schedule.push(size, data)
}

struct RespondBox {
    producer: std::cell::UnsafeCell<rtrb::Producer<WorkMessage>>,
}

// SAFETY: only the single worker thread calls respond.
unsafe impl Send for RespondBox {}
unsafe impl Sync for RespondBox {}

unsafe extern "C" fn respond_work(
    handle: sys::LV2_Worker_Respond_Handle,
    size: u32,
    data: *const c_void,
) -> sys::LV2_Worker_Status {
    if handle.is_null() {
        return sys::LV2_WORKER_ERR_UNKNOWN;
    }
    // SAFETY: the handle is the live RespondBox owned by this worker thread.
    let respond = unsafe { &*(handle.cast::<RespondBox>()) };
    let len = size as usize;
    if len > WORK_MESSAGE_BYTES {
        return sys::LV2_WORKER_ERR_NO_SPACE;
    }
    let mut message = WorkMessage {
        len: size,
        ..WorkMessage::default()
    };
    if len > 0 {
        if data.is_null() {
            return sys::LV2_WORKER_ERR_UNKNOWN;
        }
        // SAFETY: the plug-in promises `data` is valid for `size` bytes.
        unsafe { ptr::copy_nonoverlapping(data.cast::<u8>(), message.data.as_mut_ptr(), len) };
    }
    // SAFETY: only this worker thread is the producer for the response ring.
    let producer = unsafe { &mut *respond.producer.get() };
    match producer.push(message) {
        Ok(()) => sys::LV2_WORKER_SUCCESS,
        Err(_) => sys::LV2_WORKER_ERR_NO_SPACE,
    }
}

// ---------------------------------------------------------------------------
// C log shim
// ---------------------------------------------------------------------------

// SAFETY: these follow the C shims `lv2_worker_shim.c` and `lv2_log_shim.c`.
// Rust only stores the addresses of the two log functions and never calls them.
unsafe extern "C" {
    fn rusty_lv2_worker_work(
        interface: *const c_void,
        handle: *mut c_void,
        respond: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void) -> i32>,
        respond_handle: *mut c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn rusty_lv2_worker_response(
        interface: *const c_void,
        handle: *mut c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn rusty_lv2_worker_end_run(interface: *const c_void, handle: *mut c_void) -> i32;
    fn rusty_lv2_log_printf(
        handle: *mut c_void,
        type_: sys::LV2_URID,
        fmt: *const c_char,
        ...
    ) -> i32;
    fn rusty_lv2_log_vprintf(
        handle: *mut c_void,
        type_: sys::LV2_URID,
        fmt: *const c_char,
        ap: *mut c_void,
    ) -> i32;
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

pub struct PortInfo {
    pub index: u32,
    pub name: String,
    pub symbol: String,
    pub input: bool,
    pub audio: bool,
    pub control: bool,
    pub atom: bool,
    pub optional: bool,
    pub minimum: f32,
    pub maximum: f32,
    pub default: f32,
    pub toggled: bool,
    pub integer: bool,
    pub not_on_gui: bool,
}

pub struct PluginInfo {
    pub uri: String,
    pub name: String,
    pub author: String,
    pub class_label: String,
    pub instrument: bool,
    pub ports: Vec<PortInfo>,
}

impl PluginInfo {
    pub fn audio_inputs(&self) -> usize {
        self.ports.iter().filter(|p| p.audio && p.input).count()
    }

    pub fn audio_outputs(&self) -> usize {
        self.ports.iter().filter(|p| p.audio && !p.input).count()
    }

    pub fn atom_inputs(&self) -> usize {
        self.ports.iter().filter(|p| p.atom && p.input).count()
    }

    /// Ports the worker cannot route. Missing optional ports are not fatal.
    pub fn unsupported_ports(&self) -> Vec<&PortInfo> {
        self.ports
            .iter()
            .filter(|p| !p.audio && !p.control && !p.atom && !p.optional)
            .collect()
    }
}

struct ClassNodes {
    input: *mut sys::LilvNode,
    audio: *mut sys::LilvNode,
    control: *mut sys::LilvNode,
    atom: *mut sys::LilvNode,
    optional: *mut sys::LilvNode,
    toggled: *mut sys::LilvNode,
    integer: *mut sys::LilvNode,
    not_on_gui: *mut sys::LilvNode,
}

impl ClassNodes {
    fn new(world: *mut sys::LilvWorld) -> Self {
        let node = |uri: &str| -> *mut sys::LilvNode {
            let Ok(c) = CString::new(uri) else {
                return ptr::null_mut();
            };
            // SAFETY: the world is live and the URI is NUL-terminated.
            unsafe { sys::lilv_new_uri(world, c.as_ptr()) }
        };
        Self {
            input: node(sys::LV2_CORE__INPUT_PORT),
            audio: node(sys::LV2_CORE__AUDIO_PORT),
            control: node(sys::LV2_CORE__CONTROL_PORT),
            atom: node(sys::LV2_CORE__ATOM_PORT),
            optional: node(sys::LV2_PORT_PROPERTY__CONNECTION_OPTIONAL),
            toggled: node(sys::LV2_PORT_PROPERTY__TOGGLED),
            integer: node(sys::LV2_PORT_PROPERTY__INTEGER),
            not_on_gui: node(sys::LV2_PORT_PROPERTY__NOT_ON_GUI),
        }
    }

    fn free(&self) {
        for node in [
            self.input,
            self.audio,
            self.control,
            self.atom,
            self.optional,
            self.toggled,
            self.integer,
            self.not_on_gui,
        ] {
            if !node.is_null() {
                // SAFETY: every node was created by ClassNodes::new.
                unsafe { sys::lilv_node_free(node) };
            }
        }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)]
fn read_ports(plugin: *const sys::LilvPlugin, nodes: &ClassNodes) -> Vec<PortInfo> {
    // SAFETY: the plugin belongs to a live world.
    let count = unsafe { sys::lilv_plugin_get_num_ports(plugin) };
    let mut ports = Vec::with_capacity(count as usize);
    // SAFETY: all class nodes above come from the same live world.
    let is = |port: *const sys::LilvPort, node: *mut sys::LilvNode| -> bool {
        !node.is_null() && unsafe { sys::lilv_port_is_a(plugin, port, node) }
    };
    let has = |port: *const sys::LilvPort, node: *mut sys::LilvNode| -> bool {
        !node.is_null() && unsafe { sys::lilv_port_has_property(plugin, port, node) }
    };
    for index in 0..count {
        // SAFETY: index is within the plugin's port range.
        let port = unsafe { sys::lilv_plugin_get_port_by_index(plugin, index) };
        if port.is_null() {
            continue;
        }
        let symbol = node_string(unsafe { sys::lilv_port_get_symbol(plugin, port) });
        // SAFETY: port is non-null (checked above) and belongs to the live plugin. Lilv returns an owned node,
        // which owned_node_string frees.
        let name = owned_node_string(unsafe { sys::lilv_port_get_name(plugin, port) });
        let mut def = ptr::null_mut();
        let mut min = ptr::null_mut();
        let mut max = ptr::null_mut();
        // SAFETY: out parameters point at local slots; returned nodes are owned.
        unsafe { sys::lilv_port_get_range(plugin, port, &mut def, &mut min, &mut max) };
        let number = |node: *mut sys::LilvNode, fallback: f32| -> f32 {
            if node.is_null() {
                return fallback;
            }
            // SAFETY: the node came from lilv_port_get_range and is live.
            let value = unsafe {
                if sys::lilv_node_is_float(node) || sys::lilv_node_is_int(node) {
                    sys::lilv_node_as_float(node)
                } else {
                    fallback
                }
            };
            // SAFETY: range nodes are owned by the caller.
            unsafe { sys::lilv_node_free(node) };
            value
        };
        ports.push(PortInfo {
            index,
            name,
            symbol,
            input: is(port, nodes.input),
            audio: is(port, nodes.audio),
            control: is(port, nodes.control),
            atom: is(port, nodes.atom),
            optional: has(port, nodes.optional),
            minimum: number(min, 0.0),
            maximum: number(max, 1.0),
            default: number(def, 0.0),
            toggled: has(port, nodes.toggled),
            integer: has(port, nodes.integer),
            not_on_gui: has(port, nodes.not_on_gui),
        });
    }
    ports
}

pub struct World {
    raw: *mut sys::LilvWorld,
}

impl World {
    /// Load a bundle after the standard specifications. Lilv only exposes
    /// the class hierarchy through `load_all`; loading the bundle alone
    /// leaves `lilv_plugin_get_name` reading an incomplete model (observed
    /// as a Sord crash). Callers filter by bundle URI when they need one
    /// bundle's contents.
    pub fn load_bundle(path: &Path) -> Result<Self, String> {
        let world = Self::load_all()?;
        let target = world.bundle_uri(path)?;
        let target = target.trim_end_matches('/');
        let already_loaded = world.plugins().iter().any(|plugin| {
            // SAFETY: the plugin belongs to the live world.
            let bundle = node_string(unsafe { sys::lilv_plugin_get_bundle_uri(*plugin) });
            bundle.trim_end_matches('/') == target
        });
        if already_loaded {
            return Ok(world);
        }
        let bundle = bundle_file_uri(world.raw, path)?;
        // SAFETY: raw and bundle are live; loading is not real-time.
        unsafe {
            sys::lilv_world_load_bundle(world.raw, bundle);
            sys::lilv_node_free(bundle);
        }
        Ok(world)
    }

    fn bundle_uri(&self, path: &Path) -> Result<String, String> {
        let node = bundle_file_uri(self.raw, path)?;
        let text = node_string(node);
        // SAFETY: the file-URI node is owned by this call.
        unsafe { sys::lilv_node_free(node) };
        Ok(text.trim_end_matches('/').to_string())
    }

    /// Load every installed LV2 bundle.
    pub fn load_all() -> Result<Self, String> {
        // SAFETY: lilv_world_new has no preconditions.
        let raw = unsafe { sys::lilv_world_new() };
        if raw.is_null() {
            return Err("Could not create the LV2 world".into());
        }
        let world = Self { raw };
        // SAFETY: raw is live; loading is not real-time.
        unsafe { sys::lilv_world_load_all(world.raw) };
        Ok(world)
    }

    pub fn plugins(&self) -> Vec<*const sys::LilvPlugin> {
        let mut found = Vec::new();
        // SAFETY: the collection is owned by the live world.
        let plugins = unsafe { sys::lilv_world_get_all_plugins(self.raw) };
        if plugins.is_null() {
            return found;
        }
        // SAFETY: begin returns a borrowed iterator valid until the next call.
        let mut iter = unsafe { sys::lilv_plugins_begin(plugins) };
        while !iter.is_null() {
            // SAFETY: the iterator is within the collection.
            let plugin = unsafe { sys::lilv_plugins_get(plugins, iter) };
            if !plugin.is_null() {
                found.push(plugin);
            }
            // SAFETY: advancing a borrowed iterator is defined by Lilv.
            iter = unsafe { sys::lilv_plugins_next(plugins, iter) };
        }
        found
    }

    pub fn find(&self, uri: &str) -> Result<*const sys::LilvPlugin, String> {
        let c = cstring(uri)?;
        // SAFETY: raw is live and the URI is NUL-terminated.
        let node = unsafe { sys::lilv_new_uri(self.raw, c.as_ptr()) };
        if node.is_null() {
            return Err(format!("Invalid LV2 URI: {uri}"));
        }
        // SAFETY: the collection and node are live.
        let plugins = unsafe { sys::lilv_world_get_all_plugins(self.raw) };
        // SAFETY: see above.
        let plugin = unsafe { sys::lilv_plugins_get_by_uri(plugins, node) };
        // SAFETY: the node is owned by this call.
        unsafe { sys::lilv_node_free(node) };
        if plugin.is_null() {
            Err(format!("Unknown LV2 plug-in: {uri}"))
        } else {
            Ok(plugin)
        }
    }

    pub fn describe(&self, plugin: *const sys::LilvPlugin) -> PluginInfo {
        let nodes = ClassNodes::new(self.raw);
        // SAFETY: these getters return nodes owned by the world or plugin,
        // and must not be freed by the caller.
        let uri = node_string(unsafe { sys::lilv_plugin_get_uri(plugin) });
        let name = owned_node_string(unsafe { sys::lilv_plugin_get_name(plugin) });
        let author = owned_node_string(unsafe { sys::lilv_plugin_get_author_name(plugin) });
        // SAFETY: plugin belongs to this world.
        let class = unsafe { sys::lilv_plugin_get_class(plugin) };
        let class_label = if class.is_null() {
            String::new()
        } else {
            // SAFETY: the label is owned by the class.
            node_string(unsafe { sys::lilv_plugin_class_get_label(class) })
        };
        let ports = read_ports(plugin, &nodes);
        nodes.free();
        let has_atom_input = ports.iter().any(|p| p.atom && p.input);
        let has_audio_input = ports.iter().any(|p| p.audio && p.input);
        let has_audio_output = ports.iter().any(|p| p.audio && !p.input);
        PluginInfo {
            uri,
            name,
            author,
            class_label,
            instrument: has_atom_input && !has_audio_input && has_audio_output,
            ports,
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // SAFETY: this world was created by lilv_world_new and is not shared.
        unsafe { sys::lilv_world_free(self.raw) };
    }
}

/// The `inspect-lv2` payload: one tab-separated class per line.
pub fn inspect_bundle(path: &Path) -> Result<(), String> {
    let world = World::load_bundle(path)?;
    let target = world.bundle_uri(path)?;
    for plugin in world.plugins() {
        // SAFETY: the plugin belongs to the live world.
        let bundle = node_string(unsafe { sys::lilv_plugin_get_bundle_uri(plugin) });
        if bundle.trim_end_matches('/') != target {
            continue;
        }
        let info = world.describe(plugin);
        if info.uri.is_empty() {
            continue;
        }
        let role = if info.instrument {
            "instrument"
        } else {
            "audio-effect"
        };
        println!(
            "format=lv2\tid={}\tname={}\tvendor={}\tclass={}\tlv2class={}",
            info.uri, info.name, info.author, role, info.class_label
        );
    }
    Ok(())
}

/// `scan-lv2 ROOT`: inspect every `.lv2` bundle in a folder, or the whole
/// installed world when ROOT is not a folder of bundles.
pub fn scan_root(root: &Path) -> Result<(), String> {
    if root.extension().is_some_and(|ext| ext == "lv2") {
        return inspect_bundle(root);
    }
    let mut bundles = Vec::new();
    if root.is_dir() {
        let entries = std::fs::read_dir(root)
            .map_err(|e| format!("Read LV2 root {}: {e}", root.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "lv2") {
                bundles.push(path);
            }
        }
    }
    if bundles.is_empty() {
        let world = World::load_all()?;
        for plugin in world.plugins() {
            let info = world.describe(plugin);
            if info.uri.is_empty() {
                continue;
            }
            let role = if info.instrument {
                "instrument"
            } else {
                "audio-effect"
            };
            println!(
                "format=lv2\tid={}\tname={}\tvendor={}\tclass={}\tlv2class={}",
                info.uri, info.name, info.author, role, info.class_label
            );
        }
        return Ok(());
    }
    for bundle in bundles {
        inspect_bundle(&bundle)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Instance
// ---------------------------------------------------------------------------

struct ControlOutput {
    value: Box<f32>,
    index: u32,
    symbol: String,
}

#[derive(Clone)]
pub struct ParamState {
    pub index: u32,
    /// The port's LV2 symbol: the stable name saved in state.
    symbol: String,
    pub info: PluginParamInfo,
    value: Box<f32>,
    last_reported: f32,
    steps: u32,
}

impl ParamState {
    fn plain(&self, normalized: f64) -> f32 {
        let n = if normalized.is_finite() {
            normalized.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let min = self.info.min;
        let span = (self.info.max - self.info.min).max(0.0);
        if self.steps > 0 {
            let steps = f64::from(self.steps);
            (min + (n * steps).round() / steps * span) as f32
        } else if self.info.flags & param_flags::STEPPED != 0 {
            (min + n * span).round() as f32
        } else {
            (min + n * span) as f32
        }
    }

    fn normalized(&self) -> f64 {
        let span = self.info.max - self.info.min;
        if span <= 0.0 {
            return 0.0;
        }
        (f64::from(*self.value) - self.info.min) / span
    }
}

const ATOM_WORDS: usize = ATOM_BYTES / std::mem::size_of::<u64>();
const _: () = assert!(
    ATOM_BYTES.is_multiple_of(std::mem::size_of::<u64>()),
    "LV2 atom storage is aligned to u64 words"
);

/// Heap allocation backing `AtomPort` without materialising a 1.57 MiB array
/// on the caller's stack. Workers and Rust test threads can have a 2 MiB
/// stack; boxing a fixed array temporary overflowed those stacks in debug
/// builds once protocol capacity expanded to 4096 events.
struct AtomStorage(Box<[u64]>);

impl AtomStorage {
    fn zeroed() -> Self {
        Self(vec![0; ATOM_WORDS].into_boxed_slice())
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }

    fn byte_len(&self) -> usize {
        ATOM_BYTES
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the boxed slice covers ATOM_WORDS initialized u64 values,
        // which is ATOM_BYTES readable bytes.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), ATOM_BYTES) }
    }
}

struct AtomPort {
    storage: Box<AtomStorage>,
}

impl AtomPort {
    fn new() -> Self {
        Self {
            storage: Box::new(AtomStorage::zeroed()),
        }
    }

    fn as_mut(&mut self) -> *mut c_void {
        self.storage.as_mut_ptr().cast()
    }

    fn clear(&mut self, sequence_type: u32) {
        // SAFETY: storage starts with an LV2_Atom_Sequence header and is
        // large enough for the fixed header.
        let sequence = unsafe { &mut *self.storage.as_mut_ptr().cast::<sys::LV2_Atom_Sequence>() };
        sequence.atom.size = std::mem::size_of::<sys::LV2_Atom_Sequence_Body>() as u32;
        sequence.atom.type_ = sequence_type;
        sequence.body.unit = 0;
        sequence.body.pad = 0;
    }

    /// Before `run`, an output port must state how much the plug-in may
    /// write: an `atom:Chunk` as large as the space after the atom header.
    fn offer_capacity(&mut self, chunk_type: u32) {
        // SAFETY: storage starts with an aligned LV2_Atom header.
        let atom = unsafe { &mut *self.storage.as_mut_ptr().cast::<sys::LV2_Atom>() };
        atom.size = (ATOM_BYTES - std::mem::size_of::<sys::LV2_Atom>()) as u32;
        atom.type_ = chunk_type;
    }

    fn push_event(&mut self, frames: i64, body_type: u32, body: &[u8]) -> bool {
        let base = self.storage.as_mut_ptr();
        // SAFETY: the sequence header is initialised by `clear`.
        let sequence = unsafe { &mut *base.cast::<sys::LV2_Atom_Sequence>() };
        let used = sequence.atom.size as usize - std::mem::size_of::<sys::LV2_Atom_Sequence_Body>();
        let offset = std::mem::size_of::<sys::LV2_Atom_Sequence>() + used;
        let padded = (body.len() + 7) & !7;
        let total = std::mem::size_of::<sys::LV2_Atom_Event>() + padded;
        if offset + total > self.storage.byte_len() {
            return false;
        }
        // SAFETY: the bounds above keep every write inside the storage.
        unsafe {
            let event = base.add(offset).cast::<sys::LV2_Atom_Event>();
            ptr::write(
                event,
                sys::LV2_Atom_Event {
                    time_frames: frames,
                    body: sys::LV2_Atom {
                        size: body.len() as u32,
                        type_: body_type,
                    },
                },
            );
            let data = base.add(offset + std::mem::size_of::<sys::LV2_Atom_Event>());
            if !body.is_empty() {
                ptr::copy_nonoverlapping(body.as_ptr(), data, body.len());
            }
            let padding = padded - body.len();
            if padding > 0 {
                ptr::write_bytes(data.add(body.len()), 0, padding);
            }
        }
        sequence.atom.size += total as u32;
        true
    }
}

struct WorkerThread {
    stop: Arc<AtomicBool>,
    pending: Arc<AtomicUsize>,
    join: Option<std::thread::JoinHandle<()>>,
    responses: rtrb::Consumer<WorkMessage>,
    respond: *mut RespondBox,
}

impl WorkerThread {
    fn drain_responses(&mut self, handle: *mut c_void, interface: *const c_void) {
        // Bounded: a busy worker cannot make the audio loop spin forever.
        for _ in 0..16 {
            let Ok(message) = self.responses.pop() else {
                break;
            };
            // SAFETY: the C shim validates the interface; the instance is alive.
            unsafe {
                rusty_lv2_worker_response(
                    interface,
                    handle,
                    message.len,
                    message.data.as_ptr().cast(),
                );
            }
        }
    }
}

impl Drop for WorkerThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        // SAFETY: the worker thread has stopped and no other owner remains.
        unsafe { drop(Box::from_raw(self.respond)) };
    }
}

struct SendPtr<T>(*mut T);
// SAFETY: callers only move the pointer to the one worker thread that the LV2
// contract permits to call work().
unsafe impl<T> Send for SendPtr<T> {}

struct FeatureSet {
    _urid: Box<FeatureUridMap>,
    _worker: Box<WorkerSchedule>,
    _schedule: Box<sys::LV2_Worker_Schedule>,
    _log: Box<sys::LV2_Log_Log>,
    _options: Box<[sys::LV2_Options_Option]>,
    _sample_rate: Box<f64>,
    _max_block: Box<i32>,
    _nominal_block: Box<i32>,
    _uris: Vec<CString>,
    _features: Vec<sys::LV2_Feature>,
    feature_ptrs: Vec<*const sys::LV2_Feature>,
}

impl FeatureSet {
    fn as_ptr(&self) -> *const *const sys::LV2_Feature {
        self.feature_ptrs.as_ptr()
    }
}

pub struct Lv2Instance {
    instance: *mut sys::LilvInstance,
    _features: Box<FeatureSet>,
    audio_inputs: Vec<[f32; LV2_BLOCK]>,
    audio_outputs: Vec<[f32; LV2_BLOCK]>,
    control_inputs: Vec<ParamState>,
    control_outputs: Vec<ControlOutput>,
    atom_inputs: Vec<AtomPort>,
    atom_outputs: Vec<AtomPort>,
    uris: AtomUris,
    state: Option<*const sys::LV2_State_Interface>,
    worker: Option<WorkerThread>,
    worker_interface: *const c_void,
    run: unsafe extern "C" fn(*mut c_void, u32),
    handle: *mut c_void,
    report_outputs: bool,
    path_features: Box<PathFeatures>,
    // Dropped last: removes the plug-in's state folder.
    state_dir: StateDir,
}

#[derive(Clone, Copy)]
struct AtomUris {
    chunk: u32,
    sequence: u32,
    object: u32,
    float: u32,
    int: u32,
    long: u32,
    midi: u32,
    position: u32,
    bpm: u32,
    bar: u32,
    beat: u32,
    speed: u32,
}

impl Lv2Instance {
    /// Instantiate a described plug-in. `instrument` selects whether the
    /// fixed-size MIDI trailer is expected from the parent.
    pub fn new(
        plugin: *const sys::LilvPlugin,
        info: &PluginInfo,
        rate: u32,
        instrument: bool,
        state_blob: Option<&[u8]>,
    ) -> Result<Self, String> {
        if instrument && info.atom_inputs() == 0 {
            return Err("LV2 instrument has no Atom MIDI input".into());
        }
        if info.audio_outputs() == 0 {
            return Err("LV2 plug-in has no audio output".into());
        }
        if !instrument && info.audio_inputs() == 0 {
            return Err("LV2 effect has no audio input".into());
        }
        let unsupported: Vec<String> = info
            .unsupported_ports()
            .iter()
            .map(|p| format!("{} ({})", p.symbol, p.name))
            .collect();
        if !unsupported.is_empty() {
            return Err(format!(
                "Unsupported LV2 port shape (non-audio, non-control, non-atom): {}",
                unsupported.join(", ")
            ));
        }
        let urid = FeatureUridMap::new();
        // The state folder and any saved files come first, so a forged or
        // truncated blob is refused before plug-in code is loaded.
        let state_dir = StateDir::create()?;
        let saved = match state_blob {
            Some(bytes) => Some(lv2_state::decode(bytes, &*urid)?),
            None => None,
        };
        if let Some(saved) = &saved {
            state_dir.extract_files(&saved.files)?;
        }
        let path_features = PathFeatures::new(
            state_dir.path(),
            &urid.map as *const sys::LV2_URID_Map as *mut c_void,
            &urid.unmap as *const sys::LV2_URID_Unmap as *mut c_void,
        );
        let uris = AtomUris {
            chunk: urid.map_uri(sys::LV2_ATOM__CHUNK),
            sequence: urid.map_uri(sys::LV2_ATOM__SEQUENCE),
            object: urid.map_uri(sys::LV2_ATOM__OBJECT),
            float: urid.map_uri(sys::LV2_ATOM__FLOAT),
            int: urid.map_uri(sys::LV2_ATOM__INT),
            long: urid.map_uri(sys::LV2_ATOM__LONG),
            midi: urid.map_uri(sys::LV2_MIDI__MIDI_EVENT),
            position: urid.map_uri(sys::LV2_TIME__POSITION),
            bpm: urid.map_uri(sys::LV2_TIME__BEATS_PER_MINUTE),
            bar: urid.map_uri(sys::LV2_TIME__BAR),
            beat: urid.map_uri(sys::LV2_TIME__BAR_BEAT),
            speed: urid.map_uri(sys::LV2_TIME__SPEED),
        };

        let (worker_tx, worker_rx) = rtrb::RingBuffer::new(WORK_QUEUE);
        let (respond_tx, respond_rx) = rtrb::RingBuffer::new(WORK_QUEUE);
        let pending = Arc::new(AtomicUsize::new(0));
        let worker_schedule = Box::new(WorkerSchedule {
            producer: std::cell::UnsafeCell::new(worker_tx),
            pending: Arc::clone(&pending),
        });
        let mut schedule = Box::new(sys::LV2_Worker_Schedule {
            handle: ptr::null_mut(),
            schedule_work: Some(schedule_work),
        });
        schedule.handle = (&*worker_schedule) as *const WorkerSchedule as *mut c_void;
        let respond_box = Box::new(RespondBox {
            producer: std::cell::UnsafeCell::new(respond_tx),
        });
        let respond_ptr = Box::into_raw(respond_box);

        let sample_rate = Box::new(f64::from(rate));
        let max_block = Box::new(LV2_BLOCK as i32);
        let nominal_block = Box::new(LV2_BLOCK as i32);
        let urid_map_ptr = &urid.map as *const sys::LV2_URID_Map as *mut c_void;
        let urid_unmap_ptr = &urid.unmap as *const sys::LV2_URID_Unmap as *mut c_void;
        let log = Box::new(sys::LV2_Log_Log {
            handle: ptr::null_mut(),
            // These are the C shim's real entry points; the Rust host only
            // stores their addresses in the feature struct.
            // SAFETY: rusty_lv2_log_printf is a real function address. The field is an opaque
            // unsafe extern "C" fn(), and Rust only stores it. C calls it with its real signature.
            printf: Some(unsafe {
                std::mem::transmute::<*const c_void, unsafe extern "C" fn()>(
                    rusty_lv2_log_printf as *const c_void,
                )
            }),
            // SAFETY: rusty_lv2_log_vprintf is a real function address, stored the same way as printf above.
            vprintf: Some(unsafe {
                std::mem::transmute::<*const c_void, unsafe extern "C" fn()>(
                    rusty_lv2_log_vprintf as *const c_void,
                )
            }),
        });
        let options = vec![
            sys::LV2_Options_Option {
                context: sys::LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: urid.map_uri(sys::LV2_PARAMETERS__SAMPLE_RATE),
                size: 8,
                type_: urid.map_uri(sys::LV2_ATOM__DOUBLE),
                value: (&*sample_rate) as *const f64 as *const c_void,
            },
            sys::LV2_Options_Option {
                context: sys::LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: urid.map_uri(sys::LV2_BUF_SIZE__MAX_BLOCK_LENGTH),
                size: 4,
                type_: uris.int,
                value: (&*max_block) as *const i32 as *const c_void,
            },
            sys::LV2_Options_Option {
                context: sys::LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: urid.map_uri(sys::LV2_BUF_SIZE__NOMINAL_BLOCK_LENGTH),
                size: 4,
                type_: uris.int,
                value: (&*nominal_block) as *const i32 as *const c_void,
            },
            sys::LV2_Options_Option {
                context: sys::LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: 0,
                size: 0,
                type_: 0,
                value: ptr::null(),
            },
        ]
        .into_boxed_slice();
        let uris_owned: Vec<CString> = [
            sys::LV2_URID__MAP,
            sys::LV2_URID__UNMAP,
            sys::LV2_LOG__LOG,
            sys::LV2_BUF_SIZE__BOUNDED_BLOCK_LENGTH,
            sys::LV2_BUF_SIZE__FIXED_BLOCK_LENGTH,
            sys::LV2_OPTIONS__OPTIONS,
            sys::LV2_WORKER__SCHEDULE,
        ]
        .iter()
        .filter_map(|uri| CString::new(*uri).ok())
        .collect();
        let features = vec![
            sys::LV2_Feature {
                uri: uris_owned[0].as_ptr(),
                data: urid_map_ptr,
            },
            sys::LV2_Feature {
                uri: uris_owned[1].as_ptr(),
                data: urid_unmap_ptr,
            },
            sys::LV2_Feature {
                uri: uris_owned[2].as_ptr(),
                data: (&*log) as *const sys::LV2_Log_Log as *mut c_void,
            },
            sys::LV2_Feature {
                uri: uris_owned[3].as_ptr(),
                data: ptr::null_mut(),
            },
            sys::LV2_Feature {
                uri: uris_owned[4].as_ptr(),
                data: ptr::null_mut(),
            },
            sys::LV2_Feature {
                uri: uris_owned[5].as_ptr(),
                data: options.as_ptr() as *mut c_void,
            },
            sys::LV2_Feature {
                uri: uris_owned[6].as_ptr(),
                data: (&*schedule) as *const sys::LV2_Worker_Schedule as *mut c_void,
            },
        ];
        // The C ABI wants an array of pointers terminated by a NULL pointer,
        // not a pointer to a zeroed feature struct.
        let feature_ptrs = features
            .iter()
            .map(|feature| feature as *const _)
            .chain(std::iter::once(ptr::null()))
            .collect();
        let feature_set = Box::new(FeatureSet {
            _urid: urid,
            _worker: worker_schedule,
            _schedule: schedule,
            _log: log,
            _options: options,
            _sample_rate: sample_rate,
            _max_block: max_block,
            _nominal_block: nominal_block,
            _uris: uris_owned,
            _features: features,
            feature_ptrs,
        });
        // SAFETY: the plug-in and feature array are live; third-party code
        // runs only in this supervised child process.
        let instance =
            unsafe { sys::lilv_plugin_instantiate(plugin, f64::from(rate), feature_set.as_ptr()) };
        if instance.is_null() {
            // SAFETY: the respond box was never handed to a worker thread.
            unsafe { drop(Box::from_raw(respond_ptr)) };
            return Err(format!(
                "LV2 instantiate failed for {} (required features or a crashed bundle)",
                info.uri
            ));
        }
        // SAFETY: the instance was just created; the descriptor is shared and
        // lives as long as the plug-in library loaded by Lilv.
        let descriptor = unsafe { (*instance).descriptor() };
        if descriptor.is_null() {
            // SAFETY: freeing a just-created, unused instance.
            unsafe { sys::lilv_instance_free(instance) };
            // SAFETY: the respond box was never handed to a worker thread.
            unsafe { drop(Box::from_raw(respond_ptr)) };
            return Err("LV2 instance has no descriptor".into());
        }
        // SAFETY: descriptor is a live LV2 descriptor.
        let Some(run) = (unsafe { (*descriptor).run }) else {
            // SAFETY: freeing a created instance that cannot run.
            unsafe {
                sys::lilv_instance_free(instance);
                drop(Box::from_raw(respond_ptr));
            }
            return Err("LV2 plug-in has no run function".into());
        };
        // SAFETY: descriptor and instance are live.
        let handle = unsafe { (*instance).handle() };
        let state = unsafe {
            (*descriptor).extension_data.and_then(|extension| {
                let uri = cstring(sys::LV2_STATE__INTERFACE).ok()?;
                let ptr = extension(uri.as_ptr());
                (!ptr.is_null()).then_some(ptr.cast::<sys::LV2_State_Interface>())
            })
        };
        // SAFETY: descriptor was null-checked above and stays live while the plug-in library is loaded.
        // extension_data is the plug-in's own query, called with a NUL-terminated URI that outlives the call.
        let worker_interface = unsafe {
            (*descriptor).extension_data.and_then(|extension| {
                let uri = cstring(sys::LV2_WORKER__INTERFACE).ok()?;
                let ptr = extension(uri.as_ptr());
                (!ptr.is_null()).then_some(ptr.cast::<c_void>())
            })
        }
        .unwrap_or(ptr::null());

        // Reserve exactly, so connecting a port cannot be invalidated by a
        // later vector growth.
        let mut audio_inputs = Vec::with_capacity(info.audio_inputs());
        let mut audio_outputs = Vec::with_capacity(info.audio_outputs());
        let mut control_inputs = Vec::new();
        let mut control_outputs = Vec::new();
        let mut atom_inputs = Vec::new();
        let mut atom_outputs = Vec::new();
        for port in &info.ports {
            if port.audio {
                // Push first, then connect the vector element. Moving a plain
                // array after connecting would leave a dangling port pointer.
                let buffers = if port.input {
                    &mut audio_inputs
                } else {
                    &mut audio_outputs
                };
                buffers.push([0.0_f32; LV2_BLOCK]);
                let buffer = buffers.last_mut().expect("just pushed");
                // SAFETY: the instance is live and the reserved vector does
                // not reallocate during this loop.
                unsafe { (*instance).connect_port(port.index, buffer.as_mut_ptr().cast()) };
            } else if port.control {
                if port.input {
                    let mut value = Box::new(port.default);
                    // SAFETY: the instance is live and the boxed scalar does
                    // not move when the vector grows.
                    unsafe {
                        (*instance)
                            .connect_port(port.index, value.as_mut() as *mut f32 as *mut c_void);
                    }
                    let steps = if port.toggled || port.integer {
                        (port.maximum - port.minimum).round().max(0.0) as u32
                    } else {
                        0
                    };
                    let mut flags = param_flags::AUTOMATABLE;
                    if steps > 0 || port.toggled || port.integer {
                        flags |= param_flags::STEPPED;
                    }
                    if port.not_on_gui {
                        flags |= param_flags::HIDDEN;
                    }
                    control_inputs.push(ParamState {
                        index: port.index,
                        symbol: port.symbol.clone(),
                        info: PluginParamInfo {
                            id: port.index,
                            name: port.name.clone(),
                            module: String::new(),
                            min: f64::from(port.minimum),
                            max: f64::from(port.maximum),
                            default: f64::from(port.default),
                            flags,
                            steps,
                        },
                        value,
                        last_reported: port.default,
                        steps,
                    });
                } else {
                    let mut value = Box::new(0.0_f32);
                    // SAFETY: the instance is live and the boxed scalar is stable.
                    unsafe {
                        (*instance)
                            .connect_port(port.index, value.as_mut() as *mut f32 as *mut c_void);
                    }
                    control_outputs.push(ControlOutput {
                        value,
                        index: port.index,
                        symbol: port.symbol.clone(),
                    });
                }
            } else if port.atom {
                let mut atom = AtomPort::new();
                atom.clear(uris.sequence);
                // SAFETY: the instance is live and the atom box is stable.
                unsafe { (*instance).connect_port(port.index, atom.as_mut()) };
                if port.input {
                    atom_inputs.push(atom);
                } else {
                    atom_outputs.push(atom);
                }
            }
            // Optional unsupported ports and non-optional ones were checked
            // before instantiation; optional ports may stay unconnected.
        }
        // Restore native state before activation, as LV2 requires.
        let (saved_ports, saved) = match saved {
            Some(mut saved) => (std::mem::take(&mut saved.ports), Some(saved)),
            None => (Vec::new(), None),
        };
        if let (Some(saved), Some(state)) = (saved, state) {
            // SAFETY: state points at the plug-in's LV2_State_Interface.
            let interface = unsafe { &*state };
            if let Some(restore) = interface.restore {
                let mut store = StateStore {
                    entries: saved.entries,
                };
                // SAFETY: the instance, state data and path features are valid
                // for the duration of the plug-in's restore callback.
                let status = unsafe {
                    restore(
                        handle,
                        state_retrieve,
                        (&mut store) as *mut StateStore as *mut c_void,
                        sys::LV2_STATE_IS_POD | sys::LV2_STATE_IS_PORTABLE,
                        path_features.as_ptr(),
                    )
                };
                if status != sys::LV2_STATE_SUCCESS {
                    // SAFETY: the instance is live and not running.
                    unsafe {
                        sys::lilv_instance_free(instance);
                        drop(Box::from_raw(respond_ptr));
                    }
                    return Err("LV2 plug-in refused its saved state".into());
                }
            }
        }
        // Knob positions are the host's to restore: set them after the
        // plug-in's own state, before activation, by port symbol.
        for (symbol, value) in saved_ports {
            if let Some(param) = control_inputs.iter_mut().find(|p| p.symbol == symbol)
                && value.is_finite()
            {
                *param.value = value.clamp(param.info.min as f32, param.info.max as f32);
                param.last_reported = *param.value;
            }
        }
        // SAFETY: activation is valid after ports are connected.
        unsafe { (*instance).activate() };
        let worker = if worker_interface.is_null() {
            // SAFETY: no thread was started and no other owner exists.
            unsafe { drop(Box::from_raw(respond_ptr)) };
            None
        } else {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let pending_thread = Arc::clone(&pending);
            let interface = SendPtr(worker_interface.cast_mut());
            let handle_thread = SendPtr(handle);
            let respond = SendPtr(respond_ptr);
            let mut consumer = worker_rx;
            let join = std::thread::Builder::new()
                .name("rusty-lv2-worker".into())
                .spawn(move || {
                    let interface = interface;
                    let handle = handle_thread;
                    let respond = respond;
                    loop {
                        if stop_thread.load(Ordering::Acquire) {
                            break;
                        }
                        match consumer.pop() {
                            Ok(message) => {
                                // SAFETY: the LV2 worker contract permits one
                                // non-real-time thread to call work() at a time.
                                unsafe {
                                    rusty_lv2_worker_work(
                                        interface.0.cast(),
                                        handle.0,
                                        Some(respond_work),
                                        respond.0.cast(),
                                        message.len,
                                        message.data.as_ptr().cast(),
                                    );
                                }
                                pending_thread.fetch_sub(1, Ordering::AcqRel);
                            }
                            Err(_) => std::thread::sleep(std::time::Duration::from_micros(250)),
                        }
                    }
                })
                .map_err(|e| {
                    // SAFETY: the worker never started, so reclaim the box.
                    unsafe {
                        sys::lilv_instance_free(instance);
                        drop(Box::from_raw(respond_ptr));
                    }
                    format!("Start LV2 worker thread: {e}")
                })?;
            Some(WorkerThread {
                stop,
                pending,
                join: Some(join),
                responses: respond_rx,
                respond: respond_ptr,
            })
        };
        Ok(Self {
            instance,
            _features: feature_set,
            audio_inputs,
            audio_outputs,
            control_inputs,
            control_outputs,
            atom_inputs,
            atom_outputs,
            uris,
            state,
            worker,
            worker_interface,
            run,
            handle,
            report_outputs: std::env::var_os("RUSTY_DEBUG_LV2_OUTPUTS").is_some(),
            path_features,
            state_dir,
        })
    }

    pub fn params(&self) -> &[ParamState] {
        &self.control_inputs
    }

    pub fn param_values(&self) -> Vec<(u32, f64)> {
        self.control_inputs
            .iter()
            .map(|param| (param.index, param.normalized()))
            .collect()
    }

    pub fn set_param(&mut self, index: u32, normalized: f64) {
        if let Some(param) = self.control_inputs.iter_mut().find(|p| p.index == index) {
            *param.value = param.plain(normalized);
        }
    }

    pub fn changed_params(&mut self) -> Vec<(u32, f64)> {
        let mut changed = Vec::new();
        for param in &mut self.control_inputs {
            if (*param.value - param.last_reported).abs() > f32::EPSILON {
                param.last_reported = *param.value;
                changed.push((param.index, param.normalized()));
            }
        }
        changed
    }

    fn build_atom_sequence(
        &mut self,
        transport: PluginTransport,
        midi: &[LiveMidiEvent],
    ) -> Result<(), String> {
        let uris = self.uris;
        let Some(atom) = self.atom_inputs.first_mut() else {
            return Ok(());
        };
        atom.clear(uris.sequence);
        // Fixed stack storage: no allocation on the processing path.
        let mut body = [0_u8; ATOM_TRANSPORT_OBJECT_BYTES];
        // LV2_Atom_Object_Body: id (0 = blank) and the object type.
        body[0..4].copy_from_slice(&0u32.to_le_bytes());
        body[4..8].copy_from_slice(&uris.position.to_le_bytes());
        let mut at = 8usize;
        let mut property = |key: u32, type_: u32, value: &[u8]| -> Result<(), String> {
            let padded = (value.len() + 7) & !7;
            let end = at
                .checked_add(16 + padded)
                .ok_or_else(|| "LV2 transport atom size overflow".to_string())?;
            if end > body.len() {
                return Err("LV2 transport atom exceeds its fixed capacity".into());
            }
            body[at..at + 4].copy_from_slice(&key.to_le_bytes());
            body[at + 4..at + 8].copy_from_slice(&0u32.to_le_bytes());
            body[at + 8..at + 12].copy_from_slice(&(value.len() as u32).to_le_bytes());
            body[at + 12..at + 16].copy_from_slice(&type_.to_le_bytes());
            body[at + 16..at + 16 + value.len()].copy_from_slice(value);
            at = end;
            Ok(())
        };
        property(
            uris.bpm,
            uris.float,
            &(transport.tempo as f32).to_le_bytes(),
        )?;
        property(
            uris.bar,
            uris.long,
            &i64::from(transport.bar_number).to_le_bytes(),
        )?;
        property(
            uris.beat,
            uris.float,
            &((transport.song_pos_beats - transport.bar_start_beats).max(0.0) as f32).to_le_bytes(),
        )?;
        property(
            uris.speed,
            uris.float,
            &(if transport.playing() { 1.0_f32 } else { 0.0 }).to_le_bytes(),
        )?;
        if at != ATOM_TRANSPORT_OBJECT_BYTES {
            return Err("LV2 transport atom size drifted from its capacity constants".into());
        }
        if !atom.push_event(0, uris.object, &body) {
            return Err("LV2 input atom sequence capacity exceeded".into());
        }
        for message in midi {
            if message.kind == 2 {
                // Global panic: silence every channel.
                for channel in 0..16 {
                    let bytes = [0xB0 | channel, 123, 0];
                    if !atom.push_event(i64::from(message.offset), uris.midi, &bytes) {
                        return Err("LV2 input MIDI atom sequence capacity exceeded".into());
                    }
                }
                continue;
            }
            let (bytes, len) = midi_bytes(*message);
            if len == 0 {
                continue;
            }
            if !atom.push_event(i64::from(message.offset), uris.midi, &bytes[..len]) {
                return Err("LV2 input MIDI atom sequence capacity exceeded".into());
            }
        }
        Ok(())
    }

    /// Wait until the plug-in's scheduled work is done. Only for an export:
    /// it has no deadline, and blocks sent back to back would otherwise get
    /// the responses at a different place each time. Never call this live.
    pub fn finish_work(&self) {
        let Some(worker) = &self.worker else { return };
        while worker.pending.load(Ordering::Acquire) != 0
            && worker.join.as_ref().is_some_and(|join| !join.is_finished())
        {
            std::thread::sleep(std::time::Duration::from_micros(250));
        }
    }

    pub fn process(
        &mut self,
        left: &[f32; LV2_BLOCK],
        right: &[f32; LV2_BLOCK],
        transport: PluginTransport,
        midi: &[LiveMidiEvent],
        param_events: &[daw_engine::plugin_params::LiveParamEvent],
    ) -> Result<([f32; LV2_BLOCK], [f32; LV2_BLOCK]), String> {
        for event in param_events {
            self.set_param(event.id, event.value);
        }
        let mono_input = self.audio_inputs.len() == 1;
        for (index, buffer) in self.audio_inputs.iter_mut().enumerate() {
            if mono_input {
                // A mono effect on a stereo track receives the average of
                // both channels; its single output is duplicated below.
                for frame in 0..LV2_BLOCK {
                    buffer[frame] = 0.5 * (left[frame] + right[frame]);
                }
            } else {
                *buffer = if index == 0 {
                    *left
                } else if index == 1 {
                    *right
                } else {
                    [0.0; LV2_BLOCK]
                };
            }
        }
        for buffer in &mut self.audio_outputs {
            buffer.fill(0.0);
        }
        self.build_atom_sequence(transport, midi)?;
        for port in &mut self.atom_outputs {
            port.offer_capacity(self.uris.chunk);
        }
        if let Some(worker) = &mut self.worker {
            worker.drain_responses(self.handle, self.worker_interface);
        }
        // SAFETY: ports are connected and the instance is activated.
        unsafe { (self.run)(self.handle, LV2_BLOCK as u32) };
        if let Some(worker) = &self.worker {
            if !self.worker_interface.is_null() {
                // SAFETY: the C shim validates the interface and the instance
                // is live for its lifetime.
                unsafe {
                    rusty_lv2_worker_end_run(self.worker_interface, self.handle);
                }
            }
            let _ = worker;
        }
        if std::env::var_os("RUSTY_DEBUG_LV2_OUTPUTS").is_some() {
            // Read the plug-in's atom output headers so a malformed reply is
            // visible in a diagnostic run rather than silently trusted.
            for port in &self.atom_outputs {
                let header = &port.storage.bytes()[..8];
                let type_ = u32::from_le_bytes(header[0..4].try_into().expect("four"));
                let size = u32::from_le_bytes(header[4..8].try_into().expect("four"));
                eprintln!("LV2 atom output type={type_} size={size}");
            }
        }
        let mut out_l = [0.0_f32; LV2_BLOCK];
        let mut out_r = [0.0_f32; LV2_BLOCK];
        match self.audio_outputs.as_slice() {
            [] => {}
            [mono] => {
                out_l = *mono;
                out_r = *mono;
            }
            [l, r, ..] => {
                out_l = *l;
                out_r = *r;
            }
        }
        for sample in out_l.iter_mut().chain(out_r.iter_mut()) {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        if self.report_outputs {
            for output in &self.control_outputs {
                eprintln!(
                    "LV2 output {} {}={}",
                    output.index, output.symbol, *output.value
                );
            }
        }
        Ok((out_l, out_r))
    }

    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        let mut store = StateStore::default();
        if let Some(state) = self.state {
            // SAFETY: state is the plug-in's live state interface.
            let interface = unsafe { &*state };
            if let Some(save) = interface.save {
                // SAFETY: the instance, the store and the path features are
                // valid for the callback.
                let status = unsafe {
                    save(
                        self.handle,
                        state_store,
                        (&mut store) as *mut StateStore as *mut c_void,
                        sys::LV2_STATE_IS_POD | sys::LV2_STATE_IS_PORTABLE,
                        self.path_features.as_ptr(),
                    )
                };
                if status != sys::LV2_STATE_SUCCESS {
                    return Err("LV2 plug-in refused to save state".into());
                }
            }
        }
        let files = self
            .state_dir
            .collect_files(daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES)?;
        let ports: Vec<(String, f32)> = self
            .control_inputs
            .iter()
            .filter(|param| param.value.is_finite())
            .map(|param| (param.symbol.clone(), *param.value))
            .collect();
        if store.entries.is_empty() && files.is_empty() && ports.is_empty() {
            return Ok(Vec::new());
        }
        lv2_state::encode(&store.entries, &files, &ports, &*self._features._urid)
    }
}

impl Drop for Lv2Instance {
    fn drop(&mut self) {
        // Stop the worker before the instance can be freed.
        self.worker.take();
        // SAFETY: the instance is live and ports are still connected.
        unsafe {
            (*self.instance).deactivate();
            sys::lilv_instance_free(self.instance);
        }
    }
}

fn midi_bytes(message: LiveMidiEvent) -> ([u8; 3], usize) {
    let channel = message.channel & 0x0F;
    match message.kind {
        0 => ([0x80 | channel, message.note & 0x7F, 0], 3),
        1 => (
            [0x90 | channel, message.note & 0x7F, message.velocity & 0x7F],
            3,
        ),
        3 => ([0xB0 | channel, 64, message.velocity & 0x7F], 3),
        4 => (
            [0xE0 | channel, message.note & 0x7F, message.velocity & 0x7F],
            3,
        ),
        6 => (
            [0xB0 | channel, message.note & 0x7F, message.velocity & 0x7F],
            3,
        ),
        7 => ([0xD0 | channel, message.velocity & 0x7F, 0], 2),
        // Channel panic: all notes off. Global panic is expanded by the caller.
        2 | 5 => ([0xB0 | channel, 123, 0], 3),
        _ => ([0; 3], 0),
    }
}

// ---------------------------------------------------------------------------
// State callbacks (the blob format and path features live in lv2_state.rs)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct StateStore {
    entries: Vec<StateEntry>,
}

unsafe extern "C" fn state_store(
    handle: sys::LV2_State_Handle,
    key: u32,
    value: *const c_void,
    size: usize,
    type_: u32,
    flags: sys::LV2_State_Flags,
) -> sys::LV2_State_Status {
    if handle.is_null() {
        return 1;
    }
    // SAFETY: the handle is the StateStore owned by save_state.
    let store = unsafe { &mut *(handle.cast::<StateStore>()) };
    if size > daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES {
        return 1;
    }
    if size > 0 && value.is_null() {
        return 1;
    }
    let mut bytes = vec![0_u8; size];
    if size > 0 {
        // SAFETY: the plug-in supplied a valid value for `size` bytes.
        unsafe { ptr::copy_nonoverlapping(value.cast::<u8>(), bytes.as_mut_ptr(), size) };
    }
    store.entries.push(StateEntry {
        key,
        type_,
        flags,
        value: bytes,
    });
    0
}

unsafe extern "C" fn state_retrieve(
    handle: sys::LV2_State_Handle,
    key: u32,
    size: *mut usize,
    type_: *mut u32,
    flags: *mut sys::LV2_State_Flags,
) -> *const c_void {
    if handle.is_null() {
        return ptr::null();
    }
    // SAFETY: the handle is the StateStore owned by restore.
    let store = unsafe { &mut *(handle.cast::<StateStore>()) };
    let Some(entry) = store.entries.iter().find(|entry| entry.key == key) else {
        return ptr::null();
    };
    if !size.is_null() {
        // SAFETY: the plug-in provided valid out pointers.
        unsafe { *size = entry.value.len() };
    }
    if !type_.is_null() {
        // SAFETY: see above.
        unsafe { *type_ = entry.type_ };
    }
    if !flags.is_null() {
        // SAFETY: see above.
        unsafe { *flags = entry.flags };
    }
    entry.value.as_ptr().cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atom_storage_holds_the_maximum_protocol_packet_expansion() {
        assert_eq!(ATOM_MIDI_EVENT_BYTES, 24);
        assert_eq!(ATOM_TRANSPORT_OBJECT_BYTES, 104);
        assert_eq!(ATOM_MAX_EXPANDED_EVENTS, LIVE_MIDI_CAPACITY * 16);
        let mut atom = AtomPort::new();
        atom.clear(0);
        let body = [0_u8; ATOM_TRANSPORT_OBJECT_BYTES];
        assert!(atom.push_event(0, 1, &body));
        for index in 0..ATOM_MAX_EXPANDED_EVENTS {
            assert!(
                atom.push_event(0, 2, &[0xB0, 123, 0]),
                "maximum expansion overflowed at event {index}"
            );
        }
        let mut extra = 0usize;
        while atom.push_event(0, 2, &[0xB0, 123, 0]) {
            extra += 1;
            assert!(extra < ATOM_BYTES, "push_event never enforced capacity");
        }
        assert!(extra > 0, "fixed storage unexpectedly had no spare bytes");
        assert!(!atom.push_event(0, 2, &[0xB0, 123, 0]));
    }
}
