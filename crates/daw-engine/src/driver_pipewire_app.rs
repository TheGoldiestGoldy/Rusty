// SPDX-License-Identifier: GPL-3.0-or-later
//! Control-thread ownership, stereo routing and startup for the app driver.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use daw_core::RecordInputChannels;
use pipewire::{
    context::ContextRc,
    core::{Core, PW_ID_CORE},
    link::{Link, LinkState},
    loop_::Timeout,
    main_loop::MainLoopRc,
    metadata::Metadata,
    properties::{PropertiesBox, properties},
    registry::GlobalObject,
    types::ObjectType,
};

use super::{MAX_DUPLEX_FRAMES, NativeDuplex, native::connect_remote};
use crate::{
    AudioGraph, Controller, GraphBuilder, NodeSpec, StereoFrame,
    driver::{BufferSelection, DriverConfig, DriverInfo, StartupTiming},
    health::monotonic_ns,
    monitor::RecordingMonitor,
    realtime::PriorityStatus,
};

const STARTUP: Duration = Duration::from_millis(650);
const TICK: Duration = Duration::from_millis(10);

/// One stream writes this session capture ring; monitors and recording have independent read cursors.
#[derive(Debug, Default)]
pub struct PipeWireCapture {
    monitor: RecordingMonitor,
    claimed: AtomicBool,
    active: AtomicBool,
    routed: AtomicBool,
    last_buffer_ns: AtomicU64,
    generation: AtomicU64,
    block_seq: AtomicU64,
    block_first: AtomicU64,
    block_project_frame: AtomicU64,
    block_engine_frame: AtomicU64,
    published_end: AtomicU64,
}

impl PipeWireCapture {
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn available(&self) -> bool {
        let last = self.last_buffer_ns.load(Ordering::Acquire);
        self.active()
            && self.routed()
            && last != 0
            && monotonic_ns().saturating_sub(last) < 150_000_000
    }

    pub(super) fn routed(&self) -> bool {
        self.routed.load(Ordering::Acquire)
    }

    pub(super) fn publish(
        &self,
        now: u64,
        first: u64,
        clock: Option<crate::live_midi::LiveClockSnapshot>,
    ) {
        self.block_seq.fetch_add(1, Ordering::Relaxed);
        // Pair with the reader's acquire fence if it observes a new payload field.
        std::sync::atomic::fence(Ordering::Release);
        self.block_first.store(first, Ordering::Relaxed);
        self.block_project_frame.store(
            clock
                .filter(|clock| clock.playing)
                .map_or(u64::MAX, |clock| clock.project_frame),
            Ordering::Relaxed,
        );
        self.block_engine_frame.store(
            clock.map_or(u64::MAX, |clock| clock.clock.ref_frame),
            Ordering::Relaxed,
        );
        self.published_end
            .store(self.monitor.next_index(), Ordering::Release);
        self.block_seq.fetch_add(1, Ordering::Release);
        self.last_buffer_ns.store(now, Ordering::Release);
    }

    pub(super) fn break_capture(&self) {
        if self.last_buffer_ns.swap(0, Ordering::AcqRel) != 0 {
            self.generation.fetch_add(1, Ordering::Release);
        }
    }

    pub fn arm(self: &Arc<Self>) -> Option<PipeWireTakeReader> {
        let generation = self.generation.load(Ordering::Acquire);
        self.available().then(|| PipeWireTakeReader {
            capture: Arc::clone(self),
            generation,
            arm_index: self.monitor.next_index(),
            cursor: None,
            first_project_frame: None,
            stop_at: None,
            end_at: None,
            range: None,
        })
    }

    fn latest_block(&self) -> Option<CaptureBlock> {
        let before = self.block_seq.load(Ordering::Acquire);
        if before == 0 || !before.is_multiple_of(2) {
            return None;
        }
        let first = self.block_first.load(Ordering::Relaxed);
        let frame = self.block_project_frame.load(Ordering::Relaxed);
        let engine_frame = self.block_engine_frame.load(Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Acquire);
        (self.block_seq.load(Ordering::Relaxed) == before && engine_frame != u64::MAX).then_some(
            CaptureBlock {
                first,
                project_frame: (frame != u64::MAX).then_some(frame),
                engine_frame,
            },
        )
    }

    pub fn monitor(&self) -> &RecordingMonitor {
        &self.monitor
    }

    pub fn select_channels(frame: StereoFrame, channels: RecordInputChannels) -> StereoFrame {
        match channels {
            RecordInputChannels::Stereo => frame,
            RecordInputChannels::Mono1 => StereoFrame {
                left: frame.left,
                right: frame.left,
            },
            RecordInputChannels::Mono2 => StereoFrame {
                left: frame.right,
                right: frame.right,
            },
        }
    }
}

struct CaptureBlock {
    first: u64,
    project_frame: Option<u64>,
    engine_frame: u64,
}

struct TakeRange {
    start_engine: u64,
    start_project: u64,
    end_project: Option<u64>,
}

pub enum PipeWireTakeSample {
    Pending,
    Frame(StereoFrame),
    Interrupted,
    Complete,
}

/// A reader for one contiguous take. Writer lag or a missed capture block ends it.
pub struct PipeWireTakeReader {
    capture: Arc<PipeWireCapture>,
    generation: u64,
    arm_index: u64,
    cursor: Option<u64>,
    first_project_frame: Option<u64>,
    stop_at: Option<u64>,
    end_at: Option<u64>,
    range: Option<TakeRange>,
}

impl PipeWireTakeReader {
    /// Apply the renderer's planned record boundary before reading any samples.
    pub fn set_range(&mut self, start_engine: u64, start_project: u64, end_project: Option<u64>) {
        self.range = Some(TakeRange {
            start_engine,
            start_project,
            end_project,
        });
    }

    pub fn first_project_frame(&self) -> Option<u64> {
        self.first_project_frame
    }

    pub fn read(&mut self, stopping: bool) -> PipeWireTakeSample {
        let interrupted = || self.capture.generation.load(Ordering::Acquire) != self.generation;
        if interrupted() {
            return PipeWireTakeSample::Interrupted;
        }
        if self.cursor.is_none() {
            if stopping {
                return PipeWireTakeSample::Pending;
            }
            let Some(block) = self.capture.latest_block() else {
                return PipeWireTakeSample::Pending;
            };
            let (first, project_frame) = if let Some(range) = &self.range {
                let expected = i128::from(block.first) + i128::from(range.start_engine)
                    - i128::from(block.engine_frame);
                let Ok(first) = u64::try_from(expected.max(i128::from(self.arm_index))) else {
                    return PipeWireTakeSample::Interrupted;
                };
                let late = (i128::from(first) - expected) as u64;
                let project_frame = range.start_project.saturating_add(late);
                self.end_at = range
                    .end_project
                    .map(|end| first.saturating_add(end.saturating_sub(project_frame)));
                (first, project_frame)
            } else {
                let Some(project_frame) = block
                    .project_frame
                    .filter(|_| block.first >= self.arm_index)
                else {
                    return PipeWireTakeSample::Pending;
                };
                (block.first, project_frame)
            };
            self.cursor = Some(first);
            self.first_project_frame = Some(project_frame);
        }
        let cursor = self.cursor.as_mut().expect("take cursor initialized");
        if self.end_at.is_some_and(|end| *cursor >= end) {
            return PipeWireTakeSample::Complete;
        }
        let end = self.capture.published_end.load(Ordering::Acquire);
        let limit = if stopping {
            *self.stop_at.get_or_insert(end)
        } else {
            end
        };
        if *cursor >= limit {
            return PipeWireTakeSample::Pending;
        }
        let frame = self.capture.monitor.frame_at(*cursor);
        // The acquired publication also orders the generation of any resumed PCM.
        if interrupted() {
            return PipeWireTakeSample::Interrupted;
        }
        let Some(frame) = frame else {
            return PipeWireTakeSample::Interrupted;
        };
        *cursor += 1;
        PipeWireTakeSample::Frame(frame)
    }
}

struct CaptureClaim(Arc<PipeWireCapture>);

impl Drop for CaptureClaim {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::Release);
        self.0.routed.store(false, Ordering::Release);
        self.0.break_capture();
        self.0.claimed.store(false, Ordering::Release);
    }
}

#[derive(Clone, Debug, Default)]
pub struct PipeWireConfig {
    pub remote: Option<PathBuf>,
    pub output: Option<String>,
    pub input: Option<String>,
    pub fixed_quantum: bool,
    pub capture: Arc<PipeWireCapture>,
}

impl PipeWireConfig {
    pub fn from_environment() -> Self {
        Self {
            output: std::env::var("RUSTY_PIPEWIRE_OUTPUT")
                .ok()
                .filter(|name| !name.is_empty()),
            input: std::env::var("RUSTY_PIPEWIRE_INPUT")
                .ok()
                .filter(|name| !name.is_empty()),
            ..Self::default()
        }
    }

    fn remote_path(&self) -> Result<PathBuf, String> {
        if let Some(path) = &self.remote {
            return Ok(path.clone());
        }
        let name = std::env::var_os("PIPEWIRE_REMOTE").unwrap_or_else(|| "pipewire-0".into());
        let name = PathBuf::from(name);
        if name.is_absolute() {
            return Ok(name);
        }
        let runtime = std::env::var_os("PIPEWIRE_RUNTIME_DIR")
            .or_else(|| std::env::var_os("XDG_RUNTIME_DIR"))
            .ok_or("PipeWire runtime directory is unavailable")?;
        Ok(PathBuf::from(runtime).join(name))
    }

    /// Check that the selected server answers a protocol round trip.
    /// Call from a background worker.
    pub fn reachable(&self) -> bool {
        let Ok(remote) = self.remote_path() else {
            return false;
        };
        let Ok(socket) = connect_remote(&remote) else {
            return false;
        };
        let Ok(loop_) = MainLoopRc::new(None) else {
            return false;
        };
        let Ok(context) = ContextRc::new(&loop_, None) else {
            return false;
        };
        let Ok(core) = context.connect_fd_rc(socket, None) else {
            return false;
        };
        roundtrip(&loop_, &core, Instant::now() + STARTUP).is_ok()
    }
}

pub(crate) struct PipeWireStream {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    capture: Arc<PipeWireCapture>,
}

impl PipeWireStream {
    pub(crate) fn capture(&self) -> &PipeWireCapture {
        &self.capture
    }
}

impl Drop for PipeWireStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

type Ready = (Controller, DriverInfo, Arc<StartupTiming>);
type StartResult =
    Result<(PipeWireStream, Controller, DriverInfo, Arc<StartupTiming>), (Box<AudioGraph>, String)>;

impl PipeWireStream {
    pub(crate) fn start(graph: AudioGraph, desired: &DriverConfig, opened_ns: u64) -> StartResult {
        let config = desired.pipewire.clone();
        let rate = desired.sample_rate;
        let frames = desired.buffer_frames;
        let opened = Instant::now();
        let deadline = opened + STARTUP;
        let capture = Arc::clone(&config.capture);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker = match thread::Builder::new()
            .name("rusty-pipewire".into())
            .spawn(move || {
                // The thread owns the filter and all its proxies for their entire lifetime.
                if config.capture.claimed.swap(true, Ordering::AcqRel) {
                    let _ = sender.send(Err("native capture is already in use".into()));
                    return;
                }
                let _claim = CaptureClaim(Arc::clone(&config.capture));
                if let Err(error) = run_stream(
                    &config,
                    rate,
                    frames,
                    deadline,
                    opened_ns,
                    &stop_worker,
                    &sender,
                ) {
                    let _ = sender.try_send(Err(error));
                }
            }) {
            Ok(worker) => worker,
            Err(error) => return Err((Box::new(graph), format!("PipeWire worker: {error}"))),
        };
        let (mut controller, info, startup) = match receiver
            .recv_timeout((deadline + TICK).saturating_duration_since(Instant::now()))
        {
            Ok(Ok(ready)) => ready,
            Ok(Err(reason)) => {
                let _ = worker.join();
                return Err((Box::new(graph), reason));
            }
            Err(_) => {
                // A server or library that does not return cannot hold up fallback.
                // The worker still owns its resources and sees this flag on return.
                stop.store(true, Ordering::Release);
                return Err((Box::new(graph), "PipeWire startup deadline expired".into()));
            }
        };
        let stream = Self {
            stop,
            worker: Some(worker),
            capture,
        };
        // Open and prove the route with a silent graph. This is the first enqueue
        // on its fresh controller, so the real graph survives all startup failures.
        if let Err(graph) = controller.replace_graph(graph) {
            return Err((
                graph,
                "PipeWire startup could not queue the playback graph".into(),
            ));
        }
        Ok((stream, controller, info, startup))
    }
}

fn tick(loop_: &MainLoopRc, deadline: Instant) -> Result<(), String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err("PipeWire graph did not become ready before the startup deadline".into());
    }
    loop_.loop_().iterate(Timeout::Finite(left.min(TICK)));
    Ok(())
}

fn roundtrip(loop_: &MainLoopRc, core: &Core, deadline: Instant) -> Result<(), String> {
    let result = Rc::new(Cell::new(false));
    let done = Rc::clone(&result);
    let seq = core.sync(0).map_err(|e| e.to_string())?;
    let _listener = core
        .add_listener_local()
        .done(move |id, reply| {
            if id == PW_ID_CORE && reply == seq {
                done.set(true);
            }
        })
        .register();
    while !result.get() {
        tick(loop_, deadline)?;
    }
    Ok(())
}

type Globals = Rc<RefCell<HashMap<u32, GlobalObject<PropertiesBox>>>>;

#[derive(Clone, Copy)]
struct Port {
    node: u32,
    id: u32,
}

fn ports(
    globals: &Globals,
    node: u32,
    direction: &str,
    key: &str,
    names: [&str; 2],
) -> Option<[Port; 2]> {
    let globals = globals.borrow();
    let find = |name| {
        globals.values().find_map(|global| {
            let props = global.props.as_ref()?;
            (global.type_ == ObjectType::Port
                && props.get("node.id")?.parse::<u32>().ok()? == node
                && props.get("port.direction")? == direction
                && props.get(key)? == name)
                .then_some(Port {
                    node,
                    id: global.id,
                })
        })
    };
    Some([find(names[0])?, find(names[1])?])
}

fn endpoint(
    globals: &Globals,
    name: Option<&str>,
    class: &str,
    direction: &str,
) -> Option<(String, [Port; 2])> {
    let nodes: Vec<_> = globals
        .borrow()
        .values()
        .filter_map(|global| {
            let props = global.props.as_ref()?;
            let node_name = props.get("node.name")?;
            (global.type_ == ObjectType::Node
                && match name {
                    Some(name) => node_name == name,
                    None => props.get("media.class")? == class,
                })
            .then(|| (global.id, node_name.to_owned()))
        })
        .collect();
    // In the absence of default metadata only a unique endpoint is safe.
    let [(node, name)] = nodes.as_slice() else {
        return None;
    };
    ports(globals, *node, direction, "audio.channel", ["FL", "FR"]).map(|pair| (name.clone(), pair))
}

fn link(core: &Core, output: Port, input: Port) -> Result<Link, String> {
    core.create_object(
        "link-factory",
        &properties! {
            "link.output.node" => output.node.to_string(),
            "link.output.port" => output.id.to_string(),
            "link.input.node" => input.node.to_string(),
            "link.input.port" => input.id.to_string(),
            "object.linger" => "false",
        },
    )
    .map_err(|e| format!("PipeWire stereo link: {e}"))
}

fn run_stream(
    config: &PipeWireConfig,
    rate: u32,
    frames: u32,
    deadline: Instant,
    opened_ns: u64,
    stop: &AtomicBool,
    sender: &mpsc::SyncSender<Result<Ready, String>>,
) -> Result<(), String> {
    let loop_ = MainLoopRc::new(None).map_err(|e| e.to_string())?;
    let mut silent = GraphBuilder::new(rate);
    silent.add_node(NodeSpec::master(1));
    let silent = silent.build().map_err(|e| format!("{e:?}"))?;
    let (filter, controller, _) = NativeDuplex::open_app(
        loop_.clone(),
        &config.remote_path()?,
        silent,
        frames,
        config.fixed_quantum,
        Arc::clone(&config.capture),
    )?;
    let core = filter.core();
    let disconnected = Rc::new(Cell::new(false));
    let lost = Rc::clone(&disconnected);
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _, result, _| {
            if id == PW_ID_CORE && result == -libc::EPIPE {
                lost.set(true);
            }
        })
        .register();
    let registry = core.get_registry().map_err(|e| e.to_string())?;
    let globals = Globals::default();
    let added = Rc::clone(&globals);
    let removed = Rc::clone(&globals);
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            if matches!(
                global.type_,
                ObjectType::Node | ObjectType::Port | ObjectType::Metadata
            ) {
                added.borrow_mut().insert(global.id, global.to_owned());
            }
        })
        .global_remove(move |id| {
            removed.borrow_mut().remove(&id);
        })
        .register();

    let check_filter = || {
        #[cfg(feature = "rt-guard")]
        if filter.allocation_violation() {
            return Err("allocation in the PipeWire callback".into());
        }
        if filter.startup_error() {
            return Err("PipeWire filter rejected by the server".into());
        }
        if filter.incompatible_rate() {
            return Err(format!("PipeWire graph rate differs from {rate} Hz"));
        }
        if filter.invalid_output() || disconnected.get() {
            return Err("PipeWire output disconnected or invalid".into());
        }
        Ok(())
    };

    let (own_out, own_in) = loop {
        check_filter()?;
        let node = filter.node_id();
        if let (Some(output), Some(input)) = (
            ports(&globals, node, "out", "port.name", ["out_FL", "out_FR"]),
            ports(&globals, node, "in", "port.name", ["in_1", "in_2"]),
        ) {
            break (output, input);
        }
        tick(&loop_, deadline)?;
    };

    let default_output = Rc::new(RefCell::new(None::<String>));
    let default_input = Rc::new(RefCell::new(None::<String>));
    let metadata = globals.borrow().values().find_map(|global| {
        (global.type_ == ObjectType::Metadata
            && global.props.as_ref()?.get("metadata.name")? == "default")
            .then(|| registry.bind::<Metadata, _>(global).ok())
            .flatten()
    });
    let _metadata_listener = metadata.as_ref().map(|metadata| {
        let output = Rc::clone(&default_output);
        let input = Rc::clone(&default_input);
        metadata
            .add_listener_local()
            .property(move |subject, key, _, value| {
                if subject == PW_ID_CORE {
                    let target = match key {
                        Some("default.audio.sink") => Some(&output),
                        Some("default.audio.source") => Some(&input),
                        _ => None,
                    };
                    if let Some(target) = target {
                        *target.borrow_mut() = value
                            .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
                            .and_then(|value| value.get("name")?.as_str().map(str::to_owned));
                    }
                }
                0
            })
            .register()
    });
    roundtrip(&loop_, core, deadline)?;
    check_filter()?;
    let (device, sink) = endpoint(
        &globals,
        config
            .output
            .as_deref()
            .or(default_output.borrow().as_deref()),
        "Audio/Sink",
        "in",
    )
    .ok_or("PipeWire stereo output endpoint unavailable")?;
    let outputs = [
        link(core, own_out[0], sink[0])?,
        link(core, own_out[1], sink[1])?,
    ];
    let input = endpoint(
        &globals,
        config
            .input
            .as_deref()
            .or(default_input.borrow().as_deref()),
        "Audio/Source",
        "out",
    );
    let inputs = input.and_then(|(_, source)| {
        Some([
            link(core, source[0], own_in[0]).ok()?,
            link(core, source[1], own_in[1]).ok()?,
        ])
    });
    let input_states = [Rc::new(Cell::new(false)), Rc::new(Cell::new(false))];
    let _input_listeners = inputs.as_ref().map(|inputs| {
        std::array::from_fn::<_, 2, _>(|index| {
            let state = Rc::clone(&input_states[index]);
            let all = input_states.clone();
            let capture = Arc::clone(&config.capture);
            inputs[index]
                .add_listener_local()
                .info(move |info| {
                    state.set(matches!(info.state(), LinkState::Active));
                    let routed = all.iter().all(|state| state.get());
                    if capture.routed.swap(routed, Ordering::AcqRel) && !routed {
                        capture.break_capture();
                    }
                })
                .register()
        })
    });
    let states = [Rc::new(Cell::new(false)), Rc::new(Cell::new(false))];
    let _output_listeners = std::array::from_fn::<_, 2, _>(|index| {
        let state = Rc::clone(&states[index]);
        outputs[index]
            .add_listener_local()
            .info(move |info| {
                state.set(matches!(info.state(), LinkState::Active));
            })
            .register()
    });

    let telemetry = Arc::clone(controller.telemetry());
    loop {
        check_filter()?;
        if states.iter().all(|state| state.get())
            && telemetry.callbacks.load(Ordering::Relaxed) > 0
            && (1..=MAX_DUPLEX_FRAMES as u64).contains(&filter.quantum())
            && (!config.fixed_quantum || filter.quantum() == u64::from(frames))
        {
            break;
        }
        tick(&loop_, deadline)?;
    }
    let startup = Arc::new(StartupTiming::new(opened_ns));
    // Count only a fully linked render as readiness, including setup time.
    startup.on_callback(&mut true, monotonic_ns());
    config.capture.active.store(true, Ordering::Release);
    let info = DriverInfo {
        backend: "PipeWire".into(),
        device_id: device.clone(),
        device,
        sample_rate: rate,
        channels: 2,
        physical_output_channels: 0,
        requested_fixed_buffer_frames: config.fixed_quantum.then_some(frames),
        buffer_selection: if config.fixed_quantum {
            BufferSelection::Fixed
        } else {
            BufferSelection::ServerManaged
        },
        // The validated graph quantum, not the requested setting.
        negotiated_buffer_frames: u32::try_from(filter.quantum())
            .ok()
            .filter(|quantum| *quantum > 0),
        jack_buffer_frames_at_open: None,
        jack_route: None,
        rt_scheduling: PriorityStatus::Unavailable,
        render_workers: 0,
    };
    if sender.send(Ok((controller, info, startup))).is_err() {
        return Ok(());
    }

    let mut inactive_since = None;
    while !stop.load(Ordering::Acquire) {
        loop_.loop_().iterate(Timeout::Finite(TICK));
        if states.iter().all(|state| state.get()) {
            inactive_since = None;
        }
        let inactive = states.iter().any(|state| !state.get())
            && inactive_since.get_or_insert_with(Instant::now).elapsed()
                > Duration::from_millis(150);
        if check_filter().is_err() || inactive {
            telemetry.health.record_stream_error(true);
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EngineCommand, driver_pipewire::DuplexProcessor};

    #[test]
    fn native_take_pairs_its_first_pcm_with_the_project_frame_and_stops_at_a_gap() {
        let capture = Arc::new(PipeWireCapture::default());
        let mut graph = GraphBuilder::new(48_000);
        graph.add_node(NodeSpec::master(1));
        let (mut processor, mut controller, _, _) =
            DuplexProcessor::new(graph.build().unwrap(), monotonic_ns());
        processor.app_capture = Some(Arc::clone(&capture));
        capture.active.store(true, Ordering::Release);
        capture.routed.store(true, Ordering::Release);
        controller
            .immediate(EngineCommand::Seek { project_frame: 500 })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let process = |processor: &mut DuplexProcessor, value: Option<f32>| {
            let left = [value.unwrap_or_default(); 8];
            let right = [-value.unwrap_or_default(); 8];
            assert!(processor.process(
                8,
                [
                    value.map(|_| left.as_slice()),
                    value.map(|_| right.as_slice())
                ],
                [Some(&mut [0.0; 8]), Some(&mut [0.0; 8])],
                monotonic_ns(),
            ));
        };

        process(&mut processor, Some(0.1));
        let mut take = capture.arm().unwrap();
        assert!(matches!(take.read(false), PipeWireTakeSample::Pending));
        process(&mut processor, Some(0.25));
        let PipeWireTakeSample::Frame(frame) = take.read(false) else {
            panic!("expected first sample from the next completed capture block");
        };
        assert_eq!((frame.left, frame.right), (0.25, -0.25));
        assert_eq!(take.first_project_frame(), Some(508));

        process(&mut processor, None);
        assert!(!capture.available());
        process(&mut processor, Some(0.5));
        assert!(capture.available());
        assert!(matches!(take.read(false), PipeWireTakeSample::Interrupted));
        assert!(matches!(take.read(true), PipeWireTakeSample::Interrupted));

        let mut later = capture.arm().unwrap();
        process(&mut processor, Some(0.75));
        let PipeWireTakeSample::Frame(frame) = later.read(false) else {
            panic!("expected a new contiguous take after the gap");
        };
        assert_eq!((frame.left, frame.right), (0.75, -0.75));
        assert_eq!(later.first_project_frame(), Some(532));
    }

    #[test]
    fn native_punch_trims_exact_samples_at_both_sides_of_the_count_in() {
        use crate::engine::CountIn;

        let capture = Arc::new(PipeWireCapture::default());
        let mut graph = GraphBuilder::new(48_000);
        graph.add_node(NodeSpec::master(1));
        let (mut processor, mut controller, _, _) =
            DuplexProcessor::new(graph.build().unwrap(), monotonic_ns());
        processor.app_capture = Some(Arc::clone(&capture));
        capture.active.store(true, Ordering::Release);
        capture.routed.store(true, Ordering::Release);
        let left: [f32; 8] = std::array::from_fn(|index| index as f32 * 0.0625);
        let process = |processor: &mut DuplexProcessor| {
            assert!(processor.process(
                8,
                [Some(&left), Some(&left)],
                [Some(&mut [0.0; 8]), Some(&mut [0.0; 8])],
                monotonic_ns()
            ));
        };
        process(&mut processor);
        let mut take = capture.arm().unwrap();
        controller
            .immediate(EngineCommand::BeginRecording {
                start_frame: 3,
                count_in: Some(CountIn {
                    frames_per_beat: 5.0,
                    beats_per_bar: 1,
                    bars: 1,
                    metronome_node: 0,
                    gain: 0.0,
                    playback_click: false,
                }),
            })
            .unwrap();
        process(&mut processor);
        let start = controller
            .telemetry()
            .recording_start
            .load(Ordering::Acquire)
            - 1;
        assert_eq!(start, 13);
        take.set_range(start, 3, Some(6));
        for expected in &left[5..] {
            let PipeWireTakeSample::Frame(frame) = take.read(false) else {
                panic!("expected a punch sample");
            };
            assert_eq!(frame.left, *expected);
        }
        assert_eq!(take.first_project_frame(), Some(3));
        assert!(matches!(take.read(false), PipeWireTakeSample::Complete));
    }
}
