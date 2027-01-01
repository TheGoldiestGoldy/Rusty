// SPDX-License-Identifier: MIT OR Apache-2.0
// Based on the vst3 0.3.0 gain example by coupler-rs contributors.
// Upstream licence texts accompany this fixture.
#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr, CString};
use std::rc::Rc;
use std::slice;
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use vst3::{uid, Class, ComPtr, ComRef, ComWrapper, Steinberg::Vst::*, Steinberg::*};

static OWNER: OnceLock<std::thread::ThreadId> = OnceLock::new();

// A worker loads exactly one fixture instance. For its dual-component
// class this stands in for the component/controller message connection.
static REQUESTED_LATENCY: AtomicU32 = AtomicU32::new(0);

// The editor harness exercises a state bigger than one worker reply.
static STATE_PADDING: [u8; 256 * 1024 + 37] = [0x61; 256 * 1024 + 37];

fn large_state_enabled() -> bool {
    std::env::var_os("RUSTY_VST3_TEST_LARGE_STATE").is_some()
}

fn fixture_observe_enabled() -> bool {
    std::env::var_os("RUSTY_VST3_TEST_OBSERVE").is_some()
}

fn fixture_quantize(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * 127.0).round() as u16
}

/// Test-only MIDI mapping: when observation mode is enabled, CC1 and CC64
/// route to observation-only parameters 1 and 2 on every channel, while
/// pitch bend (129), channel aftertouch (128) and CC74 route to distinct
/// per-channel parameters so member-channel isolation can be observed.
/// Other controllers remain unmapped, matching VST3's parameter-queue route
/// for unmapped controllers.
unsafe fn fixture_midi_mapping(
    bus_index: int32,
    channel: int16,
    midi_controller_number: CtrlNumber,
    id: *mut ParamID,
) -> tresult {
    if fixture_midi2_fallback_mode().is_some() {
        if bus_index != 0 || channel != 0 {
            return kResultFalse;
        }
        // Differentiated legacy fallback IDs (parameter 0 is the audible gain reset).
        let mapped = match midi_controller_number as u32 {
            1 => 11u32,
            64 => 12u32,
            123 => 0u32,
            _ => return kResultFalse,
        };
        if !id.is_null() {
            unsafe { *id = mapped };
        }
        return kResultOk;
    }
    if !fixture_observe_enabled() || bus_index != 0 || !(0..16).contains(&channel) {
        return kResultFalse;
    }
    let mapped = match midi_controller_number as u32 {
        1 => 1u32,
        64 => 2u32,
        129 => 100u32 + channel as u32,
        128 => 200u32 + channel as u32,
        74 => 300u32 + channel as u32,
        _ => return kResultFalse,
    };
    if !id.is_null() {
        unsafe { *id = mapped };
    }
    kResultOk
}

fn fixture_midi2_full() -> bool {
    std::env::var_os("RUSTY_VST3_TEST_MIDI2_FULL").is_some()
}

const MIDI2_FULL_COUNT: usize = 4097;
const MIDI2_FULL_LATE: usize = 4096;

fn fixture_midi2_fallback_mode() -> Option<String> {
    std::env::var("RUSTY_VST3_TEST_MIDI2_FALLBACK").ok()
}

fn fixture_midi2_fallback_failed(mode: &str, direction: BusDirections) -> bool {
    let input = direction == BusDirections_::kInput as BusDirections;
    match mode {
        "input-invalid" | "input-overbound" => input,
        "output-invalid" | "output-overbound" => !input,
        _ => false,
    }
}

fn fixture_midi2_fallback_overbound(mode: &str, direction: BusDirections) -> bool {
    let input = direction == BusDirections_::kInput as BusDirections;
    (mode == "input-overbound" && input) || (mode == "output-overbound" && !input)
}

fn fixture_panic_batch_mode() -> bool {
    std::env::var_os("RUSTY_VST3_TEST_PANIC_BATCHES").is_some()
}

fn fixture_midi_mapping2_count(direction: BusDirections, panic_batch_phase: u32) -> u32 {
    if fixture_panic_batch_mode() {
        if direction != BusDirections_::kInput as BusDirections {
            return 0;
        }
        return if panic_batch_phase == 0 { 3000 } else { 1500 };
    }
    if fixture_midi2_full() {
        return MIDI2_FULL_COUNT as u32;
    }
    if let Some(mode) = fixture_midi2_fallback_mode() {
        if fixture_midi2_fallback_overbound(&mode, direction) {
            return 16_385;
        }
        return if fixture_midi2_fallback_failed(&mode, direction) {
            1
        } else {
            2
        };
    }
    if direction == BusDirections_::kInput as BusDirections && fixture_observe_enabled() {
        80
    } else {
        0
    }
}

/// IMidiMapping2 test mapping. Full mode exposes 4097 entries in each direction so the host must
/// retain entries beyond the old 4096 truncation point; the late input entry is a panic CC123
/// reset targeting gain parameter 0 (audible DSP result), and the late output entry is a
/// distinct mapping discoverable through the output API. Default mode returns the same CC1/CC64
/// assignments as the legacy IMidiMapping fixture when observation is enabled. Fallback modes
/// fail either input or output independently with an invalid list status or an over-SDK-bound
/// count while the other direction returns differentiated IMidiMapping2 ids; the legacy
/// IMidiMapping fixture then exposes distinct IDs for discovery, lookup and panic DSP checks.
unsafe fn fixture_midi_mapping2(
    direction: BusDirections,
    list: *const Midi1ControllerParamIDAssignmentList,
    panic_batch_phase: u32,
) -> tresult {
    if list.is_null() {
        return kInvalidArgument;
    }
    let list = unsafe { &*list };
    let expected = fixture_midi_mapping2_count(direction, panic_batch_phase) as usize;
    if list.count as usize != expected || (expected > 0 && list.map.is_null()) {
        return kInvalidArgument;
    }
    if expected == 0 {
        return kResultOk;
    }
    let out = unsafe { slice::from_raw_parts_mut(list.map, expected) };
    if fixture_panic_batch_mode() {
        let base = if panic_batch_phase == 0 { 10_000 } else { 20_000 };
        for (index, entry) in out.iter_mut().enumerate() {
            *entry = Midi1ControllerParamIDAssignment {
                pId: base + index as u32,
                busIndex: 0,
                channel: 0,
                controller: 123,
            };
        }
        return kResultOk;
    }
    if fixture_midi2_full() {
        if direction == BusDirections_::kInput as BusDirections {
            for (index, entry) in out.iter_mut().enumerate() {
                *entry = if index == MIDI2_FULL_LATE {
                    Midi1ControllerParamIDAssignment {
                        pId: 0,
                        busIndex: 0,
                        channel: 0,
                        controller: 123,
                    }
                } else {
                    Midi1ControllerParamIDAssignment {
                        pId: 10_000 + index as u32,
                        busIndex: 0,
                        channel: 0,
                        controller: 7,
                    }
                };
            }
        } else {
            for (index, entry) in out.iter_mut().enumerate() {
                *entry = if index == MIDI2_FULL_LATE {
                    Midi1ControllerParamIDAssignment {
                        pId: 7001,
                        busIndex: 0,
                        channel: 15,
                        controller: 64,
                    }
                } else {
                    Midi1ControllerParamIDAssignment {
                        pId: 20_000 + index as u32,
                        busIndex: 0,
                        channel: 0,
                        controller: 1,
                    }
                };
            }
        }
        return kResultOk;
    }
    if let Some(mode) = fixture_midi2_fallback_mode() {
        if fixture_midi2_fallback_failed(&mode, direction) {
            return kInvalidArgument;
        }
        if direction == BusDirections_::kInput as BusDirections {
            out[0] = Midi1ControllerParamIDAssignment {
                pId: 9001,
                busIndex: 0,
                channel: 0,
                controller: 1,
            };
            out[1] = Midi1ControllerParamIDAssignment {
                pId: 9003,
                busIndex: 0,
                channel: 0,
                controller: 123,
            };
        } else {
            out[0] = Midi1ControllerParamIDAssignment {
                pId: 9101,
                busIndex: 0,
                channel: 0,
                controller: 64,
            };
            out[1] = Midi1ControllerParamIDAssignment {
                pId: 9102,
                busIndex: 0,
                channel: 15,
                controller: 64,
            };
        }
        return kResultOk;
    }
    for channel in 0..16u8 {
        let base = channel as usize * 5;
        out[base] = Midi1ControllerParamIDAssignment {
            pId: 1,
            busIndex: 0,
            channel,
            controller: 1,
        };
        out[base + 1] = Midi1ControllerParamIDAssignment {
            pId: 2,
            busIndex: 0,
            channel,
            controller: 64,
        };
        out[base + 2] = Midi1ControllerParamIDAssignment {
            pId: 100 + u32::from(channel),
            busIndex: 0,
            channel,
            controller: 129,
        };
        out[base + 3] = Midi1ControllerParamIDAssignment {
            pId: 200 + u32::from(channel),
            busIndex: 0,
            channel,
            controller: 128,
        };
        out[base + 4] = Midi1ControllerParamIDAssignment {
            pId: 300 + u32::from(channel),
            busIndex: 0,
            channel,
            controller: 74,
        };
    }
    kResultOk
}

#[derive(Clone, Copy, Default)]
struct ObservedEvent {
    block: u32,
    offset: i32,
    kind: u8,
    channel: u8,
    pitch: u8,
    value: u16,
}

#[derive(Clone, Copy, Default)]
struct ObservedParam {
    block: u32,
    id: u32,
    offset: i32,
    value: f32,
}

struct Observation {
    next_block: u32,
    events: Vec<ObservedEvent>,
    params: Vec<ObservedParam>,
}

impl Observation {
    fn new() -> Self {
        Self {
            next_block: 0,
            events: Vec::with_capacity(16 * 1024),
            params: Vec::with_capacity(4 * 1024),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(12 + self.events.len() * 16 + self.params.len() * 16);
        bytes.extend_from_slice(b"OBS1");
        bytes.extend_from_slice(&(self.events.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(self.params.len() as u32).to_le_bytes());
        for event in &self.events {
            bytes.extend_from_slice(&event.block.to_le_bytes());
            bytes.extend_from_slice(&event.offset.to_le_bytes());
            bytes.push(event.kind);
            bytes.push(event.channel);
            bytes.push(event.pitch);
            bytes.extend_from_slice(&event.value.to_le_bytes());
            bytes.extend_from_slice(&[0_u8; 3]);
        }
        for param in &self.params {
            bytes.extend_from_slice(&param.block.to_le_bytes());
            bytes.extend_from_slice(&param.id.to_le_bytes());
            bytes.extend_from_slice(&param.offset.to_le_bytes());
            bytes.extend_from_slice(&param.value.to_bits().to_le_bytes());
        }
        bytes
    }
}

struct Lookahead {
    frames: [[f32; 2]; 256],
    cursor: usize,
}

fn assert_owner() {
    assert_eq!(
        OWNER.get(),
        Some(&std::thread::current().id()),
        "VST3 owner-thread call"
    );
}

fn gate(name: &str) -> bool {
    let Some(directory) = std::env::var_os("RUSTY_VST3_TEST_GATE").map(std::path::PathBuf::from)
    else {
        return false;
    };
    let request = directory.join(format!("hold-{name}"));
    if !request.exists() {
        return true;
    }
    // Gate only the next invocation and signal when it has entered.
    if std::fs::remove_file(request).is_err()
        || std::fs::write(directory.join(format!("entered-{name}")), b"").is_err()
    {
        return false;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if directory.join(format!("release-{name}")).exists() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    false
}

unsafe fn write_bytes(state: *mut IBStream, bytes: &[u8]) -> tresult {
    let Some(stream) = ComRef::from_raw(state) else {
        return kResultFalse;
    };
    let mut sent = 0usize;
    while sent < bytes.len() {
        let mut count = 0;
        let result = stream.write(
            bytes[sent..].as_ptr() as *mut c_void,
            (bytes.len() - sent) as i32,
            &mut count,
        );
        if result != kResultOk || count <= 0 {
            return kResultFalse;
        }
        sent += count as usize;
    }
    kResultOk
}

unsafe fn write_gain(state: *mut IBStream, gain: f64) -> tresult {
    unsafe { write_bytes(state, &gain.to_le_bytes()) }
}

unsafe fn read_gain(state: *mut IBStream) -> Option<f64> {
    let mut bytes = [0; 8];
    let mut count = 0;
    let result = ComRef::from_raw(state)?.read(bytes.as_mut_ptr().cast(), 8, &mut count);
    (result == kResultOk && count == 8).then(|| f64::from_le_bytes(bytes))
}

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    let c_string = CString::new(src).unwrap_or_else(|_| CString::default());
    let bytes = c_string.as_bytes_with_nul();

    for (src, dst) in bytes.iter().zip(dst.iter_mut()) {
        *dst = *src as c_char;
    }

    if bytes.len() > dst.len() {
        if let Some(last) = dst.last_mut() {
            *last = 0;
        }
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let mut len = 0;
    for (src, dst) in src.encode_utf16().zip(dst.iter_mut()) {
        *dst = src as TChar;
        len += 1;
    }

    if len < dst.len() {
        dst[len] = 0;
    } else if let Some(last) = dst.last_mut() {
        *last = 0;
    }
}

unsafe fn len_wstring(string: *const TChar) -> usize {
    let mut len = 0;

    while *string.offset(len) != 0 {
        len += 1;
    }

    len as usize
}

const PLUGIN_NAME: &'static str = "Gain (vst3-rs example plugin)";
// A second processor in the same bundle, half as loud as the first, so a host
// that loads the wrong class is heard.
const QUIET_PLUGIN_NAME: &'static str = "Quiet gain";
const QUIET_CID: TUID = uid(0x5C1D2E30, 0x4B6F4A11, 0x9D0E7A52, 0x1F3B8C44);

struct GainProcessor {
    gain: AtomicU64,
    /// What the dry signal is multiplied by at full gain.
    level: f32,
    instrument: bool,
    // Repeated NoteOns are distinct voices in the capacity-boundary fixture.
    note_count: AtomicUsize,
    latency: AtomicU32,
    lookahead: Option<RefCell<Lookahead>>,
    transport_echo: bool,
    observe: bool,
    observation: Mutex<Observation>,
    /// Takes a parameter only in a block with samples, as plug-ins do that
    /// read them inside their sample loop, and saves what its blocks were.
    window_edit: bool,
    /// Blocks run, then the samples and the transport state of the latest.
    blocks: [AtomicU32; 3],
    #[cfg(feature = "single-component")]
    controller: GainController,
}

impl Class for GainProcessor {
    #[cfg(not(feature = "single-component"))]
    type Interfaces = (IComponent, IAudioProcessor, IProcessContextRequirements);
    #[cfg(feature = "single-component")]
    type Interfaces = (
        IComponent,
        IAudioProcessor,
        IProcessContextRequirements,
        IEditController,
        IMidiMapping,
        IMidiMapping2,
        IMidiLearn,
    );
}

impl GainProcessor {
    const CID: TUID = uid(0x6E332252, 0x54224A00, 0xAA69301A, 0xF318797D);

    fn new(level: f32) -> GainProcessor {
        GainProcessor {
            gain: AtomicU64::new(1.0f64.to_bits()),
            level,
            instrument: std::env::var_os("RUSTY_VST3_TEST_INSTRUMENT").is_some(),
            note_count: AtomicUsize::new(0),
            latency: AtomicU32::new(0),
            transport_echo: std::env::var_os("RUSTY_VST3_TEST_TRANSPORT").is_some(),
            lookahead: std::env::var_os("RUSTY_VST3_TEST_LATENCY").map(|_| {
                RefCell::new(Lookahead {
                    frames: [[0.0; 2]; 256],
                    cursor: 0,
                })
            }),
            observe: fixture_observe_enabled(),
            observation: Mutex::new(Observation::new()),
            window_edit: std::env::var_os("RUSTY_VST3_TEST_WINDOW_EDIT").is_some(),
            blocks: Default::default(),
            #[cfg(feature = "single-component")]
            controller: GainController::new(),
        }
    }

    fn observe_process(&self, data: &ProcessData) {
        let mut observed = self
            .observation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let block = observed.next_block;
        observed.next_block = observed.next_block.wrapping_add(1);
        unsafe {
            if let Some(param_changes) = ComRef::from_raw(data.inputParameterChanges) {
                let param_count = param_changes.getParameterCount();
                for param_index in 0..param_count {
                    if let Some(param_queue) =
                        ComRef::from_raw(param_changes.getParameterData(param_index))
                    {
                        let id = param_queue.getParameterId();
                        let point_count = param_queue.getPointCount();
                        for point_index in 0..point_count {
                            let mut offset = 0;
                            let mut value = 0.0;
                            if param_queue.getPoint(point_index, &mut offset, &mut value)
                                == kResultTrue
                            {
                                observed.params.push(ObservedParam {
                                    block,
                                    id,
                                    offset,
                                    value: value as f32,
                                });
                            }
                        }
                    }
                }
            }
            if let Some(events) = ComRef::from_raw(data.inputEvents) {
                for index in 0..events.getEventCount() {
                    let mut event = std::mem::MaybeUninit::<Event>::uninit();
                    if events.getEvent(index, event.as_mut_ptr()) == kResultOk {
                        let event = event.assume_init();
                        let (kind, channel, pitch, value) = match event.r#type as u32 {
                            Event_::EventTypes_::kNoteOnEvent => (
                                0,
                                event.__field0.noteOn.channel.clamp(0, 15) as u8,
                                event.__field0.noteOn.pitch.clamp(0, 127) as u8,
                                fixture_quantize(event.__field0.noteOn.velocity),
                            ),
                            Event_::EventTypes_::kNoteOffEvent => (
                                1,
                                event.__field0.noteOff.channel.clamp(0, 15) as u8,
                                event.__field0.noteOff.pitch.clamp(0, 127) as u8,
                                fixture_quantize(event.__field0.noteOff.velocity),
                            ),
                            Event_::EventTypes_::kPolyPressureEvent => (
                                2,
                                event.__field0.polyPressure.channel.clamp(0, 15) as u8,
                                event.__field0.polyPressure.pitch.clamp(0, 127) as u8,
                                fixture_quantize(event.__field0.polyPressure.pressure),
                            ),
                            other => (3, 0, 0, other as u16),
                        };
                        observed.events.push(ObservedEvent {
                            block,
                            offset: event.sampleOffset,
                            kind,
                            channel,
                            pitch,
                            value,
                        });
                    }
                }
            }
        }
    }
}

impl IPluginBaseTrait for GainProcessor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        OWNER.get_or_init(|| std::thread::current().id());
        assert_owner();
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        assert_owner();
        kResultOk
    }
}

impl IComponentTrait for GainProcessor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        if cfg!(feature = "single-component") {
            kResultFalse
        } else {
            *class_id = GainController::CID;
            kResultOk
        }
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, mediaType: MediaType, dir: BusDirection) -> i32 {
        match mediaType as BusDirections {
            MediaTypes_::kAudio => match dir as BusDirections {
                BusDirections_::kInput => i32::from(!self.instrument) * 2,
                BusDirections_::kOutput => 1,
                _ => 0,
            },
            MediaTypes_::kEvent => i32::from(
                (self.instrument || fixture_midi2_full())
                    && dir == BusDirections_::kInput as BusDirection,
            ),
            _ => 0,
        }
    }

    unsafe fn getBusInfo(
        &self,
        mediaType: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        match mediaType as MediaTypes {
            MediaTypes_::kAudio => match dir as BusDirections {
                BusDirections_::kInput => match index {
                    0 => {
                        let bus = &mut *bus;

                        bus.mediaType = MediaTypes_::kAudio as MediaType;
                        bus.direction = BusDirections_::kInput as BusDirection;
                        bus.channelCount = 2;
                        copy_wstring("Input", &mut bus.name);
                        bus.busType = BusTypes_::kMain as BusType;
                        bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;

                        kResultOk
                    }
                    1 if !self.instrument => {
                        let bus = &mut *bus;

                        bus.mediaType = MediaTypes_::kAudio as MediaType;
                        bus.direction = BusDirections_::kInput as BusDirection;
                        bus.channelCount = 2;
                        copy_wstring("Sidechain In", &mut bus.name);
                        bus.busType = BusTypes_::kAux as BusType;
                        // Aux buses start inactive; the host activates this one.
                        bus.flags = 0;

                        kResultOk
                    }
                    _ => kInvalidArgument,
                },
                BusDirections_::kOutput => match index {
                    0 => {
                        let bus = &mut *bus;

                        bus.mediaType = MediaTypes_::kAudio as MediaType;
                        bus.direction = BusDirections_::kOutput as BusDirection;
                        bus.channelCount = 2;
                        copy_wstring("Output", &mut bus.name);
                        bus.busType = BusTypes_::kMain as BusType;
                        bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32 as uint32;

                        kResultOk
                    }
                    _ => kInvalidArgument,
                },
                _ => kInvalidArgument,
            },
            MediaTypes_::kEvent
                if (self.instrument || fixture_midi2_full())
                    && dir == BusDirections_::kInput as BusDirection
                    && index == 0 =>
            {
                let bus = &mut *bus;
                bus.mediaType = MediaTypes_::kEvent as MediaType;
                bus.direction = BusDirections_::kInput as BusDirection;
                bus.channelCount = 16;
                copy_wstring("MIDI In", &mut bus.name);
                bus.busType = BusTypes_::kMain as BusType;
                bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
                kResultOk
            }
            MediaTypes_::kEvent => kInvalidArgument,
            _ => kInvalidArgument,
        }
    }

    unsafe fn getRoutingInfo(
        &self,
        _in_info: *mut RoutingInfo,
        _out_info: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(
        &self,
        _media_type: MediaType,
        _dir: BusDirection,
        _index: i32,
        _state: TBool,
    ) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, state: TBool) -> tresult {
        assert_owner();
        if self.lookahead.is_some() && state != 0 {
            self.latency
                .store(REQUESTED_LATENCY.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        assert_owner();
        let Some(gain) = read_gain(state) else {
            return kResultFalse;
        };
        if large_state_enabled() {
            // SAFETY: read_gain already checked the same live stream pointer.
            let stream = unsafe { ComRef::from_raw(state) }.unwrap();
            let mut buffer = [0u8; 1024];
            for chunk in STATE_PADDING.chunks(buffer.len()) {
                let mut count = 0;
                // SAFETY: the buffer has room for all requested bytes.
                let result = unsafe {
                    stream.read(buffer.as_mut_ptr().cast(), chunk.len() as i32, &mut count)
                };
                if result != kResultOk || count as usize != chunk.len() || &buffer[..chunk.len()] != chunk {
                    return kResultFalse;
                }
            }
        }
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        #[cfg(feature = "single-component")]
        self.controller.gain.set(gain);
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        assert_owner();
        if !gate("state") {
            return kResultFalse;
        }
        if unsafe { write_gain(state, f64::from_bits(self.gain.load(Ordering::Relaxed))) }
            != kResultOk
        {
            return kResultFalse;
        }
        if self.observe {
            let observed = self
                .observation
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let bytes = observed.encode();
            return unsafe { write_bytes(state, &bytes) };
        }
        if self.window_edit {
            for count in &self.blocks {
                let bytes = count.load(Ordering::Relaxed).to_le_bytes();
                // SAFETY: write_gain used the same live state stream above.
                if unsafe { write_bytes(state, &bytes) } != kResultOk {
                    return kResultFalse;
                }
            }
            return kResultOk;
        }
        if large_state_enabled() {
            // SAFETY: write_gain used the same live state stream above.
            return unsafe { write_bytes(state, &STATE_PADDING) };
        }
        kResultOk
    }
}

impl IAudioProcessorTrait for GainProcessor {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        num_ins: i32,
        outputs: *mut SpeakerArrangement,
        num_outs: i32,
    ) -> tresult {
        let expected_ins = i32::from(!self.instrument);
        if num_ins < expected_ins || num_ins > expected_ins * 2 || num_outs != 1 {
            return kResultFalse;
        }

        let arrangements = slice::from_raw_parts(inputs, num_ins as usize);
        if arrangements.iter().any(|arr| *arr != SpeakerArr::kStereo)
            || *outputs != SpeakerArr::kStereo
        {
            return kResultFalse;
        }

        kResultTrue
    }

    unsafe fn getBusArrangement(
        &self,
        dir: BusDirection,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        match dir as BusDirections {
            BusDirections_::kInput => {
                if !self.instrument && index == 0 {
                    *arr = SpeakerArr::kStereo;
                    kResultOk
                } else {
                    kInvalidArgument
                }
            }
            BusDirections_::kOutput => {
                if index == 0 {
                    *arr = SpeakerArr::kStereo;
                    kResultOk
                } else {
                    kInvalidArgument
                }
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn canProcessSampleSize(&self, symbolic_sample_size: i32) -> tresult {
        match symbolic_sample_size as SymbolicSampleSizes {
            SymbolicSampleSizes_::kSample32 => kResultOk as i32,
            SymbolicSampleSizes_::kSample64 => kNotImplemented as i32,
            _ => kInvalidArgument,
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        assert_owner();
        self.latency.load(Ordering::Relaxed)
    }

    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let process_data = &*data;
        if self.observe {
            self.observe_process(process_data);
        }
        if self.window_edit {
            self.blocks[0].fetch_add(1, Ordering::Relaxed);
            self.blocks[1].store(process_data.numSamples as u32, Ordering::Relaxed);
            self.blocks[2].store((*process_data.processContext).state, Ordering::Relaxed);
            if process_data.numSamples == 0 {
                return kResultOk;
            }
        }

        if let Some(param_changes) = ComRef::from_raw(process_data.inputParameterChanges) {
            let param_count = param_changes.getParameterCount();
            for param_index in 0..param_count {
                if let Some(param_queue) =
                    ComRef::from_raw(param_changes.getParameterData(param_index))
                {
                    let param_id = param_queue.getParameterId();
                    let point_count = param_queue.getPointCount();

                    match param_id {
                        0 => {
                            let mut sample_offset = 0;
                            let mut value = 0.0;
                            let result = param_queue.getPoint(
                                point_count - 1,
                                &mut sample_offset,
                                &mut value,
                            );

                            if result == kResultTrue {
                                self.gain.store(value.to_bits(), Ordering::Relaxed);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let gain = f64::from_bits(self.gain.load(Ordering::Relaxed)) as f32;

        let num_samples = process_data.numSamples as usize;

        if self.instrument {
            if let Some(events) = ComRef::from_raw(process_data.inputEvents) {
                for index in 0..events.getEventCount() {
                    let mut event = std::mem::MaybeUninit::<Event>::uninit();
                    if events.getEvent(index, event.as_mut_ptr()) == kResultOk {
                        match event.assume_init().r#type as u32 {
                            Event_::EventTypes_::kNoteOnEvent => {
                                self.note_count.fetch_add(1, Ordering::Relaxed);
                            }
                            Event_::EventTypes_::kNoteOffEvent => {
                                let _ = self.note_count.fetch_update(
                                    Ordering::Relaxed,
                                    Ordering::Relaxed,
                                    |count| Some(count.saturating_sub(1)),
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
            if process_data.numOutputs == 1 {
                let bus = &*process_data.outputs;
                let value = if self.note_count.load(Ordering::Relaxed) > 0 {
                    0.125 * gain
                } else {
                    0.0
                };
                for channel in
                    slice::from_raw_parts(bus.__field0.channelBuffers32, bus.numChannels as usize)
                {
                    slice::from_raw_parts_mut(*channel, num_samples).fill(value);
                }
            }
            return kResultOk;
        }

        if !(1..=2).contains(&process_data.numInputs) || process_data.numOutputs != 1 {
            return kResultOk;
        }

        let input_buses =
            slice::from_raw_parts(process_data.inputs, process_data.numInputs as usize);
        let output_buses =
            slice::from_raw_parts(process_data.outputs, process_data.numOutputs as usize);

        if input_buses[0].numChannels != 2 || output_buses[0].numChannels != 2 {
            return kResultOk;
        }

        let input_channels = slice::from_raw_parts(
            input_buses[0].__field0.channelBuffers32,
            input_buses[0].numChannels as usize,
        );
        let output_channels = slice::from_raw_parts(
            output_buses[0].__field0.channelBuffers32,
            output_buses[0].numChannels as usize,
        );

        // Bus 1 is the activated sidechain/aux input. Its samples are summed
        // separately so a test can distinguish key from main audio.
        // A host may leave the aux bus switched off, with no buffers behind it.
        let key_channels = if input_buses.len() == 2 && input_buses[1].numChannels >= 2 {
            Some(slice::from_raw_parts(
                input_buses[1].__field0.channelBuffers32,
                input_buses[1].numChannels as usize,
            ))
            .filter(|key| !key[0].is_null() && !key[1].is_null())
        } else {
            None
        };
        let input_l = slice::from_raw_parts(input_channels[0], num_samples);
        let input_r = slice::from_raw_parts(input_channels[1], num_samples);
        let output_l = slice::from_raw_parts_mut(output_channels[0], num_samples);
        let output_r = slice::from_raw_parts_mut(output_channels[1], num_samples);

        if self.transport_echo {
            let context = &*process_data.processContext;
            use ProcessContext_::StatesAndFlags_ as F;
            let flag = |bit| {
                if context.state & bit as u32 != 0 {
                    1.0
                } else {
                    0.0
                }
            };
            let values = [
                context.projectTimeSamples as f32 / 48_000.0,
                context.projectTimeMusic as f32 / 16.0,
                context.tempo as f32 / 100.0,
                context.timeSigNumerator as f32 / 16.0,
                context.timeSigDenominator as f32 / 16.0,
                context.barPositionMusic as f32 / 16.0,
                context.cycleStartMusic as f32 / 16.0,
                context.cycleEndMusic as f32 / 16.0,
                flag(F::kPlaying),
                flag(F::kRecording),
                flag(F::kCycleActive),
                flag(F::kCycleValid),
                flag(F::kBarPositionValid),
                flag(F::kProjectTimeMusicValid),
            ];
            output_l.fill(0.0);
            output_r.fill(0.0);
            output_l[..values.len()].copy_from_slice(&values);
            output_r[..values.len()].copy_from_slice(&values);
            return kResultOk;
        }

        if let Some(history) = &self.lookahead {
            let mut history = history.borrow_mut();
            let delayed = self.latency.load(Ordering::Relaxed) != 0;
            for i in 0..num_samples {
                let input = [input_l[i], input_r[i]];
                let cursor = history.cursor;
                let old = std::mem::replace(&mut history.frames[cursor], input);
                history.cursor = (cursor + 1) % history.frames.len();
                let [left, right] = if delayed { old } else { input };
                output_l[i] = left;
                output_r[i] = right;
            }
            return kResultOk;
        }

        if let Some(key) = key_channels {
            let key_l = slice::from_raw_parts(key[0], num_samples);
            let key_r = slice::from_raw_parts(key[1], num_samples);
            for i in 0..num_samples {
                // Keep the dry path's wet gain so the editor playback test
                // (no key) still sees the same level; add the key separately.
                let left = self.level * gain * input_l[i] + 2.0 * key_l[i];
                let right = self.level * gain * input_r[i] + 2.0 * key_r[i];
                output_l[i] = if left.is_finite() { left } else { 0.0 };
                output_r[i] = if right.is_finite() { right } else { 0.0 };
            }
            return kResultOk;
        }

        for i in 0..num_samples {
            output_l[i] = self.level * gain * input_l[i];
            output_r[i] = self.level * gain * input_r[i];
        }

        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IProcessContextRequirementsTrait for GainProcessor {
    unsafe fn getProcessContextRequirements(&self) -> u32 {
        if self.transport_echo {
            use IProcessContextRequirements_::Flags_ as R;
            (R::kNeedProjectTimeMusic
                | R::kNeedTempo
                | R::kNeedTimeSignature
                | R::kNeedBarPositionMusic
                | R::kNeedCycleMusic) as u32
        } else {
            0
        }
    }
}

struct GainController {
    gain: Rc<Cell<f64>>,
    handler: RefCell<Option<ComPtr<IComponentHandler>>>,
    dynamic_latency: bool,
    panic_batch_mode: bool,
    panic_batch_phase: Cell<u32>,
}

impl Class for GainController {
    type Interfaces = (IEditController, IMidiMapping, IMidiMapping2, IMidiLearn);
}

impl IMidiMappingTrait for GainController {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus_index: int32,
        channel: int16,
        midi_controller_number: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        unsafe { fixture_midi_mapping(bus_index, channel, midi_controller_number, id) }
    }
}

impl IMidiMapping2Trait for GainController {
    unsafe fn getNumMidi2ControllerAssignments(&self, _direction: BusDirections) -> uint32 {
        0
    }

    unsafe fn getMidi2ControllerAssignments(
        &self,
        _direction: BusDirections,
        _list: *const Midi2ControllerParamIDAssignmentList,
    ) -> tresult {
        kResultOk
    }

    unsafe fn getNumMidi1ControllerAssignments(&self, direction: BusDirections) -> uint32 {
        fixture_midi_mapping2_count(direction, self.panic_batch_phase.get())
    }

    unsafe fn getMidi1ControllerAssignments(
        &self,
        direction: BusDirections,
        list: *const Midi1ControllerParamIDAssignmentList,
    ) -> tresult {
        unsafe { fixture_midi_mapping2(direction, list, self.panic_batch_phase.get()) }
    }
}

impl IMidiLearnTrait for GainController {
    unsafe fn onLiveMIDIControllerInput(
        &self,
        bus_index: int32,
        channel: int16,
        midi_cc: CtrlNumber,
    ) -> tresult {
        if self.panic_batch_mode
            && bus_index == 0
            && channel == 0
            && midi_cc as u32 == 123
            && self.panic_batch_phase.get() == 0
        {
            self.panic_batch_phase.set(1);
            if let Some(handler) = self.handler.borrow().as_ref() {
                return handler.restartComponent(RestartFlags_::kMidiCCAssignmentChanged);
            }
        }
        kResultFalse
    }
}

#[cfg(feature = "single-component")]
impl IMidiMappingTrait for GainProcessor {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus_index: int32,
        channel: int16,
        midi_controller_number: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        unsafe { fixture_midi_mapping(bus_index, channel, midi_controller_number, id) }
    }
}

#[cfg(feature = "single-component")]
impl IMidiMapping2Trait for GainProcessor {
    unsafe fn getNumMidi2ControllerAssignments(&self, _direction: BusDirections) -> uint32 {
        0
    }

    unsafe fn getMidi2ControllerAssignments(
        &self,
        _direction: BusDirections,
        _list: *const Midi2ControllerParamIDAssignmentList,
    ) -> tresult {
        kResultOk
    }

    unsafe fn getNumMidi1ControllerAssignments(&self, direction: BusDirections) -> uint32 {
        fixture_midi_mapping2_count(direction, self.controller.panic_batch_phase.get())
    }

    unsafe fn getMidi1ControllerAssignments(
        &self,
        direction: BusDirections,
        list: *const Midi1ControllerParamIDAssignmentList,
    ) -> tresult {
        unsafe { fixture_midi_mapping2(direction, list, self.controller.panic_batch_phase.get()) }
    }
}

#[cfg(feature = "single-component")]
impl IMidiLearnTrait for GainProcessor {
    unsafe fn onLiveMIDIControllerInput(
        &self,
        bus_index: int32,
        channel: int16,
        midi_cc: CtrlNumber,
    ) -> tresult {
        if self.controller.panic_batch_mode
            && bus_index == 0
            && channel == 0
            && midi_cc as u32 == 123
            && self.controller.panic_batch_phase.get() == 0
        {
            self.controller.panic_batch_phase.set(1);
            if let Some(handler) = self.controller.handler.borrow().as_ref() {
                return handler.restartComponent(RestartFlags_::kMidiCCAssignmentChanged);
            }
        }
        kResultFalse
    }
}

impl GainController {
    const CID: TUID = uid(0x1BA8A477, 0xEE0A4A2D, 0x80F50D14, 0x13D2EAA0);

    fn new() -> GainController {
        GainController {
            gain: Rc::new(Cell::new(1.0)),
            handler: RefCell::new(None),
            dynamic_latency: std::env::var_os("RUSTY_VST3_TEST_LATENCY").is_some(),
            panic_batch_mode: fixture_panic_batch_mode(),
            panic_batch_phase: Cell::new(0),
        }
    }
}

impl GainController {
    unsafe fn set_gain(&self, gain: f64) {
        self.gain.set(gain);
        if self.dynamic_latency {
            let requested = if gain == 0.75 { 256 } else { 0 };
            if REQUESTED_LATENCY.swap(requested, Ordering::Relaxed) != requested {
                if let Some(handler) = self.handler.borrow().as_ref() {
                    assert_eq!(
                        handler.restartComponent(RestartFlags_::kLatencyChanged),
                        kResultOk
                    );
                }
            }
        }
    }

    fn create_view(&self) -> *mut IPlugView {
        let feedback = if std::env::var_os("RUSTY_VST3_TEST_FEEDBACK").is_some() {
            Some((
                Rc::clone(&self.gain),
                self.handler.borrow().clone().expect("component handler"),
            ))
        } else {
            None
        };
        // The view turns the gain knob as it opens and as it closes. Only a
        // block carries that to the processor, whose state the host saves.
        let turned = std::env::var_os("RUSTY_VST3_TEST_WINDOW_EDIT")
            .map(|_| self.handler.borrow().clone().expect("component handler"));
        ComWrapper::new(SlowView { feedback, turned })
            .to_com_ptr::<IPlugView>()
            .unwrap()
            .into_raw()
    }

    unsafe fn set_handler(&self, handler: *mut IComponentHandler) {
        self.handler
            .replace(ComRef::from_raw(handler).map(|handler| handler.to_com_ptr()));
    }
}

impl IPluginBaseTrait for GainController {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        OWNER.get_or_init(|| std::thread::current().id());
        assert_owner();
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        assert_owner();
        kResultOk
    }
}

impl IEditControllerTrait for GainController {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kNotImplemented
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        assert_owner();
        let Some(gain) = read_gain(state) else {
            return kResultFalse;
        };
        self.gain.set(gain);
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        assert_owner();
        write_gain(state, self.gain.get())
    }

    unsafe fn getParameterCount(&self) -> i32 {
        1
    }

    unsafe fn getParameterInfo(&self, param_index: i32, info: *mut ParameterInfo) -> tresult {
        match param_index {
            0 => {
                let info = &mut *info;

                info.id = 0;
                copy_wstring("Gain", &mut info.title);
                copy_wstring("Gain", &mut info.shortTitle);
                copy_wstring("", &mut info.units);
                info.stepCount = 0;
                info.defaultNormalizedValue = 1.0;
                info.unitId = 0;
                info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate as i32;

                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn getParamStringByValue(
        &self,
        id: u32,
        value_normalized: f64,
        string: *mut String128,
    ) -> tresult {
        assert_owner();
        if !gate("format") {
            return kResultFalse;
        }
        let slice = unsafe { &mut *string };

        match id {
            0 => {
                let display = value_normalized.to_string();
                copy_wstring(&display, slice);
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn getParamValueByString(
        &self,
        id: u32,
        string: *mut TChar,
        value_normalized: *mut f64,
    ) -> tresult {
        match id {
            0 => {
                let len = len_wstring(string as *const TChar);
                if let Ok(string) =
                    String::from_utf16(slice::from_raw_parts(string as *const u16, len))
                {
                    if let Ok(value) = f64::from_str(&string) {
                        *value_normalized = value;
                        return kResultOk;
                    }
                }
                kInvalidArgument
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn normalizedParamToPlain(&self, id: u32, value_normalized: f64) -> f64 {
        match id {
            0 => value_normalized,
            _ => 0.0,
        }
    }

    unsafe fn plainParamToNormalized(&self, id: u32, plain_value: f64) -> f64 {
        match id {
            0 => plain_value,
            _ => 0.0,
        }
    }

    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        assert_owner();
        match id {
            0 => self.gain.get(),
            _ => 0.0,
        }
    }

    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        assert_owner();
        match id {
            0 => {
                self.set_gain(value);
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.set_handler(handler);
        kResultOk
    }

    unsafe fn createView(&self, _name: *const c_char) -> *mut IPlugView {
        self.create_view()
    }
}

#[cfg(feature = "single-component")]
impl IEditControllerTrait for GainProcessor {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kNotImplemented
    }

    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        assert_owner();
        kNotImplemented
    }

    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        assert_owner();
        kNotImplemented
    }

    unsafe fn getParameterCount(&self) -> i32 {
        1
    }

    unsafe fn getParameterInfo(&self, param_index: i32, info: *mut ParameterInfo) -> tresult {
        match param_index {
            0 => {
                let info = &mut *info;

                info.id = 0;
                copy_wstring("Gain", &mut info.title);
                copy_wstring("Gain", &mut info.shortTitle);
                copy_wstring("", &mut info.units);
                info.stepCount = 0;
                info.defaultNormalizedValue = 1.0;
                info.unitId = 0;
                info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate as i32;

                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn getParamStringByValue(
        &self,
        id: u32,
        value_normalized: f64,
        string: *mut String128,
    ) -> tresult {
        assert_owner();
        if !gate("format") {
            return kResultFalse;
        }
        let slice = unsafe { &mut *string };

        match id {
            0 => {
                let display = value_normalized.to_string();
                copy_wstring(&display, slice);
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn getParamValueByString(
        &self,
        id: u32,
        string: *mut TChar,
        value_normalized: *mut f64,
    ) -> tresult {
        match id {
            0 => {
                let len = len_wstring(string as *const TChar);
                if let Ok(string) =
                    String::from_utf16(slice::from_raw_parts(string as *const u16, len))
                {
                    if let Ok(value) = f64::from_str(&string) {
                        *value_normalized = value;
                        return kResultOk;
                    }
                }
                kInvalidArgument
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn normalizedParamToPlain(&self, id: u32, value_normalized: f64) -> f64 {
        match id {
            0 => value_normalized,
            _ => 0.0,
        }
    }

    unsafe fn plainParamToNormalized(&self, id: u32, plain_value: f64) -> f64 {
        match id {
            0 => plain_value,
            _ => 0.0,
        }
    }

    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        assert_owner();
        match id {
            0 => self.controller.gain.get(),
            _ => 0.0,
        }
    }

    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        assert_owner();
        match id {
            0 => {
                self.controller.set_gain(value);
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.controller.set_handler(handler);
        kResultOk
    }

    unsafe fn createView(&self, _name: *const c_char) -> *mut IPlugView {
        self.controller.create_view()
    }
}

struct SlowView {
    feedback: Option<(Rc<Cell<f64>>, ComPtr<IComponentHandler>)>,
    turned: Option<ComPtr<IComponentHandler>>,
}

impl SlowView {
    /// Turn the gain knob, when the test asked for that.
    fn turn(&self, gain: f64) {
        let Some(handler) = &self.turned else {
            return;
        };
        // SAFETY: the handler is the host's live object, called on its thread.
        unsafe {
            assert_eq!(handler.beginEdit(0), kResultOk);
            assert_eq!(handler.performEdit(0, gain), kResultOk);
            assert_eq!(handler.endEdit(0), kResultOk);
        }
    }
}

impl Class for SlowView {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for SlowView {
    unsafe fn isPlatformTypeSupported(&self, platform: FIDString) -> tresult {
        if CStr::from_ptr(platform).to_bytes() == b"X11EmbedWindowID" {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, _parent: *mut c_void, _platform: FIDString) -> tresult {
        assert_owner();
        if !gate("attach") {
            return kResultFalse;
        }
        if let Some((gain, handler)) = &self.feedback {
            assert_eq!(handler.beginEdit(0), kResultOk);
            let state_handler = handler
                .cast::<IComponentHandler2>()
                .expect("dirty-state interface");
            assert_eq!(state_handler.setDirty(1), kResultOk);
            // A preset changes a controller value without performEdit. The
            // host can discover it only by honoring kParamValuesChanged.
            gain.set(0.625);
            assert_eq!(
                handler.restartComponent(RestartFlags_::kParamValuesChanged),
                kResultOk
            );
        }
        self.turn(0.5);
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        assert_owner();
        if let Some((_, handler)) = &self.feedback {
            assert_eq!(handler.endEdit(0), kResultOk);
        }
        self.turn(0.75);
        kResultOk
    }
    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _key: char16, _code: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _key: char16, _code: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        *size = ViewRect {
            left: 0,
            top: 0,
            right: 320,
            bottom: 200,
        };
        kResultOk
    }
    unsafe fn onSize(&self, _size: *mut ViewRect) -> tresult {
        kResultOk
    }
    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, _frame: *mut IPlugFrame) -> tresult {
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        kResultFalse
    }
    unsafe fn checkSizeConstraint(&self, _rect: *mut ViewRect) -> tresult {
        kResultFalse
    }
}

struct Factory {}

impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let info = &mut *info;

        copy_cstring("Vendor", &mut info.vendor);
        copy_cstring("https://example.com", &mut info.url);
        copy_cstring("someone@example.com", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;

        kResultOk
    }

    unsafe fn countClasses(&self) -> i32 {
        3
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        match index {
            0 => {
                let info = &mut *info;
                info.cid = GainProcessor::CID;
                info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
                copy_cstring("Audio Module Class", &mut info.category);
                copy_cstring(PLUGIN_NAME, &mut info.name);

                kResultOk
            }
            1 => {
                let info = &mut *info;
                info.cid = GainController::CID;
                info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
                copy_cstring("Component Controller Class", &mut info.category);
                copy_cstring(PLUGIN_NAME, &mut info.name);

                kResultOk
            }
            2 => {
                let info = &mut *info;
                info.cid = QUIET_CID;
                info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
                copy_cstring("Audio Module Class", &mut info.category);
                copy_cstring(QUIET_PLUGIN_NAME, &mut info.name);

                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        let instance = match *(cid as *const TUID) {
            GainProcessor::CID => Some(
                ComWrapper::new(GainProcessor::new(0.5))
                    .to_com_ptr::<FUnknown>()
                    .unwrap(),
            ),
            QUIET_CID => Some(
                ComWrapper::new(GainProcessor::new(0.25))
                    .to_com_ptr::<FUnknown>()
                    .unwrap(),
            ),
            GainController::CID => Some(
                ComWrapper::new(GainController::new())
                    .to_com_ptr::<FUnknown>()
                    .unwrap(),
            ),
            _ => None,
        };

        if let Some(instance) = instance {
            let ptr = instance.as_ptr();
            ((*(*ptr).vtbl).queryInterface)(ptr, iid as *mut TUID, obj)
        } else {
            kInvalidArgument
        }
    }
}

#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn ExitDll() -> bool {
    true
}

#[cfg(target_os = "macos")]
#[no_mangle]
extern "system" fn BundleEntry(_bundle_ref: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[no_mangle]
extern "system" fn BundleExit() -> bool {
    true
}

#[cfg(target_os = "linux")]
#[no_mangle]
extern "system" fn ModuleEntry(_library_handle: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "linux")]
#[no_mangle]
extern "system" fn ModuleExit() -> bool {
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory {})
        .to_com_ptr::<IPluginFactory>()
        .unwrap()
        .into_raw()
}
