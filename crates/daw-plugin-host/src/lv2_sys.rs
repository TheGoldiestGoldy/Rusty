// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal C ABI surface for hosting LV2 plug-ins with Lilv (launch 290).
//!
//! Only the types and functions this worker uses are declared here. The
//! bindings are hand-written so the host does not need bindgen or a C
//! compiler at build time; the system `liblilv-0` is linked directly and the
//! LV2 headers are only a build-time reference. Everything in this module is
//! unsafe: callers must uphold the LV2 and Lilv threading and lifetime rules.
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

use std::ffi::{c_char, c_int, c_void};

// ---------------------------------------------------------------------------
// Lilv (ISC)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct LilvWorld {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LilvNode {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LilvPlugin {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LilvPluginClass {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LilvPort {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LilvPlugins {
    _private: [u8; 0],
}

#[repr(C)]
pub struct LilvIter {
    _private: [u8; 0],
}

/// Lilv exposes this layout in its public header so simple inline accessors
/// can reach the LV2 descriptor and handle.
#[repr(C)]
pub struct LilvInstance {
    pub lv2_descriptor: *const LV2_Descriptor,
    pub lv2_handle: LV2_Handle,
    pub pimpl: *mut c_void,
}

// SAFETY: these follow the declarations in `lilv/lilv.h`.
#[link(name = "lilv-0")]
unsafe extern "C" {
    pub fn lilv_world_new() -> *mut LilvWorld;
    pub fn lilv_world_free(world: *mut LilvWorld);
    pub fn lilv_world_load_all(world: *mut LilvWorld);
    pub fn lilv_world_load_bundle(world: *mut LilvWorld, bundle_uri: *const LilvNode);
    pub fn lilv_world_get_all_plugins(world: *const LilvWorld) -> *const LilvPlugins;
    pub fn lilv_plugins_begin(plugins: *const LilvPlugins) -> *mut LilvIter;
    pub fn lilv_plugins_next(plugins: *const LilvPlugins, iter: *const LilvIter) -> *mut LilvIter;
    pub fn lilv_plugins_get(
        plugins: *const LilvPlugins,
        iter: *const LilvIter,
    ) -> *const LilvPlugin;
    pub fn lilv_plugins_get_by_uri(
        plugins: *const LilvPlugins,
        uri: *const LilvNode,
    ) -> *const LilvPlugin;

    pub fn lilv_new_uri(world: *mut LilvWorld, uri: *const c_char) -> *mut LilvNode;
    pub fn lilv_new_file_uri(
        world: *mut LilvWorld,
        host: *const c_char,
        path: *const c_char,
    ) -> *mut LilvNode;
    pub fn lilv_node_free(node: *mut LilvNode);
    pub fn lilv_node_as_string(node: *const LilvNode) -> *const c_char;
    pub fn lilv_node_is_float(node: *const LilvNode) -> bool;
    pub fn lilv_node_is_int(node: *const LilvNode) -> bool;
    pub fn lilv_node_as_float(node: *const LilvNode) -> f32;

    pub fn lilv_plugin_get_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    pub fn lilv_plugin_get_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_author_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    pub fn lilv_plugin_get_bundle_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    pub fn lilv_plugin_get_class(plugin: *const LilvPlugin) -> *const LilvPluginClass;
    pub fn lilv_plugin_get_num_ports(plugin: *const LilvPlugin) -> u32;
    pub fn lilv_plugin_get_port_by_index(plugin: *const LilvPlugin, index: u32) -> *const LilvPort;
    pub fn lilv_plugin_instantiate(
        plugin: *const LilvPlugin,
        sample_rate: f64,
        features: *const *const LV2_Feature,
    ) -> *mut LilvInstance;

    pub fn lilv_plugin_class_get_label(class: *const LilvPluginClass) -> *const LilvNode;

    pub fn lilv_port_is_a(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        class: *const LilvNode,
    ) -> bool;
    pub fn lilv_port_has_property(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        property: *const LilvNode,
    ) -> bool;
    pub fn lilv_port_get_symbol(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
    ) -> *const LilvNode;
    pub fn lilv_port_get_name(plugin: *const LilvPlugin, port: *const LilvPort) -> *mut LilvNode;
    pub fn lilv_port_get_range(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        def: *mut *mut LilvNode,
        min: *mut *mut LilvNode,
        max: *mut *mut LilvNode,
    );

    pub fn lilv_instance_free(instance: *mut LilvInstance);
}

impl LilvInstance {
    pub fn descriptor(&self) -> *const LV2_Descriptor {
        self.lv2_descriptor
    }

    pub fn handle(&self) -> LV2_Handle {
        self.lv2_handle
    }

    /// The header defines these as inline wrappers around the descriptor;
    /// Rust cannot call a C inline function, so the same dispatch is written
    /// here with the public `LilvInstance` layout.
    pub fn connect_port(&self, index: u32, data: *mut c_void) {
        // SAFETY: the instance holds a live descriptor and handle.
        unsafe {
            if let Some(connect) = (*self.lv2_descriptor).connect_port {
                connect(self.lv2_handle, index, data);
            }
        }
    }

    pub fn activate(&self) {
        // SAFETY: the instance holds a live descriptor and handle.
        unsafe {
            if let Some(activate) = (*self.lv2_descriptor).activate {
                activate(self.lv2_handle);
            }
        }
    }

    pub fn deactivate(&self) {
        // SAFETY: the instance holds a live descriptor and handle.
        unsafe {
            if let Some(deactivate) = (*self.lv2_descriptor).deactivate {
                deactivate(self.lv2_handle);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// LV2 core
// ---------------------------------------------------------------------------

pub type LV2_Handle = *mut c_void;

#[repr(C)]
pub struct LV2_Feature {
    pub uri: *const c_char,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct LV2_Descriptor {
    pub uri: *const c_char,
    pub instantiate: Option<
        unsafe extern "C" fn(
            descriptor: *const LV2_Descriptor,
            sample_rate: f64,
            bundle_path: *const c_char,
            features: *const *const LV2_Feature,
        ) -> LV2_Handle,
    >,
    pub connect_port: Option<unsafe extern "C" fn(LV2_Handle, u32, *mut c_void)>,
    pub activate: Option<unsafe extern "C" fn(LV2_Handle)>,
    pub run: Option<unsafe extern "C" fn(LV2_Handle, u32)>,
    pub deactivate: Option<unsafe extern "C" fn(LV2_Handle)>,
    pub cleanup: Option<unsafe extern "C" fn(LV2_Handle)>,
    pub extension_data: Option<unsafe extern "C" fn(uri: *const c_char) -> *const c_void>,
}

// ---------------------------------------------------------------------------
// Atom
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LV2_Atom {
    pub size: u32,
    pub type_: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LV2_Atom_Sequence_Body {
    pub unit: u32,
    pub pad: u32,
}

#[repr(C)]
pub struct LV2_Atom_Sequence {
    pub atom: LV2_Atom,
    pub body: LV2_Atom_Sequence_Body,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_Atom_Event {
    pub time_frames: i64,
    pub body: LV2_Atom,
}

// ---------------------------------------------------------------------------
// URID
// ---------------------------------------------------------------------------

pub type LV2_URID = u32;

#[repr(C)]
pub struct LV2_URID_Map {
    pub handle: *mut c_void,
    pub map: unsafe extern "C" fn(handle: *mut c_void, uri: *const c_char) -> LV2_URID,
}

#[repr(C)]
pub struct LV2_URID_Unmap {
    pub handle: *mut c_void,
    pub unmap: unsafe extern "C" fn(handle: *mut c_void, urid: LV2_URID) -> *const c_char,
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

pub type LV2_Options_Context = c_int;
pub const LV2_OPTIONS_INSTANCE: LV2_Options_Context = 0;

#[repr(C)]
pub struct LV2_Options_Option {
    pub context: LV2_Options_Context,
    pub subject: u32,
    pub key: LV2_URID,
    pub size: u32,
    pub type_: LV2_URID,
    pub value: *const c_void,
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

pub type LV2_Worker_Status = c_int;
pub const LV2_WORKER_SUCCESS: LV2_Worker_Status = 0;
pub const LV2_WORKER_ERR_UNKNOWN: LV2_Worker_Status = 1;
pub const LV2_WORKER_ERR_NO_SPACE: LV2_Worker_Status = 2;

pub type LV2_Worker_Schedule_Handle = *mut c_void;
pub type LV2_Worker_Respond_Handle = *mut c_void;

pub type LV2_Worker_Schedule_Function = unsafe extern "C" fn(
    handle: LV2_Worker_Schedule_Handle,
    size: u32,
    data: *const c_void,
) -> LV2_Worker_Status;

#[repr(C)]
pub struct LV2_Worker_Schedule {
    pub handle: LV2_Worker_Schedule_Handle,
    pub schedule_work: Option<LV2_Worker_Schedule_Function>,
}

// ---------------------------------------------------------------------------
// Log
// ---------------------------------------------------------------------------

pub type LV2_Log_Handle = *mut c_void;

#[repr(C)]
pub struct LV2_Log_Log {
    pub handle: LV2_Log_Handle,
    /// The C shim implements these variadic/va_list entry points. Rust only
    /// stores their addresses (it never calls them), so the fields stay
    /// untyped to avoid encoding a platform-specific `va_list` ABI.
    pub printf: Option<unsafe extern "C" fn()>,
    pub vprintf: Option<unsafe extern "C" fn()>,
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub type LV2_State_Flags = u32;
pub const LV2_STATE_IS_POD: LV2_State_Flags = 1 << 0;
pub const LV2_STATE_IS_PORTABLE: LV2_State_Flags = 1 << 1;

pub type LV2_State_Status = c_int;
pub const LV2_STATE_SUCCESS: LV2_State_Status = 0;

pub type LV2_State_Handle = *mut c_void;

pub const LV2_STATE__MAP_PATH: &str = "http://lv2plug.in/ns/ext/state#mapPath";
pub const LV2_STATE__MAKE_PATH: &str = "http://lv2plug.in/ns/ext/state#makePath";
pub const LV2_STATE__FREE_PATH: &str = "http://lv2plug.in/ns/ext/state#freePath";
pub const LV2_ATOM__URID: &str = "http://lv2plug.in/ns/ext/atom#URID";

/// `LV2_State_Map_Path`: the returned strings are `malloc`ed; the plug-in
/// releases them with `free_path` when that feature is offered, else `free`.
#[repr(C)]
pub struct LV2_State_Map_Path {
    pub handle: *mut c_void,
    pub abstract_path: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    pub absolute_path: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
}

#[repr(C)]
pub struct LV2_State_Make_Path {
    pub handle: *mut c_void,
    pub path: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
}

#[repr(C)]
pub struct LV2_State_Free_Path {
    pub handle: *mut c_void,
    pub free_path: unsafe extern "C" fn(*mut c_void, *mut c_char),
}

pub type LV2_State_Store_Function = unsafe extern "C" fn(
    handle: LV2_State_Handle,
    key: u32,
    value: *const c_void,
    size: usize,
    type_: u32,
    flags: LV2_State_Flags,
) -> LV2_State_Status;

pub type LV2_State_Retrieve_Function = unsafe extern "C" fn(
    handle: LV2_State_Handle,
    key: u32,
    size: *mut usize,
    type_: *mut u32,
    flags: *mut LV2_State_Flags,
) -> *const c_void;

#[repr(C)]
pub struct LV2_State_Interface {
    pub save: Option<
        unsafe extern "C" fn(
            LV2_Handle,
            LV2_State_Store_Function,
            LV2_State_Handle,
            u32,
            *const *const LV2_Feature,
        ) -> LV2_State_Status,
    >,
    pub restore: Option<
        unsafe extern "C" fn(
            LV2_Handle,
            LV2_State_Retrieve_Function,
            LV2_State_Handle,
            u32,
            *const *const LV2_Feature,
        ) -> LV2_State_Status,
    >,
}

// ---------------------------------------------------------------------------
// Feature URIs (definitions live in the LV2 headers; repeated here so the
// worker does not need a C preprocessor at runtime).
// ---------------------------------------------------------------------------

pub const LV2_URID__MAP: &str = "http://lv2plug.in/ns/ext/urid#map";
pub const LV2_URID__UNMAP: &str = "http://lv2plug.in/ns/ext/urid#unmap";
pub const LV2_OPTIONS__OPTIONS: &str = "http://lv2plug.in/ns/ext/options#options";
pub const LV2_BUF_SIZE__BOUNDED_BLOCK_LENGTH: &str =
    "http://lv2plug.in/ns/ext/buf-size#boundedBlockLength";
pub const LV2_BUF_SIZE__FIXED_BLOCK_LENGTH: &str =
    "http://lv2plug.in/ns/ext/buf-size#fixedBlockLength";
pub const LV2_BUF_SIZE__MAX_BLOCK_LENGTH: &str = "http://lv2plug.in/ns/ext/buf-size#maxBlockLength";
pub const LV2_BUF_SIZE__NOMINAL_BLOCK_LENGTH: &str =
    "http://lv2plug.in/ns/ext/buf-size#nominalBlockLength";
pub const LV2_WORKER__SCHEDULE: &str = "http://lv2plug.in/ns/ext/worker#schedule";
pub const LV2_WORKER__INTERFACE: &str = "http://lv2plug.in/ns/ext/worker#interface";
pub const LV2_LOG__LOG: &str = "http://lv2plug.in/ns/ext/log#log";
pub const LV2_STATE__INTERFACE: &str = "http://lv2plug.in/ns/ext/state#interface";
pub const LV2_PARAMETERS__SAMPLE_RATE: &str = "http://lv2plug.in/ns/ext/parameters#sampleRate";
pub const LV2_ATOM__CHUNK: &str = "http://lv2plug.in/ns/ext/atom#Chunk";
pub const LV2_ATOM__SEQUENCE: &str = "http://lv2plug.in/ns/ext/atom#Sequence";
pub const LV2_ATOM__OBJECT: &str = "http://lv2plug.in/ns/ext/atom#Object";
pub const LV2_ATOM__FLOAT: &str = "http://lv2plug.in/ns/ext/atom#Float";
pub const LV2_ATOM__INT: &str = "http://lv2plug.in/ns/ext/atom#Int";
pub const LV2_ATOM__LONG: &str = "http://lv2plug.in/ns/ext/atom#Long";
pub const LV2_ATOM__DOUBLE: &str = "http://lv2plug.in/ns/ext/atom#Double";
pub const LV2_MIDI__MIDI_EVENT: &str = "http://lv2plug.in/ns/ext/midi#MidiEvent";
pub const LV2_TIME__POSITION: &str = "http://lv2plug.in/ns/ext/time#Position";
pub const LV2_TIME__BEATS_PER_MINUTE: &str = "http://lv2plug.in/ns/ext/time#beatsPerMinute";
pub const LV2_TIME__BAR: &str = "http://lv2plug.in/ns/ext/time#bar";
pub const LV2_TIME__BAR_BEAT: &str = "http://lv2plug.in/ns/ext/time#barBeat";
pub const LV2_TIME__SPEED: &str = "http://lv2plug.in/ns/ext/time#speed";
pub const LV2_CORE__AUDIO_PORT: &str = "http://lv2plug.in/ns/lv2core#AudioPort";
pub const LV2_CORE__CONTROL_PORT: &str = "http://lv2plug.in/ns/lv2core#ControlPort";
pub const LV2_CORE__INPUT_PORT: &str = "http://lv2plug.in/ns/lv2core#InputPort";
pub const LV2_CORE__ATOM_PORT: &str = "http://lv2plug.in/ns/ext/atom#AtomPort";
pub const LV2_PORT_PROPERTY__TOGGLED: &str = "http://lv2plug.in/ns/lv2core#toggled";
pub const LV2_PORT_PROPERTY__INTEGER: &str = "http://lv2plug.in/ns/lv2core#integer";
pub const LV2_PORT_PROPERTY__NOT_ON_GUI: &str = "http://lv2plug.in/ns/lv2core#notOnGUI";
pub const LV2_PORT_PROPERTY__CONNECTION_OPTIONAL: &str =
    "http://lv2plug.in/ns/lv2core#connectionOptional";
